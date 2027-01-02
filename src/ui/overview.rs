use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;

use super::Ctx;
use super::widgets::{fill_toggle_group, info_row, toggle_group};
use crate::device::{Cmd, Snapshot, backup_dir};

const DEFAULT_RATES: [u16; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];

pub struct Overview {
    pub page: adw::PreferencesPage,
    model: adw::ActionRow,
    connection: adw::ActionRow,
    firmware: adw::ActionRow,
    device_id: adw::ActionRow,
    battery: adw::ActionRow,
    profiles: adw::ToggleGroup,
    rates: adw::ToggleGroup,
    rate_list: RefCell<Vec<u16>>,
    backup: adw::ActionRow,
}

impl Overview {
    pub fn new(ctx: Rc<Ctx>) -> Self {
        let page = adw::PreferencesPage::new();

        let kb = adw::PreferencesGroup::builder().title("Keyboard").build();
        let model = info_row("Model");
        let connection = info_row("Connection");
        let firmware = info_row("Firmware");
        let device_id = info_row("Device ID");
        let battery = info_row("Battery");
        battery.set_visible(false);
        for r in [&model, &connection, &firmware, &device_id, &battery] {
            kb.add(r);
        }
        page.add(&kb);

        let prof = adw::PreferencesGroup::builder()
            .title("Profile")
            .description("The keyboard stores 4 profiles. Lighting and actuation belong to the active one.")
            .build();
        let items: Vec<_> = (0..4).map(|i| (i.to_string(), (i + 1).to_string())).collect();
        let profiles = toggle_group(&items);
        let prow = adw::ActionRow::builder().title("Active profile").build();
        prow.add_suffix(&profiles);
        prof.add(&prow);
        page.add(&prof);
        {
            let ctx = ctx.clone();
            profiles.connect_active_name_notify(move |g| {
                if let Some(p) = g.active_name().and_then(|n| n.parse::<u8>().ok()) {
                    ctx.send(Cmd::SetProfile(p));
                }
            });
        }

        let rate = adw::PreferencesGroup::builder()
            .title("Polling rate")
            .description("How often the keyboard reports to the PC. Higher is more responsive and uses a little more CPU.")
            .build();
        let rates = toggle_group(&[]);
        let rrow = adw::ActionRow::builder().title("Rate").build();
        rrow.add_suffix(&rates);
        rate.add(&rrow);
        page.add(&rate);
        {
            let ctx = ctx.clone();
            rates.connect_active_name_notify(move |g| {
                if let Some(hz) = g.active_name().and_then(|n| n.parse::<u16>().ok()) {
                    ctx.send(Cmd::SetRate(hz));
                }
            });
        }

        let bgroup = adw::PreferencesGroup::builder()
            .title("Backup")
            .description("All settings are saved to a file automatically once a day, when the keyboard connects.")
            .build();
        let backup = adw::ActionRow::builder()
            .title("No backup yet this session")
            .subtitle(backup_dir().display().to_string())
            .build();
        let now = gtk::Button::builder().label("Back up now").valign(gtk::Align::Center).build();
        now.add_css_class("pill");
        let open = gtk::Button::builder()
            .icon_name("folder-open-symbolic")
            .tooltip_text("Open the backup folder")
            .valign(gtk::Align::Center)
            .build();
        open.add_css_class("flat");
        open.update_property(&[gtk::accessible::Property::Label("Open the backup folder")]);
        let restore = gtk::Button::builder().label("Restore…").valign(gtk::Align::Center).build();
        restore.add_css_class("pill");
        backup.add_suffix(&now);
        backup.add_suffix(&restore);
        backup.add_suffix(&open);
        {
            let ctx = ctx.clone();
            restore.connect_clicked(move |b| {
                let filter = gtk::FileFilter::new();
                filter.set_name(Some("fnky60 backups"));
                filter.add_pattern("*.json");
                let dialog = gtk::FileDialog::builder()
                    .title("Choose a backup to restore")
                    .initial_folder(&gio::File::for_path(backup_dir()))
                    .default_filter(&filter)
                    .modal(true)
                    .build();
                let win = b.root().and_downcast::<gtk::Window>();
                let ctx = ctx.clone();
                dialog.open(win.as_ref(), None::<&gio::Cancellable>, move |res| {
                    let Ok(file) = res else { return };
                    let Some(path) = file.path() else { return };
                    match std::fs::read_to_string(&path)
                        .map_err(|e| e.to_string())
                        .and_then(|s| serde_json::from_str::<Snapshot>(&s).map_err(|e| e.to_string()))
                    {
                        // The device thread compares it with the keyboard and asks first.
                        Ok(snap) => ctx.send_always(Cmd::PlanRestore(Box::new(snap))),
                        Err(e) => ctx.toast(&format!("Not a fnky60 backup: {e}")),
                    }
                });
            });
        }
        bgroup.add(&backup);
        page.add(&bgroup);
        {
            let ctx = ctx.clone();
            now.connect_clicked(move |_| ctx.send_always(Cmd::Backup));
        }
        open.connect_clicked(|_| {
            let dir = backup_dir();
            let _ = std::fs::create_dir_all(&dir);
            let uri = gio::File::for_path(&dir).uri();
            let _ = gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>);
        });

        Self { page, model, connection, firmware, device_id, battery, profiles, rates, rate_list: RefCell::new(Vec::new()), backup }
    }

    pub fn update(&self, s: &Snapshot) {
        self.model.set_subtitle(&format!("MonsGeek {}", s.model));
        self.connection.set_subtitle(&s.connection);
        self.firmware.set_subtitle(&s.firmware_label());
        self.device_id.set_subtitle(&s.device_id.map_or("–".into(), |d| d.to_string()));
        self.battery.set_visible(s.battery.is_some());
        if let Some(b) = s.battery {
            self.battery.set_subtitle(&format!("{b}%"));
        }
        self.profiles.set_active_name(Some(&s.profile.to_string()));

        let mut list = if s.polling_rates.is_empty() { DEFAULT_RATES.to_vec() } else { s.polling_rates.clone() };
        list.sort_unstable();
        if *self.rate_list.borrow() != list {
            // "1 kHz" rather than "1000 Hz": seven rates have to fit on one row.
            let label = |hz: u16| if hz >= 1000 && hz.is_multiple_of(1000) { format!("{} kHz", hz / 1000) } else { format!("{hz} Hz") };
            let items: Vec<_> = list.iter().map(|&hz| (hz.to_string(), label(hz))).collect();
            fill_toggle_group(&self.rates, &items);
            *self.rate_list.borrow_mut() = list;
        }
        self.rates.set_active_name(Some(&s.polling_rate.to_string()));
    }

    pub fn backup_saved(&self, path: &Path) {
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        self.backup.set_title(&format!("Last backup: {name}"));
    }
}
