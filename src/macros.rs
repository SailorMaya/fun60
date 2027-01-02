//! Building and describing macros, without any GTK.

use iot_driver::protocol::hid;
use monsgeek_transport::protocol::HidUsage;

use crate::device::MacroStep;

const LSHIFT: u8 = 0xE1;
const RSHIFT: u8 = 0xE5;

/// Linux evdev key code (GDK hardware keycode minus 8) to HID usage.
pub fn evdev_to_hid(code: u32) -> Option<u8> {
    const LETTERS: [(u32, u8); 26] = [
        (30, 0x04),
        (48, 0x05),
        (46, 0x06),
        (32, 0x07),
        (18, 0x08),
        (33, 0x09),
        (34, 0x0A),
        (35, 0x0B),
        (23, 0x0C),
        (36, 0x0D),
        (37, 0x0E),
        (38, 0x0F),
        (50, 0x10),
        (49, 0x11),
        (24, 0x12),
        (25, 0x13),
        (16, 0x14),
        (19, 0x15),
        (31, 0x16),
        (20, 0x17),
        (22, 0x18),
        (47, 0x19),
        (17, 0x1A),
        (45, 0x1B),
        (21, 0x1C),
        (44, 0x1D),
    ];
    if let Some(&(_, h)) = LETTERS.iter().find(|(e, _)| *e == code) {
        return Some(h);
    }
    Some(match code {
        2..=10 => 0x1E + (code - 2) as u8, // 1-9
        11 => 0x27,                        // 0
        1 => 0x29,                         // Esc
        12 => 0x2D,
        13 => 0x2E,
        14 => 0x2A, // Backspace
        15 => 0x2B, // Tab
        26 => 0x2F,
        27 => 0x30,
        28 => 0x28, // Enter
        29 => 0xE0,
        39 => 0x33,
        40 => 0x34,
        41 => 0x35,
        42 => 0xE1,
        43 => 0x31,
        51 => 0x36,
        52 => 0x37,
        53 => 0x38,
        54 => 0xE5,
        55 => 0x55,
        56 => 0xE2,
        57 => 0x2C,                          // Space
        58 => 0x39,                          // Caps Lock
        59..=68 => 0x3A + (code - 59) as u8, // F1-F10
        69 => 0x53,
        70 => 0x47,
        71 => 0x5F,
        72 => 0x60,
        73 => 0x61,
        74 => 0x56,
        75 => 0x5C,
        76 => 0x5D,
        77 => 0x5E,
        78 => 0x57,
        79 => 0x59,
        80 => 0x5A,
        81 => 0x5B,
        82 => 0x62,
        83 => 0x63,
        86 => 0x64,
        87 => 0x44, // F11
        88 => 0x45, // F12
        96 => 0x58,
        97 => 0xE4,
        98 => 0x54,
        99 => 0x46, // Print Screen
        100 => 0xE6,
        102 => 0x4A, // Home
        103 => 0x52, // Up
        104 => 0x4B, // Page Up
        105 => 0x50, // Left
        106 => 0x4F, // Right
        107 => 0x4D, // End
        108 => 0x51, // Down
        109 => 0x4E, // Page Down
        110 => 0x49, // Insert
        111 => 0x4C, // Delete
        119 => 0x48, // Pause
        125 => 0xE3,
        126 => 0xE7,
        127 => 0x65,                            // Menu
        183..=194 => 0x68 + (code - 183) as u8, // F13-F24
        _ => return None,
    })
}

/// Steps that type `text`; characters a keyboard can't type are skipped.
/// How long a key stays down when the timing is even (ms).
pub const HOLD_MS: u16 = 20;

/// Untangle overlapping keys (typing fast, the next key goes down before the last
/// one is up): every key except a modifier is let go right after it goes down.
/// Modifiers (Shift, Ctrl, Alt, Super) keep wrapping the keys pressed with them.
pub fn one_key_at_a_time(steps: &[MacroStep]) -> Vec<MacroStep> {
    let modifier = |c: u8| (0xE0..=0xE7).contains(&c);
    let mut out = Vec::with_capacity(steps.len());
    let mut released_early = std::collections::BTreeMap::<u8, usize>::new();
    for s in steps {
        if modifier(s.code) {
            out.push(*s);
        } else if s.down {
            out.push(*s);
            out.push(MacroStep { down: false, ..*s });
            *released_early.entry(s.code).or_default() += 1;
        } else if let Some(n) = released_early.get_mut(&s.code).filter(|n| **n > 0) {
            *n -= 1; // already let go
        } else {
            out.push(*s);
        }
    }
    out
}

/// Even timing: `pause` after each keystroke (a release followed by the next
/// press, or the end), HOLD_MS everywhere else, so a long pause never holds a key
/// down long enough to auto-repeat. A step's delay is the wait after it.
pub fn even_timing(steps: &mut [MacroStep], pause: u16) {
    for i in 0..steps.len() {
        let stroke_ends = !steps[i].down && steps.get(i + 1).is_none_or(|next| next.down);
        steps[i].delay = if stroke_ends { pause } else { HOLD_MS.min(pause) };
    }
}

/// Characters of `text` a text macro can't type (each once, in order). Macros type
/// as a US-layout keyboard: no accents, no other scripts, no emoji.
pub fn untypable(text: &str) -> Vec<char> {
    let mut out = Vec::new();
    for ch in text.chars() {
        if hid::char_to_hid(ch).is_none() && !out.contains(&ch) {
            out.push(ch);
        }
    }
    out
}

/// `steps`, with a release at the end for every key still held down.
pub fn release_held(steps: &[MacroStep]) -> Vec<MacroStep> {
    let mut out = steps.to_vec();
    let mut down: Vec<u8> = Vec::new();
    for s in steps {
        if s.down {
            if !down.contains(&s.code) {
                down.push(s.code);
            }
        } else {
            down.retain(|&c| c != s.code);
        }
    }
    // The last pressed first, like letting go of a shortcut.
    for code in down.into_iter().rev() {
        out.push(MacroStep { code, down: false, delay: 0 });
    }
    out
}

/// The keys `text` types (characters `untypable` lists are left out).
pub fn from_text(text: &str, delay: u16) -> Vec<MacroStep> {
    let mut out = Vec::new();
    for ch in text.chars() {
        let Some((code, shift)) = hid::char_to_hid(ch) else { continue };
        let step = |code, down| MacroStep { code, down, delay };
        if shift {
            out.push(MacroStep { code: LSHIFT, down: true, delay: 0 });
            out.push(step(code, true));
            out.push(MacroStep { code, down: false, delay: 0 });
            out.push(step(LSHIFT, false));
        } else {
            out.push(step(code, true));
            out.push(step(code, false));
        }
    }
    even_timing(&mut out, delay);
    out
}

/// Turn recorded (code, down, ms since start) events into steps.
/// With `keep_timing` each pause is the real one (capped at 10 s), otherwise `delay`.
pub fn from_recording(events: &[(u8, bool, u64)], keep_timing: bool, delay: u16) -> Vec<MacroStep> {
    let mut steps: Vec<MacroStep> = events
        .iter()
        .enumerate()
        .map(|(i, &(code, down, t))| {
            let pause = if keep_timing { events.get(i + 1).map_or(delay as u64, |n| n.2.saturating_sub(t)).min(10_000) as u16 } else { delay };
            MacroStep { code, down, delay: pause }
        })
        .collect();
    if !keep_timing {
        steps = one_key_at_a_time(&steps);
        even_timing(&mut steps, delay);
    }
    steps
}

/// Some key is pressed together with Shift, Ctrl, Alt or Super.
pub fn uses_modifiers(steps: &[MacroStep]) -> bool {
    let modifier = |c: u8| (0xE0..=0xE7).contains(&c);
    steps.iter().any(|s| modifier(s.code)) && steps.iter().any(|s| !modifier(s.code))
}

/// An input method (fcitx5, IBus) is running. With one, Hyprland sends the input
/// method only the modifiers of the input device a key came from, and the keyboard
/// plays a macro's modifiers on its boot interface and its other keys on the NKRO one.
pub fn input_method_running() -> bool {
    let Ok(dir) = std::fs::read_dir("/proc") else { return false };
    dir.flatten().any(|e| std::fs::read_to_string(e.path().join("comm")).is_ok_and(|c| matches!(c.trim(), "fcitx5" | "ibus-daemon")))
}

/// Every key pressed is released again.
pub fn balanced(steps: &[MacroStep]) -> bool {
    let mut down = std::collections::BTreeSet::new();
    for s in steps {
        if s.down {
            down.insert(s.code);
        } else {
            down.remove(&s.code);
        }
    }
    down.is_empty()
}

pub fn key_name(code: u8) -> String {
    match hid::key_name(HidUsage::new(code)) {
        "" | "?" => format!("0x{code:02X}"),
        n => n.to_string(),
    }
}

/// The text it types, if it only types characters (with Shift).
pub fn text_preview(steps: &[MacroStep]) -> Option<String> {
    let mut shift = false;
    let mut out = String::new();
    for s in steps {
        match (s.code, s.down) {
            (LSHIFT | RSHIFT, d) => shift = d,
            (c, true) => out.push(hid::keycode_to_char(c, shift)?),
            (_, false) => {}
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Short readable form: taps as "A", held keys as "Ctrl+C".
pub fn describe(steps: &[MacroStep]) -> String {
    if steps.is_empty() {
        return "Empty".into();
    }
    if let Some(t) = text_preview(steps) {
        return format!("Types “{t}”");
    }
    let mut parts: Vec<String> = Vec::new();
    let mut held: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < steps.len() {
        let s = steps[i];
        let next = steps.get(i + 1);
        if s.down && next.is_some_and(|n| n.code == s.code && !n.down) {
            let mut name: Vec<String> = held.iter().map(|&h| key_name(h)).collect();
            name.push(key_name(s.code));
            parts.push(name.join("+"));
            i += 2;
            continue;
        }
        if s.down {
            held.push(s.code);
        } else if let Some(p) = held.iter().position(|&h| h == s.code) {
            held.remove(p);
        } else {
            parts.push(format!("{}↑", key_name(s.code)));
        }
        i += 1;
    }
    for h in held {
        parts.push(format!("{}↓", key_name(h)));
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_round_trip() {
        let steps = from_text("Hi there!", 20);
        assert!(balanced(&steps));
        assert_eq!(text_preview(&steps).as_deref(), Some("Hi there!"));
    }

    #[test]
    fn untypable_characters_are_named() {
        assert_eq!(untypable("Hi there!\n"), Vec::<char>::new());
        assert_eq!(untypable("café über é"), vec!['é', 'ü']);
    }

    #[test]
    fn held_keys_are_released() {
        let st = |code, down| MacroStep { code, down, delay: 10 };
        // Ctrl+C with neither let go.
        let steps = [st(0xE0, true), st(0x06, true)];
        let fixed = release_held(&steps);
        assert!(balanced(&fixed));
        assert_eq!(&fixed[2..], &[MacroStep { code: 0x06, down: false, delay: 0 }, MacroStep { code: 0xE0, down: false, delay: 0 }]);
        let ok = [st(0x04, true), st(0x04, false)];
        assert_eq!(release_held(&ok), ok.to_vec());
    }

    #[test]
    fn describes_shortcuts() {
        let st = |code, down| MacroStep { code, down, delay: 10 };
        let steps = [st(0xE0, true), st(0x06, true), st(0x06, false), st(0xE0, false)];
        assert_eq!(describe(&steps), "LCtrl+C");
    }

    #[test]
    fn recording_timing() {
        let ev = [(0x04, true, 0), (0x04, false, 120), (0x05, true, 500)];
        let s = from_recording(&ev, true, 30);
        assert_eq!(s.iter().map(|s| s.delay).collect::<Vec<_>>(), vec![120, 380, 30]);
        // Even timing: short while a key is down, the pause once it's up.
        // (B, still down at the end, is let go so it can't stay stuck.)
        assert_eq!(from_recording(&ev, false, 30).iter().map(|s| s.delay).collect::<Vec<_>>(), vec![20, 30, 20, 30]);
    }

    #[test]
    fn long_pause_doesnt_hold_keys() {
        // "aB" with a 1 s pause: keys go down for HOLD_MS, the pause comes between keys.
        let s = from_text("aB", 1000);
        let delays: Vec<(u8, bool, u16)> = s.iter().map(|s| (s.code, s.down, s.delay)).collect();
        assert_eq!(delays, vec![(0x04, true, 20), (0x04, false, 1000), (0xE1, true, 20), (0x05, true, 20), (0x05, false, 20), (0xE1, false, 1000)]);
        let rec = from_recording(&[(0x04, true, 0), (0x04, false, 5), (0x05, true, 900), (0x05, false, 950)], false, 300);
        assert_eq!(rec.iter().map(|s| s.delay).collect::<Vec<_>>(), vec![20, 300, 20, 300]);
    }

    #[test]
    fn overlapping_keys_get_the_pause_too() {
        // "am" typed fast: m goes down before a is up. Shift+B keeps its shift.
        let st = |code, down| MacroStep { code, down, delay: 0 };
        let rec = [st(0x04, true), st(0x10, true), st(0x04, false), st(0x10, false), st(0xE1, true), st(0x05, true), st(0x05, false), st(0xE1, false)];
        let mut s = one_key_at_a_time(&rec);
        even_timing(&mut s, 500);
        let got: Vec<(u8, bool, u16)> = s.iter().map(|s| (s.code, s.down, s.delay)).collect();
        assert_eq!(
            got,
            vec![
                (0x04, true, 20),
                (0x04, false, 500),
                (0x10, true, 20),
                (0x10, false, 500),
                (0xE1, true, 20),
                (0x05, true, 20),
                (0x05, false, 20),
                (0xE1, false, 500)
            ]
        );
        assert!(balanced(&s));
    }

    #[test]
    fn evdev_letters() {
        assert_eq!(evdev_to_hid(30), Some(0x04)); // A
        assert_eq!(evdev_to_hid(44), Some(0x1D)); // Z
        assert_eq!(evdev_to_hid(57), Some(0x2C)); // Space
    }
}
