use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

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
    /// Set while an all-keys control is put back after "Cancel".
    reverting: Rc<Cell<bool>>,
    /// Key travel: last reading per key (when, mm), to settle keys whose last report got lost.
    travel: Rc<RefCell<HashMap<u8, (std::time::Instant, f32)>>>,
    settle: Rc<RefCell<Option<glib::SourceId>>>,
    /// The Selected keys sliders' waiting changes: sent before the selection changes,
    /// so a change is never dropped for one made to other keys.
    per_key_pending: Rc<RefCell<Vec<Rc<Debounce>>>>,
}

impl Actuation {
    pub fn new(ctx: Rc<Ctx>) -> Self {
        let page = adw::PreferencesPage::new();

        let view = KeyboardView::new(true);
        let hint = gtk::Label::new(Some("Pink numbers differ from most keys. Click keys to give them their own settings."));
        let kg = adw::PreferencesGroup::new();
        let show = toggle_group(&[("press".into(), "Actuation".into()), ("lift".into(), "Release".into()), ("rapid".into(), "Rapid Trigger".into())]);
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
            .subtitle("Keys fill up as you press them. The dashed line is where each key types. While this is on and the window is in front, this keyboard doesn't type.")
            .build();
        let live_row = adw::ActionRow::builder().title("Press a key").build();
        live_row.add_css_class("property");
        live_row.set_visible(false);
        lg.add(&live);
        lg.add(&live_row);
        page.add(&lg);

        let all = adw::PreferencesGroup::builder()
            .title("All keys")
            .description("These change every key. If some keys have their own setting, you're asked before it's overwritten.")
            .build();
        let (prow, press) = scale_row("Actuation point", Some("How far down a key types"), (MIN_MM, MAX_MM, 0.01), 2);
        let (rrow, release) = scale_row("Release point", Some("How far up a key lets go"), (MIN_MM, MAX_MM, 0.01), 2);
        let rapid =
            adw::SwitchRow::builder().title("Rapid Trigger").subtitle("A key lets go as soon as it moves up, and types again as soon as it moves down").build();
        let (rprow, rt_press) = scale_row("Rapid Trigger, press", Some("Movement down that types again"), (RT_MIN_MM, RT_MAX_MM, 0.01), 2);
        let (rrrow, rt_release) = scale_row("Rapid Trigger, release", Some("Movement up that lets go"), (RT_MIN_MM, RT_MAX_MM, 0.01), 2);
        for r in [&prow, &rrow] {
            all.add(r);
        }
        all.add(&rapid);
        all.add(&rprow);
        all.add(&rrrow);
        page.add(&all);

        let sel_group = adw::PreferencesGroup::builder().title("Selected keys").description("Click keys on the keyboard above to select them.").build();
        let (own_row, own) = scale_row("Actuation point", Some("How far down they type"), (MIN_MM, MAX_MM, 0.01), 2);
        let (own_lift_row, own_lift) = scale_row("Release point", Some("How far up they let go, without Rapid Trigger"), (MIN_MM, MAX_MM, 0.01), 2);
        let own_rapid = adw::SwitchRow::builder().title("Rapid Trigger").build();
        let (own_rt_press_row, own_rt_press) = scale_row("Rapid Trigger, press", Some("Movement down that types again"), (RT_MIN_MM, RT_MAX_MM, 0.01), 2);
        let (own_rt_lift_row, own_rt_lift) = scale_row("Rapid Trigger, release", Some("Movement up that lets go"), (RT_MIN_MM, RT_MAX_MM, 0.01), 2);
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
            reverting: Rc::default(),
            travel: Rc::default(),
            settle: Rc::default(),
            per_key_pending: Rc::default(),
        };
        me.wire();
        #[cfg(debug_assertions)]
        if let Ok(v) = std::env::var("FNKY60_ACT_SHOW") {
            // FNKY60_ACT_SHOW=press|lift|rapid: start on that view (for screenshots).
            me.show.set_active_name(Some(&v));
        }
        me.selection_changed();
        me
    }

    fn raw(&self, mm: f64) -> Option<u16> {
        self.ctx.snap.borrow().as_ref().map(|s| s.raw(mm))
    }

    /// Names of keys whose `field` isn't what most keys have (their own setting).
    fn own_keys(&self, field: Field) -> Vec<String> {
        let snap = self.ctx.snap.borrow();
        let Some(s) = snap.as_ref() else { return Vec::new() };
        let (Some(t), Some(c)) = (s.triggers.as_ref(), common_key(s)) else { return Vec::new() };
        named_positions(s)
            .filter_map(|i| t.key(i as u8).map(|k| (i, k)))
            .filter(|(_, k)| match field {
                Field::Press => k.press != c.press,
                Field::Lift => k.lift != c.lift,
                Field::RtPress => k.rt_press != c.rt_press,
                Field::RtLift => k.rt_lift != c.rt_lift,
                Field::Rapid => k.rapid() != c.rapid(),
            })
            .map(|(i, _)| s.key_names[i].clone())
            .collect()
    }

    /// Send an all-keys change, first asking if it overwrites keys with their own
    /// setting. `undo` puts the control back when the answer is no. While it asks, a
    /// profile switch, a restore or closing the window waits for the answer: the change
    /// can be sent early for one of those (`Ctx::flush_pending`), and has to go first.
    fn confirm_all(&self, field: Field, what: &str, value: String, cmd: Cmd, undo: impl Fn() + 'static) {
        let own = self.own_keys(field);
        if own.is_empty() {
            self.ctx.send(cmd);
            return;
        }
        let n = own.len();
        let names = if n <= 6 { own.join(", ") } else { format!("{} and {} more", own[..5].join(", "), n - 5) };
        let dialog = adw::AlertDialog::builder()
            .heading(format!("Change the {what} for all keys?"))
            .body(format!(
                "{n} key{} {} {} own {what} ({names}). {} {value} like every other key.\n\nTo keep {}, change the other keys under Selected keys instead.",
                if n == 1 { "" } else { "s" },
                if n == 1 { "has" } else { "have" },
                if n == 1 { "its" } else { "their" },
                if n == 1 { "It gets" } else { "They get" },
                if n == 1 { "it" } else { "them" },
            ))
            .build();
        dialog.add_responses(&[("cancel", "Cancel"), ("all", "Change all keys")]);
        dialog.set_response_appearance("all", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        self.ctx.ask();
        let ctx = self.ctx.clone();
        let cmd = RefCell::new(Some(cmd));
        // Only the first answer counts, and a dialog closed without one is a Cancel:
        // what waits for the answer must not wait for ever.
        let answer = Rc::new(move |all: bool| {
            let Some(cmd) = cmd.borrow_mut().take() else { return };
            if all {
                ctx.send(cmd);
            } else {
                undo();
            }
            ctx.answered();
        });
        let a = answer.clone();
        dialog.connect_response(None, move |_, r| a(r == "all"));
        dialog.connect_closed(move |_| answer(false));
        dialog.present(Some(&self.page));
    }

    fn wire(&self) {
        let slider = |scale: &gtk::Scale, field: Field, what: &'static str, make: fn(u16) -> Cmd, now: fn(&KeyTrigger) -> u16| {
            let deb = self.ctx.debounce();
            let me = self.clone();
            scale.connect_value_changed(move |s| {
                if me.ctx.syncing() || me.reverting.get() {
                    return;
                }
                let Some(raw) = me.raw(s.value()) else { return };
                let cmd = me.ctx.for_profile(make(raw));
                let (me2, s) = (me.clone(), s.clone());
                deb.run(600, move || {
                    let value = format!("{:.2} mm", s.value());
                    let (m, sc) = (me2.clone(), s.clone());
                    me2.confirm_all(field, what, value, cmd, move || {
                        // Back to what most keys have, without sending anything.
                        let snap = m.ctx.snap.borrow();
                        let back = snap.as_ref().and_then(|s| common_key(s).map(|c| s.mm(now(&c))));
                        drop(snap);
                        if let Some(v) = back {
                            m.reverting.set(true);
                            sc.set_value(v);
                            m.reverting.set(false);
                        }
                    });
                });
            });
        };
        slider(&self.press, Field::Press, "actuation point", Cmd::SetActuationAll, |k| k.press);
        slider(&self.release, Field::Lift, "release point", Cmd::SetReleaseAll, |k| k.lift);
        slider(&self.rt_press, Field::RtPress, "Rapid Trigger press distance", Cmd::SetRtPressAll, |k| k.rt_press);
        slider(&self.rt_release, Field::RtLift, "Rapid Trigger release distance", Cmd::SetRtLiftAll, |k| k.rt_lift);

        let me = self.clone();
        self.rapid.connect_active_notify(move |r| {
            if me.ctx.syncing() || me.reverting.get() {
                return;
            }
            let on = r.is_active();
            let (m, sw) = (me.clone(), r.clone());
            let value = if on { "Rapid Trigger on".to_string() } else { "Rapid Trigger off".to_string() };
            let cmd = me.ctx.for_profile(Cmd::SetRapidTriggerAll(on));
            me.confirm_all(Field::Rapid, "Rapid Trigger setting", value, cmd, move || {
                m.reverting.set(true);
                sw.set_active(!on);
                m.reverting.set(false);
            });
        });

        // Selected keys: each control sends one change, applied by the device thread on
        // top of what the keyboard has then, so quick changes can't undo each other.
        let per_key = |scale: &gtk::Scale, make: fn(u16) -> KeyEdit| {
            let deb = self.ctx.debounce();
            self.per_key_pending.borrow_mut().push(deb.clone());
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
                let cmd = me.ctx.for_profile(Cmd::EditKeys(keys, make(raw)));
                let ctx = me.ctx.clone();
                deb.run(600, move || ctx.send(cmd));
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
                me.ctx.send(me.ctx.for_profile(Cmd::EditKeys(keys, KeyEdit::Rapid(r.is_active()))));
            }
        });

        let me = self.clone();
        self.matching.connect_clicked(move |_| {
            let like = me.ctx.snap.borrow().as_ref().and_then(common_key);
            let Some(like) = like else { return };
            let keys = me.view.selected_positions();
            if !keys.is_empty() {
                me.ctx.send(me.ctx.for_profile(Cmd::EditKeys(keys, KeyEdit::Like(like))));
            }
        });

        let me = self.clone();
        self.show.connect_active_name_notify(move |_| me.refresh_view());

        let me = self.clone();
        self.view.connect_selection_changed(move || {
            // A change waiting for the keys selected before goes to those keys now.
            for d in me.per_key_pending.borrow().iter() {
                d.flush();
            }
            me.selection_changed();
        });

        let me = self.clone();
        self.live.connect_active_notify(move |r| {
            me.ctx.send_always(Cmd::Depth(r.is_active()));
            let front = r.root().and_downcast::<gtk::Window>().is_some_and(|w| w.is_active());
            me.ctx.send_always(Cmd::GrabKeys(r.is_active() && front));
            me.live_row.set_visible(r.is_active());
            me.live_row.set_title("Press a key");
            me.live_row.set_subtitle("");
            me.travel.borrow_mut().clear();
            if let Some(id) = me.settle.borrow_mut().take() {
                id.remove();
            }
            if r.is_active() {
                let m = me.clone();
                let id = glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
                    m.settle_keys();
                    glib::ControlFlow::Continue
                });
                *me.settle.borrow_mut() = Some(id);
            } else {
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
        self.sel_group.set_description(Some(&if any { labels.join("  ") } else { "Click keys on the keyboard above to select them.".to_string() }));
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
                    let same = typical.is_some_and(|c| c.rapid() == k.rapid() && (!k.rapid() || (c.rt_press, c.rt_lift) == (k.rt_press, k.rt_lift)));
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
        if mm > 0.0 {
            self.travel.borrow_mut().insert(pos, (std::time::Instant::now(), mm));
        } else {
            self.travel.borrow_mut().remove(&pos);
        }
        let snap = self.ctx.snap.borrow();
        let name = snap.as_ref().and_then(|s| s.key_names.get(pos as usize).cloned()).unwrap_or_default();
        if mm > 0.02 {
            self.live_row.set_title(&name);
            self.live_row.set_subtitle(&format!("{mm:.2} mm down (matrix position {pos})"));
        }
    }

    /// The window came to the front or went to the back: the keyboard only stops
    /// typing while key travel is shown in the front window.
    pub fn window_active(&self, front: bool) {
        if self.live.is_active() {
            self.ctx.send_always(Cmd::GrabKeys(front));
        }
    }

    /// The keyboard stops reporting once a key is back in its top dead zone, and
    /// doesn't always send the final 0. A key that rests short of its actuation
    /// point for 0.3 s without a report is taken as let go, and so is any key that
    /// doesn't type. (Typing keys past it are reset by their key-up event instead:
    /// a held key sends no reports either.)
    fn settle_keys(&self) {
        let snap = self.ctx.snap.borrow();
        let Some(s) = snap.as_ref() else { return };
        let Some(t) = s.triggers.as_ref() else { return };
        let factor = s.precision_factor as f32;
        let mut done = Vec::new();
        for (&pos, &(when, mm)) in self.travel.borrow().iter() {
            let act = t.press.get(pos as usize).map_or(0.3, |&p| p as f32 / factor);
            // Keys that don't type (Fn, macros, Disabled) send no key-up: time them out too.
            let types = s.keymap.as_ref().and_then(|k| k.base.get(pos as usize)).is_some_and(|k| k.raw[0] == 0 && k.raw[1..].iter().any(|&c| c != 0));
            if (mm < act || !types) && when.elapsed() >= std::time::Duration::from_millis(300) {
                done.push(pos);
            }
        }
        drop(snap);
        for pos in done {
            self.travel.borrow_mut().remove(&pos);
            self.view.set_depth(pos, 0.0);
        }
    }

    pub fn stop_live(&self) {
        if self.live.is_active() {
            self.live.set_active(false);
        }
    }
}

/// One of the per-key trigger settings.
#[derive(Clone, Copy)]
enum Field {
    Press,
    Lift,
    RtPress,
    RtLift,
    Rapid,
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
