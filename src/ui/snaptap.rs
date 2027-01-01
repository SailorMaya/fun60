//! Snap-Tap (SOCD) pairs: while both keys are held, only the last one pressed counts.

use std::rc::Rc;

use adw::prelude::*;

use super::Ctx;
use super::widgets::keyboard_card;
use crate::device::{Cmd, Snapshot, snaptap_pairs as pairs};
use crate::keyboard_view::KeyboardView;

/// Pair colors, picked to stay readable with dark text.
const COLORS: [(f64, f64, f64); 6] = [
    (0.933, 0.757, 0.922), // pink
    (0.659, 0.839, 0.961), // blue
    (0.757, 0.902, 0.667), // green
    (0.988, 0.827, 0.600), // orange
    (0.804, 0.741, 0.961), // lilac
    (0.976, 0.706, 0.706), // red
];

#[derive(Clone)]
pub struct SnapTap {
    pub page: adw::PreferencesPage,
    ctx: Rc<Ctx>,
    view: KeyboardView,
    pair_btn: gtk::Button,
    unpair_btn: gtk::Button,
    status: gtk::Label,
    list: adw::PreferencesGroup,
    rows: Rc<std::cell::RefCell<Vec<adw::ActionRow>>>,
}

impl SnapTap {
    pub fn new(ctx: Rc<Ctx>) -> Self {
        let page = adw::PreferencesPage::new();

        let intro = adw::PreferencesGroup::builder()
            .description(
                "Pair two keys so that while both are held, only the one you pressed last counts. \
                 Made for strafing in games with A and D: no standing still when both are down.",
            )
            .build();
        page.add(&intro);

        let view = KeyboardView::new(true);
        let hint = gtk::Label::new(Some("Click two keys to pair them. Keys of the same color are a pair."));
        let kg = adw::PreferencesGroup::new();
        kg.add(&keyboard_card(&view, &hint));

        let pair_btn = gtk::Button::builder().label("Pair these keys").build();
        pair_btn.add_css_class("pill");
        pair_btn.add_css_class("suggested-action");
        let unpair_btn = gtk::Button::builder().label("Remove pair").build();
        unpair_btn.add_css_class("pill");
        let status = gtk::Label::builder().xalign(0.0).hexpand(true).wrap(true).build();
        status.add_css_class("dim-label");
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        bar.set_margin_top(12);
        bar.append(&status);
        bar.append(&unpair_btn);
        bar.append(&pair_btn);
        kg.add(&bar);
        page.add(&kg);

        let list = adw::PreferencesGroup::builder().title("Pairs").build();
        page.add(&list);

        let me = Self {
            page,
            ctx,
            view,
            pair_btn,
            unpair_btn,
            status,
            list,
            rows: Rc::default(),
        };

        let m = me.clone();
        me.view.connect_selection_changed(move || m.selection_changed());
        let m = me.clone();
        me.pair_btn.connect_clicked(move |_| {
            if let [a, b] = m.view.selected_positions()[..] {
                m.ctx.send_always(Cmd::SetSnapTap(a, b));
                m.view.clear_selection();
            }
        });
        let m = me.clone();
        me.unpair_btn.connect_clicked(move |_| {
            let Some(s) = m.ctx.snap.borrow().clone() else { return };
            let sel = m.view.selected_positions();
            for (a, b) in pairs(&s) {
                if sel.contains(&a) || sel.contains(&b) {
                    m.ctx.send_always(Cmd::ClearSnapTap(a));
                }
            }
            m.view.clear_selection();
        });
        me.selection_changed();
        me
    }

    fn name(s: &Snapshot, pos: u8) -> String {
        let n = s.key_names.get(pos as usize).cloned().unwrap_or_default();
        match n.as_str() {
            "Application" => "Menu".into(),
            _ => n,
        }
    }

    fn selection_changed(&self) {
        let snap = self.ctx.snap.borrow().clone();
        self.selection_changed_with(snap.as_ref());
    }

    fn selection_changed_with(&self, s: Option<&Snapshot>) {
        let Some(s) = s else {
            self.pair_btn.set_sensitive(false);
            self.unpair_btn.set_sensitive(false);
            return;
        };
        let sel = self.view.selected_positions();
        let ps = pairs(s);
        let in_pair = |k: u8| ps.iter().any(|&(a, b)| a == k || b == k);
        let supported = s.snaptap.is_some();
        self.pair_btn.set_sensitive(supported && sel.len() == 2 && !ps.contains(&(sel[0].min(sel[1]), sel[0].max(sel[1]))));
        self.unpair_btn.set_sensitive(supported && sel.iter().any(|&k| in_pair(k)));
        let text = if !supported {
            "This keyboard didn't report Snap-Tap settings.".to_string()
        } else {
            match sel[..] {
                [] => "Pick two keys.".into(),
                [a] => format!("{} picked, now pick the second key.", Self::name(s, a)),
                [a, b] => {
                    let mut t = format!("{} and {}.", Self::name(s, a), Self::name(s, b));
                    if sel.iter().any(|&k| in_pair(k)) {
                        t.push_str(" Their old pairs will be removed.");
                    }
                    t
                }
                _ => "Only two keys can be a pair; pick two.".into(),
            }
        };
        self.status.set_label(&text);
    }

    pub fn update(&self, s: &Snapshot) {
        self.view.set_key_names(&s.key_names);
        let ps = pairs(s);
        let mut keys = Vec::new();
        self.view.for_each_key(|i, pos, _| keys.push((i, pos)));
        for (i, pos) in keys {
            let hit = ps.iter().enumerate().find(|(_, p)| p.0 == pos || p.1 == pos);
            match hit {
                Some((n, &(a, b))) => {
                    let other = if a == pos { b } else { a };
                    self.view.set_color(i, Some(COLORS[n % COLORS.len()]));
                    self.view.set_sub(i, Some((format!("↔ {}", Self::name(s, other)), false)));
                    self.view.set_tooltip(i, Some(format!("Snap-Tap pair with {}", Self::name(s, other))));
                }
                None => {
                    self.view.set_color(i, None);
                    self.view.set_sub(i, None);
                    self.view.set_tooltip(i, None);
                }
            }
        }
        self.view.redraw();

        for r in self.rows.borrow_mut().drain(..) {
            self.list.remove(&r);
        }
        let mut rows = Vec::new();
        if ps.is_empty() {
            let r = adw::ActionRow::builder().title("No pairs yet").build();
            r.add_css_class("dim-label");
            self.list.add(&r);
            rows.push(r);
        }
        for (a, b) in ps {
            let r = adw::ActionRow::builder()
                .title(format!("{} + {}", Self::name(s, a), Self::name(s, b)))
                .build();
            let del = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text("Remove this pair")
                .valign(gtk::Align::Center)
                .build();
            del.add_css_class("flat");
            let ctx = self.ctx.clone();
            del.connect_clicked(move |_| ctx.send_always(Cmd::ClearSnapTap(a)));
            r.add_suffix(&del);
            self.list.add(&r);
            rows.push(r);
        }
        *self.rows.borrow_mut() = rows;
        self.selection_changed_with(Some(s));
    }
}
