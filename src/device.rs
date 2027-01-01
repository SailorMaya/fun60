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
    Keyboard, KeyboardOptions, KeyTriggerSettings, RyKeyboard, TravelDepth,
};
use monsgeek_transport::protocol::Profile;
use monsgeek_transport::{ChecksumType, FlowControlTransport, HidDiscovery, Transport, TransportType};
use serde::{Deserialize, Serialize};

/// The firmware needs a moment after a trigger-table write before it reads back correctly.
const MAGNETISM_SETTLE: Duration = Duration::from_millis(350);
/// How often to check that the keyboard is still there while idle.
const PING_EVERY: Duration = Duration::from_secs(3);
/// How often to retry while no keyboard is connected.
const RETRY_EVERY: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub enum Cmd {
    Refresh,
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
    SetKeyActuation(Vec<(u8, u16)>),
    Depth(bool),
    Backup,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Led {
    pub mode: u8,
    pub brightness: u8,
    pub speed: u8,
    pub rgb: [u8; 3],
    pub dazzle: bool,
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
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
}

pub fn spawn(events: async_channel::Sender<Event>) -> Sender<Cmd> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("fun60-device".into())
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
    backed_up: bool,
}

impl Worker {
    fn new(events: async_channel::Sender<Event>) -> Self {
        Self { events, kb: None, snap: None, rates: Vec::new(), depth: false, backed_up: false }
    }

    fn send(&self, ev: Event) {
        let _ = self.events.send_blocking(ev);
    }

    fn run(mut self, rx: Receiver<Cmd>) {
        let mut last_ping = Instant::now();
        let mut last_reason = String::new();
        loop {
            if self.kb.is_none() {
                match self.connect() {
                    Ok(()) => {
                        last_reason.clear();
                        if let Err(e) = self.refresh() {
                            self.drop_keyboard(format!("{e:#}"));
                        } else if !self.backed_up {
                            self.backed_up = true;
                            self.backup(true);
                        }
                    }
                    Err(e) => {
                        let reason = format!("{e:#}");
                        if reason != last_reason {
                            self.send(Event::Searching(reason.clone()));
                            last_reason = reason;
                        }
                        // Drain commands: nothing to do without a keyboard.
                        match rx.recv_timeout(RETRY_EVERY) {
                            Err(RecvTimeoutError::Disconnected) => return,
                            _ => continue,
                        }
                    }
                }
            }

            let wait = if self.depth { Duration::from_millis(1) } else { PING_EVERY };
            match rx.recv_timeout(wait) {
                Ok(cmd) => {
                    if let Err(e) = self.handle(cmd) {
                        self.send(Event::Error(format!("{e:#}")));
                        self.check_alive();
                    }
                    last_ping = Instant::now();
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.stop_depth();
                    return;
                }
                Err(RecvTimeoutError::Timeout) => {
                    if self.depth {
                        self.pump_depth();
                    }
                    if last_ping.elapsed() >= PING_EVERY {
                        last_ping = Instant::now();
                        self.ping();
                    }
                }
            }
        }
    }

    fn kb(&self) -> Result<&RyKeyboard> {
        self.kb.as_ref().ok_or_else(|| anyhow!("keyboard not connected"))
    }

    fn drop_keyboard(&mut self, reason: String) {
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
                if self.snap.as_ref().is_some_and(|s| s.profile != p.get()) {
                    if let Err(e) = self.refresh() {
                        self.send(Event::Error(format!("{e:#}")));
                    }
                }
            }
            Err(_) => self.drop_keyboard("The keyboard was unplugged.".into()),
        }
    }

    fn connect(&mut self) -> Result<()> {
        let discovery = HidDiscovery::new();
        let transport = discovery
            .open_preferred()
            .map_err(|e| anyhow!("No FUN60 found ({e})"))?;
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
        let profile = kb.get_profile().context("keyboard did not answer")?;
        kb.set_active_profile(profile);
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
        let profile = kb.get_profile()?.get();
        kb.set_active_profile(Profile::try_from(profile).unwrap_or_default());
        let led = kb.get_led_params().ok().map(|p| Led {
            mode: p.mode as u8,
            brightness: p.brightness,
            speed: p.speed,
            rgb: [p.color.r, p.color.g, p.color.b],
            dazzle: (p.direction & 0x0F) == monsgeek_keyboard::led::DAZZLE_ON,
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
        let key_names = (0..kb.matrix_size()).map(|i| kb.matrix_key_name(i).to_string()).collect();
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
            precision_factor: kb.get_precision().unwrap_or_default().factor(),
            triggers,
            key_names,
            battery: if kb.is_dongle() { kb.get_battery().ok().map(|b| b.level) } else { None },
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
            Cmd::Refresh => self.refresh(),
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
                self.kb()?.set_led(
                    led.mode,
                    led.brightness,
                    led.speed,
                    led.rgb[0],
                    led.rgb[1],
                    led.rgb[2],
                    led.dazzle,
                )?;
                self.verify("lighting", |s| {
                    s.led.is_some_and(|l| {
                        l.mode == led.mode
                            && l.brightness == led.brightness
                            && l.speed == led.speed
                            && l.dazzle == led.dazzle
                    })
                })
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
                self.verify("actuation point", |s| all_named(s, |t, i| t.press[i] == raw))
            }
            Cmd::SetReleaseAll(raw) => {
                self.kb()?.set_release_all(TravelDepth::from_raw(raw))?;
                std::thread::sleep(MAGNETISM_SETTLE);
                self.verify("release point", |s| all_named(s, |t, i| t.lift[i] == raw))
            }
            Cmd::SetRapidTriggerAll(on) => {
                self.kb()?.set_rapid_trigger_all(on)?;
                std::thread::sleep(MAGNETISM_SETTLE);
                self.verify("Rapid Trigger setting", |s| {
                    all_named(s, |t, i| (t.modes[i] & 0x80 != 0) == on)
                })
            }
            Cmd::SetRtPressAll(raw) => {
                self.kb()?.set_rt_press_all(TravelDepth::from_raw(raw))?;
                std::thread::sleep(MAGNETISM_SETTLE);
                self.verify("Rapid Trigger press distance", |s| {
                    all_named(s, |t, i| t.rt_press[i] == raw)
                })
            }
            Cmd::SetRtLiftAll(raw) => {
                self.kb()?.set_rt_lift_all(TravelDepth::from_raw(raw))?;
                std::thread::sleep(MAGNETISM_SETTLE);
                self.verify("Rapid Trigger release distance", |s| {
                    all_named(s, |t, i| t.rt_lift[i] == raw)
                })
            }
            Cmd::SetKeyActuation(keys) => {
                let trig = self
                    .snap
                    .as_ref()
                    .and_then(|s| s.triggers.clone())
                    .ok_or_else(|| anyhow!("trigger settings not loaded"))?;
                for &(pos, raw) in &keys {
                    let i = pos as usize;
                    let mode = monsgeek_keyboard::ModeByte::from_u8(trig.modes.get(i).copied().unwrap_or(0));
                    self.kb()?.set_key_trigger(&KeyTriggerSettings {
                        key_index: pos,
                        actuation: raw,
                        deactuation: trig.lift.get(i).copied().unwrap_or(0),
                        mode: mode.base,
                        rapid_trigger: mode.rapid_trigger,
                    })?;
                }
                self.verify("key actuation", |s| {
                    s.triggers.as_ref().is_some_and(|t| {
                        keys.iter().all(|&(p, raw)| t.press.get(p as usize) == Some(&raw))
                    })
                })
            }
            Cmd::Depth(on) => {
                if on && !self.depth {
                    self.kb()?.start_magnetism_report()?;
                    self.depth = true;
                } else if !on {
                    self.stop_depth();
                }
                Ok(())
            }
            Cmd::Backup => {
                self.backup(false);
                Ok(())
            }
        }
    }

    fn stop_depth(&mut self) {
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
        while start.elapsed() < Duration::from_millis(15) {
            match kb.read_key_depth(5, factor) {
                Ok(Some(ev)) => self.send(Event::Depth { pos: ev.key_index, mm: ev.depth_mm }),
                Ok(None) => break,
                Err(_) => break,
            }
        }
    }

    fn backup(&mut self, automatic: bool) {
        let result = (|| -> Result<PathBuf> {
            let snap = match (&self.snap, automatic) {
                (Some(s), true) => s.clone(),
                _ => self.read_snapshot()?,
            };
            let dir = backup_dir();
            std::fs::create_dir_all(&dir)?;
            let now = gtk::glib::DateTime::now_local()?;
            if automatic {
                let today = now.format("%Y-%m-%d")?.to_string();
                let exists = std::fs::read_dir(&dir)?
                    .flatten()
                    .any(|e| e.file_name().to_string_lossy().starts_with(&today));
                if exists {
                    return Err(anyhow!("already backed up today"));
                }
            }
            let path = dir.join(format!("{}.json", now.format("%Y-%m-%d_%H%M%S")?));
            std::fs::write(&path, serde_json::to_string_pretty(&snap)?)?;
            Ok(path)
        })();
        match result {
            Ok(p) => self.send(Event::BackupSaved(p)),
            Err(e) if automatic && e.to_string().contains("already backed up") => {}
            Err(e) => self.send(Event::Error(format!("Backup failed: {e:#}"))),
        }
    }
}

/// True when `check` holds for every matrix position that has a key.
fn all_named(s: &Snapshot, check: impl Fn(&Triggers, usize) -> bool) -> bool {
    let Some(t) = s.triggers.as_ref() else { return false };
    s.key_names
        .iter()
        .enumerate()
        .filter(|(i, n)| !n.is_empty() && *i < t.press.len())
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
    gtk::glib::user_data_dir().join("fun60").join("backups")
}

