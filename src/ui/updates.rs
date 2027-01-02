//! Update banner and the Updates group on the Settings page.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use super::Ctx;
use crate::update::{self, Release, Settings};

#[derive(Clone)]
pub struct Updates {
    pub banner: adw::Banner,
    pub group: adw::PreferencesGroup,
    ctx: Rc<Ctx>,
    window: Rc<RefCell<Option<gtk::Window>>>,
    status: adw::ActionRow,
    check_btn: gtk::Button,
    auto: adw::SwitchRow,
    found: Rc<RefCell<Option<Release>>>,
    busy: Rc<std::cell::Cell<bool>>,
}

impl Updates {
    pub fn new(ctx: Rc<Ctx>) -> Self {
        let banner = adw::Banner::new("");
        banner.set_button_label(Some("Update…"));
        let group = adw::PreferencesGroup::builder().title("Updates").build();
        let status = adw::ActionRow::builder().title(format!("Version {}", update::current_version())).subtitle("Not checked yet").build();
        let check_btn = gtk::Button::builder().label("Check now").valign(gtk::Align::Center).build();
        check_btn.add_css_class("pill");
        status.add_suffix(&check_btn);
        let settings = Settings::load();
        let auto = adw::SwitchRow::builder()
            .title("Check for updates when the app starts")
            .subtitle(format!("Looks for a newer release of {} on GitHub", update::REPO))
            .active(settings.check_updates)
            .build();
        group.add(&status);
        group.add(&auto);

        let me = Self { banner, group, ctx, window: Rc::default(), status, check_btn, auto, found: Rc::default(), busy: Rc::default() };
        let m = me.clone();
        me.check_btn.connect_clicked(move |_| m.check(true));
        let m = me.clone();
        me.auto.connect_active_notify(move |r| {
            let s = Settings { check_updates: r.is_active(), ..Settings::load() };
            if let Err(e) = s.save() {
                m.ctx.toast(&format!("Couldn't save the setting: {e:#}"));
            }
        });
        let m = me.clone();
        me.banner.connect_button_clicked(move |_| m.ask());
        me
    }

    /// Check at start if that's switched on.
    pub fn start(&self, window: &impl IsA<gtk::Window>) {
        *self.window.borrow_mut() = Some(window.clone().upcast());
        if self.auto.is_active() {
            self.check(false);
        }
    }

    /// `manual`: say so when there's nothing new or the check fails.
    fn check(&self, manual: bool) {
        if self.busy.get() {
            return;
        }
        self.busy.set(true);
        self.check_btn.set_sensitive(false);
        self.status.set_subtitle("Checking…");
        let m = self.clone();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(update::latest).await;
            #[cfg(debug_assertions)]
            if std::env::var_os("FNKY60_DEBUG").is_some() {
                match &result {
                    Ok(Ok(r)) => eprintln!(
                        "update-check: latest {} (running {}), newer: {}",
                        r.version,
                        update::current_version(),
                        update::is_newer(&r.version, &update::current_version())
                    ),
                    Ok(Err(e)) => eprintln!("update-check: failed: {e:#}"),
                    Err(_) => eprintln!("update-check: failed"),
                }
            }
            m.busy.set(false);
            m.check_btn.set_sensitive(true);
            match result {
                Ok(Ok(r)) if update::is_newer(&r.version, &update::current_version()) => {
                    m.status.set_subtitle(&format!("Version {} is available", r.version));
                    m.banner.set_title(&format!("fnky60 {} is available (you have {})", r.version, update::current_version()));
                    m.banner.set_revealed(true);
                    #[cfg(debug_assertions)]
                    if std::env::var_os("FNKY60_AUTO_UPDATE").is_some() {
                        // Test hook: run "Update now" without the dialog.
                        eprintln!("update-test: updating to {}", r.version);
                        m.run_update(r.version.clone());
                    }
                    *m.found.borrow_mut() = Some(r);
                }
                Ok(Ok(r)) => {
                    m.status.set_subtitle(&format!("Up to date (newest release: {})", r.version));
                    if manual {
                        m.ctx.toast("fnky60 is up to date");
                    }
                }
                Ok(Err(e)) => {
                    m.status.set_subtitle(&format!("Couldn't check: {e:#}"));
                    if manual {
                        m.ctx.toast("Couldn't check for updates");
                    }
                }
                Err(_) => m.status.set_subtitle("Couldn't check"),
            }
        });
    }

    fn ask(&self) {
        let Some(r) = self.found.borrow().clone() else { return };
        let mut body = String::new();
        let notes = r.notes.trim();
        if !notes.is_empty() {
            let short: String = notes.chars().take(600).collect();
            body.push_str(&short);
            if notes.chars().count() > 600 {
                body.push('…');
            }
            body.push_str("\n\n");
        }
        let self_update = update::can_self_update();
        if self_update {
            body.push_str("“Update now” gets the new version from GitHub and builds it, which takes a few minutes. Restart the app afterwards.");
        } else if update::PACKAGED.is_some() {
            body.push_str(&format!("To update, run the installer again (or update the package with your AUR helper):\n{}", update::update_command()));
        } else {
            body.push_str(&format!("To update, run:\n{}", update::update_command()));
        }
        let dialog = adw::AlertDialog::builder().heading(format!("Update to fnky60 {}?", r.version)).body(body).build();
        dialog.add_responses(&[("cancel", "Not now"), ("web", "Open on GitHub")]);
        if self_update {
            dialog.add_response("update", "Update now");
            dialog.set_response_appearance("update", adw::ResponseAppearance::Suggested);
            dialog.set_default_response(Some("update"));
        }
        dialog.set_close_response("cancel");
        let m = self.clone();
        dialog.connect_response(None, move |_, resp| match resp {
            "web" => {
                let win = m.window.borrow().clone();
                gtk::UriLauncher::new(&r.url).launch(win.as_ref(), None::<&gio::Cancellable>, |_| {});
            }
            "update" => m.run_update(r.version.clone()),
            _ => {}
        });
        let win = self.window.borrow().clone();
        dialog.present(win.as_ref());
    }

    fn run_update(&self, version: String) {
        self.banner.set_title(&format!("Updating to {version}… this takes a few minutes"));
        self.banner.set_button_label(None);
        let m = self.clone();
        glib::spawn_future_local(async move {
            match gio::spawn_blocking(update::self_update).await {
                Ok(Ok(msg)) => {
                    #[cfg(debug_assertions)]
                    eprintln!("update-test: done: {msg}");
                    let _ = msg;
                    m.banner.set_title(&format!("fnky60 {version} is installed. Restart the app to use it."));
                    m.status.set_subtitle(&format!("{version} installed, restart to use it"));
                }
                Ok(Err(e)) => {
                    eprintln!("fnky60: update failed: {e:#}");
                    #[cfg(debug_assertions)]
                    eprintln!("update-test: failed");
                    m.banner.set_title("The update failed");
                    m.banner.set_button_label(Some("Update…"));
                    m.ctx.toast(&format!("Update failed: {e:#}"));
                }
                Err(_) => m.banner.set_title("The update failed"),
            }
        });
    }
}
