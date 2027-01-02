//! Interface size for this app only, so other apps are left alone.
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
const ADW_CSS: &str = "/org/gnome/Adwaita/styles/gtk.css";
const ADW_ASSETS: &str = "resource:///org/gnome/Adwaita/styles/";
/// The app's CSS sits above the user's gtk.css, so the app keeps its look under any theme.
const APP_PRIORITY: u32 = gtk::STYLE_PROVIDER_PRIORITY_USER + 10;

thread_local! {
    /// The desktop's font resolution before the app changed it (1024ths of a dpi).
    static BASE_DPI: Cell<i32> = const { Cell::new(0) };
    static FACTOR: Cell<f64> = const { Cell::new(1.0) };
    /// The scaled copies of the stylesheets, while the size isn't 100%.
    static SCALED: RefCell<Vec<gtk::CssProvider>> = const { RefCell::new(Vec::new()) };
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
        sheets.push((APP_CSS.to_string(), APP_PRIORITY + 1));
        let mut list = list.borrow_mut();
        for (css, priority) in sheets {
            let p = gtk::CssProvider::new();
            p.load_from_string(&scale_px(&css, f));
            gtk::style_context_add_provider_for_display(&display, &p, priority);
            list.push(p);
        }
    });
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

/// The "Interface size" rows, applied and saved on change.
pub fn group(ctx: Rc<Ctx>) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::builder().title("App").build();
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
    fn relative_urls_get_a_base() {
        let css = "a { x: url(\"assets/check.svg\"); y: url('assets/dot.png'); z: url(resource:///a.svg); w: url(data:image/png;base64,AA); }";
        let got = rebase_urls(css, "resource:///org/gnome/Adwaita/styles/");
        assert!(got.contains("url(\"resource:///org/gnome/Adwaita/styles/assets/check.svg\")"), "{got}");
        assert!(got.contains("url('resource:///org/gnome/Adwaita/styles/assets/dot.png')"), "{got}");
        assert!(got.contains("url(resource:///a.svg)") && got.contains("url(data:image/png"), "{got}");
    }
}
