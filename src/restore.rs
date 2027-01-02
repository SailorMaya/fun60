//! Working out what restoring a backup would change.
//!
//! Only differences are written, so restoring a backup that matches the keyboard
//! writes nothing at all.


use crate::device::{KeyLayer, Led, Options, Sleep, Snapshot};

#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Profile(u8),
    Led(Led),
    Rate(u16),
    Debounce(u8),
    Options(Options),
    Sleep(Sleep),
    /// Actuation, release and Rapid Trigger of the keys that differ, written as one batch.
    Triggers(Vec<crate::device::KeyTrigger>),
    Key { pos: u8, layer: KeyLayer, raw: [u8; 4] },
    SnapTapClear(u8),
    SnapTapPair(u8, u8),
    ColorSlot { slot: u8, data: Vec<u8> },
    Macro(crate::device::Macro),
    NotRestorable(String),
    /// The backup has this part, but it couldn't be read from the keyboard, so it
    /// can't be compared or restored.
    Unreadable(&'static str),
}

impl Change {
    pub fn touches_magnetism(&self) -> bool {
        matches!(
            self,
            Change::Triggers(_) | Change::SnapTapClear(_) | Change::SnapTapPair(..)
        )
    }

    pub fn describe(&self, cur: &Snapshot) -> String {
        let name = |p: u8| cur.key_names.get(p as usize).filter(|n| !n.is_empty()).cloned().unwrap_or(format!("#{p}"));
        let mm = |raw: u16| format!("{:.2} mm", cur.mm(raw));
        match self {
            Change::Profile(p) => format!("Switch to profile {}", p + 1),
            Change::Led(_) => "Lighting".into(),
            Change::Rate(hz) => format!("Polling rate to {hz} Hz"),
            Change::Debounce(ms) => format!("Debounce to {ms} ms"),
            Change::Options(_) => "Keyboard mode and typing options".into(),
            Change::Sleep(_) => "Sleep timers".into(),
            Change::Triggers(keys) => match keys.as_slice() {
                [k] => format!(
                    "{}: types at {}, lets go at {}, Rapid Trigger {}",
                    name(k.pos),
                    mm(k.press),
                    mm(k.lift),
                    format!(
                        "{} ({} down / {} up)",
                        if k.rapid() { "on" } else { "off" },
                        mm(k.rt_press),
                        mm(k.rt_lift)
                    )
                ),
                _ => {
                    let names: Vec<String> = keys.iter().take(8).map(|k| name(k.pos)).collect();
                    let more = if keys.len() > 8 { format!(" and {} more", keys.len() - 8) } else { String::new() };
                    format!("Actuation and Rapid Trigger of {} keys: {}{more}", keys.len(), names.join(", "))
                }
            },
            Change::Key { pos, layer, raw } => {
                let action = iot_driver::key_action::KeyAction::from_config_bytes(*raw).to_string();
                match layer {
                    KeyLayer::Base => format!("{} sends {action}", name(*pos)),
                    KeyLayer::Fn => format!("Fn+{} sends {action}", name(*pos)),
                }
            }
            Change::SnapTapClear(k) => format!("Remove the Snap-Tap pair with {}", name(*k)),
            Change::SnapTapPair(a, b) => format!("Snap-Tap pair {} + {}", name(*a), name(*b)),
            Change::ColorSlot { slot, .. } => format!("Key colors in slot {}", slot + 1),
            Change::Macro(m) if m.steps.is_empty() => format!("Delete {}", crate::device::macro_label(m.slot)),
            Change::Macro(m) => format!("{}: {}", crate::device::macro_label(m.slot), crate::macros::describe(&m.steps)),
            Change::NotRestorable(what) => format!("Can't restore: {what}"),
            Change::Unreadable(what) => format!("Not restored: {what} couldn't be read from the keyboard"),
        }
    }
}

fn named(s: &Snapshot) -> impl Iterator<Item = usize> + '_ {
    s.key_names.iter().enumerate().filter(|(_, n)| !n.is_empty()).map(|(i, _)| i)
}

/// Whether `backup` was made from the same kind of keyboard as `cur`.
pub fn same_keyboard(cur: &Snapshot, backup: &Snapshot) -> bool {
    backup.device_id == cur.device_id && backup.vid == cur.vid && backup.pid == cur.pid
}

pub const OTHER_KEYBOARD: &str = "This backup is from a different keyboard, so it can't be restored on this one. Nothing was changed.";

/// What must be written so the keyboard matches `backup`.
pub fn plan(cur: &Snapshot, backup: &Snapshot) -> Vec<Change> {
    let mut out = Vec::new();
    if !same_keyboard(cur, backup) {
        out.push(Change::NotRestorable("the backup is from a different keyboard".into()));
        return out;
    }
    if backup.profile != cur.profile {
        out.push(Change::Profile(backup.profile));
    }
    if let Some(l) = backup.led {
        if !cur.led.is_some_and(|c| c.matches(&l) && (l.mode == crate::device::MODE_OWN_COLORS || c.rgb == l.rgb)) {
            out.push(Change::Led(l));
        }
    }
    if backup.polling_rate != 0 && backup.polling_rate != cur.polling_rate {
        out.push(Change::Rate(backup.polling_rate));
    }
    if let Some(d) = backup.debounce {
        if cur.debounce != Some(d) {
            out.push(Change::Debounce(d));
        }
    }
    if let Some(o) = backup.options {
        if cur.options != Some(o) {
            out.push(Change::Options(o));
        }
    }
    if let Some(sl) = backup.sleep {
        if cur.sleep != Some(sl) {
            out.push(Change::Sleep(sl));
        }
    }

    // A part the backup has but the keyboard didn't give is never skipped quietly.
    let unread = |has_backup: bool, has_cur: bool, what| (has_backup && !has_cur).then_some(Change::Unreadable(what));
    out.extend(unread(backup.triggers.is_some(), cur.triggers.is_some(), "the actuation settings"));
    out.extend(unread(backup.keymap.is_some(), cur.keymap.is_some(), "the key assignments"));
    out.extend(unread(
        backup.keymap.as_ref().is_some_and(|k| k.fn_layer.is_some()),
        cur.keymap.as_ref().is_none_or(|k| k.fn_layer.is_some()),
        "the Fn layer",
    ));
    out.extend(unread(backup.colors.is_some(), cur.colors.is_some(), "the key colors"));
    out.extend(unread(backup.macros.is_some(), cur.macros.is_some(), "the macros"));
    out.extend(unread(backup.snaptap.is_some(), cur.snaptap.is_some(), "the Snap-Tap pairs"));

    if let (Some(b), Some(c)) = (&backup.triggers, &cur.triggers) {
        let at = |v: &Vec<u16>, i: usize| v.get(i).copied().unwrap_or(0);
        let keys: Vec<_> = named(cur)
            .filter_map(|i| Some((b.key(i as u8)?, c.key(i as u8)?)))
            .filter(|(bk, ck)| bk != ck)
            .map(|(bk, _)| bk)
            .collect();
        if !keys.is_empty() {
            out.push(Change::Triggers(keys));
        }
        for (bv, cv, what) in [(&b.bottom_deadzone, &c.bottom_deadzone, "bottom deadzones"), (&b.top_deadzone, &c.top_deadzone, "top deadzones")] {
            if !bv.is_empty() && named(cur).any(|i| at(bv, i) != at(cv, i)) {
                out.push(Change::NotRestorable(what.into()));
            }
        }
    }

    if let (Some(b), Some(c)) = (&backup.keymap, &cur.keymap) {
        use iot_driver::key_action::KeyAction;
        let same = |x: [u8; 4], y: [u8; 4]| KeyAction::from_config_bytes(x) == KeyAction::from_config_bytes(y);
        let is_fn = |raw: [u8; 4]| KeyAction::from_config_bytes(raw) == KeyAction::Fn;
        let mut base = Vec::new();
        let mut fn_layer = Vec::new();
        for i in named(cur) {
            if let (Some(bs), Some(cs)) = (b.base.get(i), c.base.get(i)) {
                if !same(bs.raw, cs.raw) {
                    base.push(Change::Key { pos: i as u8, layer: KeyLayer::Base, raw: bs.raw });
                }
            }
            if let (Some(bf), Some(cf)) = (&b.fn_layer, &c.fn_layer) {
                if let (Some(bs), Some(cs)) = (bf.get(i), cf.get(i)) {
                    if !same(bs.raw, cs.raw) {
                        fn_layer.push(Change::Key { pos: i as u8, layer: KeyLayer::Fn, raw: bs.raw });
                    }
                }
            }
        }
        // At least one Fn key must remain, at the end and at every step on the way:
        // keys that become Fn are written first.
        let mut after: Vec<[u8; 4]> = c.base.iter().map(|k| k.raw).collect();
        for ch in &base {
            if let Change::Key { pos, raw, .. } = ch {
                if let Some(slot) = after.get_mut(*pos as usize) {
                    *slot = *raw;
                }
            }
        }
        let fn_left = named(cur).any(|i| after.get(i).is_some_and(|&r| is_fn(r)));
        if !fn_left {
            base.retain(|ch| !matches!(ch, Change::Key { pos, .. } if c.base.get(*pos as usize).is_some_and(|k| is_fn(k.raw))));
            out.push(Change::NotRestorable("key assignments that would leave no Fn key".into()));
        }
        base.sort_by_key(|ch| !matches!(ch, Change::Key { raw, .. } if is_fn(*raw)));
        out.extend(base);
        out.extend(fn_layer);
    }

    if let (Some(b), Some(c)) = (&backup.colors, &cur.colors) {
        // Empty slots read as all 0xFF or all 0; both mean "nothing stored".
        let empty = |d: &Vec<u8>| d.iter().all(|&v| v == 0xFF) || d.iter().all(|&v| v == 0);
        for (slot, (bd, cd)) in b.iter().zip(c).enumerate() {
            if bd != cd && !(empty(bd) && empty(cd)) {
                out.push(Change::ColorSlot { slot: slot as u8, data: bd.clone() });
            }
        }
    }
    if let (Some(b), Some(c)) = (&backup.macros, &cur.macros) {
        use crate::device::{MACRO_FORMAT, MACRO_SLOTS};
        // Older backups read macros at the wrong places; only their slot 0 is right.
        let old = backup.macro_format != MACRO_FORMAT;
        let usable = |slot: u8| if old { slot == 0 } else { MACRO_SLOTS.contains(&slot) };
        if old && b.iter().any(|m| m.slot != 0 && !m.steps.is_empty()) {
            out.push(Change::NotRestorable("macros other than macro 1 (this backup read them from the wrong places)".into()));
        }
        for bm in b.iter().filter(|m| usable(m.slot)) {
            let same = c.iter().find(|m| m.slot == bm.slot).is_some_and(|cm| {
                cm.steps == bm.steps && (bm.steps.is_empty() || cm.repeat == bm.repeat)
            });
            if !same {
                out.push(Change::Macro(bm.clone()));
            }
        }
    }
    if backup.snaptap.is_some() && cur.snaptap.is_some() {
        // Compare real pairs only; the keyboard also reports junk like "paired with slot 0".
        let mut b_named = backup.clone();
        b_named.key_names = cur.key_names.clone();
        let (want, have) = (crate::device::snaptap_pairs(&b_named), crate::device::snaptap_pairs(cur));
        for &(a, _) in have.iter().filter(|p| !want.contains(p)) {
            out.push(Change::SnapTapClear(a));
        }
        for &(a, b) in want.iter().filter(|p| !have.contains(p)) {
            out.push(Change::SnapTapPair(a, b));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap() -> Snapshot {
        let mut s = Snapshot { device_id: Some(2307), precision_factor: 100.0, ..Default::default() };
        s.key_names = vec!["".into(), "Esc".into(), "Tab".into()];
        s
    }

    #[test]
    fn identical_means_nothing_to_write() {
        let s = snap();
        assert!(plan(&s, &s.clone()).is_empty());
    }

    #[test]
    fn color_slots() {
        let mut s = snap();
        s.colors = Some(vec![vec![0xFF; 6], vec![1; 6]]);
        let mut b = s.clone();
        b.colors = Some(vec![vec![0; 6], vec![2; 6]]);
        // Empty stays empty however it reads; only slot 2 differs.
        assert_eq!(plan(&s, &b), vec![Change::ColorSlot { slot: 1, data: vec![2; 6] }]);
    }

    #[test]
    fn macros_compare_steps() {
        use crate::device::{Macro, MacroStep};
        let step = MacroStep { code: 4, down: true, delay: 30 };
        let mut s = snap();
        s.macro_format = crate::device::MACRO_FORMAT;
        // An empty slot's repeat count doesn't matter.
        s.macros = Some(vec![Macro { slot: 0, repeat: 0, steps: vec![] }, Macro { slot: 2, repeat: 1, steps: vec![step] }]);
        let mut b = s.clone();
        b.macros = Some(vec![Macro { slot: 0, repeat: 7, steps: vec![] }, Macro { slot: 2, repeat: 2, steps: vec![step] }]);
        assert_eq!(plan(&s, &b), vec![Change::Macro(Macro { slot: 2, repeat: 2, steps: vec![step] })]);
    }

    #[test]
    fn old_backups_restore_only_macro_1() {
        use crate::device::{Macro, MacroStep};
        let step = MacroStep { code: 4, down: true, delay: 30 };
        let mut s = snap();
        s.macros = Some(vec![Macro { slot: 0, repeat: 1, steps: vec![] }]);
        let mut b = s.clone();
        b.macro_format = 0;
        // Slot 20 must never be written (it would overflow a buffer on the keyboard).
        b.macros = Some(vec![Macro { slot: 0, repeat: 1, steps: vec![step] }, Macro { slot: 20, repeat: 1, steps: vec![step] }]);
        let p = plan(&s, &b);
        assert!(p.contains(&Change::Macro(Macro { slot: 0, repeat: 1, steps: vec![step] })));
        assert!(!p.iter().any(|c| matches!(c, Change::Macro(m) if m.slot != 0)));
        assert!(p.iter().any(|c| matches!(c, Change::NotRestorable(_))));
    }

    #[test]
    fn per_key_rapid_trigger_is_restorable() {
        use crate::device::Triggers;
        let mut s = snap();
        let t = Triggers { press: vec![0, 85, 85], lift: vec![0, 85, 85], rt_press: vec![0, 20, 25], rt_lift: vec![0, 20, 25], modes: vec![0, 0x80, 0x80], ..Default::default() };
        s.triggers = Some(t.clone());
        let mut b = s.clone();
        let mut bt = t;
        bt.rt_press[2] = 30; // only Tab's press distance differs
        b.triggers = Some(bt.clone());
        assert_eq!(plan(&s, &b), vec![Change::Triggers(vec![bt.key(2).unwrap()])]);
    }

    fn with_base(s: &Snapshot, base: &[[u8; 4]]) -> Snapshot {
        use crate::device::{KeySlot, Keymap};
        let mut s = s.clone();
        s.keymap = Some(Keymap { base: base.iter().map(|&raw| KeySlot { raw, action: String::new() }).collect(), fn_layer: None });
        s
    }

    #[test]
    fn restore_keeps_a_fn_key() {
        const FN: [u8; 4] = [10, 1, 0, 0];
        const ESC: [u8; 4] = [0, 0, 41, 0];
        const TAB: [u8; 4] = [0, 0, 43, 0];
        let s = snap();
        // Fn moves from Esc to Tab: Tab becomes Fn before Esc stops being Fn.
        let cur = with_base(&s, &[[0; 4], FN, TAB]);
        let b = with_base(&s, &[[0; 4], ESC, FN]);
        assert_eq!(
            plan(&cur, &b),
            vec![Change::Key { pos: 2, layer: KeyLayer::Base, raw: FN }, Change::Key { pos: 1, layer: KeyLayer::Base, raw: ESC }]
        );
        // A backup without any Fn key: the Fn key is left alone.
        let b = with_base(&s, &[[0; 4], ESC, TAB]);
        let p = plan(&cur, &b);
        assert!(matches!(p.as_slice(), [Change::NotRestorable(_)]), "{p:?}");
    }

    #[test]
    fn unreadable_parts_are_listed() {
        use crate::device::{Keymap, Macro, Triggers};
        let s = snap();
        let mut b = s.clone();
        b.triggers = Some(Triggers::default());
        b.keymap = Some(Keymap { base: vec![], fn_layer: Some(vec![]) });
        b.colors = Some(vec![vec![0; 6]]);
        b.macros = Some(vec![Macro::default()]);
        b.snaptap = Some(vec![0xFF; 3]);
        // Nothing could be read: every part is named, none is quietly skipped.
        assert_eq!(
            plan(&s, &b),
            ["the actuation settings", "the key assignments", "the key colors", "the macros", "the Snap-Tap pairs"]
                .map(Change::Unreadable)
                .to_vec()
        );
        // Only the Fn layer is missing.
        let fn_key = |raw| crate::device::KeySlot { raw, action: String::new() };
        let base = vec![fn_key([0; 4]), fn_key([10, 1, 0, 0]), fn_key([0, 0, 43, 0])];
        let mut c = s.clone();
        c.keymap = Some(Keymap { base: base.clone(), fn_layer: None });
        let mut b = s.clone();
        b.keymap = Some(Keymap { base, fn_layer: Some(vec![]) });
        assert_eq!(plan(&c, &b), vec![Change::Unreadable("the Fn layer")]);
        // A backup without a part doesn't need it read.
        assert!(plan(&s, &s.clone()).is_empty());
    }

    #[test]
    fn other_keyboard_is_refused() {
        let s = snap();
        let mut b = s.clone();
        b.device_id = Some(1);
        assert!(matches!(plan(&s, &b).as_slice(), [Change::NotRestorable(_)]));
    }

    #[test]
    fn snaptap_pair_listed_once() {
        let mut s = snap();
        s.snaptap = Some(vec![0, 0, 0]);
        let mut b = s.clone();
        b.snaptap = Some(vec![0xFF, 2, 1]);
        assert_eq!(plan(&s, &b), vec![Change::SnapTapPair(1, 2)]);
        assert_eq!(plan(&b, &s), vec![Change::SnapTapClear(1)]);
    }
}
