//! Colors and interface size for this app only, so other apps are left alone.
//!
//! Colors: the app's own (fnky60, pink on dark), the desktop's (light or dark,
//! accent color and the GTK 4 theme in ~/.config/gtk-4.0, as in other libadwaita
//! apps), or an installed GTK theme loaded for this app. data/style.css only uses
//! the theme's colors; data/colors.css holds the fnky60 ones.
//!
//! Text follows the app's own font resolution. Everything GTK sizes in pixels
//! (row heights, padding, buttons, icons, corners) would stay as it is, so the
//! stylesheets that set those sizes (libadwaita's, the user's gtk.css and the
//! app's own) are loaded again with every pixel size scaled, above the originals.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;

use super::{Ctx, Debounce};
use crate::update::Settings;

pub const SIZES: [u32; 8] = [80, 90, 100, 110, 125, 150, 175, 200];
/// Range of the custom size, in percent.
pub const CUSTOM_MIN: u32 = 50;
pub const CUSTOM_MAX: u32 = 300;

const APP_CSS: &str = include_str!("../../data/style.css");
const COLORS_CSS: &str = include_str!("../../data/colors.css");
const ADW_CSS: &str = "/org/gnome/Adwaita/styles/gtk.css";
const ADW_ASSETS: &str = "resource:///org/gnome/Adwaita/styles/";
/// The app's CSS sits above the user's gtk.css, so the app keeps its shapes under any theme.
const APP_PRIORITY: u32 = gtk::STYLE_PROVIDER_PRIORITY_USER + 10;
/// The fnky60 colors, above the app's CSS and its scaled copy (APP_PRIORITY + 1).
const COLORS_PRIORITY: u32 = APP_PRIORITY + 2;
/// A GTK theme picked in the app: above the user's gtk.css, which would win otherwise.
const THEME_PRIORITY: u32 = gtk::STYLE_PROVIDER_PRIORITY_USER + 5;

/// The app's colors (Settings → App → Colors).
#[derive(Debug, Clone, PartialEq)]
pub enum Theme {
    /// fnky60's own: pink on dark.
    App,
    /// The desktop's light or dark mode, accent color and ~/.config/gtk-4.0.
    System,
    /// An installed GTK theme, by name.
    Gtk(String),
}

impl Theme {
    pub fn from_setting(s: &str) -> Self {
        match s {
            "system" => Self::System,
            _ => match s.strip_prefix("gtk:") {
                Some(name) if !name.is_empty() => Self::Gtk(name.to_string()),
                _ => Self::App,
            },
        }
    }

    pub fn setting(&self) -> String {
        match self {
            Self::App => "fnky60".into(),
            Self::System => "system".into(),
            Self::Gtk(name) => format!("gtk:{name}"),
        }
    }
}

/// Folders GTK themes are installed in, most personal first.
fn theme_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs = vec![gtk::glib::user_data_dir().join("themes"), gtk::glib::home_dir().join(".themes")];
    dirs.extend(gtk::glib::system_data_dirs().iter().map(|d| d.join("themes")));
    dirs
}

/// Installed themes that have a GTK 4 stylesheet, by name.
pub fn gtk_themes() -> Vec<String> {
    let mut names: Vec<String> = theme_dirs()
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flatten()
        .flatten()
        .filter(|e| e.path().join("gtk-4.0/gtk.css").is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names
}

/// The stylesheet of GTK theme `name`: the first one found, as GTK looks for them.
fn gtk_theme_file(name: &str) -> Option<std::path::PathBuf> {
    theme_dirs().into_iter().map(|d| d.join(name).join("gtk-4.0/gtk.css")).find(|p| p.is_file())
}

/// Whether a theme's stylesheet is dark, from the window color it defines.
fn css_is_dark(css: &str) -> Option<bool> {
    ["window_bg_color", "theme_bg_color"].iter().find_map(|name| {
        let at = css.find(&format!("@define-color {name} "))?;
        let value = css[at..].split_once(' ')?.1.split_once(' ')?.1.split(';').next()?.trim();
        let c = gtk::gdk::RGBA::parse(value).ok()?;
        Some(0.2126 * c.red() + 0.7152 * c.green() + 0.0722 * c.blue() < 0.5)
    })
}

thread_local! {
    /// The desktop's font resolution before the app changed it (1024ths of a dpi).
    static BASE_DPI: Cell<i32> = const { Cell::new(0) };
    static FACTOR: Cell<f64> = const { Cell::new(1.0) };
    /// The scaled copies of the stylesheets, while the size isn't 100%.
    static SCALED: RefCell<Vec<gtk::CssProvider>> = const { RefCell::new(Vec::new()) };
    static THEME: RefCell<Theme> = const { RefCell::new(Theme::App) };
    /// The stylesheet of the colors picked (fnky60's or a GTK theme's).
    static COLORS: RefCell<Option<gtk::CssProvider>> = const { RefCell::new(None) };
    /// The GTK theme's stylesheet, as text, for the scaled copy.
    static THEME_CSS: RefCell<Option<(String, String)>> = const { RefCell::new(None) };
}

/// Use colors `theme` (at startup and when changed in Settings).
pub fn set_theme(theme: Theme) {
    let Some(display) = gtk::gdk::Display::default() else { return };
    let style = adw::StyleManager::default();
    static WATCHING: std::sync::Once = std::sync::Once::new();
    WATCHING.call_once(|| {
        // The desktop switching between light and dark, or its accent color.
        style.connect_dark_notify(|sm| {
            // The picked stylesheet follows the app's scheme too, not the desktop's.
            COLORS.with(|c| {
                if let Some(p) = c.borrow().as_ref() {
                    set_scheme(p, sm.is_dark());
                }
            });
            scale_stylesheets(factor());
            crate::keyboard_view::redraw_all();
        });
        style.connect_accent_color_notify(|_| crate::keyboard_view::redraw_all());
    });
    COLORS.with(|c| {
        if let Some(p) = c.borrow_mut().take() {
            gtk::style_context_remove_provider_for_display(&display, &p);
        }
    });
    THEME_CSS.with(|t| *t.borrow_mut() = None);
    let (provider, scheme) = match &theme {
        Theme::App => {
            let p = gtk::CssProvider::new();
            set_scheme(&p, true);
            p.load_from_string(COLORS_CSS);
            (Some((p, COLORS_PRIORITY)), adw::ColorScheme::ForceDark)
        }
        Theme::System => (None, adw::ColorScheme::Default),
        Theme::Gtk(name) => match gtk_theme_file(name).and_then(|f| Some((std::fs::read_to_string(&f).ok()?, f))) {
            Some((css, file)) => {
                // libadwaita's own colors (for anything the theme leaves out) match the theme's.
                let scheme = match css_is_dark(&css) {
                    Some(true) => adw::ColorScheme::ForceDark,
                    Some(false) => adw::ColorScheme::ForceLight,
                    None => adw::ColorScheme::Default,
                };
                let p = gtk::CssProvider::new();
                // A theme with light and dark @media blocks gets the half the app uses.
                let dark = match scheme {
                    adw::ColorScheme::ForceDark => true,
                    adw::ColorScheme::ForceLight => false,
                    _ => style.system_supports_color_schemes() && style.is_dark(),
                };
                set_scheme(&p, dark);
                p.load_from_path(&file);
                let base = file.parent().map(|d| format!("file://{}/", d.display())).unwrap_or_default();
                THEME_CSS.with(|t| *t.borrow_mut() = Some((css, base)));
                (Some((p, THEME_PRIORITY)), scheme)
            }
            None => {
                eprintln!("fnky60: GTK theme {name} not found, using the desktop's colors");
                (None, adw::ColorScheme::Default)
            }
        },
    };
    if let Some((p, priority)) = provider {
        gtk::style_context_add_provider_for_display(&display, &p, priority);
        COLORS.with(|c| *c.borrow_mut() = Some(p));
    }
    THEME.with(|t| *t.borrow_mut() = theme);
    style.set_color_scheme(scheme);
    scale_stylesheets(factor());
    crate::keyboard_view::redraw_all();
}

/// The interface size as a factor (1.0 = 100%), for widgets that draw their own text.
pub fn factor() -> f64 {
    FACTOR.with(|f| f.get())
}

/// Load the app's stylesheet (at startup).
pub fn load_app_css() {
    let Some(display) = gtk::gdk::Display::default() else { return };
    let css = gtk::CssProvider::new();
    css.load_from_string(APP_CSS);
    gtk::style_context_add_provider_for_display(&display, &css, APP_PRIORITY);
}

/// Apply an interface size in percent.
pub fn apply(percent: u32) {
    let percent = percent.clamp(CUSTOM_MIN, CUSTOM_MAX);
    let Some(s) = gtk::Settings::default() else { return };
    let base = BASE_DPI.with(|b| {
        if b.get() == 0 {
            let d = s.gtk_xft_dpi();
            b.set(if d > 0 { d } else { 96 * 1024 });
        }
        b.get()
    });
    let f = percent as f64 / 100.0;
    FACTOR.with(|c| c.set(f));
    s.set_gtk_xft_dpi((base as i64 * percent as i64 / 100) as i32);
    scale_stylesheets(f);
}

fn scale_stylesheets(f: f64) {
    let Some(display) = gtk::gdk::Display::default() else { return };
    SCALED.with(|list| {
        for p in list.borrow_mut().drain(..) {
            gtk::style_context_remove_provider_for_display(&display, &p);
        }
        if (f - 1.0).abs() < 0.001 {
            return;
        }
        let mut sheets: Vec<(String, u32)> = Vec::new();
        if let Ok(adw_css) = gtk::gio::resources_lookup_data(ADW_CSS, gtk::gio::ResourceLookupFlags::NONE) {
            let text = String::from_utf8_lossy(&adw_css).into_owned();
            sheets.push((rebase_urls(&text, ADW_ASSETS), gtk::STYLE_PROVIDER_PRIORITY_THEME + 1));
        }
        // GTK loads the user's gtk.css at user priority; it often sets sizes too.
        let user_dir = gtk::glib::user_config_dir().join("gtk-4.0");
        if let Ok(text) = std::fs::read_to_string(user_dir.join("gtk.css")) {
            let base = format!("file://{}/", user_dir.display());
            sheets.push((rebase_urls(&text, &base), gtk::STYLE_PROVIDER_PRIORITY_USER + 1));
        }
        if let Some((css, base)) = THEME_CSS.with(|t| t.borrow().clone()) {
            sheets.push((rebase_urls(&css, &base), THEME_PRIORITY + 1));
        }
        sheets.push((APP_CSS.to_string(), APP_PRIORITY + 1));
        let dark = adw::StyleManager::default().is_dark();
        let mut list = list.borrow_mut();
        for (css, priority) in sheets {
            let p = gtk::CssProvider::new();
            set_scheme(&p, dark);
            p.load_from_string(&scale_px(&css, f));
            gtk::style_context_add_provider_for_display(&display, &p, priority);
            list.push(p);
        }
    });
}

/// libadwaita's stylesheet holds light and dark colors, picked by the provider's
/// color scheme (GTK 4.20+), which otherwise follows the desktop. libadwaita sets
/// its own provider to the app's scheme; a copy has to be told too, or it can bring
/// back the other colors (a light sidebar in a dark app once the window loses focus).
fn set_scheme(p: &gtk::CssProvider, dark: bool) {
    let Some(pspec) = p.find_property("prefers-color-scheme") else { return };
    let Some(class) = gtk::glib::EnumClass::with_type(pspec.value_type()) else { return };
    if let Some(v) = class.to_value_by_nick(if dark { "dark" } else { "light" }) {
        p.set_property_from_value("prefers-color-scheme", &v);
    }
}

/// `css` with every pixel size of 2px or more multiplied by `f` (1px lines stay thin).
pub fn scale_px(css: &str, f: f64) -> String {
    let b = css.as_bytes();
    let mut out = String::with_capacity(css.len() + css.len() / 20);
    let mut i = 0;
    let mut copied = 0;
    while i < b.len() {
        let starts_number = b[i].is_ascii_digit() || (b[i] == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit));
        let after_word = i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_' || b[i - 1] == b'#' || b[i - 1] == b'.');
        if !starts_number || after_word {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
            i += 1;
        }
        let unit_end = i + 2;
        let is_px = b.get(i..unit_end) == Some(b"px") && !b.get(unit_end).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'-' || *c == b'_');
        if !is_px {
            continue;
        }
        let Ok(v) = css[start..i].parse::<f64>() else { continue };
        if v < 2.0 {
            continue;
        }
        out.push_str(&css[copied..start]);
        let scaled = (v * f * 100.0).round() / 100.0;
        out.push_str(&format!("{scaled}px"));
        copied = unit_end;
        i = unit_end;
    }
    out.push_str(&css[copied..]);
    out
}

/// Relative `url(...)`s in `css` made absolute against `base`, as a stylesheet
/// loaded from a string has no folder of its own.
pub fn rebase_urls(css: &str, base: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(at) = rest.find("url(") {
        let (head, tail) = rest.split_at(at + 4);
        out.push_str(head);
        let inner = tail.trim_start_matches(['"', '\'']);
        let quote = &tail[..tail.len() - inner.len()];
        out.push_str(quote);
        let absolute = ["resource:", "file:", "http:", "https:", "data:", "/"].iter().any(|p| inner.starts_with(p));
        if !absolute {
            out.push_str(base);
        }
        rest = inner;
    }
    out.push_str(rest);
    out
}

/// The "Colors" row: fnky60's, the desktop's, or an installed GTK theme.
fn colors_row(ctx: Rc<Ctx>) -> adw::ComboRow {
    let now = Theme::from_setting(&Settings::load().theme);
    let mut choices = vec![Theme::App, Theme::System];
    choices.extend(gtk_themes().into_iter().map(Theme::Gtk));
    // A theme picked before and since removed stays listed, so it isn't changed silently.
    if !choices.contains(&now) {
        choices.push(now.clone());
    }
    let labels: Vec<String> = choices
        .iter()
        .map(|t| match t {
            Theme::App => "fnky60".to_string(),
            Theme::System => "System".to_string(),
            Theme::Gtk(name) => name.replace(['-', '_'], " "),
        })
        .collect();
    let model = gtk::StringList::new(&labels.iter().map(|s| s.as_str()).collect::<Vec<_>>());
    let row = adw::ComboRow::builder()
        .title("Colors")
        .subtitle(colors_subtitle(&now))
        .model(&model)
        .enable_search(choices.len() > 8)
        .build();
    row.set_selected(choices.iter().position(|t| *t == now).unwrap_or(0) as u32);
    row.connect_selected_notify(move |r| {
        let Some(theme) = choices.get(r.selected() as usize).cloned() else { return };
        r.set_subtitle(&colors_subtitle(&theme));
        let setting = theme.setting();
        if Settings::load().theme == setting {
            return;
        }
        set_theme(theme);
        let s = Settings { theme: setting, ..Settings::load() };
        if let Err(e) = s.save() {
            ctx.toast(&format!("Couldn't save the setting: {e:#}"));
        }
    });
    row
}

fn colors_subtitle(t: &Theme) -> String {
    match t {
        Theme::App => "Pink on dark".into(),
        Theme::System => "Your desktop's light or dark mode, accent color and GTK 4 theme".into(),
        Theme::Gtk(_) => "A GTK theme, for this app only".into(),
    }
}

/// The "Colors" and "Interface size" rows, applied and saved on change.
pub fn group(ctx: Rc<Ctx>) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::builder().title("App").build();
    g.add(&colors_row(ctx.clone()));
    let mut labels: Vec<String> = SIZES.iter().map(|p| format!("{p}%")).collect();
    labels.push("Custom".into());
    let model = gtk::StringList::new(&labels.iter().map(|s| s.as_str()).collect::<Vec<_>>());
    let row = adw::ComboRow::builder()
        .title("Interface size")
        .subtitle("Makes text, buttons and rows in this app bigger or smaller")
        .model(&model)
        .build();
    let custom = adw::SpinRow::builder()
        .title("Custom size")
        .subtitle(format!("Percent, {CUSTOM_MIN} to {CUSTOM_MAX}"))
        .adjustment(&gtk::Adjustment::new(100.0, CUSTOM_MIN as f64, CUSTOM_MAX as f64, 5.0, 25.0, 0.0))
        .build();
    super::widgets::compact_spin(&custom, 3);
    let now = Settings::load().ui_scale;
    let custom_index = SIZES.len() as u32;
    match SIZES.iter().position(|&p| p == now) {
        Some(i) => row.set_selected(i as u32),
        None => row.set_selected(custom_index),
    }
    custom.set_value(now.clamp(CUSTOM_MIN, CUSTOM_MAX) as f64);
    custom.set_visible(row.selected() == custom_index);

    let save = {
        let ctx = ctx.clone();
        move |p: u32| {
            if Settings::load().ui_scale == p {
                return;
            }
            apply(p);
            let s = Settings { ui_scale: p, ..Settings::load() };
            if let Err(e) = s.save() {
                ctx.toast(&format!("Couldn't save the setting: {e:#}"));
            }
        }
    };
    {
        let save = save.clone();
        let custom = custom.clone();
        row.connect_selected_notify(move |r| {
            let is_custom = r.selected() == custom_index;
            custom.set_visible(is_custom);
            let p = if is_custom { custom.value().round() as u32 } else { SIZES.get(r.selected() as usize).copied().unwrap_or(100) };
            save(p);
        });
    }
    // Restyling the whole app takes a moment: wait until the number stops changing.
    let deb = Rc::new(Debounce::default());
    custom.connect_value_notify(move |c| {
        let p = c.value().round() as u32;
        let save = save.clone();
        deb.run(500, move || save(p));
    });
    g.add(&row);
    g.add(&custom);
    g
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_pixel_sizes_only() {
        let css = "row { min-height: 50px; padding: 0 12px; border: 1px solid #222px; margin: -6px; font-size: 10.5px; } .h2px { x: 2em; } a{b:url(\"x8px.svg\")}";
        let got = scale_px(css, 1.5);
        assert!(got.contains("min-height: 75px"), "{got}");
        assert!(got.contains("padding: 0 18px"), "{got}");
        assert!(got.contains("border: 1px solid"), "{got}");
        assert!(got.contains("margin: -9px"), "{got}");
        assert!(got.contains("font-size: 15.75px"), "{got}");
        // Not sizes: class names, colors, other units, file names.
        assert!(got.contains(".h2px") && got.contains("#222px") && got.contains("2em") && got.contains("x8px.svg"), "{got}");
        assert_eq!(scale_px(css, 1.0).len(), css.len());
    }

    #[test]
    fn theme_settings_round_trip() {
        for t in [Theme::App, Theme::System, Theme::Gtk("Rose-Pine".into())] {
            assert_eq!(Theme::from_setting(&t.setting()), t);
        }
        assert_eq!(Theme::from_setting("gtk:"), Theme::App);
        assert_eq!(Theme::from_setting("nonsense"), Theme::App);
    }

    #[test]
    fn theme_darkness_from_its_colors() {
        assert_eq!(css_is_dark("@define-color theme_fg_color #eee;\n@define-color theme_bg_color #121212;"), Some(true));
        assert_eq!(css_is_dark("@define-color window_bg_color rgb(250, 244, 237);"), Some(false));
        assert_eq!(css_is_dark("window { background: red; }"), None);
    }

    #[test]
    fn relative_urls_get_a_base() {
        let css = "a { x: url(\"assets/check.svg\"); y: url('assets/dot.png'); z: url(resource:///a.svg); w: url(data:image/png;base64,AA); }";
        let got = rebase_urls(css, "resource:///org/gnome/Adwaita/styles/");
        assert!(got.contains("url(\"resource:///org/gnome/Adwaita/styles/assets/check.svg\")"), "{got}");
        assert!(got.contains("url('resource:///org/gnome/Adwaita/styles/assets/dot.png')"), "{got}");
        assert!(got.contains("url(resource:///a.svg)") && got.contains("url(data:image/png"), "{got}");
    }
}
