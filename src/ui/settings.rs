use std::rc::Rc;

use adw::prelude::*;

use super::widgets::info_row;
use super::{Ctx, Debounce};
use crate::device::{Cmd, Options, Snapshot};

#[derive(Clone)]
pub struct Settings {
    pub page: adw::PreferencesPage,
    ctx: Rc<Ctx>,
    debounce: adw::SpinRow,
    os: adw::ComboRow,
    wasd: adw::SwitchRow,
    anti: adw::SwitchRow,
    rt_stab: adw::ComboRow,
    sleep_24g: adw::ActionRow,
    sleep_bt: adw::ActionRow,
}

impl Settings {
    pub fn new(ctx: Rc<Ctx>) -> Self {
        let page = adw::PreferencesPage::new();

        let typing = adw::PreferencesGroup::builder().title("Typing").build();
        let debounce = adw::SpinRow::builder()
            .title("Debounce")
            .subtitle("Milliseconds a key must stay down before it counts. 0 is fastest.")
            .adjustment(&gtk::Adjustment::new(0.0, 0.0, 20.0, 1.0, 5.0, 0.0))
            .build();
        let os = adw::ComboRow::builder()
            .title("Keyboard mode")
            .subtitle("Changes which keys Win and Alt send")
            .model(&gtk::StringList::new(&["Windows", "macOS"]))
            .build();
        let wasd = adw::SwitchRow::builder().title("Swap WASD and the arrow keys").build();
        let anti = adw::SwitchRow::builder()
            .title("Ignore accidental touches")
            .subtitle("The keyboard's anti-mistouch setting")
            .build();
        let rt_stab = adw::ComboRow::builder()
            .title("Rapid Trigger stability")
            .subtitle("Waits a moment before Rapid Trigger reacts, against jitter")
            .model(&gtk::StringList::new(&["Off", "25 ms", "50 ms", "75 ms", "100 ms", "125 ms"]))
            .build();
        typing.add(&debounce);
        typing.add(&os);
        typing.add(&wasd);
        typing.add(&anti);
        typing.add(&rt_stab);
        page.add(&typing);

        let sleep = adw::PreferencesGroup::builder()
            .title("Sleep")
            .description("Only used on 2.4 GHz and Bluetooth. Changing these comes in a later version.")
            .build();
        let sleep_24g = info_row("2.4 GHz");
        let sleep_bt = info_row("Bluetooth");
        sleep.add(&sleep_24g);
        sleep.add(&sleep_bt);
        page.add(&sleep);

        let later = adw::PreferencesGroup::builder().title("Maintenance").build();
        for (t, s) in [
            ("Calibration", "Guided calibration comes in a later version"),
            ("Factory reset", "Comes in a later version, with a backup first"),
        ] {
            let r = adw::ActionRow::builder().title(t).subtitle(s).build();
            r.set_sensitive(false);
            later.add(&r);
        }
        let fw = adw::ActionRow::builder()
            .title("Firmware updates")
            .subtitle("Left out of this app on purpose")
            .build();
        fw.set_sensitive(false);
        later.add(&fw);
        page.add(&later);

        let me = Self { page, ctx: ctx.clone(), debounce, os, wasd, anti, rt_stab, sleep_24g, sleep_bt };

        let deb = Rc::new(Debounce::default());
        let c = ctx.clone();
        me.debounce.connect_value_notify(move |r| {
            if c.syncing() {
                return;
            }
            let ms = r.value().round() as u8;
            let c = c.clone();
            deb.run(500, move || c.send(Cmd::SetDebounce(ms)));
        });
        let send = {
            let me = me.clone();
            move || {
                if let Some(o) = me.options() {
                    me.ctx.send(Cmd::SetOptions(o));
                }
            }
        };
        let s = send.clone();
        me.os.connect_selected_notify(move |_| s());
        let s = send.clone();
        me.wasd.connect_active_notify(move |_| s());
        let s = send.clone();
        me.anti.connect_active_notify(move |_| s());
        let s = send;
        me.rt_stab.connect_selected_notify(move |_| s());
        me
    }

    /// The stored options with the controls' values applied.
    fn options(&self) -> Option<Options> {
        let mut o = self.ctx.snap.borrow().as_ref()?.options?;
        o.os_mode = self.os.selected() as u8;
        o.wasd_swap = self.wasd.is_active();
        o.anti_mistouch = self.anti.is_active();
        o.rt_stability = self.rt_stab.selected() as u8;
        Some(o)
    }

    pub fn update(&self, s: &Snapshot) {
        self.debounce.set_sensitive(s.debounce.is_some());
        if let Some(d) = s.debounce {
            self.debounce.set_value(d as f64);
        }
        let has_opts = s.options.is_some();
        for w in [self.os.upcast_ref::<gtk::Widget>(), self.wasd.upcast_ref(), self.anti.upcast_ref(), self.rt_stab.upcast_ref()] {
            w.set_sensitive(has_opts);
        }
        if let Some(o) = s.options {
            self.os.set_selected(o.os_mode.min(1) as u32);
            self.wasd.set_active(o.wasd_swap);
            self.anti.set_active(o.anti_mistouch);
            self.rt_stab.set_selected(o.rt_stability as u32);
        }
        let fmt = |idle: u16, deep: u16| format!("Light sleep after {}, deep sleep after {}", minutes(idle), minutes(deep));
        if let Some(sl) = &s.sleep {
            self.sleep_24g.set_subtitle(&fmt(sl.idle_24g, sl.deep_24g));
            self.sleep_bt.set_subtitle(&fmt(sl.idle_bt, sl.deep_bt));
        }
    }
}

fn minutes(secs: u16) -> String {
    if secs % 60 == 0 { format!("{} min", secs / 60) } else { format!("{secs} s") }
}
