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

/// The keyboard's input devices (/dev/input/event*), opened to read key releases
/// and, when grabbed, to keep its presses from reaching the desktop. Closing them
/// (dropping this) lets go.
pub struct KeyDevices {
    files: Vec<File>,
    /// Event nodes of the keyboard that exist, opened or not.
    found: usize,
    grabbed: bool,
}

/// Why the keyboard's presses can't be kept from typing, and what to do about it.
pub const CANT_HOLD: &str = "This app can't hold the keyboard's input devices, so its key presses would still type \
    and set off shortcuts. Let it read them with\n  sudo usermod -aG input \"$USER\"\nand log in again.";

// EVIOCGRAB = _IOW('E', 0x90, int)
const EVIOCGRAB: libc::c_ulong = 0x4004_4590;

impl KeyDevices {
    /// Open every event node of the USB device vid:pid; the count says how many
    /// of the ones found could be opened.
    pub fn open(vid: u16, pid: u16) -> (Self, usize, usize) {
        use std::os::unix::fs::OpenOptionsExt;
        let want = (format!("{vid:04x}"), format!("{pid:04x}"));
        let mut files = Vec::new();
        let mut found = 0;
        if let Ok(dir) = std::fs::read_dir("/sys/class/input") {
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
                if let Ok(f) = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(format!("/dev/input/{name}")) {
                    files.push(f);
                }
            }
        }
        let n = files.len();
        (Self { files, found, grabbed: false }, n, found)
    }

    /// Every one of the keyboard's event nodes is open (and at least one exists).
    pub fn complete(&self) -> bool {
        self.found > 0 && self.files.len() == self.found
    }

    /// Take or give back exclusive use; true if every device followed. Taking it
    /// fails when some of the keyboard's devices couldn't be opened, or none exist.
    pub fn grab(&mut self, on: bool) -> bool {
        if on && !self.complete() {
            return false;
        }
        if self.grabbed == on {
            return true;
        }
        self.grabbed = on;
        let mut ok = true;
        for f in &self.files {
            // SAFETY: EVIOCGRAB takes an int argument by value on an open evdev fd.
            ok &= unsafe { libc::ioctl(f.as_raw_fd(), EVIOCGRAB as _, on as libc::c_int) } == 0;
        }
        ok
    }

    /// Key codes (evdev) released since the last call.
    pub fn releases(&mut self) -> Vec<u16> {
        use std::io::Read;
        const SIZE: usize = std::mem::size_of::<libc::input_event>();
        let mut out = Vec::new();
        let mut buf = [0u8; SIZE * 64];
        for mut f in &self.files {
            while let Ok(n) = f.read(&mut buf) {
                if n == 0 {
                    break;
                }
                for ev in buf[..n].as_chunks::<SIZE>().0 {
                    // SAFETY: the kernel writes whole input_event structs.
                    let ev: libc::input_event = unsafe { std::ptr::read_unaligned(ev.as_ptr().cast()) };
                    if ev.type_ == 1 && ev.value == 0 {
                        out.push(ev.code);
                    }
                }
            }
        }
        out
    }
}

/// Matrix positions whose key sends HID usage `hid` on the base or Fn layer.
pub fn positions_sending(base: &[[u8; 4]], fn_layer: &[[u8; 4]], hid: u8) -> Vec<u8> {
    let sends = |r: &[u8; 4]| r[0] == 0 && hid != 0 && r[1..].contains(&hid);
    (0..base.len().max(fn_layer.len()))
        .filter(|&i| base.get(i).is_some_and(sends) || fn_layer.get(i).is_some_and(sends))
        .filter(|&i| i < 256)
        .map(|i| i as u8)
        .collect()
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
    fn release_finds_the_key() {
        let base = [[0, 0, 0x29, 0], [10, 1, 0, 0], [0, 0xE0, 0x06, 0]];
        let fnl = [[0, 0, 0x35, 0], [0, 0, 0, 0], [0, 0, 0, 0]];
        assert_eq!(positions_sending(&base, &fnl, 0x29), vec![0]);
        assert_eq!(positions_sending(&base, &fnl, 0x35), vec![0]);
        assert_eq!(positions_sending(&base, &fnl, 0x06), vec![2]);
        assert_eq!(positions_sending(&base, &fnl, 0x01), Vec::<u8>::new());
    }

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
