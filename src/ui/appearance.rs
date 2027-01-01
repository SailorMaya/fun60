//! Interface size: scales this app's text (and what is sized by it) through its own
//! font resolution, so other apps are left alone.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;

use super::Ctx;
use crate::update::Settings;

pub const SIZES: [u32; 8] = [80, 90, 100, 110, 125, 150, 175, 200];

thread_local! {
    /// The desktop's font resolution before the app changed it (1024ths of a dpi).
    static BASE_DPI: Cell<i32> = const { Cell::new(0) };
    static FACTOR: Cell<f64> = const { Cell::new(1.0) };
}

/// The interface size as a factor (1.0 = 100%), for widgets that draw their own text.
pub fn factor() -> f64 {
    FACTOR.with(|f| f.get())
}

/// Apply an interface size in percent.
pub fn apply(percent: u32) {
    let Some(s) = gtk::Settings::default() else { return };
    let base = BASE_DPI.with(|b| {
        if b.get() == 0 {
            let d = s.gtk_xft_dpi();
            b.set(if d > 0 { d } else { 96 * 1024 });
        }
        b.get()
    });
    FACTOR.with(|f| f.set(percent.clamp(50, 300) as f64 / 100.0));
    s.set_gtk_xft_dpi((base as i64 * percent.clamp(50, 300) as i64 / 100) as i32);
}

/// The "Interface size" row, applied and saved on change.
pub fn group(ctx: Rc<Ctx>) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::builder().title("App").build();
    let labels: Vec<String> = SIZES.iter().map(|p| format!("{p}%")).collect();
    let model = gtk::StringList::new(&labels.iter().map(|s| s.as_str()).collect::<Vec<_>>());
    let row = adw::ComboRow::builder()
        .title("Interface size")
        .subtitle("Makes text, buttons and rows in this app bigger or smaller")
        .model(&model)
        .build();
    let now = Settings::load().ui_scale;
    row.set_selected(SIZES.iter().position(|&p| p == now).unwrap_or(2) as u32);
    row.connect_selected_notify(move |r| {
        let p = SIZES.get(r.selected() as usize).copied().unwrap_or(100);
        apply(p);
        let s = Settings { ui_scale: p, ..Settings::load() };
        if let Err(e) = s.save() {
            ctx.toast(&format!("Couldn't save the setting: {e:#}"));
        }
    });
    g.add(&row);
    g
}
