use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;

use super::widgets::{keyboard_card, scale_row};
use super::{Ctx, Debounce};
use crate::device::{Cmd, Snapshot, Triggers};
use crate::keyboard_view::KeyboardView;

/// Full travel, measured on the FUN60 Ultra's switches (they bottom out at 3.5 mm).
const TRAVEL_MM: f64 = 3.5;
const MIN_MM: f64 = 0.1;
/// Below bottom-out, so a key always types before it hits the bottom.
const MAX_MM: f64 = 3.4;
const RT_FLAG: u8 = 0x80;

#[derive(Clone)]
pub struct Actuation {
    pub page: adw::PreferencesPage,
    ctx: Rc<Ctx>,
    view: KeyboardView,
    press: gtk::Scale,
    release: gtk::Scale,
    rapid: adw::SwitchRow,
    rt_press: gtk::Scale,
    rt_release: gtk::Scale,
    sel_group: adw::PreferencesGroup,
    own: gtk::Scale,
    own_row: adw::ActionRow,
    matching: gtk::Button,
    live: adw::SwitchRow,
    live_row: adw::ActionRow,
    /// Suppresses the own-actuation handler while it is moved to match a new selection.
    moving_own: Rc<Cell<bool>>,
}

impl Actuation {
    pub fn new(ctx: Rc<Ctx>) -> Self {
        let page = adw::PreferencesPage::new();

        let view = KeyboardView::new(true);
        let hint = gtk::Label::new(Some(
            "Numbers are where each key types, in mm. Pink numbers differ from the rest. Click keys to give them their own setting.",
        ));
        let kg = adw::PreferencesGroup::new();
        kg.add(&keyboard_card(&view, &hint));
        page.add(&kg);

        let lg = adw::PreferencesGroup::builder().title("Live key travel").build();
        let live = adw::SwitchRow::builder()
            .title("Show key travel")
            .subtitle("Keys fill up as you press them. The dashed line is where each key types.")
            .build();
        let live_row = adw::ActionRow::builder().title("Press a key").build();
        live_row.add_css_class("property");
        live_row.set_visible(false);
        lg.add(&live);
        lg.add(&live_row);
        page.add(&lg);

        let all = adw::PreferencesGroup::builder()
            .title("All keys")
            .description("These change every key, including keys with their own setting.")
            .build();
        let (prow, press) = scale_row("Actuation point", Some("How far down a key types"), (MIN_MM, MAX_MM, 0.01), 2);
        let (rrow, release) = scale_row("Release point", Some("How far up a key lets go"), (MIN_MM, MAX_MM, 0.01), 2);
        let rapid = adw::SwitchRow::builder()
            .title("Rapid Trigger")
            .subtitle("A key lets go as soon as it moves up, and types again as soon as it moves down")
            .build();
        let (rprow, rt_press) = scale_row("Rapid Trigger, press", Some("Movement down that types again"), (0.01, 2.0, 0.01), 2);
        let (rrrow, rt_release) = scale_row("Rapid Trigger, release", Some("Movement up that lets go"), (0.01, 2.0, 0.01), 2);
        for r in [&prow, &rrow] {
            all.add(r);
        }
        all.add(&rapid);
        all.add(&rprow);
        all.add(&rrrow);
        page.add(&all);

        let sel_group = adw::PreferencesGroup::builder()
            .title("Selected keys")
            .description("Click keys on the keyboard above to select them.")
            .build();
        let (own_row, own) = scale_row("Own actuation point", None, (MIN_MM, MAX_MM, 0.01), 2);
        let matching = gtk::Button::builder().label("Match the other keys").valign(gtk::Align::Center).build();
        matching.add_css_class("pill");
        let mrow = adw::ActionRow::builder().title("Use the same point as most keys").build();
        mrow.add_suffix(&matching);
        sel_group.add(&own_row);
        sel_group.add(&mrow);
        page.add(&sel_group);

        let me = Self {
            page,
            ctx: ctx.clone(),
            view,
            press,
            release,
            rapid,
            rt_press,
            rt_release,
            sel_group,
            own,
            own_row,
            matching,
            live,
            live_row,
            moving_own: Rc::new(Cell::new(false)),
        };
        me.wire();
        me.selection_changed();
        me
    }

    fn raw(&self, mm: f64) -> Option<u16> {
        self.ctx.snap.borrow().as_ref().map(|s| s.raw(mm))
    }

    fn wire(&self) {
        let slider = |scale: &gtk::Scale, make: fn(u16) -> Cmd| {
            let deb = Rc::new(Debounce::default());
            let me = self.clone();
            scale.connect_value_changed(move |s| {
                if me.ctx.syncing() {
                    return;
                }
                let Some(raw) = me.raw(s.value()) else { return };
                let ctx = me.ctx.clone();
                deb.run(600, move || ctx.send(make(raw)));
            });
        };
        slider(&self.press, Cmd::SetActuationAll);
        slider(&self.release, Cmd::SetReleaseAll);
        slider(&self.rt_press, Cmd::SetRtPressAll);
        slider(&self.rt_release, Cmd::SetRtLiftAll);

        let ctx = self.ctx.clone();
        self.rapid.connect_active_notify(move |r| ctx.send(Cmd::SetRapidTriggerAll(r.is_active())));

        let deb = Rc::new(Debounce::default());
        let me = self.clone();
        self.own.connect_value_changed(move |s| {
            if me.ctx.syncing() || me.moving_own.get() {
                return;
            }
            let Some(raw) = me.raw(s.value()) else { return };
            let keys: Vec<_> = me.view.selected_positions().into_iter().map(|p| (p, raw)).collect();
            if keys.is_empty() {
                return;
            }
            let ctx = me.ctx.clone();
            deb.run(600, move || ctx.send(Cmd::SetKeyActuation(keys)));
        });

        let me = self.clone();
        self.matching.connect_clicked(move |_| {
            let common = me.ctx.snap.borrow().as_ref().and_then(|s| common(s, |t| &t.press));
            let Some(raw) = common else { return };
            let keys: Vec<_> = me.view.selected_positions().into_iter().map(|p| (p, raw)).collect();
            if !keys.is_empty() {
                me.ctx.send(Cmd::SetKeyActuation(keys));
            }
        });

        let me = self.clone();
        self.view.connect_selection_changed(move || me.selection_changed());

        let me = self.clone();
        self.live.connect_active_notify(move |r| {
            me.ctx.send_always(Cmd::Depth(r.is_active()));
            me.live_row.set_visible(r.is_active());
            me.live_row.set_title("Press a key");
            me.live_row.set_subtitle("");
            if !r.is_active() {
                me.view.clear_depth();
            }
            me.refresh_view();
        });
    }

    fn selection_changed(&self) {
        let labels = self.view.selected_labels();
        let any = !labels.is_empty();
        self.own_row.set_sensitive(any);
        self.matching.set_sensitive(any);
        self.sel_group.set_description(Some(&if any {
            labels.join("  ")
        } else {
            "Click keys on the keyboard above to select them.".to_string()
        }));
        let snap = self.ctx.snap.borrow();
        let Some(s) = snap.as_ref() else { return };
        let Some(t) = s.triggers.as_ref() else { return };
        if let Some(&first) = self.view.selected_positions().first() {
            if let Some(&raw) = t.press.get(first as usize) {
                self.moving_own.set(true);
                self.own.set_value(s.mm(raw));
                self.moving_own.set(false);
            }
        }
    }

    pub fn update(&self, s: &Snapshot) {
        self.view.set_key_names(&s.key_names);
        let Some(t) = s.triggers.as_ref() else {
            self.page.set_sensitive(false);
            return;
        };
        self.page.set_sensitive(true);
        if let Some(v) = common(s, |t| &t.press) {
            self.press.set_value(s.mm(v));
        }
        if let Some(v) = common(s, |t| &t.lift) {
            self.release.set_value(s.mm(v));
        }
        if let Some(v) = common(s, |t| &t.rt_press) {
            self.rt_press.set_value(s.mm(v));
        }
        if let Some(v) = common(s, |t| &t.rt_lift) {
            self.rt_release.set_value(s.mm(v));
        }
        let named: Vec<usize> = named_positions(s).filter(|&i| i < t.modes.len()).collect();
        let rt_on = named.iter().filter(|&&i| t.modes[i] & RT_FLAG != 0).count();
        self.rapid.set_active(rt_on * 2 > named.len());
        drop(named);
        self.refresh_view_with(s);
        self.selection_changed_with(s);
    }

    /// Like [`selection_changed`], for use while the snapshot isn't stored yet.
    fn selection_changed_with(&self, s: &Snapshot) {
        let Some(t) = s.triggers.as_ref() else { return };
        if let Some(&first) = self.view.selected_positions().first() {
            if let Some(&raw) = t.press.get(first as usize) {
                self.own.set_value(s.mm(raw));
            }
        }
    }

    fn refresh_view(&self) {
        let snap = self.ctx.snap.borrow();
        if let Some(s) = snap.as_ref() {
            self.refresh_view_with(s);
        }
    }

    fn refresh_view_with(&self, s: &Snapshot) {
        let Some(t) = s.triggers.as_ref() else { return };
        let common_press = common(s, |t| &t.press);
        let live = self.live.is_active();
        let mut updates = Vec::new();
        self.view.for_each_key(|i, pos, _| {
            let p = pos as usize;
            let Some(&press) = t.press.get(p) else { return };
            let mm = s.mm(press);
            let differs = common_press.is_some_and(|c| c != press);
            let rt = t.modes.get(p).is_some_and(|m| m & RT_FLAG != 0);
            let lift = t.lift.get(p).map_or(0.0, |&v| s.mm(v));
            let tip = format!(
                "types at {mm:.2} mm, lets go at {lift:.2} mm, Rapid Trigger {}",
                if rt { "on" } else { "off" }
            );
            updates.push((i, format!("{mm:.2}"), differs, tip, if live { Some(mm / TRAVEL_MM) } else { None }));
        });
        for (i, sub, accent, tip, marker) in updates {
            self.view.set_sub(i, Some((sub, accent)));
            self.view.set_tooltip(i, Some(tip));
            self.view.set_marker(i, marker);
        }
        self.view.redraw();
    }

    pub fn depth(&self, pos: u8, mm: f32) {
        if !self.live.is_active() {
            return;
        }
        self.view.set_depth(pos, mm as f64 / TRAVEL_MM);
        let snap = self.ctx.snap.borrow();
        let name = snap.as_ref().and_then(|s| s.key_names.get(pos as usize).cloned()).unwrap_or_default();
        if mm > 0.02 {
            self.live_row.set_title(&name);
            self.live_row.set_subtitle(&format!("{mm:.2} mm down (matrix position {pos})"));
        }
    }

    pub fn stop_live(&self) {
        if self.live.is_active() {
            self.live.set_active(false);
        }
    }
}

fn named_positions(s: &Snapshot) -> impl Iterator<Item = usize> + '_ {
    s.key_names.iter().enumerate().filter(|(_, n)| !n.is_empty()).map(|(i, _)| i)
}

/// The value most keys have.
fn common(s: &Snapshot, field: impl Fn(&Triggers) -> &Vec<u16>) -> Option<u16> {
    let t = s.triggers.as_ref()?;
    let values = field(t);
    let mut counts: HashMap<u16, usize> = HashMap::new();
    for i in named_positions(s) {
        if let Some(&v) = values.get(i) {
            *counts.entry(v).or_default() += 1;
        }
    }
    counts.into_iter().max_by_key(|&(v, c)| (c, v)).map(|(v, _)| v)
}
