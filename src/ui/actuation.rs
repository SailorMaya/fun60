use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;

use super::widgets::{keyboard_card, scale_row, toggle_group};
use super::{Ctx, Debounce};
use crate::device::{Cmd, KeyEdit, KeyTrigger, Snapshot, Triggers};
use crate::keyboard_view::KeyboardView;

/// Full travel, measured on the FUN60 Ultra's switches (they bottom out at 3.5 mm).
const TRAVEL_MM: f64 = 3.5;
const MIN_MM: f64 = 0.1;
/// Below bottom-out, so a key always types before it hits the bottom.
const MAX_MM: f64 = 3.4;
const RT_FLAG: u8 = 0x80;
/// Rapid Trigger distances the sliders allow.
const RT_MIN_MM: f64 = 0.01;
const RT_MAX_MM: f64 = 2.0;

/// What the numbers on the keys show.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Show {
    Press,
    Lift,
    Rapid,
}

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
    show: adw::ToggleGroup,
    sel_group: adw::PreferencesGroup,
    own: gtk::Scale,
    own_row: adw::ActionRow,
    own_lift: gtk::Scale,
    own_lift_row: adw::ActionRow,
    own_rapid: adw::SwitchRow,
    own_rt_press: gtk::Scale,
    own_rt_press_row: adw::ActionRow,
    own_rt_lift: gtk::Scale,
    own_rt_lift_row: adw::ActionRow,
    matching: gtk::Button,
    mrow: adw::ActionRow,
    live: adw::SwitchRow,
    live_row: adw::ActionRow,
    /// Suppresses the per-key handlers while they are moved to match a new selection.
    moving_own: Rc<Cell<bool>>,
}

impl Actuation {
    pub fn new(ctx: Rc<Ctx>) -> Self {
        let page = adw::PreferencesPage::new();

        let view = KeyboardView::new(true);
        let hint = gtk::Label::new(Some(
            "Pink numbers differ from most keys. Click keys to give them their own settings.",
        ));
        let kg = adw::PreferencesGroup::new();
        let show = toggle_group(&[
            ("press".into(), "Actuation".into()),
            ("lift".into(), "Release".into()),
            ("rapid".into(), "Rapid Trigger".into()),
        ]);
        let srow = adw::ActionRow::builder().title("Numbers on the keys").subtitle("In mm").build();
        srow.add_suffix(&show);
        kg.add(&srow);
        let kb_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        kb_box.set_margin_top(12);
        kb_box.append(&keyboard_card(&view, &hint));
        kg.add(&kb_box);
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
        let (rprow, rt_press) = scale_row("Rapid Trigger, press", Some("Movement down that types again"), (RT_MIN_MM, RT_MAX_MM, 0.01), 2);
        let (rrrow, rt_release) = scale_row("Rapid Trigger, release", Some("Movement up that lets go"), (RT_MIN_MM, RT_MAX_MM, 0.01), 2);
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
        let (own_row, own) = scale_row("Actuation point", Some("How far down they type"), (MIN_MM, MAX_MM, 0.01), 2);
        let (own_lift_row, own_lift) = scale_row("Release point", Some("How far up they let go, without Rapid Trigger"), (MIN_MM, MAX_MM, 0.01), 2);
        let own_rapid = adw::SwitchRow::builder().title("Rapid Trigger").build();
        let (own_rt_press_row, own_rt_press) =
            scale_row("Rapid Trigger, press", Some("Movement down that types again"), (RT_MIN_MM, RT_MAX_MM, 0.01), 2);
        let (own_rt_lift_row, own_rt_lift) =
            scale_row("Rapid Trigger, release", Some("Movement up that lets go"), (RT_MIN_MM, RT_MAX_MM, 0.01), 2);
        let matching = gtk::Button::builder().label("Match the other keys").valign(gtk::Align::Center).build();
        matching.add_css_class("pill");
        let mrow = adw::ActionRow::builder().title("Use the same settings as most keys").build();
        mrow.add_suffix(&matching);
        sel_group.add(&own_row);
        sel_group.add(&own_lift_row);
        sel_group.add(&own_rapid);
        sel_group.add(&own_rt_press_row);
        sel_group.add(&own_rt_lift_row);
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
            show,
            sel_group,
            own,
            own_row,
            own_lift,
            own_lift_row,
            own_rapid,
            own_rt_press,
            own_rt_press_row,
            own_rt_lift,
            own_rt_lift_row,
            matching,
            mrow,
            live,
            live_row,
            moving_own: Rc::new(Cell::new(false)),
        };
        me.wire();
        #[cfg(debug_assertions)]
        if let Ok(v) = std::env::var("FUN60_ACT_SHOW") {
            // FUN60_ACT_SHOW=press|lift|rapid: start on that view (for screenshots).
            me.show.set_active_name(Some(&v));
        }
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

        // Selected keys: each control sends one change, applied by the device thread on
        // top of what the keyboard has then, so quick changes can't undo each other.
        let per_key = |scale: &gtk::Scale, make: fn(u16) -> KeyEdit| {
            let deb = Rc::new(Debounce::default());
            let me = self.clone();
            scale.connect_value_changed(move |s| {
                if me.ctx.syncing() || me.moving_own.get() {
                    return;
                }
                let Some(raw) = me.raw(s.value()) else { return };
                let keys = me.view.selected_positions();
                if keys.is_empty() {
                    return;
                }
                let ctx = me.ctx.clone();
                deb.run(600, move || ctx.send(Cmd::EditKeys(keys, make(raw))));
            });
        };
        per_key(&self.own, KeyEdit::Press);
        per_key(&self.own_lift, KeyEdit::Lift);
        per_key(&self.own_rt_press, KeyEdit::RtPress);
        per_key(&self.own_rt_lift, KeyEdit::RtLift);

        let me = self.clone();
        self.own_rapid.connect_active_notify(move |r| {
            me.own_rt_press_row.set_sensitive(r.is_active());
            me.own_rt_lift_row.set_sensitive(r.is_active());
            if me.ctx.syncing() || me.moving_own.get() {
                return;
            }
            let keys = me.view.selected_positions();
            if !keys.is_empty() {
                me.ctx.send(Cmd::EditKeys(keys, KeyEdit::Rapid(r.is_active())));
            }
        });

        let me = self.clone();
        self.matching.connect_clicked(move |_| {
            let like = me.ctx.snap.borrow().as_ref().and_then(common_key);
            let Some(like) = like else { return };
            let keys = me.view.selected_positions();
            if !keys.is_empty() {
                me.ctx.send(Cmd::EditKeys(keys, KeyEdit::Like(like)));
            }
        });

        let me = self.clone();
        self.show.connect_active_name_notify(move |_| me.refresh_view());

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
        let snap = self.ctx.snap.borrow().clone();
        self.selection_changed_with(snap.as_ref());
    }

    /// Move the per-key controls to the first selected key's settings.
    fn selection_changed_with(&self, s: Option<&Snapshot>) {
        let labels = self.view.selected_labels();
        let any = !labels.is_empty();
        for w in [&self.own_row, &self.own_lift_row, &self.mrow] {
            w.set_sensitive(any);
        }
        self.own_rapid.set_sensitive(any);
        self.sel_group.set_description(Some(&if any {
            labels.join("  ")
        } else {
            "Click keys on the keyboard above to select them.".to_string()
        }));
        let t = s.and_then(|s| s.triggers.as_ref().map(|t| (s, t)));
        let keys: Vec<KeyTrigger> = match t {
            Some((_, t)) => self.view.selected_positions().into_iter().filter_map(|p| t.key(p)).collect(),
            None => Vec::new(),
        };
        let rt_on = !keys.is_empty() && keys.iter().all(|k| k.rapid());
        let mixed = keys.iter().any(|k| k.rapid()) && !rt_on;
        self.own_rapid.set_subtitle(if mixed {
            "On for some of them; switching sets it for all"
        } else {
            "They let go as soon as they move up, and type again as soon as they move down"
        });
        self.own_rt_press_row.set_sensitive(any && rt_on);
        self.own_rt_lift_row.set_sensitive(any && rt_on);
        let (Some((s, _)), Some(first)) = (t, keys.first()) else { return };
        self.moving_own.set(true);
        self.own.set_value(s.mm(first.press));
        self.own_lift.set_value(s.mm(first.lift));
        self.own_rt_press.set_value(s.mm(first.rt_press));
        self.own_rt_lift.set_value(s.mm(first.rt_lift));
        self.own_rapid.set_active(rt_on);
        self.moving_own.set(false);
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
        self.selection_changed_with(Some(s));
    }

    fn showing(&self) -> Show {
        match self.show.active_name().as_deref() {
            Some("lift") => Show::Lift,
            Some("rapid") => Show::Rapid,
            _ => Show::Press,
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
        let typical = common_key(s);
        let live = self.live.is_active();
        let show = self.showing();
        let mut keys = Vec::new();
        self.view.for_each_key(|i, pos, _| keys.push((i, pos)));
        for (i, pos) in keys {
            let Some(k) = t.key(pos) else { continue };
            let mm = |v: u16| format!("{:.2}", s.mm(v));
            let (sub, differs) = match show {
                Show::Press => (mm(k.press), typical.is_some_and(|c| c.press != k.press)),
                Show::Lift => (mm(k.lift), typical.is_some_and(|c| c.lift != k.lift)),
                Show::Rapid => {
                    let text = if !k.rapid() {
                        "off".to_string()
                    } else if k.rt_press == k.rt_lift {
                        mm(k.rt_press)
                    } else {
                        format!("{}/{}", mm(k.rt_press), mm(k.rt_lift))
                    };
                    let same = typical.is_some_and(|c| {
                        c.rapid() == k.rapid() && (!k.rapid() || (c.rt_press, c.rt_lift) == (k.rt_press, k.rt_lift))
                    });
                    (text, !same)
                }
            };
            let rt = if k.rapid() {
                format!("Rapid Trigger on: types again after {} mm down, lets go after {} mm up", mm(k.rt_press), mm(k.rt_lift))
            } else {
                "Rapid Trigger off".to_string()
            };
            let tip = format!("types at {} mm, lets go at {} mm\n{rt}", mm(k.press), mm(k.lift));
            self.view.set_sub(i, Some((sub, differs)));
            self.view.set_tooltip(i, Some(tip));
            self.view.set_marker(i, if live { Some(s.mm(k.press) / TRAVEL_MM) } else { None });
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

/// The settings most keys have, field by field (Rapid Trigger by majority).
fn common_key(s: &Snapshot) -> Option<KeyTrigger> {
    let t = s.triggers.as_ref()?;
    let named: Vec<usize> = named_positions(s).filter(|&i| i < t.modes.len()).collect();
    let rt_on = named.iter().filter(|&&i| t.modes[i] & RT_FLAG != 0).count();
    Some(KeyTrigger {
        pos: 0,
        press: common(s, |t| &t.press)?,
        lift: common(s, |t| &t.lift)?,
        mode: if rt_on * 2 > named.len() { RT_FLAG } else { 0 },
        rt_press: common(s, |t| &t.rt_press)?,
        rt_lift: common(s, |t| &t.rt_lift)?,
    })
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
