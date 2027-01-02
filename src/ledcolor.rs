//! Colors on screen versus colors on the keyboard's LEDs.
//!
//! Sent as they are, colors look wrong on the FUN60: green LEDs are much stronger
//! than red and blue (white comes out greenish), and the keycaps wash in-between
//! colors out toward white, so the app's pastel pink shows almost white.
//! `to_led` corrects for that: undo the screen's gamma, push pastels toward full
//! color, balance the three channels and follow the LEDs' own response. The numbers
//! were fitted on 2027-01-02 to colors matched by eye on the keyboard: white
//! #FFFFFF → #FF488C, the app's pink #EEC1EB → #FF0078, GTK orange #FFBE6F →
//! #FF1F00, GTK light blue #99C1F1 → #374BE1.
//!
//! The correction can't be undone exactly (pastels and full colors can end up the
//! same), so the app remembers which screen color it sent for each LED color and
//! shows that one when the keyboard reports it back. Backups and restores keep the
//! keyboard's own values.

use std::cell::RefCell;
use std::collections::BTreeMap;

/// Gamma of screen colors.
const SCREEN_GAMMA: f64 = 1.5;
/// How much more saturated in-between colors get, at most...
const SATURATION: f64 = 4.0;
/// ...and never past this saturation, so light colors stay a little light.
const SATURATION_CAP: f64 = 0.95;
/// Light of each channel at the same value, red = 1.
const GAINS: [f64; 3] = [1.0, 0.16, 0.39];
/// The LEDs' own response: light grows with value^LED_EXPONENT.
const LED_EXPONENT: f64 = 1.4;
/// Remembered colors kept at most.
const MEMORY_MAX: usize = 512;

pub type Rgb = [u8; 3];

/// What to send the keyboard so it shows screen color `c`.
pub fn to_led(c: Rgb) -> Rgb {
    let lin = c.map(|v| (v as f64 / 255.0).powf(SCREEN_GAMMA));
    let (hi, lo) = (lin.iter().cloned().fold(0.0, f64::max), lin.iter().cloned().fold(1.0, f64::min));
    if hi <= 0.0 {
        return [0; 3];
    }
    let sat = (hi - lo) / hi;
    let k = if sat > 0.0 { (SATURATION_CAP / sat).clamp(1.0, SATURATION) } else { 1.0 };
    let boosted = lin.map(|x| (hi - (hi - x) * k).max(0.0));
    let light = [boosted[0] * GAINS[0], boosted[1] * GAINS[1], boosted[2] * GAINS[2]];
    let top = light.iter().cloned().fold(0.0, f64::max);
    // The brightest channel keeps the color's own brightness.
    light.map(|x| (255.0 * (x / top * hi).powf(1.0 / LED_EXPONENT)).round().clamp(0.0, 255.0) as u8)
}

/// Roughly how LED color `v` looks, for colors the app didn't send itself.
pub fn approx_screen(v: Rgb) -> Rgb {
    let light = v.map(|x| (x as f64 / 255.0).powf(LED_EXPONENT));
    let hi = light.iter().cloned().fold(0.0, f64::max);
    if hi <= 0.0 {
        return [0; 3];
    }
    let lin = [light[0] / GAINS[0], light[1] / GAINS[1], light[2] / GAINS[2]];
    let top = lin.iter().cloned().fold(0.0, f64::max);
    lin.map(|x| (255.0 * (x / top * hi).powf(1.0 / SCREEN_GAMMA)).round().clamp(0.0, 255.0) as u8)
}

thread_local! {
    static MEMORY: RefCell<Option<BTreeMap<Rgb, Rgb>>> = const { RefCell::new(None) };
}

fn memory_path() -> std::path::PathBuf {
    gtk::glib::user_config_dir().join("fnky60").join("led-colors.json")
}

fn with_memory<T>(f: impl FnOnce(&mut BTreeMap<Rgb, Rgb>) -> T) -> T {
    MEMORY.with(|m| {
        let mut m = m.borrow_mut();
        let map = m.get_or_insert_with(|| {
            let pairs: Vec<(Rgb, Rgb)> =
                std::fs::read_to_string(memory_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
            pairs.into_iter().collect()
        });
        f(map)
    })
}

/// The LED color for screen color `c`, remembered so it shows as `c` when read back.
pub fn led_for(c: Rgb) -> Rgb {
    let led = to_led(c);
    let changed = with_memory(|m| {
        if m.get(&led) == Some(&c) {
            return false;
        }
        if m.len() >= MEMORY_MAX
            && !m.contains_key(&led)
            && let Some(k) = m.keys().next().copied()
        {
            m.remove(&k);
        }
        m.insert(led, c);
        true
    });
    if changed && !cfg!(test) {
        let pairs: Vec<(Rgb, Rgb)> = with_memory(|m| m.iter().map(|(k, v)| (*k, *v)).collect());
        let path = memory_path();
        let saved = path.parent().map(std::fs::create_dir_all).transpose().and_then(|_| {
            std::fs::write(&path, serde_json::to_string(&pairs).unwrap_or_default())
        });
        if let Err(e) = saved {
            eprintln!("fnky60: couldn't save {}: {e}", path.display());
        }
    }
    led
}

/// How to show LED color `v`: the screen color sent for it, or a guess.
pub fn screen_for(v: Rgb) -> Rgb {
    with_memory(|m| m.get(&v).copied()).unwrap_or_else(|| approx_screen(v))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Rgb, b: Rgb, tol: i32) -> bool {
        a.iter().zip(b).all(|(x, y)| (*x as i32 - y as i32).abs() <= tol)
    }

    /// The colors matched by eye on the keyboard.
    #[test]
    fn matches_the_keyboard() {
        assert!(close(to_led([255, 255, 255]), [255, 72, 140], 12), "{:?}", to_led([255, 255, 255]));
        assert!(close(to_led([0xEE, 0xC1, 0xEB]), [255, 0, 120], 20), "{:?}", to_led([0xEE, 0xC1, 0xEB]));
        assert!(close(to_led([0xFF, 0xBE, 0x6F]), [255, 31, 0], 16), "{:?}", to_led([0xFF, 0xBE, 0x6F]));
        assert!(close(to_led([0x99, 0xC1, 0xF1]), [55, 75, 225], 16), "{:?}", to_led([0x99, 0xC1, 0xF1]));
        for pure in [[255, 0, 0], [0, 255, 0], [0, 0, 255], [0, 0, 0]] {
            assert_eq!(to_led(pure), pure);
        }
    }

    /// Full colors come back as themselves; the guess keeps the hue for others.
    #[test]
    fn guess_round_trips_full_colors() {
        for c in [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 0, 255], [0, 255, 255], [255, 255, 255]] {
            assert!(close(approx_screen(to_led(c)), c, 2), "{c:?} -> {:?} -> {:?}", to_led(c), approx_screen(to_led(c)));
        }
    }

    #[test]
    fn remembers_what_it_sent() {
        let pink = [0xEE, 0xC1, 0xEB];
        let led = led_for(pink);
        assert_eq!(screen_for(led), pink);
        // A color the app never sent gets a guess.
        assert_eq!(screen_for([0, 0, 255]), approx_screen([0, 0, 255]));
    }
}
