//! Main window: sidebar, pages, and the bridge to the device thread.

mod actuation;
pub mod appearance;
mod calibration;
mod colors;
mod keymap;
mod lighting;
mod macros;
mod overview;
mod settings;
mod snaptap;
mod updates;
pub mod widgets;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use std::sync::mpsc::Sender;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;

use crate::device::{Cmd, Event, Snapshot};

/// Something held back until the open questions about a change are answered.
type AfterAnswer = Box<dyn FnOnce(&Ctx)>;

/// Shared by every page.
pub struct Ctx {
    tx: Sender<Cmd>,
    /// Set while pages are filled from a snapshot, so their handlers don't write back.
    syncing: Cell<bool>,
    pub snap: RefCell<Option<Snapshot>>,
    toasts: adw::ToastOverlay,
    /// Every Debounce made by `debounce`, so waiting changes can be sent early.
    pending: RefCell<Vec<Weak<Debounce>>>,
    /// The window is waiting for the device thread to write the last changes.
    closing: Cell<bool>,
    /// Questions open about a change (see `ask`).
    asking: Cell<u32>,
    /// What waits for their answers: profile switches, restores, closing the window.
    after_answers: RefCell<VecDeque<AfterAnswer>>,
}

impl Ctx {
    /// Send a write, unless the change came from filling in a snapshot.
    pub fn send(&self, cmd: Cmd) {
        if !self.syncing.get() {
            self.send_always(cmd);
        }
    }
    pub fn send_always(&self, cmd: Cmd) {
        // Changes still waiting on a timer belong to the profile they were made on:
        // they go out before anything that switches profiles. One that asks first
        // (an all-keys change) holds the switch back until it's answered.
        if matches!(cmd, Cmd::SetProfile(_) | Cmd::PlanRestore(_) | Cmd::Restore(_) | Cmd::FactoryReset) {
            self.flush_pending();
            if self.asking() {
                self.when_answered(move |ctx| ctx.send_always(cmd));
                return;
            }
        }
        let _ = self.tx.send(cmd);
    }
    /// A question about a change opens. Until it's `answered`, what has to come after
    /// the answer waits (`when_answered`).
    pub fn ask(&self) {
        self.asking.set(self.asking.get() + 1);
    }
    /// A question is answered, its change sent or not. Once none is left open, what
    /// waited for the answers runs, in order.
    pub fn answered(&self) {
        self.asking.set(self.asking.get().saturating_sub(1));
        while !self.asking() {
            let Some(f) = self.after_answers.borrow_mut().pop_front() else { break };
            f(self);
        }
    }
    fn asking(&self) -> bool {
        self.asking.get() > 0
    }
    /// Run `f` once no question about a change is open: now, or after the answers.
    fn when_answered(&self, f: impl FnOnce(&Ctx) + 'static) {
        if self.asking() {
            self.after_answers.borrow_mut().push_back(Box::new(f));
        } else {
            f(self);
        }
    }
    /// `cmd`, to be run only while the keyboard is on the profile shown now.
    pub fn for_profile(&self, cmd: Cmd) -> Cmd {
        match self.snap.borrow().as_ref() {
            Some(s) => Cmd::OnProfile(s.profile, Box::new(cmd)),
            None => cmd,
        }
    }
    /// A Debounce whose waiting change `flush_pending` can send early.
    pub fn debounce(&self) -> Rc<Debounce> {
        let d = Rc::new(Debounce::default());
        let mut all = self.pending.borrow_mut();
        all.retain(|w| w.strong_count() > 0);
        all.push(Rc::downgrade(&d));
        d
    }
    /// Send every change still waiting on a timer now. True if there was one.
    pub fn flush_pending(&self) -> bool {
        let all: Vec<Rc<Debounce>> = self.pending.borrow().iter().filter_map(Weak::upgrade).collect();
        let mut any = false;
        for d in all {
            any |= d.flush();
        }
        any
    }
    /// Forget the waiting changes (the keyboard went away: they can't be made).
    fn drop_pending(&self) {
        let all: Vec<Rc<Debounce>> = self.pending.borrow().iter().filter_map(Weak::upgrade).collect();
        for d in all {
            d.cancel();
        }
    }
    pub fn syncing(&self) -> bool {
        self.syncing.get()
    }
    pub fn toast(&self, msg: &str) {
        self.toast_for(msg, 2);
    }
    /// A problem: shown longer than a confirmation, so it can be read.
    pub fn toast_error(&self, msg: &str) {
        self.toast_for(msg, 6);
    }
    fn toast_for(&self, msg: &str, secs: u32) {
        let t = adw::Toast::builder().title(msg).timeout(secs).build();
        self.toasts.add_toast(t);
    }
}

const PAGES: [(&str, &str, &str); 8] = [
    ("overview", "Overview", "go-home-symbolic"),
    ("lighting", "Lighting", "display-brightness-symbolic"),
    ("colors", "Key colors", "applications-graphics-symbolic"),
    ("actuation", "Actuation", "go-down-symbolic"),
    ("snaptap", "Snap-Tap", "input-gaming-symbolic"),
    ("keymap", "Keymap", "input-keyboard-symbolic"),
    ("macros", "Macros", "media-playlist-repeat-symbolic"),
    ("settings", "Settings", "emblem-system-symbolic"),
];

pub fn build(app: &adw::Application) {
    let mut scale = crate::update::Settings::load().ui_scale;
    // FNKY60_SCALE=<percent> (debug builds): try a size without saving it.
    #[cfg(debug_assertions)]
    if let Some(p) = std::env::var("FNKY60_SCALE").ok().and_then(|v| v.parse().ok()) {
        scale = p;
    }
    appearance::apply(scale);
    let (ev_tx, ev_rx) = async_channel::unbounded::<Event>();
    #[cfg(debug_assertions)]
    let tx = match std::env::var_os("FNKY60_DEMO") {
        Some(path) => demo_device(path.into(), ev_tx),
        None => crate::device::spawn(ev_tx),
    };
    #[cfg(not(debug_assertions))]
    let tx = crate::device::spawn(ev_tx);

    let toasts = adw::ToastOverlay::new();
    let ctx = Rc::new(Ctx {
        tx,
        syncing: Cell::new(false),
        snap: RefCell::new(None),
        toasts: toasts.clone(),
        pending: RefCell::default(),
        closing: Cell::new(false),
        asking: Cell::new(0),
        after_answers: RefCell::default(),
    });

    let overview = overview::Overview::new(ctx.clone());
    let lighting = lighting::Lighting::new(ctx.clone());
    let actuation = actuation::Actuation::new(ctx.clone());
    let settings = settings::Settings::new(ctx.clone());
    let keymap = keymap::Keymap::new(ctx.clone());
    let colors = colors::Colors::new(ctx.clone());
    let macros = macros::Macros::new(ctx.clone());
    let snaptap = snaptap::SnapTap::new(ctx.clone());

    let pages = gtk::Stack::new();
    pages.set_transition_type(gtk::StackTransitionType::Crossfade);
    pages.add_named(&overview.page, Some("overview"));
    pages.add_named(&lighting.page, Some("lighting"));
    pages.add_named(&colors.page, Some("colors"));
    pages.add_named(&actuation.page, Some("actuation"));
    pages.add_named(&snaptap.page, Some("snaptap"));
    pages.add_named(&keymap.page, Some("keymap"));
    pages.add_named(&macros.page, Some("macros"));
    pages.add_named(&settings.page, Some("settings"));

    let searching =
        adw::StatusPage::builder().icon_name("input-keyboard-symbolic").title("Plug in your FUN60").description("Looking for the keyboard…").build();
    let main = gtk::Stack::new();
    main.set_transition_type(gtk::StackTransitionType::Crossfade);
    main.add_named(&searching, Some("searching"));
    main.add_named(&pages, Some("pages"));
    toasts.set_child(Some(&main));

    // Sidebar
    let list = gtk::ListBox::new();
    list.add_css_class("navigation-sidebar");
    for (_, title, icon) in PAGES {
        let b = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let img = gtk::Image::from_icon_name(icon);
        img.set_valign(gtk::Align::Center);
        b.append(&img);
        b.append(&gtk::Label::new(Some(title)));
        let row = gtk::ListBoxRow::new();
        row.set_child(Some(&b));
        list.append(&row);
    }
    let device_card = widgets::DeviceCard::new();
    let side_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    list.set_vexpand(true);
    side_box.append(&list);
    side_box.append(&device_card.widget);
    let side_tv = adw::ToolbarView::new();
    let side_hb = adw::HeaderBar::new();
    side_hb.set_title_widget(Some(&adw::WindowTitle::new("fnky60", "")));
    side_tv.add_top_bar(&side_hb);
    side_tv.set_content(Some(&side_box));
    let sidebar = adw::NavigationPage::new(&side_tv, "fnky60");

    let banner = adw::Banner::new("iot_driver is also using the keyboard. Close it so the two don't get in each other's way.");
    banner.set_button_label(Some("Close it"));
    banner.connect_button_clicked(|b| {
        let _ = std::process::Command::new("pkill").args(["-x", "iot_driver"]).status();
        b.set_revealed(false);
    });

    let content_tv = adw::ToolbarView::new();
    let content_title = adw::WindowTitle::new("Overview", "");
    let content_hb = adw::HeaderBar::new();
    content_hb.set_title_widget(Some(&content_title));
    content_tv.add_top_bar(&content_hb);
    content_tv.add_top_bar(&banner);
    let updates = updates::Updates::new(ctx.clone());
    content_tv.add_top_bar(&updates.banner);
    settings.page.add(&appearance::group(ctx.clone()));
    settings.page.add(&updates.group);
    content_tv.set_content(Some(&toasts));
    let content = adw::NavigationPage::new(&content_tv, "Overview");

    let split = adw::NavigationSplitView::new();
    split.set_sidebar(Some(&sidebar));
    split.set_content(Some(&content));
    split.set_min_sidebar_width(200.0);

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("fnky60")
        .default_width(1120)
        .default_height(800)
        .width_request(360)
        .height_request(400)
        .content(&split)
        .build();
    let bp = adw::Breakpoint::new(adw::BreakpointCondition::new_length(adw::BreakpointConditionLengthType::MaxWidth, 640.0, adw::LengthUnit::Sp));
    bp.add_setter(&split, "collapsed", Some(&true.to_value()));
    window.add_breakpoint(bp);

    {
        let pages = pages.clone();
        let split = split.clone();
        let content = content.clone();
        let title = content_title.clone();
        let actuation = actuation.clone();
        let macros = macros.clone();
        list.connect_row_selected(move |_, row| {
            let Some(row) = row else { return };
            let (name, t, _) = PAGES[row.index() as usize];
            pages.set_visible_child_name(name);
            title.set_title(t);
            content.set_title(t);
            split.set_show_content(true);
            if name != "actuation" {
                actuation.stop_live();
            }
            if name == "keymap" {
                macros.ensure_loaded();
            }
        });
    }
    // FNKY60_PAGE=lighting opens on that page (handy for screenshots).
    let start = std::env::var("FNKY60_PAGE").ok().and_then(|p| PAGES.iter().position(|(n, _, _)| *n == p)).unwrap_or(0);
    list.select_row(list.row_at_index(start as i32).as_ref());

    // Warn while the terminal driver is running too.
    {
        let banner = banner.clone();
        let check = move || {
            banner.set_revealed(other_driver_running());
            glib::ControlFlow::Continue
        };
        check();
        glib::timeout_add_seconds_local(5, check);
    }

    {
        let ctx = ctx.clone();
        let actuation = actuation.clone();
        let a = actuation.clone();
        window.connect_is_active_notify(move |w| a.window_active(w.is_active()));
        window.connect_close_request(move |w| {
            actuation.stop_live();
            ctx.send_always(Cmd::Depth(false));
            if ctx.closing.get() {
                return glib::Propagation::Proceed;
            }
            // A change still waiting on a timer goes out now, and the app stays until the
            // device thread has written it. A change that asks first (an all-keys change)
            // keeps the window open until it's answered.
            let waiting = ctx.flush_pending();
            if ctx.asking() {
                let w = w.clone().upcast::<gtk::Window>();
                ctx.when_answered(move |ctx| close_when_written(ctx, &w));
                return glib::Propagation::Stop;
            }
            if waiting {
                close_when_written(&ctx, w.upcast_ref());
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }

    let ui = Rc::new(Ui {
        ctx,
        window: window.clone(),
        title: content_title.clone(),
        main,
        searching,
        device_card,
        list,
        overview,
        lighting,
        colors,
        actuation,
        snaptap,
        keymap,
        macros,
        settings,
    });
    glib::spawn_future_local(async move {
        while let Ok(ev) = ev_rx.recv().await {
            ui.handle(ev);
        }
    });

    window.present();
    updates.start(&window);
}

struct Ui {
    ctx: Rc<Ctx>,
    window: adw::ApplicationWindow,
    title: adw::WindowTitle,
    main: gtk::Stack,
    searching: adw::StatusPage,
    device_card: widgets::DeviceCard,
    list: gtk::ListBox,
    overview: overview::Overview,
    lighting: lighting::Lighting,
    actuation: actuation::Actuation,
    snaptap: snaptap::SnapTap,
    colors: colors::Colors,
    keymap: keymap::Keymap,
    macros: macros::Macros,
    settings: settings::Settings,
}

impl Ui {
    fn handle(&self, ev: Event) {
        if std::env::var_os("FNKY60_DEBUG").is_some() {
            match &ev {
                Event::Snapshot(_) => eprintln!("event: Snapshot"),
                Event::Depth { .. } => {}
                Event::RestorePlan { changes, .. } => eprintln!("event: RestorePlan {changes:?}"),
                Event::Macros(list) => eprintln!(
                    "event: Macros {} slots, used: {:?}",
                    list.len(),
                    list.iter().filter(|m| !m.steps.is_empty()).map(|m| (m.slot, m.repeat, m.steps.len())).collect::<Vec<_>>()
                ),
                Event::Colors { slot, data } => eprintln!("event: Colors slot {slot}, {} bytes, first {:?}", data.len(), &data[..data.len().min(12)]),
                other => eprintln!("event: {other:?}"),
            }
        }
        #[cfg(debug_assertions)]
        if let Event::Snapshot(s) = &ev {
            self.self_test(s);
        }
        match ev {
            Event::Searching(reason) => {
                #[cfg(debug_assertions)]
                RECONNECTED.with(|r| r.set(true));
                self.main.set_visible_child_name("searching");
                let how = "Connect it with the USB cable or its 2.4 GHz receiver. This page updates by itself.";
                let text = if reason.is_empty() { how.to_string() } else { format!("{reason}\n\n{how}") };
                self.searching.set_description(Some(&text));
                self.device_card.disconnected();
                self.list.set_sensitive(false);
                self.actuation.stop_live();
                self.ctx.drop_pending();
                self.macros.reset();
                self.colors.reset();
                *self.ctx.snap.borrow_mut() = None;
            }
            Event::Snapshot(s) => {
                self.ctx.syncing.set(true);
                self.overview.update(&s);
                self.lighting.update(&s);
                self.actuation.update(&s);
                self.snaptap.update(&s);
                self.colors.update(&s);
                self.keymap.update(&s);
                self.macros.update(&s);
                self.settings.update(&s);
                if self.keymap.page.is_mapped() {
                    self.macros.ensure_loaded();
                }
                self.ctx.syncing.set(false);
                self.device_card.connected(&s.model, &s.connection, &s.firmware_label());
                *self.ctx.snap.borrow_mut() = Some(*s);
                self.list.set_sensitive(true);
                self.main.set_visible_child_name("pages");
            }
            Event::Saved(msg) => {
                self.title.set_subtitle("");
                self.ctx.toast(&msg);
            }
            Event::Error(msg) => {
                self.title.set_subtitle("");
                self.ctx.toast_error(&msg);
                self.colors.error();
            }
            Event::Report { heading, summary, details } => {
                self.title.set_subtitle("");
                self.colors.error();
                self.report(&heading, &summary, &details);
            }
            Event::Macros(list) => {
                #[cfg(debug_assertions)]
                self.self_test_macros(&list);
                // A save sends only the slot it wrote: offer the merged list, not just that one.
                self.macros.macros(list);
                self.keymap.set_macros(&self.macros.all());
            }
            Event::Colors { slot, data } => {
                #[cfg(debug_assertions)]
                self.self_test_colors(slot, &data);
                self.colors.colors(slot, data);
            }
            Event::Progress(msg) => self.title.set_subtitle(&msg),
            Event::Calibration(st) => self.settings.calibration.state(st),
            Event::Idle => {
                // The last changes are written: the window can close now.
                if self.ctx.closing.get() {
                    self.window.close();
                    return;
                }
                // Otherwise only self-tests ping: quit when their commands are all done.
                #[cfg(debug_assertions)]
                if std::env::var_os("FNKY60_SELFTEST").is_some() {
                    eprintln!("self-test: done");
                    self.window.close();
                }
            }
            Event::RestorePlan { changes, backup } => self.confirm_restore(changes, backup),
            Event::Depth { pos, mm } => self.actuation.depth(pos, mm),
            Event::BackupSaved(path) => {
                self.overview.backup_saved(&path);
                self.ctx.toast("Backup saved");
            }
        }
    }
}

#[cfg(debug_assertions)]
thread_local! {
    /// The keyboard went away since the start (the factoryreset self-test waits for it).
    static RECONNECTED: Cell<bool> = const { Cell::new(false) };
}

#[cfg(debug_assertions)]
impl Ui {
    /// Debug-only checks against a real keyboard, run once on the first snapshot.
    /// Every write here uses the value the keyboard already has.
    ///
    /// FNKY60_SELFTEST=all   write every setting back unchanged
    /// FNKY60_SELFTEST=base  only Esc on the base layer
    /// FNKY60_SELFTEST=fn    only Esc on the Fn layer
    /// FNKY60_SELFTEST=sleep only the sleep timers
    /// FNKY60_SELFTEST=snaptap pair Z + X, then remove the pair
    /// FNKY60_SELFTEST=colors  save color slot 0 back unchanged
    /// FNKY60_SELFTEST=backup  make a backup (no writes to the keyboard)
    /// FNKY60_SELFTEST=backupall  the factory reset's backup of every profile, no reset
    /// FNKY60_SELFTEST=factoryreset  a real factory reset (as the button does), then what it changed
    /// FNKY60_SELFTEST=fnedit  profile 3's Fn+1 to F1 and back to FNKY60_RESTORE_STAMP's
    ///                        (Fn writes on another profile)
    /// FNKY60_SELFTEST=restoreall  restore FNKY60_RESTORE_STAMP's profile files (after factoryreset)
    ///                        (switches through the profiles and back)
    /// FNKY60_SELFTEST=fnremap Fn key to Caps Lock and back, then the last-Fn-key check
    /// FNKY60_SELFTEST=restore change Esc's RT press distance, then restore the newest backup
    /// FNKY60_SELFTEST=otherprofile restore preview of a backup of another profile (no restore)
    /// FNKY60_SELFTEST=rtkey   change Esc's per-key values one by one, then put them back
    ///                        (FNKY60_TABLE_WRITES=1 makes it use whole-table writes)
    /// FNKY60_SELFTEST=showcolors  lighting to color slot 1, then back as it was
    /// FNKY60_SELFTEST=macros  read all macros, save the first used one back unchanged
    /// FNKY60_SELFTEST=plan  no writes: restore plans for the current state and every backup
    /// Anything else does nothing.
    fn self_test(&self, s: &Snapshot) {
        use crate::device::KeyLayer;
        thread_local!(static DONE: Cell<bool> = const { Cell::new(false) });
        let Ok(mode) = std::env::var("FNKY60_SELFTEST") else { return };
        // The state before "factoryreset", compared with the keyboard once it's back.
        thread_local!(static BEFORE: RefCell<Option<Box<Snapshot>>> = const { RefCell::new(None) });
        if DONE.with(|d| d.get()) {
            // Only once it reconnected: the backup sends snapshots before the reset too.
            if RECONNECTED.with(|r| r.get())
                && let Some(before) = BEFORE.with(|b| b.borrow_mut().take())
            {
                eprintln!("self-test: back after the reset (profile {}); what differs from before the reset:", s.profile + 1);
                self.ctx.send_always(Cmd::PlanRestore(before));
                self.ctx.send_always(Cmd::Ping);
            }
            return;
        }
        DONE.with(|d| d.set(true));
        let esc = |layer: KeyLayer| {
            if let Some(k) = s.slot(1, layer) {
                eprintln!("self-test: Esc {layer:?} = {}", k.action);
                self.ctx.send_always(Cmd::SetKey { pos: 1, layer, action: k.action.clone() });
            }
        };
        match mode.as_str() {
            "base" => esc(KeyLayer::Base),
            "snaptap" => {
                // Pair Z and X, then remove the pair again; only if neither is paired now.
                let pos = |n: &str| s.key_names.iter().position(|k| k == n).map(|p| p as u8);
                if let (Some(z), Some(x), Some(v)) = (pos("Z"), pos("X"), &s.snaptap) {
                    if v.get(z as usize) == Some(&0xFF) && v.get(x as usize) == Some(&0xFF) {
                        eprintln!("self-test: Snap-Tap pair Z({z}) + X({x}), then remove it");
                        self.ctx.send_always(Cmd::SetSnapTap(z, x));
                        self.ctx.send_always(Cmd::ClearSnapTap(z));
                    } else {
                        eprintln!("self-test: Z or X is already paired, not touching them");
                    }
                }
            }
            "backup" => self.ctx.send_always(Cmd::Backup),
            "backupall" => self.ctx.send_always(Cmd::BackupAllProfiles),
            "factoryreset" => {
                // What the Factory reset button does (backup of every profile, reset,
                // reconnect), then what the reset changed. Restore with "restoreall".
                eprintln!("self-test: factory reset, on profile {}", s.profile + 1);
                BEFORE.with(|b| *b.borrow_mut() = Some(Box::new(s.clone())));
                self.ctx.send_always(Cmd::FactoryReset);
            }
            "fnedit" => {
                // Fn+1 on profile 3 to F1 and back, through the Keymap page's command: on
                // the FUN60 such writes can bring in profile 1's Fn table (write_fn_keys).
                let pos = s.key_names.iter().position(|k| k == "1").map(|p| p as u8);
                // FNKY60_RESTORE_STAMP=<stamp>: Fn+1 goes back to <stamp>_profile3.json's.
                let stamp = std::env::var("FNKY60_RESTORE_STAMP").unwrap_or_default();
                let f = crate::device::backup_dir().join(format!("{stamp}_profile3.json"));
                let b = std::fs::read_to_string(&f).ok().and_then(|j| serde_json::from_str::<Snapshot>(&j).ok());
                let (Some(pos), Some(b)) = (pos, b) else {
                    eprintln!("self-test: fnedit needs key 1 and {}", f.display());
                    return;
                };
                let Some(orig) = b.slot(pos, KeyLayer::Fn).map(|k| k.action.clone()) else { return };
                eprintln!("self-test: profile 3 Fn+1 to F1, then back to {orig}");
                self.ctx.send_always(Cmd::SetProfile(2));
                self.ctx.send_always(Cmd::SetKey { pos, layer: KeyLayer::Fn, action: "F1".into() });
                self.ctx.send_always(Cmd::SetKey { pos, layer: KeyLayer::Fn, action: orig });
                self.ctx.send_always(Cmd::SetProfile(s.profile));
                self.ctx.send_always(Cmd::Ping);
            }
            "restoreall" => {
                // FNKY60_RESTORE_STAMP=<stamp>: restore <stamp>_profile1..4.json, the
                // current profile last so the keyboard ends on it.
                let Ok(stamp) = std::env::var("FNKY60_RESTORE_STAMP") else {
                    eprintln!("self-test: restoreall needs FNKY60_RESTORE_STAMP");
                    return;
                };
                let mut order: Vec<u8> = (0..4).filter(|&p| p != s.profile).collect();
                order.push(s.profile);
                for p in order {
                    let f = crate::device::backup_dir().join(format!("{stamp}_profile{}.json", p + 1));
                    match std::fs::read_to_string(&f).ok().and_then(|j| serde_json::from_str::<Snapshot>(&j).ok()) {
                        Some(b) => {
                            eprintln!("self-test: restoring {}", f.display());
                            self.ctx.send_always(Cmd::Restore(Box::new(b)));
                        }
                        None => eprintln!("self-test: couldn't read {}", f.display()),
                    }
                }
                self.ctx.send_always(Cmd::Ping);
            }
            "macro2" => {
                // Macro 2 (slot 2) must be empty: save "hi", check it reads back, delete it.
                use crate::device::{Macro, MacroStep};
                let steps =
                    [(0x0B, true), (0x0B, false), (0x0C, true), (0x0C, false)].iter().map(|&(code, down)| MacroStep { code, down, delay: 30 }).collect();
                eprintln!("self-test: save a long macro as Macro 2, then 'hi' over it (must read back exactly), then delete it");
                let long = (0..20).map(|i| MacroStep { code: 0x04, down: i % 2 == 0, delay: 1000 }).collect();
                self.ctx.send_always(Cmd::SaveMacro(Macro { slot: 2, repeat: 1, steps: long }));
                self.ctx.send_always(Cmd::SaveMacro(Macro { slot: 2, repeat: 3, steps }));
                self.ctx.send_always(Cmd::SaveMacro(Macro { slot: 2, repeat: 0, steps: Vec::new() }));
            }
            "otherprofile" => {
                // Preview (no restore) of this state as if it were a backup of the next
                // profile: it is compared with that profile, and the keyboard ends on this one.
                let mut b = s.clone();
                b.profile = (s.profile + 1) % 4;
                eprintln!("self-test: restore preview of a profile {} backup while on profile {}", b.profile + 1, s.profile + 1);
                self.ctx.send_always(Cmd::PlanRestore(Box::new(b)));
            }
            "restore" => {
                // Change Esc's Rapid Trigger press distance, then restore the newest backup.
                let newest = std::fs::read_dir(crate::device::backup_dir())
                    .ok()
                    .and_then(|d| d.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).max());
                let backup = newest.and_then(|p| std::fs::read_to_string(&p).ok()).and_then(|j| serde_json::from_str::<Snapshot>(&j).ok());
                if let (Some(b), Some(k)) = (backup, s.triggers.as_ref().and_then(|t| t.key(1))) {
                    eprintln!("self-test: Esc RT press {} -> {}, then restore the newest backup", k.rt_press, k.rt_press + 3);
                    self.ctx.send_always(Cmd::EditKeys(vec![1], crate::device::KeyEdit::RtPress(k.rt_press + 3)));
                    self.ctx.send_always(Cmd::PlanRestore(Box::new(b.clone())));
                    self.ctx.send_always(Cmd::Restore(Box::new(b.clone())));
                    self.ctx.send_always(Cmd::PlanRestore(Box::new(b)));
                }
            }
            "fnremap" => {
                // Fn key to Caps Lock and back; then leave it the only Fn key and check
                // that changing it is refused; then put every key back as it was.
                use crate::device::{KeyLayer::Base, fn_keys};
                let pos = |n: &str| s.key_names.iter().position(|k| k == n).map(|p| p as u8);
                let fns = fn_keys(s);
                let (Some(fnk), Some(caps), Some(rctl)) = (pos("Fn"), pos("CapsLock"), pos("RCtrl")) else { return };
                if fns != vec![caps, fnk, rctl] {
                    eprintln!("self-test: Fn keys are {fns:?}, not Caps/Fn/RCtrl; not running");
                    return;
                }
                let key = |p: u8, a: &str| Cmd::SetKey { pos: p, layer: Base, action: a.to_string() };
                eprintln!("self-test: Fn key -> CapsLock -> Fn");
                self.ctx.send_always(key(fnk, "CapsLock"));
                self.ctx.send_always(key(fnk, "Fn"));
                eprintln!("self-test: Caps and RCtrl to their keycaps, then try the last Fn key (must be refused)");
                self.ctx.send_always(key(caps, "CapsLock"));
                self.ctx.send_always(key(rctl, "RCtrl"));
                self.ctx.send_always(key(fnk, "CapsLock"));
                self.ctx.send_always(key(caps, "Fn"));
                self.ctx.send_always(key(rctl, "Fn"));
            }
            "rtkey" => {
                // Esc: change each per-key value once, then put all of them back.
                use crate::device::KeyEdit;
                if let Some(k) = s.triggers.as_ref().and_then(|t| t.key(1)) {
                    eprintln!("self-test: Esc per-key Rapid Trigger, start {k:?}");
                    for e in [KeyEdit::RtPress(k.rt_press + 1), KeyEdit::RtLift(k.rt_lift + 2), KeyEdit::Lift(k.lift + 1), KeyEdit::Rapid(!k.rapid())] {
                        self.ctx.send_always(Cmd::EditKeys(vec![1], e));
                    }
                    self.ctx.send_always(Cmd::SetKeyTriggers(vec![k]));
                }
            }
            "showcolors" => {
                // Show color slot 1 (mode 13), then put the lighting back as it was.
                if let Some(l) = s.led {
                    eprintln!("self-test: lighting to color slot 0, then back to {l:?}");
                    let own = crate::device::Led { mode: crate::device::MODE_OWN_COLORS, dazzle: false, slot: 0, ..l };
                    self.ctx.send_always(Cmd::SetLed(own));
                    self.ctx.send_always(Cmd::SetLed(l));
                }
            }
            "macros" => self.ctx.send_always(Cmd::LoadMacros),
            "colors" => eprintln!("self-test: colors: waiting for slot 0, then saving it back unchanged"),
            "sleep" => {
                if let Some(sl) = s.sleep {
                    eprintln!("self-test: sleep = {sl:?}");
                    self.ctx.send_always(Cmd::SetSleep(sl));
                }
            }
            "fn" => esc(KeyLayer::Fn),
            "plan" => {
                eprintln!("self-test: plan for the current state");
                self.ctx.send_always(Cmd::PlanRestore(Box::new(s.clone())));
                let mut files: Vec<_> = std::fs::read_dir(crate::device::backup_dir()).map(|d| d.flatten().map(|f| f.path()).collect()).unwrap_or_default();
                files.sort();
                for f in files {
                    if let Some(b) = std::fs::read_to_string(&f).ok().and_then(|j| serde_json::from_str::<Snapshot>(&j).ok()) {
                        eprintln!("self-test: plan for {}", f.display());
                        self.ctx.send_always(Cmd::PlanRestore(Box::new(b)));
                    }
                }
            }
            "all" => {
                eprintln!("self-test: writing current values back");
                if let Some(l) = s.led {
                    self.ctx.send_always(Cmd::SetLed(l));
                }
                self.ctx.send_always(Cmd::SetRate(s.polling_rate));
                if let Some(d) = s.debounce {
                    self.ctx.send_always(Cmd::SetDebounce(d));
                }
                if let Some(o) = s.options {
                    self.ctx.send_always(Cmd::SetOptions(o));
                }
                if let Some(sl) = s.sleep {
                    self.ctx.send_always(Cmd::SetSleep(sl));
                }
                self.ctx.send_always(Cmd::SetProfile(s.profile));
                if let Some(k) = s.triggers.as_ref().and_then(|t| t.key(1)) {
                    self.ctx.send_always(Cmd::SetKeyTriggers(vec![k]));
                }
                esc(KeyLayer::Base);
                esc(KeyLayer::Fn);
                if s.slot(8, KeyLayer::Base).is_some_and(|k| k.action == "Q") {
                    self.ctx.send_always(Cmd::ResetKey { pos: 8, layer: KeyLayer::Base });
                }
            }
            other => eprintln!(
                "self-test: unknown mode {other:?}, doing nothing (all, base, fn, sleep, snaptap, colors, showcolors, macros, rtkey, fnremap, restore, otherprofile, macro2, backup, backupall, plan)"
            ),
        }
        // colors and macros write once their data has arrived; they ping from there.
        if !matches!(mode.as_str(), "colors" | "macros") {
            self.ctx.send_always(Cmd::Ping);
        }
    }
}

#[cfg(debug_assertions)]
impl Ui {
    fn self_test_macros(&self, list: &[crate::device::Macro]) {
        thread_local!(static DONE: Cell<bool> = const { Cell::new(false) });
        if std::env::var("FNKY60_SELFTEST").as_deref() != Ok("macros") || DONE.with(|d| d.replace(true)) {
            return;
        }
        if let Some(m) = list.iter().find(|m| !m.steps.is_empty()) {
            eprintln!("self-test: saving macro {} back unchanged: {:?}", m.slot, m);
            self.ctx.send_always(Cmd::SaveMacro(m.clone()));
            self.ctx.send_always(Cmd::Ping);
        }
    }

    fn self_test_colors(&self, slot: u8, data: &[u8]) {
        thread_local!(static DONE: Cell<bool> = const { Cell::new(false) });
        if std::env::var("FNKY60_SELFTEST").as_deref() == Ok("colors") && slot == 0 && !DONE.with(|d| d.replace(true)) {
            eprintln!("self-test: saving slot 0 back unchanged ({} bytes)", data.len());
            self.ctx.send_always(Cmd::SaveColors { slot, data: data.to_vec() });
            self.ctx.send_always(Cmd::Ping);
        }
    }
}

impl Ui {
    fn confirm_restore(&self, changes: Vec<String>, backup: Box<Snapshot>) {
        if changes.is_empty() {
            self.ctx.toast("Nothing to restore: the keyboard already matches this backup");
            return;
        }
        let dialog = adw::AlertDialog::builder()
            .heading(format!("Restore {} change{}?", changes.len(), if changes.len() == 1 { "" } else { "s" }))
            .body("Only these are written to the keyboard:")
            .extra_child(&detail_list(&changes))
            .build();
        dialog.add_responses(&[("cancel", "Cancel"), ("restore", "Restore")]);
        dialog.set_response_appearance("restore", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let ctx = self.ctx.clone();
        dialog.connect_response(None, move |_, r| {
            if r == "restore" {
                ctx.send_always(Cmd::Restore(backup.clone()));
            }
        });
        dialog.present(Some(&self.window));
    }
}

impl Ui {
    /// A result that stays until it is dismissed, with its details to copy.
    fn report(&self, heading: &str, summary: &str, details: &[String]) {
        let dialog = adw::AlertDialog::builder().heading(heading).body(summary).build();
        if !details.is_empty() {
            dialog.set_extra_child(Some(&detail_list(details)));
        }
        dialog.add_responses(&[("copy", "Copy details"), ("close", "Close")]);
        dialog.set_default_response(Some("close"));
        dialog.set_close_response("close");
        let mut text = format!("{heading}\n\n{summary}\n");
        for d in details {
            text.push_str(&format!("\n- {d}"));
        }
        let ctx = self.ctx.clone();
        let window = self.window.clone();
        dialog.connect_response(Some("copy"), move |_, _| {
            window.clipboard().set_text(&text);
            ctx.toast("Copied");
        });
        dialog.present(Some(&self.window));
    }
}

/// A list of lines for a dialog, scrolling once it is long.
fn detail_list(items: &[String]) -> gtk::ScrolledWindow {
    let label =
        gtk::Label::builder().label(items.iter().map(|c| format!("• {c}")).collect::<Vec<_>>().join("\n")).xalign(0.0).wrap(true).selectable(true).build();
    gtk::ScrolledWindow::builder().child(&label).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(320).build()
}

/// FNKY60_DEMO: a stand-in for the device thread that shows a backup file and
/// never opens the keyboard. Lighting changes are kept, other writes are ignored.
#[cfg(debug_assertions)]
fn demo_device(path: std::path::PathBuf, events: async_channel::Sender<Event>) -> Sender<Cmd> {
    let (tx, rx) = std::sync::mpsc::channel::<Cmd>();
    std::thread::spawn(move || {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let Ok(mut snap) = serde_json::from_str::<Snapshot>(&text) else {
            let _ = events.send_blocking(Event::Searching(format!("Demo: couldn't read {}", path.display())));
            return;
        };
        let _ = events.send_blocking(Event::Snapshot(Box::new(snap.clone())));
        while let Ok(cmd) = rx.recv() {
            // Demo mode has one profile: whatever it is meant for is it.
            let cmd = match cmd {
                Cmd::OnProfile(_, c) => *c,
                c => c,
            };
            let ev = match cmd {
                Cmd::LoadColors(slot) => snap.colors.as_ref().and_then(|c| c.get(slot as usize)).map(|d| Event::Colors { slot, data: d.clone() }),
                Cmd::LoadMacros => Some(Event::Macros(snap.macros.clone().unwrap_or_default())),
                Cmd::Ping => Some(Event::Idle),
                Cmd::SetLed(l) => {
                    eprintln!("demo: lighting {l:?}");
                    snap.led = Some(l);
                    Some(Event::Snapshot(Box::new(snap.clone())))
                }
                other => {
                    eprintln!("demo: not writing {other:?}");
                    None
                }
            };
            if let Some(ev) = ev {
                let _ = events.send_blocking(ev);
            }
        }
    });
    tx
}

/// Another copy of the driver (TUI or `serve`) talking to the same keyboard.
fn other_driver_running() -> bool {
    let me = std::process::id().to_string();
    let Ok(dir) = std::fs::read_dir("/proc") else { return false };
    dir.flatten().any(|e| {
        let name = e.file_name();
        let pid = name.to_string_lossy();
        pid.chars().all(|c| c.is_ascii_digit()) && pid != me && std::fs::read_to_string(e.path().join("comm")).is_ok_and(|c| c.trim() == "iot_driver")
    })
}

/// Hide the window, and close it once the device thread has written what was sent
/// (Event::Idle closes it), 10 s at most.
fn close_when_written(ctx: &Ctx, w: &gtk::Window) {
    if ctx.closing.replace(true) {
        return;
    }
    w.set_visible(false);
    ctx.send_always(Cmd::Ping);
    let w = w.clone();
    glib::timeout_add_seconds_local_once(10, move || w.close());
}

/// The timer of a waiting Debounce change, and the change.
type Waiting = (glib::SourceId, Box<dyn FnOnce()>);

/// Runs `f` once, `ms` after the last call. For sliders, so a drag is one write.
#[derive(Default)]
pub struct Debounce(RefCell<Option<Waiting>>);

impl Debounce {
    pub fn run(self: &Rc<Self>, ms: u64, f: impl FnOnce() + 'static) {
        self.cancel();
        let me = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_millis(ms), move || {
            // The timer has fired: its source is gone, only the change is left to run.
            let waiting = me.upgrade().and_then(|me| me.0.take());
            if let Some((_, f)) = waiting {
                f();
            }
        });
        *self.0.borrow_mut() = Some((id, Box::new(f)));
    }

    /// Run the waiting change now. True if there was one.
    pub fn flush(&self) -> bool {
        let waiting = self.0.take();
        match waiting {
            Some((id, f)) => {
                id.remove();
                f();
                true
            }
            None => false,
        }
    }

    /// Forget the waiting change.
    pub fn cancel(&self) {
        if let Some((id, _)) = self.0.take() {
            id.remove();
        }
    }
}
