//! Keyboard access on a dedicated thread.
//!
//! The UI never talks to the keyboard directly: it sends [`Cmd`]s and receives
//! [`Event`]s. Every write is followed by a fresh read, so the UI always shows
//! what the keyboard actually stored.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use monsgeek_keyboard::{
    Keyboard, KeyboardOptions, RyKeyboard, TravelDepth,
};
use monsgeek_transport::protocol::Profile;
use monsgeek_transport::{ChecksumType, FlowControlTransport, HidDiscovery, Transport, TransportType};
use serde::{Deserialize, Serialize};

/// The firmware needs a moment after a trigger-table write before it reads back correctly.
const MAGNETISM_SETTLE: Duration = Duration::from_millis(350);
/// Between Fn-layer writes. The keyboard saves the whole table on each one and
/// drops writes that come in meanwhile: 40 ms apart lost some, 150 ms none (FUN60,
/// 2027-01-02).
const FN_WRITE_GAP: Duration = Duration::from_millis(150);
/// Rounds of writing what didn't stick, then reading back.
const FN_WRITE_ROUNDS: usize = 4;
/// Restore passes: what didn't stick (dropped writes) is written again.
const RESTORE_PASSES: usize = 3;
/// After a color slot or macro upload, before the next write: back to back, uploads
/// were sometimes dropped.
const UPLOAD_SETTLE: Duration = Duration::from_millis(300);
/// How often to check that the keyboard is still there while idle.
const PING_EVERY: Duration = Duration::from_secs(3);
/// How often to retry while no keyboard is connected.
const RETRY_EVERY: Duration = Duration::from_secs(2);
/// After an automatic backup failed or missed parts, the next try.
const AUTO_BACKUP_RETRY: Duration = Duration::from_secs(5 * 60);
/// Automatic backup tries per keyboard, profile and day while the app runs.
const AUTO_BACKUP_TRIES: u8 = 3;

#[derive(Debug, Clone)]
pub enum Cmd {
    SetProfile(u8),
    SetRate(u16),
    SetLed(Led),
    SetDebounce(u8),
    SetOptions(Options),
    /// Raw travel value for every key.
    SetActuationAll(u16),
    SetReleaseAll(u16),
    SetRapidTriggerAll(bool),
    SetRtPressAll(u16),
    SetRtLiftAll(u16),
    /// Per-key actuation: (matrix position, raw travel).
    /// Set everything about some keys' triggers (actuation, release, Rapid Trigger).
    SetKeyTriggers(Vec<KeyTrigger>),
    /// Change one thing for some keys, on top of what the keyboard has then.
    EditKeys(Vec<u8>, KeyEdit),
    Depth(bool),
    /// Hold the keyboard's input devices so presses don't type (key travel view).
    GrabKeys(bool),
    Backup,
    /// Start calibrating (step 1: all keys released).
    CalibrateStart,
    /// Stop calibrating; the keyboard keeps what it measured so far.
    CalibrateFinish,
    /// Answered with `Event::Idle` once every command before it is done (self-tests).
    Ping,
    SetSleep(Sleep),
    /// Read a stored per-key color slot.
    LoadColors(u8),
    /// Write a stored per-key color slot (RGB per matrix position) and read it back.
    SaveColors { slot: u8, data: Vec<u8> },
    /// Read all macro slots.
    LoadMacros,
    /// Write one macro (no events clears it) and read it back.
    SaveMacro(Macro),
    /// Pair two matrix positions for Snap-Tap.
    SetSnapTap(u8, u8),
    ClearSnapTap(u8),
    /// List what restoring this backup would change, without writing.
    PlanRestore(Box<Snapshot>),
    Restore(Box<Snapshot>),
    FactoryReset,
    /// Only the backup a factory reset makes first (self-test).
    #[cfg(debug_assertions)]
    BackupAllProfiles,
    /// Assign an action (in the driver's text form, e.g. "Escape", "Mute") to a key.
    SetKey { pos: u8, layer: KeyLayer, action: String },
    /// Put a key back to what its keycap says.
    ResetKey { pos: u8, layer: KeyLayer },
    /// Run the command only while the keyboard is on this profile. For changes sent
    /// after a delay: the profile may have changed meanwhile, on the keyboard or in the app.
    OnProfile(u8, Box<Cmd>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyLayer {
    Base,
    Fn,
}

/// One key slot: the raw bytes the keyboard holds and their readable form.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeySlot {
    pub raw: [u8; 4],
    pub action: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Keymap {
    pub base: Vec<KeySlot>,
    pub fn_layer: Option<Vec<KeySlot>>,
}

#[derive(Debug, Clone)]
pub enum Event {
    Searching(String),
    Snapshot(Box<Snapshot>),
    /// A write finished and was read back.
    Saved(String),
    Error(String),
    Depth { pos: u8, mm: f32 },
    BackupSaved(PathBuf),
    Idle,
    Calibration(crate::calibrate::CalState),
    /// Macro slots as read from the keyboard (all of them, or the one just saved).
    Macros(Vec<Macro>),
    /// A stored color slot's contents, RGB per matrix position.
    Colors { slot: u8, data: Vec<u8> },
    /// Long operation progress, for a status line.
    Progress(String),
    RestorePlan { changes: Vec<String>, backup: Box<Snapshot> },
    /// The outcome of a long operation, too much for a toast: shown until dismissed.
    Report { heading: String, summary: String, details: Vec<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Led {
    pub mode: u8,
    pub brightness: u8,
    pub speed: u8,
    pub rgb: [u8; 3],
    pub dazzle: bool,
    /// Which stored color slot (0-4) is shown in mode 13.
    #[serde(default)]
    pub slot: u8,
}

/// One key event of a macro.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacroStep {
    /// HID usage code.
    pub code: u8,
    pub down: bool,
    /// Pause after this step, in ms.
    pub delay: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Macro {
    pub slot: u8,
    /// How many times one press plays it.
    pub repeat: u16,
    pub steps: Vec<MacroStep>,
}

/// Macro slots this app uses. The firmware saves 16 slots (saving to slot 16 or
/// higher overflows a buffer on the keyboard), and GET_MACRO reads slot N from where
/// slot 2N is saved (it steps 512 bytes per slot, saving and playback step 256), so
/// only even slots can be read back. See the driver's docs/bugs/get_macro_stride_bug.txt.
pub const MACRO_SLOTS: [u8; 8] = [0, 2, 4, 6, 8, 10, 12, 14];

/// How `Snapshot::macros` was read: MACRO_FORMAT reads each slot where it is saved;
/// older backups (0) read 50 slots with the firmware's doubled stride, so only their
/// slot 0 is right.
pub const MACRO_FORMAT: u8 = 2;

/// Bytes a macro may take on the keyboard: 4 pages of 56, the last 4 of them the
/// end marker, so a write never reaches past the slot's 256 bytes.
pub const MACRO_MAX_BYTES: usize = 4 * 56 - 4;

/// A macro as the keyboard stores it: repeat count, then each step as
/// [key, down flag | delay] (1-127 ms) or [key, down flag, delay lo, delay hi].
pub fn encode_macro(m: &Macro) -> Vec<u8> {
    let mut out = m.repeat.to_le_bytes().to_vec();
    for s in &m.steps {
        let down = if s.down { 0x80 } else { 0 };
        if (1..=127).contains(&s.delay) {
            out.extend([s.code, down | s.delay as u8]);
        } else {
            out.extend([s.code, down]);
            out.extend(s.delay.to_le_bytes());
        }
    }
    out
}

/// Write a macro like the vendor app: whole 56-byte pages, zero-filled, so the
/// macro always ends in zeros. (The driver sends the last page short, and the
/// keyboard then keeps old bytes from its buffer after it and plays on into them.)
fn write_macro(kb: &RyKeyboard, m: &Macro) -> Result<()> {
    use monsgeek_transport::command::SetMacroCommand;
    // Never write slot 16 or higher: that overflows a buffer on the keyboard.
    if !MACRO_SLOTS.contains(&m.slot) {
        return Err(anyhow!("macro slot {} isn't used by this app", m.slot));
    }
    let data = encode_macro(m);
    if data.len() > MACRO_MAX_BYTES {
        return Err(anyhow!("{} is too long for the keyboard ({} of {MACRO_MAX_BYTES} bytes); use fewer keys", macro_label(m.slot), data.len()));
    }
    let pages = (data.len() + 4).div_ceil(56);
    let mut buf = data;
    buf.resize(pages * 56, 0);
    for (page, chunk) in buf.chunks(56).enumerate() {
        let last = page + 1 == pages;
        let cmd = SetMacroCommand::new(m.slot, page as u8, last, chunk.to_vec()).map_err(|e| anyhow!("{e}"))?;
        kb.transport().send_with_delay(&cmd, if last { 100 } else { 30 })?;
    }
    Ok(())
}

/// "Macro 3" for slot 4: macros are numbered 1-8 over the usable slots.
pub fn macro_label(slot: u8) -> String {
    match MACRO_SLOTS.iter().position(|&s| s == slot) {
        Some(i) => format!("Macro {}", i + 1),
        None => format!("Macro slot {slot}"),
    }
}

/// LED mode that shows a stored per-key color slot.
pub const MODE_OWN_COLORS: u8 = 13;
/// Stored color slots on the keyboard.
pub const COLOR_SLOTS: u8 = 5;

impl Led {
    fn write(&self, kb: &RyKeyboard) -> Result<()> {
        kb.set_led_with_option(self.mode, self.brightness, self.speed, self.rgb[0], self.rgb[1], self.rgb[2], self.dazzle, self.slot)?;
        Ok(())
    }

    /// Whether the keyboard shows what `want` asked for (color and rainbow don't apply to mode 13).
    pub fn matches(&self, want: &Led) -> bool {
        let common = self.mode == want.mode && self.brightness == want.brightness && self.speed == want.speed;
        if want.mode == MODE_OWN_COLORS {
            common && self.slot == want.slot
        } else {
            common && self.dazzle == want.dazzle
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Options {
    pub os_mode: u8,
    pub fn_layer: u8,
    pub anti_mistouch: bool,
    pub rt_stability: u8,
    pub wasd_swap: bool,
}

impl From<KeyboardOptions> for Options {
    fn from(o: KeyboardOptions) -> Self {
        Self {
            os_mode: o.os_mode,
            fn_layer: o.fn_layer,
            anti_mistouch: o.anti_mistouch,
            rt_stability: o.rt_stability,
            wasd_swap: o.wasd_swap,
        }
    }
}

impl From<Options> for KeyboardOptions {
    fn from(o: Options) -> Self {
        Self {
            os_mode: o.os_mode,
            fn_layer: o.fn_layer,
            anti_mistouch: o.anti_mistouch,
            rt_stability: o.rt_stability,
            wasd_swap: o.wasd_swap,
        }
    }
}

/// One key's trigger settings, raw travel units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyTrigger {
    pub pos: u8,
    pub press: u16,
    pub lift: u16,
    /// Mode byte: base mode in the low bits, 0x80 = Rapid Trigger.
    pub mode: u8,
    pub rt_press: u16,
    pub rt_lift: u16,
}

pub const RT_FLAG: u8 = 0x80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEdit {
    Press(u16),
    Lift(u16),
    Rapid(bool),
    RtPress(u16),
    RtLift(u16),
    /// Take over another key's settings (keeping each key's own base mode).
    Like(KeyTrigger),
}

impl KeyEdit {
    pub fn apply(self, k: KeyTrigger) -> KeyTrigger {
        match self {
            KeyEdit::Press(v) => KeyTrigger { press: v, ..k },
            KeyEdit::Lift(v) => KeyTrigger { lift: v, ..k },
            KeyEdit::Rapid(on) => k.with_rapid(on),
            KeyEdit::RtPress(v) => KeyTrigger { rt_press: v, ..k },
            KeyEdit::RtLift(v) => KeyTrigger { rt_lift: v, ..k },
            KeyEdit::Like(o) => KeyTrigger { press: o.press, lift: o.lift, rt_press: o.rt_press, rt_lift: o.rt_lift, ..k }.with_rapid(o.rapid()),
        }
    }
}

impl KeyTrigger {
    pub fn rapid(&self) -> bool {
        self.mode & RT_FLAG != 0
    }
    pub fn with_rapid(mut self, on: bool) -> Self {
        if on { self.mode |= RT_FLAG } else { self.mode &= !RT_FLAG }
        self
    }
}

impl Triggers {
    pub fn key(&self, pos: u8) -> Option<KeyTrigger> {
        let i = pos as usize;
        Some(KeyTrigger {
            pos,
            press: *self.press.get(i)?,
            lift: *self.lift.get(i)?,
            mode: self.modes.get(i).copied().unwrap_or(0),
            rt_press: *self.rt_press.get(i)?,
            rt_lift: *self.rt_lift.get(i)?,
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Triggers {
    pub press: Vec<u16>,
    pub lift: Vec<u16>,
    pub rt_press: Vec<u16>,
    pub rt_lift: Vec<u16>,
    pub modes: Vec<u8>,
    pub bottom_deadzone: Vec<u16>,
    pub top_deadzone: Vec<u16>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sleep {
    pub idle_bt: u16,
    pub idle_24g: u16,
    pub deep_bt: u16,
    pub deep_24g: u16,
}

/// Everything the app reads from the keyboard. Also the backup file format.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub model: String,
    pub device_id: Option<u32>,
    pub vid: u16,
    pub pid: u16,
    pub firmware: u16,
    pub connection: String,
    pub profile: u8,
    pub polling_rate: u16,
    pub polling_rates: Vec<u16>,
    pub led: Option<Led>,
    pub debounce: Option<u8>,
    pub options: Option<Options>,
    pub sleep: Option<Sleep>,
    /// Raw travel units per millimetre.
    pub precision_factor: f64,
    pub triggers: Option<Triggers>,
    /// Name of each matrix position ("" where there is no key).
    pub key_names: Vec<String>,
    pub battery: Option<u8>,
    #[serde(default)]
    pub keymap: Option<Keymap>,
    /// Snap-Tap partner per matrix position (0xFF = none).
    #[serde(default)]
    pub snaptap: Option<Vec<u8>>,
    /// The 5 stored color slots; only read for backups and restores.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colors: Option<Vec<Vec<u8>>>,
    /// The macro slots (MACRO_SLOTS); only read for backups and restores.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macros: Option<Vec<Macro>>,
    /// See MACRO_FORMAT.
    #[serde(default)]
    pub macro_format: u8,
    /// In a backup file: the parts it doesn't have in full (see missing_parts), so
    /// restoring it can't put them back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
}

impl Snapshot {
    pub fn firmware_label(&self) -> String {
        format!("v{:x}", self.firmware)
    }
    pub fn mm(&self, raw: u16) -> f64 {
        raw as f64 / self.precision_factor
    }
    pub fn raw(&self, mm: f64) -> u16 {
        (mm * self.precision_factor).round().clamp(0.0, u16::MAX as f64) as u16
    }
    pub fn slot(&self, pos: u8, layer: KeyLayer) -> Option<&KeySlot> {
        let km = self.keymap.as_ref()?;
        match layer {
            KeyLayer::Base => km.base.get(pos as usize),
            KeyLayer::Fn => km.fn_layer.as_ref()?.get(pos as usize),
        }
    }
}

/// What a key sends when it is at its keycap's default, in the driver's text form.
/// Base-layer keys that work as Fn (hold for the Fn layer).
pub fn fn_keys(s: &Snapshot) -> Vec<u8> {
    use iot_driver::key_action::KeyAction;
    let Some(km) = &s.keymap else { return Vec::new() };
    km.base
        .iter()
        .enumerate()
        .filter(|(i, k)| {
            s.key_names.get(*i).is_some_and(|n| !n.is_empty()) && KeyAction::from_config_bytes(k.raw) == KeyAction::Fn
        })
        .map(|(i, _)| i as u8)
        .collect()
}

/// Whether setting base-layer key `pos` to `action` still leaves at least one Fn key.
/// Without one the Fn layer (and its profile, Bluetooth and lighting keys) can't be reached.
pub fn keeps_fn(s: &Snapshot, pos: u8, action: &str) -> bool {
    use iot_driver::key_action::KeyAction;
    if action.parse::<KeyAction>().is_ok_and(|a| a == KeyAction::Fn) {
        return true;
    }
    fn_keys(s).iter().any(|&p| p != pos)
}

/// Whether writing `raw` to base-layer `pos` of `base` (raw slots) leaves no Fn key.
pub fn removes_last_fn(base: &[[u8; 4]], named: &[bool], pos: u8, raw: [u8; 4]) -> bool {
    use iot_driver::key_action::KeyAction;
    let is_fn = |r: [u8; 4]| KeyAction::from_config_bytes(r) == KeyAction::Fn;
    !is_fn(raw) && !base.iter().enumerate().any(|(i, &r)| i != pos as usize && named.get(i) == Some(&true) && is_fn(r))
}

pub const LAST_FN_KEY: &str = "At least one key has to stay Fn, or the Fn layer can't be reached. Make another key Fn first.";

pub fn default_action(key_name: &str, layer: KeyLayer) -> Option<String> {
    use iot_driver::key_action::KeyAction;
    match layer {
        KeyLayer::Fn => Some(KeyAction::Disabled.to_string()),
        KeyLayer::Base if key_name == "Fn" => Some(KeyAction::Fn.to_string()),
        KeyLayer::Base => iot_driver::protocol::hid::key_code_from_name(key_name)
            .filter(|c| c.get() != 0)
            .map(|c| KeyAction::Key(c).to_string()),
    }
}

fn slots(bytes: &[u8], count: usize) -> Vec<KeySlot> {
    use iot_driver::key_action::KeyAction;
    bytes
        .chunks_exact(4)
        .take(count)
        .map(|c| {
            let raw = [c[0], c[1], c[2], c[3]];
            KeySlot { raw, action: KeyAction::from_config_bytes(raw).to_string() }
        })
        .collect()
}

pub fn spawn(events: async_channel::Sender<Event>) -> Sender<Cmd> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("fnky60-device".into())
        .spawn(move || Worker::new(events).run(rx))
        .expect("start device thread");
    tx
}

struct Worker {
    events: async_channel::Sender<Event>,
    kb: Option<RyKeyboard>,
    snap: Option<Snapshot>,
    rates: Vec<u16>,
    depth: bool,
    /// Automatic backups of this run, per keyboard, profile and day.
    auto: std::collections::HashMap<AutoKey, AutoState>,
    cal: Option<Calibrating>,
    /// The keyboard's input devices while key travel is shown.
    keys: Option<crate::calibrate::KeyDevices>,
    /// FNKY60_DEPTH_LOG: start time of the travel log.
    depth_log: Option<Instant>,
    /// Raw travel units per mm, read once when the keyboard connects. A later read
    /// that fails must not switch the scale (the driver's default is 10x off).
    precision: f64,
}

/// A calibration in progress.
struct Calibrating {
    /// Step 1 ends at this time; None once step 2 (pressing) has started.
    released_until: Option<Instant>,
    real: Vec<u8>,
    names: Vec<String>,
    done: std::collections::BTreeSet<u8>,
    last_new: Instant,
    last_sent: Option<crate::calibrate::CalState>,
    _grab: crate::calibrate::KeyDevices,
    // Debug log (FNKY60_CAL_LOG): positions already reported, and timing.
    seen: std::collections::BTreeSet<u8>,
    started: Instant,
    last_log: Instant,
}

/// The active profile, once two answers in a row agree. Shortly after a large write
/// (a color slot) the FUN60 can answer with another profile (seen: profile 1 instead
/// of 2, once, 170 ms after the write); writes that trusted it went to that profile.
fn stable_profile(kb: &RyKeyboard) -> Result<Profile> {
    let mut last = kb.get_profile()?;
    for _ in 0..6 {
        std::thread::sleep(Duration::from_millis(40));
        let now = kb.get_profile()?;
        if now == last {
            return Ok(now);
        }
        last = now;
    }
    Err(anyhow!("the keyboard keeps giving different profiles"))
}

/// Problems of write_fn_keys that aren't about the profile being written.
#[derive(Debug)]
enum FnWriteError {
    /// The profile lent for the write didn't get its Fn layer back.
    OtherProfile(String),
    /// The keyboard may be left on another profile: nothing more may be written.
    WrongProfile(String),
}

impl std::fmt::Display for FnWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OtherProfile(m) | Self::WrongProfile(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for FnWriteError {}

/// What to tell the user when no keyboard could be opened. Empty when there is
/// simply none: the page already says to plug it in.
fn search_failed(e: &monsgeek_transport::TransportError) -> String {
    use monsgeek_transport::TransportError as E;
    match e {
        E::DeviceNotFound(_) => String::new(),
        E::HidPermissionDenied(_) => "A keyboard is there, but fnky60 isn't allowed to open it. Add the udev rule from the README, then plug it in again.".into(),
        other => format!("A keyboard is there, but it couldn't be opened: {other}."),
    }
}

impl Worker {
    fn new(events: async_channel::Sender<Event>) -> Self {
        Self {
            events,
            kb: None,
            snap: None,
            rates: Vec::new(),
            depth: false,
            auto: Default::default(),
            cal: None,
            keys: None,
            depth_log: None,
            precision: 0.0,
        }
    }

    fn cal_send(&mut self, st: crate::calibrate::CalState) {
        if let Some(c) = self.cal.as_mut() {
            if c.last_sent.as_ref() == Some(&st) {
                return;
            }
            c.last_sent = Some(st.clone());
        }
        self.send(Event::Calibration(st));
    }

    fn calibrate_start(&mut self) -> Result<()> {
        use crate::calibrate::*;
        if self.cal.is_some() {
            return Ok(());
        }
        self.stop_depth();
        let names = self.snap.as_ref().map(|s| s.key_names.clone()).ok_or_else(|| anyhow!("not connected"))?;
        let kb = self.kb()?;
        let real = real_keys(&names, |i| kb.is_non_analog(i));
        if real.is_empty() {
            return Err(anyhow!("the key layout of this keyboard is unknown, so calibration can't follow the keys"));
        }
        let info = kb.transport().device_info().clone();
        let (mut grab, held, found) = KeyDevices::open(info.vid, info.pid);
        // The dialog promises the presses don't type: without every device held
        // they would reach the desktop (Super, Print, window shortcuts), so don't start.
        if !grab.grab(true) {
            eprintln!("fnky60: calibration: could open {held} of the keyboard's {found} input devices, or not grab them");
            return Err(anyhow!(CANT_HOLD));
        }
        kb.calibrate_min(true).context("starting calibration")?;
        let now = Instant::now();
        self.cal = Some(Calibrating {
            released_until: Some(now + RELEASED_FOR),
            real,
            names,
            done: Default::default(),
            last_new: now,
            last_sent: None,
            _grab: grab,
            seen: Default::default(),
            started: now,
            last_log: now,
        });
        self.cal_send(CalState::Released { secs_left: RELEASED_FOR.as_secs() as u8 });
        Ok(())
    }

    /// One step of a running calibration: called about 10 times a second.
    fn calibrate_tick(&mut self) {
        use crate::calibrate::*;
        let Some(c) = self.cal.as_ref() else { return };
        let Some(kb) = self.kb.as_ref() else { return };
        if let Some(until) = c.released_until {
            let left = until.saturating_duration_since(Instant::now());
            if !left.is_zero() {
                let secs = left.as_secs_f64().ceil() as u8;
                self.cal_send(CalState::Released { secs_left: secs });
                return;
            }
            let _ = kb.calibrate_min(false);
            if let Err(e) = kb.calibrate_max(true) {
                self.calibrate_stop(Some(format!("Couldn't start step 2: {e}")));
                return;
            }
            let c = self.cal.as_mut().unwrap();
            c.released_until = None;
            c.last_new = Instant::now();
            let total = c.real.len();
            self.cal_send(CalState::Pressed { done: Vec::new(), total, idle_finish_in: None });
            return;
        }
        let pages = (kb.matrix_positions() as usize).div_ceil(32) as u8;
        let mut vals = Vec::new();
        for p in 0..pages {
            vals.push(kb.get_calibration_progress(p).unwrap_or_default());
        }
        let c = self.cal.as_mut().unwrap();
        if std::env::var_os("FNKY60_CAL_LOG").is_some() {
            let t = c.started.elapsed().as_secs_f32();
            for (p, page) in vals.iter().enumerate() {
                for (i, &v) in page.iter().enumerate() {
                    let k = p * 32 + i;
                    let known = k < 256 && c.real.contains(&(k as u8));
                    if v >= PRESSED_AT && v != u16::MAX && k < 256 && c.seen.insert(k as u8) {
                        let name = c.names.get(k).map(|s| s.as_str()).unwrap_or("");
                        eprintln!("cal {t:6.1}s: position {k} ({}) reached {v}", if known { name } else { "NOT A KNOWN KEY" });
                    }
                }
            }
            if c.last_log.elapsed() >= Duration::from_secs(2) {
                c.last_log = Instant::now();
                let left: Vec<String> = c.real.iter().filter(|k| !c.done.contains(k)).map(|&k| {
                    let v = vals.get(k as usize / 32).and_then(|p| p.get(k as usize % 32)).copied();
                    format!("{}({k})={v:?}", c.names[k as usize])
                }).collect();
                let lens: Vec<usize> = vals.iter().map(|p| p.len()).collect();
                eprintln!("cal {t:6.1}s: page lengths {lens:?}; not done: {}", left.join(" "));
            }
        }
        let before = c.done.len();
        c.done.extend(pressed(&c.real, &vals));
        if c.done.len() > before {
            c.last_new = Instant::now();
        }
        let idle = c.last_new.elapsed();
        let total = c.real.len();
        if c.done.len() >= total || idle >= IDLE_FINISH {
            self.calibrate_stop(None);
            return;
        }
        let done: Vec<u8> = c.done.iter().copied().collect();
        let idle_finish_in = (idle >= IDLE_FINISH / 2).then(|| (IDLE_FINISH - idle).as_secs() as u8);
        self.cal_send(CalState::Pressed { done, total, idle_finish_in });
    }

    /// End the calibration; the keyboard saves what it measured.
    fn calibrate_stop(&mut self, failed: Option<String>) {
        use crate::calibrate::*;
        let Some(c) = self.cal.take() else { return };
        if let Some(kb) = self.kb.as_ref() {
            // The keyboard can be slow to answer while calibrating: retry.
            if c.released_until.is_none() {
                for _ in 0..5 {
                    if kb.calibrate_max(false).is_ok() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            let _ = kb.calibrate_min(false);
            // Time to store the calibration in flash.
            std::thread::sleep(Duration::from_millis(300));
        }
        // Let go of the keys only after the keyboard is back to normal.
        drop(c._grab);
        let st = match failed {
            Some(e) => CalState::Failed(e),
            None => {
                let missing = c.real.iter().filter(|k| !c.done.contains(k)).map(|&k| c.names[k as usize].clone()).collect();
                let done = if c.released_until.is_some() { Vec::new() } else { c.done.iter().copied().collect() };
                CalState::Finished { done, total: c.real.len(), missing }
            }
        };
        self.send(Event::Calibration(st));
    }

    fn send(&self, ev: Event) {
        let _ = self.events.send_blocking(ev);
    }

    fn run(mut self, rx: Receiver<Cmd>) {
        let mut last_ping = Instant::now();
        // None until the first search: that one is always shown, even with no reason.
        let mut last_reason: Option<String> = None;
        loop {
            if self.kb.is_none() {
                match self.connect() {
                    Ok(()) => {
                        last_reason = None;
                        if let Err(e) = self.refresh() {
                            self.drop_keyboard(format!("{e:#}"));
                        } else {
                            self.auto_backup();
                        }
                    }
                    Err(e) => {
                        let reason = format!("{e:#}");
                        if last_reason.as_ref() != Some(&reason) {
                            self.send(Event::Searching(reason.clone()));
                            last_reason = Some(reason);
                        }
                        // Answer commands until the next try: nothing can be done without a keyboard.
                        let next_try = Instant::now() + RETRY_EVERY;
                        loop {
                            match rx.recv_timeout(next_try.saturating_duration_since(Instant::now())) {
                                Ok(cmd) => self.without_keyboard(cmd),
                                Err(RecvTimeoutError::Timeout) => break,
                                Err(RecvTimeoutError::Disconnected) => return,
                            }
                        }
                        continue;
                    }
                }
            }

            let wait = if self.depth {
                Duration::from_millis(1)
            } else if self.cal.is_some() {
                Duration::from_millis(100)
            } else {
                PING_EVERY
            };
            match rx.recv_timeout(wait) {
                Ok(cmd) => {
                    let cmd = match cmd {
                        Cmd::CalibrateStart | Cmd::CalibrateFinish | Cmd::Ping => cmd,
                        _ if self.cal.is_some() => {
                            self.send(Event::Error("Finish the calibration first".into()));
                            continue;
                        }
                        _ => cmd,
                    };
                    let heading = match &cmd {
                        Cmd::Restore(_) => Some("Restore failed"),
                        Cmd::FactoryReset => Some("Factory reset failed"),
                        Cmd::Backup => Some("Backup failed"),
                        _ => None,
                    };
                    if let Err(e) = self.handle(cmd) {
                        self.send(match heading {
                            Some(h) => Event::Report { heading: h.into(), summary: format!("{e:#}"), details: Vec::new() },
                            None => Event::Error(format!("{e:#}")),
                        });
                        self.check_alive();
                        // The pages still show the value the keyboard didn't take: show
                        // what it has instead.
                        if self.kb.is_some()
                            && self.cal.is_none()
                            && let Err(e) = self.refresh()
                        {
                            eprintln!("fnky60: reading back after an error: {e:#}");
                        }
                    }
                    last_ping = Instant::now();
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.stop_depth();
                    self.calibrate_stop(Some("The app was closed".into()));
                    return;
                }
                Err(RecvTimeoutError::Timeout) => {
                    if self.depth {
                        self.pump_depth();
                    }
                    if self.cal.is_some() {
                        self.calibrate_tick();
                        last_ping = Instant::now();
                    } else if last_ping.elapsed() >= PING_EVERY {
                        last_ping = Instant::now();
                        self.ping();
                        // A profile switched to, a retry that is due, or a new day.
                        if !self.depth {
                            self.auto_backup();
                        }
                    }
                }
            }
        }
    }

    /// A command that came while no keyboard is connected. Anything the UI waits on
    /// gets an answer, so no dialog stays stuck.
    fn without_keyboard(&self, cmd: Cmd) {
        use crate::calibrate::CalState;
        match cmd {
            Cmd::CalibrateStart => self.send(Event::Calibration(CalState::Failed(
                "The keyboard isn't connected. Plug it in and try again.".into(),
            ))),
            Cmd::Ping => self.send(Event::Idle),
            // Nothing to stop or show; the pages read again when the keyboard is back.
            Cmd::CalibrateFinish | Cmd::GrabKeys(_) | Cmd::Depth(_) | Cmd::LoadColors(_) | Cmd::LoadMacros => {}
            _ => self.send(Event::Error("The keyboard isn't connected, so that wasn't done".into())),
        }
    }

    fn kb(&self) -> Result<&RyKeyboard> {
        self.kb.as_ref().ok_or_else(|| anyhow!("keyboard not connected"))
    }

    fn drop_keyboard(&mut self, reason: String) {
        if let Some(c) = self.cal.take() {
            drop(c);
            self.send(Event::Calibration(crate::calibrate::CalState::Failed("The keyboard went away during calibration. Plug it back in and calibrate again.".into())));
        }
        self.keys = None;
        self.kb = None;
        self.snap = None;
        self.depth = false;
        self.send(Event::Searching(reason));
    }

    fn check_alive(&mut self) {
        let alive = self.kb.as_ref().is_some_and(|kb| kb.get_profile().is_ok());
        if !alive {
            self.drop_keyboard("The keyboard stopped answering.".into());
        }
    }

    /// Notice unplugging, and profile switches made on the keyboard itself.
    fn ping(&mut self) {
        let Some(kb) = self.kb.as_ref() else { return };
        match kb.get_profile() {
            Ok(p) => {
                // A different answer is checked again first (see stable_profile).
                let moved = self.snap.as_ref().is_some_and(|s| s.profile != p.get());
                if moved && stable_profile(kb).is_ok_and(|q| self.snap.as_ref().is_some_and(|s| s.profile != q.get())) {
                    if let Err(e) = self.refresh() {
                        self.send(Event::Error(format!("{e:#}")));
                    }
                }
            }
            Err(_) => self.drop_keyboard("The keyboard was unplugged.".into()),
        }
    }

    fn connect(&mut self) -> Result<()> {
        // (search_failed says why it couldn't; nothing at all when there's no keyboard.)
        let discovery = HidDiscovery::new();
        let transport = discovery.open_preferred().map_err(|e| anyhow!(search_failed(&e)))?;
        let flow = Arc::new(FlowControlTransport::new(transport));
        let info = flow.device_info().clone();
        let (vid, pid) = (info.vid, info.pid);

        let device_id = flow
            .query_command(iot_driver::protocol::cmd::GET_USB_VERSION, &[], ChecksumType::Bit7)
            .ok()
            .filter(|r| r.len() >= 5 && r[0] == iot_driver::protocol::cmd::GET_USB_VERSION)
            .map(|r| u32::from_le_bytes([r[1], r[2], r[3], r[4]]) as i32);

        let db_key_count = iot_driver::devices::key_count_with_id(device_id, vid, pid);
        let has_magnetism = iot_driver::devices::has_magnetism_with_id(device_id, vid, pid);
        let device_info = iot_driver::devices::get_device_info_with_id(device_id, vid, pid);
        let protocol = monsgeek_transport::protocol::ProtocolFamily::detect(
            device_info.as_ref().map(|d| d.name.as_str()),
            pid,
        );
        let registry = iot_driver::profile_registry();
        let matrix = device_id.and_then(|id| registry.get_device_matrix(vid, pid, id));
        let key_count = iot_driver::device_loader::scan_extent(db_key_count, matrix);

        let mut kb = RyKeyboard::new(flow, key_count, has_magnetism, protocol);
        self.rates = device_id
            .and_then(|id| registry.get_device_info_by_id_and_usb(id, vid, pid))
            .map(|d| d.polling_rates().to_vec())
            .unwrap_or_default();
        kb.set_polling_rates(self.rates.clone());
        if let Some(mut names) = registry.resolve_matrix_key_names(device_id, vid, pid) {
            fix_key_names(device_id, &mut names);
            kb.set_matrix_key_names(names);
        }
        if let Some(m) = matrix {
            kb.set_matrix_defaults(m.matrix.clone());
        }
        let profile = stable_profile(&kb).context("keyboard did not answer")?;
        kb.set_active_profile(profile);
        self.precision = kb.get_precision().context("reading the key travel precision")?.factor();
        self.kb = Some(kb);
        Ok(())
    }

    fn read_snapshot(&self) -> Result<Snapshot> {
        let kb = self.kb()?;
        let info = kb.transport().device_info().clone();
        let device_id = kb.get_device_id().ok();
        let model = iot_driver::devices::get_device_info_with_id(
            device_id.map(|d| d as i32),
            info.vid,
            info.pid,
        )
        .map(|d| d.display_name)
        .unwrap_or_else(|| "MonsGeek keyboard".into());
        let connection = match info.transport_type {
            TransportType::HidDongle => "2.4 GHz receiver",
            TransportType::Bluetooth => "Bluetooth",
            _ => "USB cable",
        };
        let profile = stable_profile(kb)?.get();
        kb.set_active_profile(Profile::try_from(profile).unwrap_or_default());
        let led = kb.get_led_params().ok().map(|p| Led {
            mode: p.mode as u8,
            brightness: p.brightness,
            speed: p.speed,
            rgb: [p.color.r, p.color.g, p.color.b],
            dazzle: (p.direction & 0x0F) == monsgeek_keyboard::led::DAZZLE_ON,
            slot: if p.mode as u8 == MODE_OWN_COLORS { p.direction >> 4 } else { 0 },
        });
        let sleep = kb.get_sleep_time().ok().map(|s| Sleep {
            idle_bt: s.idle_bt,
            idle_24g: s.idle_24g,
            deep_bt: s.deep_bt,
            deep_24g: s.deep_24g,
        });
        let triggers = kb.get_all_triggers().ok().map(|t| Triggers {
            press: t.press_travel,
            lift: t.lift_travel,
            rt_press: t.rt_press,
            rt_lift: t.rt_lift,
            modes: t.key_modes,
            bottom_deadzone: t.bottom_deadzone,
            top_deadzone: t.top_deadzone,
        });
        let key_names: Vec<String> = (0..kb.matrix_size()).map(|i| kb.matrix_key_name(i).to_string()).collect();
        let kprofile = kb.active_profile();
        let count = key_names.len();
        let keymap = kb
            .get_keymatrix(kprofile, monsgeek_transport::protocol::KeymatrixLayer::BASE, 8)
            .ok()
            .map(|base| Keymap {
                base: slots(&base, count),
                // The app writes the Fn table for Windows (sys 0), so read that one.
                fn_layer: kb.get_fn_keymatrix(kprofile, 0, 8).ok().map(|f| slots(&f, count)),
            });
        Ok(Snapshot {
            model,
            device_id,
            vid: info.vid,
            pid: info.pid,
            firmware: kb.get_version().map(|v| v.raw).unwrap_or(0),
            connection: connection.into(),
            profile,
            polling_rate: kb.get_polling_rate().unwrap_or(0),
            polling_rates: self.rates.clone(),
            led,
            debounce: kb.get_debounce().ok(),
            options: kb.get_kb_options().ok().map(Options::from),
            sleep,
            precision_factor: self.precision,
            triggers,
            key_names,
            battery: if kb.is_dongle() { kb.get_battery().ok().map(|b| b.level) } else { None },
            keymap,
            snaptap: kb.get_snaptap_binds().ok(),
            colors: None,
            macros: None,
            macro_format: MACRO_FORMAT,
            missing: Vec::new(),
        })
    }

    fn refresh(&mut self) -> Result<()> {
        let snap = self.read_snapshot()?;
        self.snap = Some(snap.clone());
        self.send(Event::Snapshot(Box::new(snap)));
        Ok(())
    }

    /// Re-read after a write and report what the keyboard stored.
    fn verify(&mut self, what: &str, ok: impl Fn(&Snapshot) -> bool) -> Result<()> {
        self.refresh()?;
        let stored = self.snap.as_ref().is_some_and(ok);
        if stored {
            self.send(Event::Saved(format!("{what} saved on the keyboard")));
        } else {
            self.send(Event::Error(format!("The keyboard didn't keep the new {what}")));
        }
        Ok(())
    }

    fn handle(&mut self, cmd: Cmd) -> Result<()> {
        match cmd {
            Cmd::OnProfile(p, cmd) => {
                let live = stable_profile(self.kb()?)?.get();
                // Edits are made on top of the last snapshot: it must be this profile's.
                if self.snap.as_ref().is_none_or(|s| s.profile != live) {
                    self.refresh()?;
                }
                if live != p {
                    return Err(anyhow!(
                        "The keyboard is on profile {} now, so a change meant for profile {} wasn't made",
                        live + 1,
                        p + 1
                    ));
                }
                self.handle(*cmd)
            }
            Cmd::SetProfile(p) => {
                let profile = Profile::try_from(p).map_err(|_| anyhow!("bad profile {p}"))?;
                self.kb()?.set_profile(profile)?;
                // Switching profiles reloads the trigger table from flash.
                std::thread::sleep(MAGNETISM_SETTLE);
                self.verify("profile", |s| s.profile == p)
            }
            Cmd::SetRate(hz) => {
                self.kb()?.set_polling_rate(hz)?;
                self.verify("polling rate", |s| s.polling_rate == hz)
            }
            Cmd::SetLed(led) => {
                led.write(self.kb()?)?;
                self.verify("lighting", |s| s.led.is_some_and(|l| l.matches(&led)))
            }
            Cmd::LoadMacros => {
                let mut out = Vec::new();
                for (i, &slot) in MACRO_SLOTS.iter().enumerate() {
                    self.send(Event::Progress(format!("Reading macro {}/{}…", i + 1, MACRO_SLOTS.len())));
                    match self.read_macro(slot) {
                        Ok(m) => out.push(m),
                        Err(e) => {
                            // An empty list tells the Macros page the read failed.
                            self.send(Event::Progress(String::new()));
                            self.send(Event::Macros(Vec::new()));
                            return Err(e.context("reading the macros"));
                        }
                    }
                }
                self.send(Event::Progress(String::new()));
                self.send(Event::Macros(out));
                Ok(())
            }
            Cmd::SaveMacro(m) => {
                // Never write slot 16 or higher: that overflows a buffer on the keyboard.
                if !MACRO_SLOTS.contains(&m.slot) {
                    return Err(anyhow!("macro slot {} isn't used by this app", m.slot));
                }
                let debug = std::env::var_os("FNKY60_DEBUG").is_some();
                if debug {
                    eprintln!("macro-save: slot {} repeat {} steps {:?}", m.slot, m.repeat, m.steps.iter().map(|s| (s.code, s.down, s.delay)).collect::<Vec<_>>());
                }
                write_macro(self.kb()?, &m)?;
                std::thread::sleep(Duration::from_millis(100));
                let back = self.read_macro(m.slot)?;
                if debug {
                    eprintln!("macro-save: read back repeat {} steps {:?}", back.repeat, back.steps.iter().map(|s| (s.code, s.down, s.delay)).collect::<Vec<_>>());
                }
                let same = back.steps == m.steps && (m.steps.is_empty() || back.repeat == m.repeat);
                if same {
                    self.send(Event::Saved(if m.steps.is_empty() {
                        format!("{} deleted", macro_label(m.slot))
                    } else {
                        format!("{} saved on the keyboard", macro_label(m.slot))
                    }));
                } else {
                    eprintln!("fnky60: macro {} wrote {m:?}, read {back:?}", m.slot);
                    self.send(Event::Error(format!("{} reads back different", macro_label(m.slot))));
                }
                self.send(Event::Macros(vec![back]));
                Ok(())
            }
            Cmd::LoadColors(slot) => {
                let data = self.kb()?.download_userpic(slot)?;
                self.send(Event::Colors { slot, data });
                Ok(())
            }
            Cmd::SaveColors { slot, data } => {
                self.kb()?.upload_userpic(slot, &data)?;
                std::thread::sleep(Duration::from_millis(100));
                let back = self.kb()?.download_userpic(slot)?;
                let n = data.len().min(back.len());
                if back[..n] == data[..n] {
                    self.send(Event::Saved(format!("Colors saved in slot {}", slot + 1)));
                } else {
                    self.send(Event::Error(format!("Slot {} reads back different colors", slot + 1)));
                }
                self.send(Event::Colors { slot, data: back });
                Ok(())
            }
            Cmd::SetDebounce(ms) => {
                self.kb()?.set_debounce(ms)?;
                self.verify("debounce", |s| s.debounce == Some(ms))
            }
            Cmd::SetOptions(o) => {
                self.kb()?.set_kb_options(&o.into())?;
                self.verify("setting", |s| s.options == Some(o))
            }
            Cmd::SetActuationAll(raw) => {
                self.kb()?.set_actuation_all(TravelDepth::from_raw(raw))?;
                std::thread::sleep(MAGNETISM_SETTLE);
                self.verify("actuation point", |s| all_named(s, |t, i| t.press.get(i) == Some(&raw)))
            }
            Cmd::SetReleaseAll(raw) => {
                self.kb()?.set_release_all(TravelDepth::from_raw(raw))?;
                std::thread::sleep(MAGNETISM_SETTLE);
                self.verify("release point", |s| all_named(s, |t, i| t.lift.get(i) == Some(&raw)))
            }
            Cmd::SetRapidTriggerAll(on) => {
                // The keyboard ignores whole-table writes of key modes (the driver's
                // set_rapid_trigger_all), so this goes key by key like per-key edits.
                let s = self.snap.as_ref().ok_or_else(|| anyhow!("not connected"))?;
                let trig = s.triggers.clone().ok_or_else(|| anyhow!("trigger settings not loaded"))?;
                let want: Vec<KeyTrigger> = s
                    .key_names
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| !n.is_empty())
                    .filter_map(|(i, _)| trig.key(i as u8))
                    .map(|k| k.with_rapid(on))
                    .collect();
                self.write_triggers(&want)?;
                self.verify("Rapid Trigger setting", |s| {
                    all_named(s, |t, i| t.modes.get(i).is_some_and(|m| (m & 0x80 != 0) == on))
                })
            }
            Cmd::SetRtPressAll(raw) => {
                self.kb()?.set_rt_press_all(TravelDepth::from_raw(raw))?;
                std::thread::sleep(MAGNETISM_SETTLE);
                self.verify("Rapid Trigger press distance", |s| {
                    all_named(s, |t, i| t.rt_press.get(i) == Some(&raw))
                })
            }
            Cmd::SetRtLiftAll(raw) => {
                self.kb()?.set_rt_lift_all(TravelDepth::from_raw(raw))?;
                std::thread::sleep(MAGNETISM_SETTLE);
                self.verify("Rapid Trigger release distance", |s| {
                    all_named(s, |t, i| t.rt_lift.get(i) == Some(&raw))
                })
            }
            Cmd::EditKeys(keys, edit) => {
                let trig = self.snap.as_ref().and_then(|s| s.triggers.clone()).ok_or_else(|| anyhow!("trigger settings not loaded"))?;
                let want: Vec<KeyTrigger> = keys.iter().filter_map(|&p| trig.key(p)).map(|k| edit.apply(k)).collect();
                self.write_triggers(&want)?;
                self.verify("key settings", |s| {
                    s.triggers.as_ref().is_some_and(|t| want.iter().all(|k| t.key(k.pos) == Some(*k)))
                })
            }
            Cmd::SetKeyTriggers(keys) => {
                self.write_triggers(&keys)?;
                self.verify("key settings", |s| {
                    s.triggers.as_ref().is_some_and(|t| keys.iter().all(|k| t.key(k.pos) == Some(*k)))
                })
            }
            Cmd::Depth(on) => {
                if on && !self.depth {
                    self.kb()?.start_magnetism_report()?;
                    self.depth = true;
                    // Key releases tell when a key is back up: its last travel report can get lost.
                    let info = self.kb()?.transport().device_info().clone();
                    let keys = crate::calibrate::KeyDevices::open(info.vid, info.pid).0;
                    if !keys.complete() {
                        self.send(Event::Error(format!("Key travel works, but this keyboard still types while it's shown. {}", crate::calibrate::CANT_HOLD)));
                    }
                    self.keys = Some(keys);
                } else if !on {
                    self.stop_depth();
                }
                Ok(())
            }
            Cmd::Ping => {
                self.send(Event::Idle);
                Ok(())
            }
            Cmd::GrabKeys(on) => {
                if let Some(k) = self.keys.as_mut() {
                    if !k.grab(on) {
                        eprintln!("fnky60: key travel: couldn't grab all of the keyboard's input devices");
                        // Incomplete sets were reported when key travel started.
                        if on && k.complete() {
                            self.send(Event::Error("Couldn't hold the keyboard's input devices: its keys still type".into()));
                        }
                    }
                }
                Ok(())
            }
            Cmd::CalibrateStart => {
                let r = self.calibrate_start();
                if let Err(e) = &r {
                    self.send(Event::Calibration(crate::calibrate::CalState::Failed(format!("{e:#}"))));
                }
                r
            }
            Cmd::CalibrateFinish => {
                self.calibrate_stop(None);
                Ok(())
            }
            Cmd::Backup => {
                self.backup();
                Ok(())
            }
            Cmd::SetKey { pos, layer, action } => self.set_key(pos, layer, &action),
            Cmd::SetSleep(sl) => {
                self.kb()?.set_sleep_time(&monsgeek_keyboard::SleepTimeSettings {
                    idle_bt: sl.idle_bt,
                    idle_24g: sl.idle_24g,
                    deep_bt: sl.deep_bt,
                    deep_24g: sl.deep_24g,
                })?;
                self.verify("sleep timers", |s| s.sleep == Some(sl))
            }
            Cmd::SetSnapTap(a, b) => {
                // Leave no half-pairs behind: clear old partners first.
                let old: Vec<(u8, u8)> = self.snap.as_ref().map(snaptap_pairs).unwrap_or_default();
                for (x, y) in old {
                    if [a, b].iter().any(|k| *k == x || *k == y) && (x, y) != (a.min(b), a.max(b)) {
                        self.kb()?.clear_snaptap(x)?;
                        std::thread::sleep(MAGNETISM_SETTLE);
                    }
                }
                self.kb()?.set_snaptap_pair(a, b)?;
                std::thread::sleep(MAGNETISM_SETTLE);
                self.verify("Snap-Tap pair", |s| {
                    s.snaptap.as_ref().is_some_and(|v| v.get(a as usize) == Some(&b) && v.get(b as usize) == Some(&a))
                })
            }
            Cmd::ClearSnapTap(k) => {
                self.kb()?.clear_snaptap(k)?;
                std::thread::sleep(MAGNETISM_SETTLE);
                self.verify("Snap-Tap pair removal", |s| {
                    s.snaptap.as_ref().is_some_and(|v| v.get(k as usize) == Some(&0xFF))
                })
            }
            Cmd::PlanRestore(backup) => {
                self.refresh()?;
                let cur = self.snap.as_ref().ok_or_else(|| anyhow!("not connected"))?;
                // Checked before anything switches profiles.
                if !crate::restore::same_keyboard(cur, &backup) {
                    return Err(anyhow!(crate::restore::OTHER_KEYBOARD));
                }
                let home = cur.profile;
                // A backup of another profile is compared with that profile, as restoring
                // switches there first; then the keyboard goes back to the profile it was on.
                let other = backup.profile != home;
                let planned = (|| -> Result<Vec<String>> {
                    if other {
                        self.switch_profile(backup.profile)?;
                    }
                    let cur = self.snap.clone().ok_or_else(|| anyhow!("not connected"))?;
                    if cur.profile != backup.profile {
                        return Err(anyhow!("The keyboard didn't switch to profile {}, the backup's profile", backup.profile + 1));
                    }
                    let cur = self.with_extras(cur, &backup);
                    Ok(crate::restore::plan(&cur, &backup).into_iter().map(|c| c.describe(&cur)).collect())
                })();
                // Back to the profile it was on, however far the above got (a failed
                // switch may still have switched), and checked that it is there.
                if other {
                    let back = self.switch_profile(home).and_then(|_| Ok(stable_profile(self.kb()?)?.get()));
                    if !matches!(back, Ok(p) if p == home) {
                        let why = match back {
                            Ok(p) => format!("it is on profile {}", p + 1),
                            Err(e) => format!("{e:#}"),
                        };
                        return Err(anyhow!(
                            "Comparing the backup needed profile {}, and the keyboard didn't go back to profile {} afterwards ({why}). Switch back on the Overview page.",
                            backup.profile + 1,
                            home + 1
                        ));
                    }
                }
                let mut changes = planned?;
                if other {
                    changes.insert(0, format!("Switch to profile {} (the backup's profile)", backup.profile + 1));
                }
                self.send(Event::RestorePlan { changes, backup });
                Ok(())
            }
            Cmd::Restore(backup) => self.restore(&backup),
            Cmd::FactoryReset => {
                // The dialog promises a backup first: no backup, no reset. The reset wipes
                // every profile, so every profile is backed up.
                let paths = self.backup_all_profiles().map_err(|e| anyhow!("Backup failed, so the keyboard was not reset: {e:#}"))?;
                if let Some(p) = paths.first() {
                    self.send(Event::BackupSaved(p.clone()));
                }
                self.send(Event::Progress("Resetting the keyboard…".into()));
                self.kb()?.reset()?;
                std::thread::sleep(Duration::from_secs(3));
                // The keyboard may re-enumerate; reconnect from scratch.
                self.drop_keyboard("Reconnecting after the factory reset…".into());
                self.send(Event::Saved(format!("Factory reset done. The backup has one file per profile ({}).", paths.len())));
                Ok(())
            }
            #[cfg(debug_assertions)]
            Cmd::BackupAllProfiles => {
                let paths = self.backup_all_profiles()?;
                eprintln!("self-test: backed up {} profiles: {paths:?}", paths.len());
                self.send(Event::Saved(format!("{} profile backups saved", paths.len())));
                Ok(())
            }
            Cmd::ResetKey { pos, layer } => {
                let name = self.snap.as_ref().and_then(|s| s.key_names.get(pos as usize).cloned()).unwrap_or_default();
                let action = default_action(&name, layer)
                    .ok_or_else(|| anyhow!("{name} has no plain key to go back to"))?;
                self.set_key(pos, layer, &action)
            }
        }
    }

    fn set_key(&mut self, pos: u8, layer: KeyLayer, action: &str) -> Result<()> {
        use iot_driver::key_action::KeyAction;
        use monsgeek_transport::protocol::{Layer, MatrixPos};
        let name = self.snap.as_ref().and_then(|s| s.key_names.get(pos as usize).cloned()).unwrap_or_default();
        if name.is_empty() {
            return Err(anyhow!("matrix position {pos} has no key"));
        }
        // Any key may be remapped, the Fn key too, as long as one key stays Fn.
        if layer == KeyLayer::Base {
            let s = self.snap.as_ref().ok_or_else(|| anyhow!("not connected"))?;
            if s.keymap.is_none() {
                return Err(anyhow!("The key table couldn't be read, so the Fn check can't be made"));
            }
            if !keeps_fn(s, pos, action) {
                return Err(anyhow!(LAST_FN_KEY));
            }
        }
        let act: KeyAction = action.parse().map_err(|e| anyhow!("{e}"))?;
        let want = act.to_config_bytes();
        let l = match layer {
            KeyLayer::Base => Layer::Base,
            KeyLayer::Fn => Layer::Fn,
        };
        let before = self.snap.as_ref().and_then(|s| s.keymap.clone());
        match layer {
            KeyLayer::Base => iot_driver::keymap::set_key(self.kb()?, MatrixPos::new(pos), l, &act)?,
            KeyLayer::Fn => {
                // write_fn_keys switches to `p`: it has to be where the keyboard is now,
                // not where the last snapshot saw it.
                let shown = self.snap.as_ref().map(|s| s.profile).ok_or_else(|| anyhow!("not connected"))?;
                let p = stable_profile(self.kb()?)?.get();
                if p != shown {
                    self.refresh()?;
                    return Err(anyhow!("The keyboard is on profile {} now, so nothing was changed. Try again.", p + 1));
                }
                self.write_fn_keys(p, &[(pos, want)])?
            }
        }
        self.verify("key", |s| {
            s.slot(pos, layer).is_some_and(|k| KeyAction::from_config_bytes(k.raw) == KeyAction::from_config_bytes(want))
        })?;
        // Guard: a key write must not touch any other key, on either layer.
        if let (Some(before), Some(after)) = (before, self.snap.as_ref().and_then(|s| s.keymap.clone())) {
            let names = self.snap.as_ref().map(|s| s.key_names.clone()).unwrap_or_default();
            let mut changed = Vec::new();
            let mut compare = |a: &[KeySlot], b: &[KeySlot], lname: &str, this: KeyLayer| {
                for (i, (x, y)) in a.iter().zip(b).enumerate() {
                    if x.raw != y.raw && !(i == pos as usize && this == layer) {
                        changed.push(format!("{lname} {}: {} → {}", names.get(i).map_or("?", |n| n.as_str()), x.action, y.action));
                    }
                }
            };
            compare(&before.base, &after.base, "base", KeyLayer::Base);
            if let (Some(a), Some(b)) = (&before.fn_layer, &after.fn_layer) {
                compare(a, b, "Fn", KeyLayer::Fn);
            }
            if !changed.is_empty() {
                let msg = format!("Other keys changed too: {}", changed.join(", "));
                eprintln!("fnky60: {msg}");
                self.send(Event::Error(msg));
            }
        }
        Ok(())
    }

    fn switch_profile(&mut self, p: u8) -> Result<()> {
        let profile = Profile::try_from(p).map_err(|_| anyhow!("bad profile {p}"))?;
        self.kb()?.set_profile(profile)?;
        std::thread::sleep(MAGNETISM_SETTLE);
        self.refresh()
    }

    /// The active profile's base layer as the keyboard has it, one entry per matrix position.
    fn base_table(&self) -> Result<Vec<[u8; 4]>> {
        let kb = self.kb()?;
        let bytes = kb.get_keymatrix(kb.active_profile(), monsgeek_transport::protocol::KeymatrixLayer::BASE, 8)?;
        Ok(bytes.as_chunks::<4>().0.to_vec())
    }

    /// The Fn table (Windows) of profile `p`, one entry per matrix position.
    fn fn_table(&self, p: u8) -> Result<Vec<[u8; 4]>> {
        let profile = Profile::try_from(p).map_err(|_| anyhow!("bad profile {p}"))?;
        let bytes = self.kb()?.get_fn_keymatrix(profile, 0, 8)?;
        Ok(bytes.as_chunks::<4>().0.to_vec())
    }

    /// Write Fn table `want` into profile `p` (the active one or not), a key at a
    /// time, until it reads back so. Returns what the table is now.
    fn sync_fn_table(&mut self, p: u8, want: &[[u8; 4]]) -> Result<Vec<[u8; 4]>> {
        let profile = Profile::try_from(p).map_err(|_| anyhow!("bad profile {p}"))?;
        let mut now = self.fn_table(p)?;
        for _ in 0..FN_WRITE_ROUNDS {
            let todo: Vec<usize> = (0..want.len()).filter(|&i| now.get(i) != want.get(i)).collect();
            if todo.is_empty() {
                break;
            }
            for i in todo {
                self.kb()?.set_fn_config(profile, i as u8, want[i])?;
                std::thread::sleep(FN_WRITE_GAP);
            }
            std::thread::sleep(FN_WRITE_GAP * 2);
            now = self.fn_table(p)?;
        }
        Ok(now)
    }

    /// Set Fn-layer keys of the active profile, so that they stick and nothing else
    /// changes. What the FUN60 does (2027-01-02): an Fn write saves the keyboard's
    /// write buffer with the one key changed, not the profile's own table. On profile
    /// 1 that is its table, so writes add up; on profiles 2–4 it is profile 1's table,
    /// undoing the profile's other Fn keys; right after a color slot or macro upload it
    /// is that data, and the table fills with garbage. So: switch to the profile first
    /// (that brings the buffer back to profile 1's table), and on profiles 2–4 put the
    /// wanted table into profile 1, copy it over with one write, and give profile 1
    /// its own table back.
    /// `p` is the active profile, as the caller knows it (not asked again here).
    fn write_fn_keys(&mut self, p: u8, keys: &[(u8, [u8; 4])]) -> Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        let here = Profile::try_from(p).map_err(|_| anyhow!("bad profile {p}"))?;
        // Never right after an upload (see above): switching again clears the buffer.
        self.kb()?.set_profile(here)?;
        std::thread::sleep(MAGNETISM_SETTLE);
        self.kb()?.set_active_profile(here);
        let before = self.fn_table(p)?;
        let mut want = before.clone();
        for &(pos, raw) in keys {
            if let Some(slot) = want.get_mut(pos as usize) {
                *slot = raw;
            }
        }
        let written: Vec<usize> = keys.iter().map(|k| k.0 as usize).collect();
        // Once, just these keys: whether other keys change tells the two problems apart.
        for &(pos, raw) in keys {
            self.kb()?.set_fn_config(here, pos, raw)?;
            std::thread::sleep(FN_WRITE_GAP);
        }
        std::thread::sleep(FN_WRITE_GAP * 2);
        let now = self.fn_table(p)?;
        if now == want {
            return Ok(());
        }
        let untouched = |t: &[[u8; 4]]| (0..now.len()).filter(|i| !written.contains(i)).all(|i| t.get(i) == now.get(i));
        if untouched(&before) {
            // Only dropped writes: write them again.
            let now = self.sync_fn_table(p, &want)?;
            let left = (0..want.len()).filter(|&i| now.get(i) != want.get(i)).count();
            return if left == 0 { Ok(()) } else { Err(anyhow!("{left} Fn-layer key(s) didn't stick")) };
        }
        // Other keys changed: they came from another profile's table. Profile 1 first
        // (the one seen doing this), then any other that matches.
        let mut sources = Vec::new();
        for o in (0..Profile::COUNT).filter(|&o| o != p) {
            let t = self.fn_table(o)?;
            if untouched(&t) {
                sources.push((o, t));
            }
        }
        let go = |w: &Self, to: Profile| -> Result<()> {
            w.kb()?.set_profile(to)?;
            std::thread::sleep(MAGNETISM_SETTLE);
            w.kb()?.set_active_profile(to);
            Ok(())
        };
        let (pos, raw) = keys[0];
        for (src, saved) in sources {
            let there = Profile::try_from(src).map_err(|_| anyhow!("bad profile {src}"))?;
            self.send(Event::Progress(format!("Writing the Fn layer through profile {}…", src + 1)));
            // Nothing has changed on `src` before this switch, so failing here is plain.
            go(self, there)?;
            // From here on `src` is changed: whatever fails, it gets its table back and
            // the keyboard goes back to `here` before anything is returned.
            let copied: Result<Vec<[u8; 4]>> = match self.sync_fn_table(src, &want) {
                Err(e) => Err(e),
                Ok(t) if t != want => Err(anyhow!("profile {} didn't take the table", src + 1)),
                Ok(_) => go(self, here).and_then(|_| {
                    // One write brings the whole table over.
                    self.kb()?.set_fn_config(here, pos, raw)?;
                    std::thread::sleep(FN_WRITE_GAP * 2);
                    self.fn_table(p)
                }),
            };
            let back = go(self, there).and_then(|_| self.sync_fn_table(src, &saved));
            if let Err(e) = go(self, here) {
                return Err(FnWriteError::WrongProfile(format!(
                    "couldn't switch back to profile {} after writing the Fn layer through profile {} ({e:#}). Check both profiles' Fn layers, and restore profile {}'s backup if it changed",
                    p + 1,
                    src + 1,
                    src + 1
                ))
                .into());
            }
            match back {
                Ok(t) if t == saved => {}
                _ => {
                    return Err(FnWriteError::OtherProfile(format!(
                        "profile {}'s Fn layer didn't go back as it was: restore its backup",
                        src + 1
                    ))
                    .into());
                }
            }
            if copied.is_ok_and(|t| t == want) {
                return Ok(());
            }
        }
        Err(anyhow!("the Fn layer didn't stick (the keyboard saved another profile's Fn keys with it)"))
    }

    fn restore(&mut self, backup: &Snapshot) -> Result<()> {
        use crate::restore::Change;
        use iot_driver::key_action::KeyAction;
        use monsgeek_transport::protocol::{Layer, MatrixPos};
        // Nothing is switched or written for another keyboard's backup.
        if let Some(cur) = &self.snap {
            if !crate::restore::same_keyboard(cur, backup) {
                return Err(anyhow!(crate::restore::OTHER_KEYBOARD));
            }
        }
        // Profile first: everything else belongs to the active profile.
        if let Some(cur) = &self.snap {
            if cur.profile != backup.profile {
                self.send(Event::Progress(format!("Switching to profile {}…", backup.profile + 1)));
                let p = Profile::try_from(backup.profile).map_err(|_| anyhow!("bad profile"))?;
                self.kb()?.set_profile(p)?;
                std::thread::sleep(MAGNETISM_SETTLE);
            }
        }
        self.refresh()?;
        let cur = self.snap.clone().ok_or_else(|| anyhow!("not connected"))?;
        // Everything below goes to the active profile: never into the wrong one.
        if cur.profile != backup.profile {
            return Err(anyhow!(
                "The keyboard didn't switch to profile {} (it is on profile {}), so nothing was restored",
                backup.profile + 1,
                cur.profile + 1
            ));
        }
        let mut cur = self.with_extras(cur, backup);
        let mut changes = crate::restore::plan(&cur, backup);
        let total = changes.len();
        let named: Vec<bool> = cur.key_names.iter().map(|n| !n.is_empty()).collect();
        // Problems of the last pass, and of changes no pass can make.
        let mut failed = Vec::new();
        let mut never = Vec::new();
        // Writes the keyboard dropped are made again, in up to RESTORE_PASSES passes.
        for pass in 0..RESTORE_PASSES {
            failed.clear();
            // The base layer as it is on the keyboard while restoring, so no write can
            // remove the last Fn key. Read again from the keyboard before any write that
            // takes Fn off a key (see below).
            let mut base_now: Vec<[u8; 4]> = cur.keymap.as_ref().map(|k| k.base.iter().map(|s| s.raw).collect()).unwrap_or_default();
            // Fn-layer keys go in together, first: not after a color slot or macro
            // upload (see write_fn_keys).
            let fn_keys: Vec<(u8, [u8; 4])> = changes
                .iter()
                .filter_map(|c| match c {
                    Change::Key { pos, layer: KeyLayer::Fn, raw } => Some((*pos, *raw)),
                    _ => None,
                })
                .collect();
            if !fn_keys.is_empty() {
                self.send(Event::Progress(format!("Restoring the Fn layer ({} key{})…", fn_keys.len(), if fn_keys.len() == 1 { "" } else { "s" })));
                if let Err(e) = self.write_fn_keys(backup.profile, &fn_keys) {
                    match e.downcast_ref::<FnWriteError>() {
                        // Nothing more is written when the keyboard may be on another profile.
                        Some(FnWriteError::WrongProfile(_)) => return Err(e),
                        // About another profile: a later pass doesn't make it right.
                        Some(FnWriteError::OtherProfile(_)) => never.push(format!("Fn layer: {e:#}")),
                        None => failed.push(format!("Fn layer: {e:#}")),
                    }
                }
            }
            for (n, ch) in changes.iter().enumerate() {
                if matches!(ch, Change::Key { layer: KeyLayer::Fn, .. }) {
                    continue;
                }
                let step = if pass == 0 { "Restoring" } else { "Restoring again" };
                self.send(Event::Progress(format!("{step} {}/{}: {}", n + 1, changes.len(), ch.describe(&cur))));
                let mut last_fn = None;
                if let Change::Key { pos, layer: KeyLayer::Base, raw } = ch {
                    // Taking Fn off a key: first read what the keyboard has. A write that
                    // made another key Fn reports success even when the keyboard dropped
                    // it, so only a key that reads back as Fn counts.
                    let is_fn = |r: [u8; 4]| KeyAction::from_config_bytes(r) == KeyAction::Fn;
                    if base_now.get(*pos as usize).is_some_and(|&r| is_fn(r)) && !is_fn(*raw) {
                        match self.base_table() {
                            Ok(t) => base_now = t,
                            Err(e) => last_fn = Some(format!("skipped, couldn't check that another key is Fn ({e:#})")),
                        }
                    }
                    if last_fn.is_none() && removes_last_fn(&base_now, &named, *pos, *raw) {
                        last_fn = Some("skipped, it would leave no Fn key".into());
                    }
                }
                let triggers = if let Some(why) = last_fn {
                    Some(Err(anyhow!(why)))
                } else if let Change::Triggers(keys) = ch {
                    Some(self.write_triggers(keys))
                } else {
                    None
                };
                let kb = self.kb()?;
                let r: Result<()> = triggers.unwrap_or_else(|| (|| {
                    match ch {
                        Change::Profile(_) => {}
                        Change::Led(l) => l.write(kb)?,
                        Change::Rate(hz) => kb.set_polling_rate(*hz)?,
                        Change::Debounce(ms) => kb.set_debounce(*ms)?,
                        Change::Options(o) => kb.set_kb_options(&(*o).into())?,
                        Change::Sleep(sl) => kb.set_sleep_time(&monsgeek_keyboard::SleepTimeSettings {
                            idle_bt: sl.idle_bt,
                            idle_24g: sl.idle_24g,
                            deep_bt: sl.deep_bt,
                            deep_24g: sl.deep_24g,
                        })?,
                        Change::Triggers(_) => {} // written below, it needs the whole device
                        Change::Key { pos, raw, .. } => {
                            iot_driver::keymap::set_key(kb, MatrixPos::new(*pos), Layer::Base, &KeyAction::from_config_bytes(*raw))?;
                        }
                        Change::SnapTapClear(k) => kb.clear_snaptap(*k)?,
                        Change::SnapTapPair(a, b) => kb.set_snaptap_pair(*a, *b)?,
                        Change::ColorSlot { slot, data } => kb.upload_userpic(*slot, data)?,
                        Change::Macro(m) => write_macro(kb, m)?,
                        Change::NotRestorable(_) => return Err(anyhow!("can't be restored by this app")),
                        // Counted after the restore, when it is read again.
                        Change::Unreadable(_) => {}
                    }
                    Ok(())
                })());
                if let (Ok(()), Change::Key { pos, layer: KeyLayer::Base, raw }) = (&r, ch) {
                    if let Some(slot) = base_now.get_mut(*pos as usize) {
                        *slot = *raw;
                    }
                }
                if ch.touches_magnetism() {
                    std::thread::sleep(Duration::from_millis(60));
                }
                if matches!(ch, Change::ColorSlot { .. } | Change::Macro(_)) {
                    std::thread::sleep(UPLOAD_SETTLE);
                }
                if let Err(e) = r {
                    let problem = format!("{}: {e:#}", ch.describe(&cur));
                    if matches!(ch, Change::NotRestorable(_)) { never.push(problem) } else { failed.push(problem) }
                }
            }
            std::thread::sleep(MAGNETISM_SETTLE);
            self.refresh()?;
            let now = self.snap.clone().ok_or_else(|| anyhow!("not connected"))?;
            cur = self.with_extras(now, backup);
            changes = crate::restore::plan(&cur, backup)
                .into_iter()
                .filter(|c| !matches!(c, Change::NotRestorable(_) | Change::Unreadable(_)))
                .collect();
            if changes.is_empty() {
                break;
            }
        }
        failed.append(&mut never);
        let now = cur;
        let left: Vec<Change> = crate::restore::plan(&now, backup)
            .into_iter()
            .filter(|c| !matches!(c, Change::NotRestorable(_)))
            .collect();
        // Parts that still can't be read aren't known to be restored: name them.
        for c in left.iter().filter(|c| matches!(c, Change::Unreadable(_))) {
            failed.push(c.describe(&now));
        }
        let left = left.iter().filter(|c| !matches!(c, Change::Unreadable(_))).count();
        // The Key colors and Macros pages show what they read earlier: send the new state.
        if let Some(colors) = &now.colors {
            for (slot, data) in colors.iter().enumerate() {
                self.send(Event::Colors { slot: slot as u8, data: data.clone() });
            }
        }
        if let Some(m) = &now.macros {
            self.send(Event::Macros(m.clone()));
        }
        if failed.is_empty() && left == 0 {
            self.send(Event::Saved(format!("Backup restored ({total} change{})", if total == 1 { "" } else { "s" })));
        } else {
            if !failed.is_empty() {
                eprintln!("fnky60: restore failures: {failed:?}");
            }
            // What still differs, as the keyboard has it now, after the problems.
            let mut details = failed;
            details.extend(
                crate::restore::plan(&now, backup)
                    .iter()
                    .filter(|c| !matches!(c, Change::NotRestorable(_) | Change::Unreadable(_)))
                    .map(|c| format!("Still different: {}", c.describe(&now))),
            );
            self.send(Event::Report {
                heading: "Restore didn't finish".into(),
                summary: format!(
                    "Not all of the backup's {total} change{} could be made. These are the problems, and what still differs from the backup. Restoring the same backup again tries only what is left.",
                    if total == 1 { "" } else { "s" },
                ),
                details,
            });
        }
        Ok(())
    }

    fn stop_depth(&mut self) {
        self.keys = None;
        if self.depth {
            self.depth = false;
            if let Some(kb) = self.kb.as_ref() {
                let _ = kb.stop_magnetism_report();
            }
        }
    }

    fn pump_depth(&mut self) {
        let Some(kb) = self.kb.as_ref() else { return };
        let factor = self.snap.as_ref().map_or(100.0, |s| s.precision_factor);
        // Read everything that is waiting, for up to ~15 ms.
        let start = Instant::now();
        let log = std::env::var_os("FNKY60_DEPTH_LOG").is_some();
        if log && self.depth_log.is_none() {
            self.depth_log = Some(start);
        }
        let mut n = 0;
        while start.elapsed() < Duration::from_millis(15) {
            match kb.read_key_depth(5, factor) {
                Ok(Some(ev)) => {
                    n += 1;
                    if let (true, Some(t0)) = (log, self.depth_log) {
                        eprintln!("depth {:8.3} pos {:3} raw {:4}", t0.elapsed().as_secs_f64(), ev.key_index, ev.depth_raw);
                    }
                    let _ = self.events.send_blocking(Event::Depth { pos: ev.key_index, mm: ev.depth_mm });
                }
                Ok(None) => break,
                Err(_) => break,
            }
        }
        if log && n > 0 && start.elapsed() >= Duration::from_millis(15) {
            eprintln!("depth: still reading after 15 ms ({n} reports)");
        }
        let released = self.keys.as_mut().map(|k| k.releases()).unwrap_or_default();
        if !released.is_empty() {
            let slots = |l: Option<&Vec<KeySlot>>| l.map(|v| v.iter().map(|s| s.raw).collect::<Vec<_>>()).unwrap_or_default();
            let km = self.snap.as_ref().and_then(|s| s.keymap.as_ref());
            let (base, fnl) = (slots(km.map(|k| &k.base)), slots(km.and_then(|k| k.fn_layer.as_ref())));
            for code in released {
                let Some(hid) = crate::macros::evdev_to_hid(code as u32) else { continue };
                for pos in crate::calibrate::positions_sending(&base, &fnl, hid) {
                    if log {
                        eprintln!("depth: key up (evdev {code}) -> pos {pos} back to 0");
                    }
                    self.send(Event::Depth { pos, mm: 0.0 });
                }
            }
        }
    }

    /// Write per-key trigger settings: only values that differ from the snapshot.
    /// A table with few changes gets per-key writes, one with many a whole-table write.
    /// Only the last write commits to flash.
    fn write_triggers(&mut self, want: &[KeyTrigger]) -> Result<()> {
        use monsgeek_transport::command::{SetMultiMagnetismCommand, SetMultiMagnetismHeader};
        use monsgeek_transport::protocol::magnetism as mag;
        const PER_KEY_MAX: usize = 8;

        enum Write {
            Key(u8, u8, Vec<u8>),
            Table(u8, Vec<u16>),
        }
        let trig = self
            .snap
            .as_ref()
            .and_then(|s| s.triggers.clone())
            .ok_or_else(|| anyhow!("trigger settings not loaded"))?;
        let force_table = cfg!(debug_assertions) && std::env::var_os("FNKY60_TABLE_WRITES").is_some();
        let mut writes = Vec::new();
        for (sub, table, get) in [
            (mag::PRESS_TRAVEL, &trig.press, (|k: &KeyTrigger| k.press) as fn(&KeyTrigger) -> u16),
            (mag::LIFT_TRAVEL, &trig.lift, |k| k.lift),
            (mag::RT_PRESS, &trig.rt_press, |k| k.rt_press),
            (mag::RT_LIFT, &trig.rt_lift, |k| k.rt_lift),
        ] {
            let mut values = table.clone();
            let mut changed = Vec::new();
            for k in want {
                let i = k.pos as usize;
                if i < values.len() && values[i] != get(k) {
                    values[i] = get(k);
                    changed.push((k.pos, get(k)));
                }
            }
            if changed.is_empty() {
                continue;
            }
            if changed.len() > PER_KEY_MAX || force_table {
                writes.push(Write::Table(sub, values));
            } else {
                for (pos, v) in changed {
                    writes.push(Write::Key(sub, pos, v.to_le_bytes().to_vec()));
                }
            }
        }
        for k in want {
            if trig.modes.get(k.pos as usize).is_some_and(|&m| m != k.mode) {
                writes.push(Write::Key(mag::KEY_MODE, k.pos, vec![k.mode]));
            }
        }

        let kb = self.kb()?;
        let tr = kb.transport();
        let n = writes.len();
        for (w, write) in writes.into_iter().enumerate() {
            let last = w + 1 == n;
            match write {
                Write::Key(sub, pos, payload) => {
                    let cmd = SetMultiMagnetismCommand { header: SetMultiMagnetismHeader::per_key(sub, pos, last), payload };
                    tr.send_with_delay(&cmd, if last { 250 } else { 30 })?;
                }
                Write::Table(sub, values) => {
                    let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
                    let pages = bytes.len().div_ceil(56);
                    for (page, chunk) in bytes.chunks(56).enumerate() {
                        let commit = last && page + 1 == pages;
                        let cmd = SetMultiMagnetismCommand {
                            header: SetMultiMagnetismHeader::paged(sub, page as u8, commit),
                            payload: chunk.to_vec(),
                        };
                        tr.send_with_delay(&cmd, if commit { 250 } else { 30 })?;
                    }
                }
            }
        }
        if n > 0 {
            std::thread::sleep(MAGNETISM_SETTLE);
        }
        Ok(())
    }

    fn read_macro(&self, slot: u8) -> Result<Macro> {
        if !MACRO_SLOTS.contains(&slot) {
            return Err(anyhow!("macro slot {slot} can't be read back"));
        }
        // The firmware reads index N from where slot 2N is saved.
        let s = monsgeek_transport::protocol::MacroSlot::try_from(slot / 2).map_err(|_| anyhow!("bad macro slot"))?;
        let raw = self.kb()?.get_macro(s)?;
        let (repeat, events) = monsgeek_keyboard::parse_macro_events(&raw);
        Ok(Macro {
            slot,
            repeat,
            steps: events.iter().map(|e| MacroStep { code: e.keycode, down: e.is_down, delay: e.delay_ms }).collect(),
        })
    }

    fn read_macros(&self) -> Result<Vec<Macro>> {
        MACRO_SLOTS.iter().map(|&s| self.read_macro(s)).collect()
    }

    /// The extras (colors, macros) that normal snapshots leave out, when `backup` has them.
    fn with_extras(&self, mut cur: Snapshot, backup: &Snapshot) -> Snapshot {
        if backup.colors.is_some() {
            cur.colors = self.read_colors().ok();
        }
        if backup.macros.is_some() {
            cur.macros = self.read_macros().ok();
            cur.macro_format = MACRO_FORMAT;
        }
        cur
    }

    fn read_colors(&self) -> Result<Vec<Vec<u8>>> {
        let kb = self.kb()?;
        (0..COLOR_SLOTS).map(|s| Ok(kb.download_userpic(s)?)).collect()
    }

    /// "Back up now": the whole profile, or an error.
    fn backup(&mut self) {
        match self.backup_file(false) {
            Ok((p, _)) => self.send(Event::BackupSaved(p)),
            Err(e) => self.send(Event::Report {
                heading: "Backup failed".into(),
                summary: format!("No backup was saved: {e:#}."),
                details: Vec::new(),
            }),
        }
    }

    /// The automatic backup, once a day for each keyboard and profile: when there
    /// is no complete one from today yet. One that fails or misses parts is tried
    /// again later (AUTO_BACKUP_RETRY, AUTO_BACKUP_TRIES times).
    fn auto_backup(&mut self) {
        let Some(s) = &self.snap else { return };
        let Ok(today) = gtk::glib::DateTime::now_local().and_then(|d| d.format("%Y-%m-%d")).map(|d| d.to_string()) else { return };
        let key = AutoKey { day: today.clone(), vid: s.vid, pid: s.pid, device_id: s.device_id, profile: s.profile };
        let st = self.auto.entry(key.clone()).or_default();
        if st.done || st.tries >= AUTO_BACKUP_TRIES || st.next.is_some_and(|t| Instant::now() < t) {
            return;
        }
        // The first time: maybe an earlier run already made today's backup.
        if st.tries == 0 && has_complete_backup(&backup_dir(), &today, s) {
            st.done = true;
            return;
        }
        st.tries += 1;
        let last = st.tries >= AUTO_BACKUP_TRIES;
        let result = self.backup_file(true);
        let st = self.auto.entry(key).or_default();
        let again = if last { "It won't be tried again until fnky60 is started again." } else { "It will be tried again in a few minutes." };
        match result {
            Ok((path, missing)) if missing.is_empty() => {
                st.done = true;
                self.send(Event::BackupSaved(path));
            }
            Ok((path, missing)) => {
                st.next = Some(Instant::now() + AUTO_BACKUP_RETRY);
                self.send(Event::BackupSaved(path));
                self.send(Event::Error(format!(
                    "The automatic backup doesn't have {}: they couldn't be read. {again}",
                    missing.join(", ")
                )));
            }
            Err(e) => {
                st.next = Some(Instant::now() + AUTO_BACKUP_RETRY);
                self.send(Event::Error(format!("Automatic backup failed: {e:#}. {again}")));
            }
        }
    }

    /// Before a factory reset: a backup file of each profile, all with the color slots
    /// and macros. Fails unless every part of every profile could be read. The keyboard
    /// goes back to the profile it was on.
    fn backup_all_profiles(&mut self) -> Result<Vec<PathBuf>> {
        let home = stable_profile(self.kb()?)?.get();
        self.send(Event::Progress("Backing up the color slots and macros…".into()));
        let colors = self.read_colors().context("reading the color slots")?;
        let macros = self.read_macros().context("reading the macros")?;
        let mut snaps = Vec::new();
        let read = (|| -> Result<()> {
            for p in 0..Profile::COUNT {
                self.send(Event::Progress(format!("Backing up profile {}/{}…", p + 1, Profile::COUNT)));
                if stable_profile(self.kb()?)?.get() != p {
                    let profile = Profile::try_from(p).map_err(|_| anyhow!("bad profile {p}"))?;
                    self.kb()?.set_profile(profile)?;
                    std::thread::sleep(MAGNETISM_SETTLE);
                }
                let mut s = self.read_snapshot()?;
                if s.profile != p {
                    return Err(anyhow!("the keyboard didn't switch to profile {}", p + 1));
                }
                s.colors = Some(colors.clone());
                s.macros = Some(macros.clone());
                s.macro_format = MACRO_FORMAT;
                // The reset wipes what this backup doesn't have: it has to have everything.
                let missing = missing_parts(&s, true);
                if !missing.is_empty() {
                    return Err(anyhow!("couldn't read {} of profile {}", missing.join(", "), p + 1));
                }
                snaps.push(s);
            }
            Ok(())
        })();
        // Back to the profile it was on, whether or not that worked.
        let back = self.switch_profile(home);
        self.send(Event::Progress(String::new()));
        read?;
        back?;
        let dir = backup_dir();
        std::fs::create_dir_all(&dir)?;
        let stamp = gtk::glib::DateTime::now_local()?.format("%Y-%m-%d_%H%M%S")?;
        snaps
            .iter()
            .map(|s| {
                let path = unused_path(&dir, &format!("{stamp}_profile{}", s.profile + 1));
                std::fs::write(&path, serde_json::to_string_pretty(s)?)?;
                Ok(path)
            })
            .collect()
    }

    /// Write a backup file of the active profile, and say which parts it misses.
    /// An automatic backup may miss parts that couldn't be read (the file says
    /// which, in `missing`); a manual one fails instead.
    fn backup_file(&mut self, automatic: bool) -> Result<(PathBuf, Vec<String>)> {
        let dir = backup_dir();
        std::fs::create_dir_all(&dir)?;
        let now = gtk::glib::DateTime::now_local()?;
        let mut snap = match (&self.snap, automatic) {
            (Some(s), true) => s.clone(),
            _ => self.read_snapshot()?,
        };
        if automatic {
            snap.colors = self.read_colors().ok();
            snap.macros = self.read_macros().ok();
        } else {
            snap.colors = Some(self.read_colors().context("reading the color slots")?);
            snap.macros = Some(self.read_macros().context("reading the macros")?);
        }
        snap.macro_format = MACRO_FORMAT;
        snap.missing = missing_parts(&snap, true).into_iter().map(String::from).collect();
        if !automatic && !snap.missing.is_empty() {
            return Err(anyhow!("couldn't read {}", snap.missing.join(", ")));
        }
        let stem = format!("{}_profile{}", now.format("%Y-%m-%d_%H%M%S")?, snap.profile + 1);
        let path = unused_path(&dir, &stem);
        std::fs::write(&path, serde_json::to_string_pretty(&snap)?)?;
        Ok((path, snap.missing))
    }
}

/// Which automatic backup: one per keyboard, profile and day.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct AutoKey {
    day: String,
    vid: u16,
    pid: u16,
    device_id: Option<u32>,
    profile: u8,
}

#[derive(Debug, Default)]
struct AutoState {
    /// A complete backup exists.
    done: bool,
    tries: u8,
    /// Not before this time (after a failed or incomplete try).
    next: Option<Instant>,
}

/// Whether `dir` has a backup from `day` (YYYY-MM-DD) of `s`'s keyboard and profile
/// that misses nothing.
fn has_complete_backup(dir: &std::path::Path, day: &str, s: &Snapshot) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    entries.flatten().any(|e| {
        let name = e.file_name();
        let name = name.to_string_lossy();
        name.starts_with(day)
            && name.ends_with(".json")
            && std::fs::read_to_string(e.path())
                .ok()
                .and_then(|t| serde_json::from_str::<Snapshot>(&t).ok())
                .is_some_and(|b| crate::restore::same_keyboard(s, &b) && b.profile == s.profile && missing_parts(&b, true).is_empty())
    })
}

/// `dir/stem.json`, or `dir/stem-2.json` (and so on) if that is taken.
fn unused_path(dir: &std::path::Path, stem: &str) -> PathBuf {
    let mut path = dir.join(format!("{stem}.json"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{stem}-{n}.json"));
        n += 1;
    }
    path
}

/// Parts of a profile a snapshot doesn't have in full: their reads failed, or gave
/// less than one entry per key. With `extras`, the color slots and macros count too.
/// A backup that misses nothing here can put back everything this app can write.
pub fn missing_parts(s: &Snapshot, extras: bool) -> Vec<&'static str> {
    let keys: Vec<usize> = s.key_names.iter().enumerate().filter(|(_, n)| !n.is_empty()).map(|(i, _)| i).collect();
    let every_key = |len: usize| !keys.is_empty() && keys.iter().all(|&i| i < len);
    let mut out = Vec::new();
    if s.led.is_none() {
        out.push("the lighting");
    }
    // 0 is what a failed read gives; no keyboard polls at 0 Hz.
    if s.polling_rate == 0 {
        out.push("the polling rate");
    }
    if s.debounce.is_none() || s.options.is_none() || s.sleep.is_none() {
        out.push("the keyboard settings");
    }
    let triggers_ok = s.triggers.as_ref().is_some_and(|t| {
        [&t.press, &t.lift, &t.rt_press, &t.rt_lift].iter().all(|v| every_key(v.len())) && every_key(t.modes.len())
    });
    if !triggers_ok {
        out.push("the actuation settings");
    }
    let keymap_ok = s.keymap.as_ref().is_some_and(|k| every_key(k.base.len()) && k.fn_layer.as_ref().is_some_and(|f| every_key(f.len())));
    if !keymap_ok {
        out.push("the key assignments");
    }
    if !s.snaptap.as_ref().is_some_and(|v| every_key(v.len())) {
        out.push("the Snap-Tap pairs");
    }
    if extras {
        let colors_ok = s.colors.as_ref().is_some_and(|c| c.len() == COLOR_SLOTS as usize && c.iter().all(|d| !d.is_empty()));
        if !colors_ok {
            out.push("the key colors");
        }
        let macros_ok = s.macros.as_ref().is_some_and(|m| m.len() == MACRO_SLOTS.len() && m.iter().zip(MACRO_SLOTS).all(|(m, slot)| m.slot == slot));
        if !macros_ok {
            out.push("the macros");
        }
    }
    out
}

/// True when `check` holds for every matrix position that has a key.
/// Checks must use `.get(i)`: the tables can be shorter than the key list.
fn all_named(s: &Snapshot, check: impl Fn(&Triggers, usize) -> bool) -> bool {
    let Some(t) = s.triggers.as_ref() else { return false };
    s.key_names
        .iter()
        .enumerate()
        .filter(|(_, n)| !n.is_empty())
        .all(|(i, _)| check(t, i))
}

/// Corrections to the device database, checked by pressing the keys with the
/// live key-travel monitor.
///
/// FUN60 Ultra (device 2307): the database guesses its matrix from a generic
/// 61-key layout and gets the bottom-right corner wrong (RAlt 65, Application 77,
/// RCtrl 83, no Fn). Measured on 2027-01-01: RAlt 59, Fn 65, Menu 71, RCtrl 77.
fn fix_key_names(device_id: Option<i32>, names: &mut Vec<String>) {
    let fixes: &[(usize, &str)] = match device_id {
        Some(2307) => &[(59, "RAlt"), (65, "Fn"), (71, "Application"), (77, "RCtrl"), (83, "")],
        _ => return,
    };
    for &(pos, name) in fixes {
        if names.len() <= pos {
            names.resize(pos + 1, String::new());
        }
        names[pos] = name.to_string();
    }
}

pub fn backup_dir() -> PathBuf {
    gtk::glib::user_data_dir().join("fnky60").join("backups")
}


/// Real pairs only: both keys named and pointing at each other, each pair once (a < b).
pub fn snaptap_pairs(s: &Snapshot) -> Vec<(u8, u8)> {
    let Some(v) = &s.snaptap else { return Vec::new() };
    let named = |i: usize| s.key_names.get(i).is_some_and(|n| !n.is_empty());
    let mut out = Vec::new();
    for (a, &b) in v.iter().enumerate() {
        let b = b as usize;
        if a < b && named(a) && named(b) && v.get(b) == Some(&(a as u8)) {
            out.push((a as u8, b as u8));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A snapshot that has every part, for three keys (position 0 has none).
    fn full_snapshot() -> Snapshot {
        let n = 3;
        let slot = KeySlot::default();
        Snapshot {
            key_names: vec!["".into(), "Esc".into(), "Tab".into()],
            polling_rate: 1000,
            led: Some(Led { mode: 1, brightness: 4, speed: 2, rgb: [1, 2, 3], dazzle: false, slot: 0 }),
            debounce: Some(1),
            options: Some(Options { os_mode: 0, fn_layer: 0, anti_mistouch: false, rt_stability: 0, wasd_swap: false }),
            sleep: Some(Sleep::default()),
            triggers: Some(Triggers { press: vec![1; n], lift: vec![1; n], rt_press: vec![1; n], rt_lift: vec![1; n], modes: vec![0; n], ..Default::default() }),
            keymap: Some(Keymap { base: vec![slot.clone(); n], fn_layer: Some(vec![slot; n]) }),
            snaptap: Some(vec![0xFF; n]),
            colors: Some(vec![vec![0; 6]; COLOR_SLOTS as usize]),
            macros: Some(MACRO_SLOTS.iter().map(|&slot| Macro { slot, ..Default::default() }).collect()),
            ..Default::default()
        }
    }

    #[test]
    fn todays_backup_counts_per_keyboard_and_profile() {
        let dir = std::env::temp_dir().join(format!("fnky60-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = full_snapshot();
        let write = |name: &str, b: &Snapshot| std::fs::write(dir.join(name), serde_json::to_string(b).unwrap()).unwrap();
        assert!(!has_complete_backup(&dir, "2027-01-02", &s));
        // Another profile's, or an incomplete one, isn't this profile's backup.
        write("2027-01-02_100000_profile2.json", &Snapshot { profile: 1, ..s.clone() });
        write("2027-01-02_100001_profile1.json", &Snapshot { colors: None, ..s.clone() });
        write("2027-01-01_100000_profile1.json", &s);
        assert!(!has_complete_backup(&dir, "2027-01-02", &s));
        write("2027-01-02_100002_profile1.json", &s);
        assert!(has_complete_backup(&dir, "2027-01-02", &s));
        // Two backups in the same second get different files.
        assert_eq!(unused_path(&dir, "2027-01-02_100002_profile1"), dir.join("2027-01-02_100002_profile1-2.json"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn complete_backups() {
        let s = full_snapshot();
        assert!(missing_parts(&s, true).is_empty());
        // A failed polling-rate read gives 0: that backup couldn't put the rate back.
        let mut b = s.clone();
        b.polling_rate = 0;
        assert_eq!(missing_parts(&b, true), vec!["the polling rate"]);
        // A table that stops short of the last key.
        let mut b = s.clone();
        b.keymap.as_mut().unwrap().base.truncate(2);
        assert_eq!(missing_parts(&b, true), vec!["the key assignments"]);
        let mut b = s.clone();
        b.triggers.as_mut().unwrap().rt_lift.truncate(1);
        assert_eq!(missing_parts(&b, true), vec!["the actuation settings"]);
        // Colors and macros count only when asked for.
        let mut b = s.clone();
        b.colors = None;
        b.macros.as_mut().unwrap().pop();
        assert_eq!(missing_parts(&b, true), vec!["the key colors", "the macros"]);
        assert!(missing_parts(&b, false).is_empty());
    }

    /// "Reset" writes the keycap's keycode; a missing one would silence the key.
    #[test]
    fn every_keycap_has_a_default() {
        for row in crate::layout::ROWS {
            for k in row.iter() {
                let a = default_action(k.name, KeyLayer::Base);
                assert!(a.is_some(), "no default for {}", k.name);
                let parsed: iot_driver::key_action::KeyAction = a.clone().unwrap().parse().unwrap();
                assert_eq!(parsed.to_string(), a.unwrap(), "{} round-trips", k.name);
            }
        }
    }

    #[test]
    fn snaptap_only_mutual_named_pairs() {
        let mut s = Snapshot::default();
        s.key_names = vec!["".into(), "Esc".into(), "Tab".into(), "A".into(), "D".into()];
        // Esc and Tab point at the empty slot 0, like the FUN60 reports; A and D are a pair.
        s.snaptap = Some(vec![0, 0, 0, 4, 3]);
        assert_eq!(snaptap_pairs(&s), vec![(3, 4)]);
    }

    #[test]
    fn at_least_one_fn_key() {
        let fn_raw = [10, 1, 0, 0];
        let slot = |raw: [u8; 4]| KeySlot { raw, action: String::new() };
        let mut s = Snapshot::default();
        s.key_names = vec!["".into(), "CapsLock".into(), "Fn".into(), "A".into()];
        s.keymap = Some(Keymap { base: vec![slot([0; 4]), slot(fn_raw), slot(fn_raw), slot([0, 0, 4, 0])], fn_layer: None });
        assert_eq!(fn_keys(&s), vec![1, 2]);
        // Two Fn keys: either may become something else.
        assert!(keeps_fn(&s, 2, "CapsLock"));
        s.keymap.as_mut().unwrap().base[1] = slot([0, 0, 57, 0]);
        // Now the Fn key is the only one: it can't change, other keys can.
        assert!(!keeps_fn(&s, 2, "CapsLock"));
        assert!(keeps_fn(&s, 2, "Fn"));
        assert!(keeps_fn(&s, 3, "B"));
        // Making another key Fn first, then the old one may change.
        s.keymap.as_mut().unwrap().base[3] = slot(fn_raw);
        assert!(keeps_fn(&s, 2, "CapsLock"));
    }

    #[test]
    fn restore_never_removes_the_last_fn_key() {
        let fnr = [10, 1, 0, 0];
        let caps = [0, 0, 57, 0];
        let named = [false, true, true];
        // Slot 0 is no key: an Fn action there doesn't count.
        assert!(removes_last_fn(&[fnr, caps, fnr], &named, 2, caps));
        assert!(!removes_last_fn(&[[0; 4], fnr, fnr], &named, 2, caps));
        assert!(!removes_last_fn(&[[0; 4], caps, fnr], &named, 2, fnr));
    }

    #[test]
    fn macros_always_end_in_zeros() {
        let st = |code, down, delay| MacroStep { code, down, delay };
        let m = Macro { slot: 2, repeat: 2, steps: vec![st(4, true, 20), st(4, false, 1000)] };
        assert_eq!(encode_macro(&m), vec![2, 0, 4, 0x80 | 20, 4, 0, 0xE8, 0x03]);
        // 2 + 26 steps * 2 = 54 bytes: the end marker needs a second page.
        let long = Macro { slot: 2, repeat: 1, steps: (0..26).map(|i| st(4, i % 2 == 0, 20)).collect() };
        let n = encode_macro(&long).len();
        assert_eq!(n, 54);
        assert_eq!((n + 4).div_ceil(56), 2);
    }

    #[test]
    fn key_edits() {
        let k = KeyTrigger { pos: 1, press: 85, lift: 85, mode: 0x01, rt_press: 20, rt_lift: 20 };
        assert!(KeyEdit::Rapid(true).apply(k).rapid());
        assert_eq!(KeyEdit::Rapid(true).apply(k).mode, 0x81); // base mode kept
        let like = KeyTrigger { pos: 9, press: 50, lift: 60, mode: 0x80, rt_press: 10, rt_lift: 11 };
        let got = KeyEdit::Like(like).apply(k);
        assert_eq!((got.pos, got.press, got.lift, got.mode, got.rt_press, got.rt_lift), (1, 50, 60, 0x81, 10, 11));
    }

    #[test]
    fn fixed_positions() {
        let mut names = vec![String::new(); 84];
        names[83] = "RCtrl".into();
        fix_key_names(Some(2307), &mut names);
        assert_eq!(names[59], "RAlt");
        assert_eq!(names[65], "Fn");
        assert_eq!(names[71], "Application");
        assert_eq!(names[77], "RCtrl");
        assert_eq!(names[83], "");
    }
}
