//! Calibration: the keyboard measures each switch at rest and fully pressed.
//!
//! Step 1 keeps every key released for a few seconds, step 2 records keys as they
//! are pressed all the way down. While calibrating, the app grabs the keyboard's
//! input devices, so the presses don't type or set off desktop shortcuts.

use std::fs::File;
use std::os::fd::AsRawFd;
use std::time::Duration;

/// How long all keys stay released in step 1.
pub const RELEASED_FOR: Duration = Duration::from_secs(3);
/// Step 2 finishes by itself after this long without a new key.
pub const IDLE_FINISH: Duration = Duration::from_secs(60);
/// A key counts as calibrated once its reading gets this far (same as the driver's CLI).
pub const PRESSED_AT: u16 = 300;

/// What the calibration dialog shows.
#[derive(Debug, Clone, PartialEq)]
pub enum CalState {
    /// Step 1: hands off, `secs_left` to go.
    Released { secs_left: u8 },
    /// Step 2: `done` of `total` keys are pressed all the way down.
    Pressed { done: Vec<u8>, total: usize, idle_finish_in: Option<u8> },
    /// Saved on the keyboard; `missing` are keys that weren't pressed.
    Finished { done: Vec<u8>, total: usize, missing: Vec<String> },
    /// Something went wrong; the keyboard was told to stop calibrating.
    Failed(String),
}

/// Exclusive hold on the keyboard's input devices; let go when dropped.
pub struct Grab {
    _held: Vec<File>,
}

impl Grab {
    /// Grab every /dev/input/event* node of the USB device vid:pid. Nodes that
    /// can't be opened are skipped; the result says how many are held.
    pub fn take(vid: u16, pid: u16) -> (Self, usize, usize) {
        // EVIOCGRAB = _IOW('E', 0x90, int)
        const EVIOCGRAB: libc::c_ulong = 0x4004_4590;
        let want = (format!("{vid:04x}"), format!("{pid:04x}"));
        let mut held = Vec::new();
        let mut found = 0;
        let Ok(dir) = std::fs::read_dir("/sys/class/input") else { return (Self { _held: held }, 0, 0) };
        for e in dir.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !name.starts_with("event") {
                continue;
            }
            let id = |f: &str| std::fs::read_to_string(e.path().join("device/id").join(f)).unwrap_or_default().trim().to_lowercase();
            if (id("vendor"), id("product")) != want {
                continue;
            }
            found += 1;
            let Ok(f) = File::open(format!("/dev/input/{name}")) else { continue };
            // SAFETY: EVIOCGRAB takes an int argument by value on an open evdev fd.
            if unsafe { libc::ioctl(f.as_raw_fd(), EVIOCGRAB as _, 1 as libc::c_int) } == 0 {
                held.push(f);
            }
        }
        let n = held.len();
        (Self { _held: held }, n, found)
    }
}

/// Matrix positions that have a real (magnetic) key.
pub fn real_keys(names: &[String], non_analog: impl Fn(usize) -> bool) -> Vec<u8> {
    names
        .iter()
        .enumerate()
        .filter(|(i, n)| !n.is_empty() && n.as_str() != "?" && !non_analog(*i) && *i < 256)
        .map(|(i, _)| i as u8)
        .collect()
}

/// Keys in `real` whose reading in `pages` (32 keys a page) has reached PRESSED_AT.
pub fn pressed(real: &[u8], pages: &[Vec<u16>]) -> Vec<u8> {
    real.iter()
        .copied()
        .filter(|&k| {
            let (p, i) = (k as usize / 32, k as usize % 32);
            pages.get(p).and_then(|v| v.get(i)).is_some_and(|&v| v >= PRESSED_AT && v != u16::MAX)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_only_named_analog_keys() {
        let names: Vec<String> = ["", "Esc", "?", "Tab", "Knob"].iter().map(|s| s.to_string()).collect();
        assert_eq!(real_keys(&names, |i| i == 4), vec![1, 3]);
    }

    #[test]
    fn pressed_reads_pages() {
        let mut p0 = vec![0u16; 32];
        p0[1] = 450;
        p0[3] = 299;
        let mut p1 = vec![0u16; 32];
        p1[1] = 300; // key 33
        p1[2] = u16::MAX; // no reading
        assert_eq!(pressed(&[1, 3, 33, 34, 70], &[p0, p1]), vec![1, 33]);
    }
}
