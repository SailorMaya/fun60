//! FUN60: GTK settings app for the MonsGeek FUN60 keyboard.

mod calibrate;
mod device;
mod keyboard_view;
mod layout;
mod macros;
mod restore;
mod update;
mod ui;

use adw::prelude::*;

const APP_ID: &str = "io.github.SailorMaya.Fun60";

fn main() -> gtk::glib::ExitCode {
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_startup(|_| {
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("../data/style.css"));
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().expect("display"),
            &css,
            // Above the user's own gtk.css, so the app keeps its look under any theme.
            gtk::STYLE_PROVIDER_PRIORITY_USER + 10,
        );
    });
    app.connect_activate(|app| {
        if let Some(w) = app.active_window() {
            w.present();
            return;
        }
        ui::build(app);
    });
    app.run()
}
