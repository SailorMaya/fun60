//! Working out what restoring a backup would change.
//!
//! Only differences are written, so restoring a backup that matches the keyboard
//! writes nothing at all.

use std::collections::BTreeSet;

use crate::device::{KeyLayer, Led, Options, Sleep, Snapshot};

#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Profile(u8),
    Led(Led),
    Rate(u16),
    Debounce(u8),
    Options(Options),
    Sleep(Sleep),
    KeyTrigger { pos: u8, press: u16, lift: u16, mode: u8 },
    RtPressAll(u16),
    RtLiftAll(u16),
    Key { pos: u8, layer: KeyLayer, raw: [u8; 4] },
    SnapTapClear(u8),
    SnapTapPair(u8, u8),
    ColorSlot { slot: u8, data: Vec<u8> },
    Macro(crate::device::Macro),
    NotRestorable(String),
}

impl Change {
    pub fn touches_magnetism(&self) -> bool {
        matches!(
            self,
            Change::KeyTrigger { .. } | Change::RtPressAll(_) | Change::RtLiftAll(_) | Change::SnapTapClear(_) | Change::SnapTapPair(..)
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
            Change::KeyTrigger { pos, press, lift, mode } => format!(
                "{}: types at {}, lets go at {}, Rapid Trigger {}",
                name(*pos),
                mm(*press),
                mm(*lift),
                if mode & 0x80 != 0 { "on" } else { "off" }
            ),
            Change::RtPressAll(v) => format!("Rapid Trigger press distance to {}", mm(*v)),
            Change::RtLiftAll(v) => format!("Rapid Trigger release distance to {}", mm(*v)),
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
            Change::Macro(m) if m.steps.is_empty() => format!("Delete macro {}", m.slot + 1),
            Change::Macro(m) => format!("Macro {}: {}", m.slot + 1, crate::macros::describe(&m.steps)),
            Change::NotRestorable(what) => format!("Can't restore: {what}"),
        }
    }
}

fn named(s: &Snapshot) -> impl Iterator<Item = usize> + '_ {
    s.key_names.iter().enumerate().filter(|(_, n)| !n.is_empty()).map(|(i, _)| i)
}

/// What must be written so the keyboard matches `backup`.
pub fn plan(cur: &Snapshot, backup: &Snapshot) -> Vec<Change> {
    let mut out = Vec::new();
    if backup.device_id != cur.device_id || backup.vid != cur.vid || backup.pid != cur.pid {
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

    if let (Some(b), Some(c)) = (&backup.triggers, &cur.triggers) {
        let at = |v: &Vec<u16>, i: usize| v.get(i).copied().unwrap_or(0);
        let at8 = |v: &Vec<u8>, i: usize| v.get(i).copied().unwrap_or(0);
        for i in named(cur) {
            let (bp, bl, bm) = (at(&b.press, i), at(&b.lift, i), at8(&b.modes, i));
            if (bp, bl, bm) != (at(&c.press, i), at(&c.lift, i), at8(&c.modes, i)) {
                out.push(Change::KeyTrigger { pos: i as u8, press: bp, lift: bl, mode: bm });
            }
        }
        // Rapid Trigger distances can only be written for all keys at once.
        for (bv, cv, all, what) in [
            (&b.rt_press, &c.rt_press, Change::RtPressAll as fn(u16) -> Change, "different Rapid Trigger press distances per key"),
            (&b.rt_lift, &c.rt_lift, Change::RtLiftAll as fn(u16) -> Change, "different Rapid Trigger release distances per key"),
        ] {
            if named(cur).any(|i| at(bv, i) != at(cv, i)) {
                let values: BTreeSet<u16> = named(cur).map(|i| at(bv, i)).collect();
                match values.iter().next() {
                    Some(&v) if values.len() == 1 => out.push(all(v)),
                    _ => out.push(Change::NotRestorable(what.into())),
                }
            }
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
        for i in named(cur) {
            if cur.key_names[i] == "Fn" {
                continue; // never touched, so the Fn layer can't be lost
            }
            if let (Some(bs), Some(cs)) = (b.base.get(i), c.base.get(i)) {
                if !same(bs.raw, cs.raw) {
                    out.push(Change::Key { pos: i as u8, layer: KeyLayer::Base, raw: bs.raw });
                }
            }
            if let (Some(bf), Some(cf)) = (&b.fn_layer, &c.fn_layer) {
                if let (Some(bs), Some(cs)) = (bf.get(i), cf.get(i)) {
                    if !same(bs.raw, cs.raw) {
                        out.push(Change::Key { pos: i as u8, layer: KeyLayer::Fn, raw: bs.raw });
                    }
                }
            }
        }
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
        for bm in b {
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
        // An empty slot's repeat count doesn't matter.
        s.macros = Some(vec![Macro { slot: 0, repeat: 0, steps: vec![] }, Macro { slot: 1, repeat: 1, steps: vec![step] }]);
        let mut b = s.clone();
        b.macros = Some(vec![Macro { slot: 0, repeat: 7, steps: vec![] }, Macro { slot: 1, repeat: 2, steps: vec![step] }]);
        assert_eq!(plan(&s, &b), vec![Change::Macro(Macro { slot: 1, repeat: 2, steps: vec![step] })]);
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
