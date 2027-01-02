use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use super::{Ctx, Debounce};
use crate::device::{Cmd, Options, Sleep, Snapshot};

/// Usual choices, in seconds; the keyboard's own value is added if it isn't one.
const LIGHT: &[u16] = &[60, 120, 180, 300, 600, 900, 1200, 1800];
const DEEP: &[u16] = &[300, 600, 900, 1200, 1680, 1800, 2700, 3600];

#[derive(Clone)]
pub struct Settings {
    pub page: adw::PreferencesPage,
    pub calibration: super::calibration::Calibration,
    ctx: Rc<Ctx>,
    debounce: adw::SpinRow,
    os: adw::ComboRow,
    wasd: adw::SwitchRow,
    anti: adw::SwitchRow,
    rt_stab: adw::ComboRow,
    /// 2.4 GHz light, 2.4 GHz deep, Bluetooth light, Bluetooth deep.
    sleep_rows: Rc<[SleepRow; 4]>,
}

/// A drop-down of sleep times.
struct SleepRow {
    row: adw::ComboRow,
    /// Seconds, in list order.
    values: RefCell<Vec<u16>>,
    base: &'static [u16],
}

impl SleepRow {
    fn new(title: &str, base: &'static [u16]) -> Self {
        let me = Self { row: adw::ComboRow::builder().title(title).build(), values: RefCell::default(), base };
        me.set(base[0]);
        me
    }

    fn set(&self, secs: u16) {
        let mut v = self.base.to_vec();
        if !v.contains(&secs) {
            v.push(secs);
            v.sort_unstable();
        }
        if *self.values.borrow() != v {
            let labels: Vec<String> = v.iter().map(|&s| minutes(s)).collect();
            let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            *self.values.borrow_mut() = v.clone();
            self.row.set_model(Some(&gtk::StringList::new(&refs)));
        }
        if let Some(i) = v.iter().position(|&x| x == secs) {
            self.row.set_selected(i as u32);
        }
    }

    fn get(&self) -> Option<u16> {
        self.values.borrow().get(self.row.selected() as usize).copied()
    }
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
        super::widgets::compact_spin(&debounce, 3);
        typing.add(&debounce);
        typing.add(&os);
        typing.add(&wasd);
        typing.add(&anti);
        typing.add(&rt_stab);
        page.add(&typing);

        let sleep = adw::PreferencesGroup::builder()
            .title("Sleep")
            .description("Only used on 2.4 GHz and Bluetooth. Light sleep turns the lights off; deep sleep also drops the connection.")
            .build();
        let sleep_rows = Rc::new([
            SleepRow::new("2.4 GHz: light sleep after", LIGHT),
            SleepRow::new("2.4 GHz: deep sleep after", DEEP),
            SleepRow::new("Bluetooth: light sleep after", LIGHT),
            SleepRow::new("Bluetooth: deep sleep after", DEEP),
        ]);
        for r in sleep_rows.iter() {
            sleep.add(&r.row);
        }
        page.add(&sleep);

        let maint = adw::PreferencesGroup::builder().title("Maintenance").build();
        let calibration = super::calibration::Calibration::new(ctx.clone());
        let cal_btn = gtk::Button::builder().label("Calibrate…").valign(gtk::Align::Center).build();
        cal_btn.add_css_class("pill");
        let cal = adw::ActionRow::builder()
            .title("Calibration")
            .subtitle("Measure every switch again, if keys trigger too early, too late or not at all")
            .build();
        cal.add_suffix(&cal_btn);
        maint.add(&cal);
        {
            let c = calibration.clone();
            cal_btn.connect_clicked(move |b| c.present(b));
        }
        let reset_btn = gtk::Button::builder().label("Factory reset…").valign(gtk::Align::Center).build();
        reset_btn.add_css_class("pill");
        reset_btn.add_css_class("destructive-action");
        let reset = adw::ActionRow::builder()
            .title("Factory reset")
            .subtitle("Everything on the keyboard back to factory settings. A backup is saved first.")
            .build();
        reset.add_suffix(&reset_btn);
        maint.add(&reset);
        let fw = adw::ActionRow::builder()
            .title("Firmware updates")
            .subtitle("Left out of this app on purpose")
            .build();
        fw.set_sensitive(false);
        maint.add(&fw);
        page.add(&maint);
        {
            let ctx = ctx.clone();
            reset_btn.connect_clicked(move |b| {
                let dialog = adw::AlertDialog::builder()
                    .heading("Factory reset the keyboard?")
                    .body("All 4 profiles, the lighting, actuation points and key assignments go back to factory settings. Every profile is backed up first, one file per profile, so you can bring each one back with Restore on the Overview page.")
                    .build();
                dialog.add_responses(&[("cancel", "Cancel"), ("reset", "Factory reset")]);
                dialog.set_response_appearance("reset", adw::ResponseAppearance::Destructive);
                dialog.set_default_response(Some("cancel"));
                dialog.set_close_response("cancel");
                let ctx = ctx.clone();
                dialog.connect_response(None, move |_, r| {
                    if r == "reset" {
                        ctx.send_always(Cmd::FactoryReset);
                    }
                });
                dialog.present(Some(b));
            });
        }

        let me = Self { page, calibration, ctx: ctx.clone(), debounce, os, wasd, anti, rt_stab, sleep_rows };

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

        for r in me.sleep_rows.iter() {
            let m = me.clone();
            r.row.connect_selected_notify(move |_| {
                if m.ctx.syncing() {
                    return;
                }
                let v: Vec<Option<u16>> = m.sleep_rows.iter().map(SleepRow::get).collect();
                if let [Some(idle_24g), Some(deep_24g), Some(idle_bt), Some(deep_bt)] = v[..] {
                    let new = Sleep { idle_bt, idle_24g, deep_bt, deep_24g };
                    // Rebuilding a list also fires this; only send real changes.
                    if m.ctx.snap.borrow().as_ref().and_then(|s| s.sleep) != Some(new) {
                        m.ctx.send(Cmd::SetSleep(new));
                    }
                }
            });
        }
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
        for r in self.sleep_rows.iter() {
            r.row.set_sensitive(s.sleep.is_some());
        }
        if let Some(sl) = s.sleep {
            for (r, v) in self.sleep_rows.iter().zip([sl.idle_24g, sl.deep_24g, sl.idle_bt, sl.deep_bt]) {
                r.set(v);
            }
        }
    }
}

fn minutes(secs: u16) -> String {
    if secs % 60 == 0 { format!("{} min", secs / 60) } else { format!("{secs} s") }
}
