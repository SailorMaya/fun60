//! fnky60: GTK settings app for the MonsGeek FUN60 keyboard.

mod calibrate;
mod device;
mod keyboard_view;
mod layout;
mod ledcolor;
mod macros;
mod restore;
mod update;
mod ui;

use adw::prelude::*;

const APP_ID: &str = "io.github.SailorMaya.Fnky60";

/// The app was called fun60 before 0.4.0: its settings and backups move to the new folders.
fn move_old_folders() {
    for base in [gtk::glib::user_config_dir(), gtk::glib::user_data_dir()] {
        let old = base.join("fun60");
        if let Err(e) = move_missing(&old, &base.join("fnky60")) {
            eprintln!("fnky60: couldn't move {}: {e}", old.display());
        }
    }
}

/// Moves everything in `old` that `new` doesn't have yet into `new` (files that are in
/// both stay where they are), then removes `old` if it's empty.
fn move_missing(old: &std::path::Path, new: &std::path::Path) -> std::io::Result<()> {
    if !old.is_dir() {
        return Ok(());
    }
    if !new.exists() {
        if let Some(parent) = new.parent() {
            std::fs::create_dir_all(parent)?;
        }
        return std::fs::rename(old, new);
    }
    for entry in std::fs::read_dir(old)? {
        let entry = entry?;
        let target = new.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            move_missing(&entry.path(), &target)?;
        } else if !target.exists() {
            std::fs::rename(entry.path(), &target)?;
        }
    }
    let _ = std::fs::remove_dir(old);
    Ok(())
}

fn main() -> gtk::glib::ExitCode {
    move_old_folders();
    // FNKY60_DEMO=<backup.json> (debug builds): a separate app that shows the backup
    // instead of the keyboard, so it can run next to the real one.
    let app_id = if cfg!(debug_assertions) && std::env::var_os("FNKY60_DEMO").is_some() { format!("{APP_ID}.Demo") } else { APP_ID.to_string() };
    let app = adw::Application::builder().application_id(app_id).build();
    app.connect_startup(|_| {
        ui::appearance::load_app_css();
        #[allow(unused_mut)]
        let mut theme = update::Settings::load().theme;
        // FNKY60_THEME=fnky60|system|gtk:<name> (debug builds): try colors without saving them.
        #[cfg(debug_assertions)]
        if let Ok(t) = std::env::var("FNKY60_THEME") {
            theme = t;
        }
        ui::appearance::set_theme(ui::appearance::Theme::from_setting(&theme));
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

#[cfg(test)]
mod tests {
    use super::move_missing;
    use std::fs;

    #[test]
    fn old_folders_move() {
        let root = std::env::temp_dir().join(format!("fnky60-move-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (old, new) = (root.join("fun60"), root.join("fnky60"));

        // Nothing there yet: the whole folder moves.
        fs::create_dir_all(old.join("backups")).unwrap();
        fs::write(old.join("settings.json"), "old").unwrap();
        fs::write(old.join("backups/a.json"), "a").unwrap();
        move_missing(&old, &new).unwrap();
        assert!(!old.exists());
        assert_eq!(fs::read_to_string(new.join("backups/a.json")).unwrap(), "a");

        // Both there: missing files move, files in both stay, old keeps only those.
        fs::create_dir_all(old.join("backups")).unwrap();
        fs::write(old.join("settings.json"), "older").unwrap();
        fs::write(old.join("backups/b.json"), "b").unwrap();
        move_missing(&old, &new).unwrap();
        assert_eq!(fs::read_to_string(new.join("settings.json")).unwrap(), "old");
        assert_eq!(fs::read_to_string(new.join("backups/b.json")).unwrap(), "b");
        assert!(!old.join("backups").exists());
        assert!(old.join("settings.json").exists());

        // No old folder: nothing happens.
        move_missing(&root.join("missing"), &new).unwrap();
        fs::remove_dir_all(&root).unwrap();
    }
}
