//! Macros: 8 slots on the keyboard (see device::MACRO_SLOTS), each a list of key steps, put on a key through the keymap.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use adw::prelude::*;

use super::Ctx;
use super::widgets::{keyboard_card, toggle_group};
use crate::device::{Cmd, KeyLayer, MACRO_SLOTS, Macro, Snapshot, macro_label};
use crate::keyboard_view::KeyboardView;
use crate::macros;

/// How a key plays its macro: (driver suffix, label); the index is the firmware's kind byte.
const KINDS: [(&str, &str); 3] = [
    ("", "Plays it on each press"),
    (",toggle", "Press to start, press again to stop"),
    (",hold", "Repeats while held, stops when let go"),
];

/// A key that plays a macro.
struct Use {
    pos: u8,
    layer: KeyLayer,
    /// Index into KINDS.
    kind: u8,
    /// "Q" or "Fn+Q".
    name: String,
}

#[derive(Clone)]
pub struct Macros {
    pub page: adw::PreferencesPage,
    ctx: Rc<Ctx>,
    all: Rc<RefCell<Vec<Macro>>>,
    loaded: Rc<Cell<bool>>,
    /// The open macro's last recording (key, down, ms), so its timing can be switched back on.
    recorded: Rc<RefCell<Option<Events>>>,
    /// The last read failed.
    failed: Rc<Cell<bool>>,
    /// Characters of the last applied text that a macro can't type (left out).
    skipped: Rc<RefCell<Vec<char>>>,
    list: adw::PreferencesGroup,
    list_rows: Rc<RefCell<Vec<gtk::Widget>>>,
    new_btn: gtk::Button,

    editor: adw::PreferencesGroup,
    /// The macro being edited (not saved yet).
    edit: Rc<RefCell<Option<Macro>>>,
    steps_label: gtk::Label,
    record: gtk::ToggleButton,
    text: adw::EntryRow,
    delay: adw::SpinRow,
    keep_timing: adw::SwitchRow,
    repeat: adw::SpinRow,
    save: gtk::Button,
    delete: gtk::Button,
    recording: Rc<RefCell<Option<Recording>>>,

    assign: adw::PreferencesGroup,
    view: KeyboardView,
    layers: adw::ToggleGroup,
    kind: adw::ComboRow,
    put: gtk::Button,
    assign_note: gtk::Label,
}

/// Recorded key events: (HID code, pressed, ms since the recording started).
type Events = Vec<(u8, bool, u64)>;

struct Recording {
    start: Instant,
    events: Events,
    controller: gtk::EventControllerKey,
    root: gtk::Widget,
    /// Stops the recording when the window loses focus.
    focus: Option<(gtk::Window, gtk::glib::SignalHandlerId)>,
}

impl Macros {
    pub fn new(ctx: Rc<Ctx>) -> Self {
        let page = adw::PreferencesPage::new();

        let list = adw::PreferencesGroup::builder()
            .title("Macros")
            .description("A macro plays a series of keys from one key press. This app keeps 8 on the keyboard.")
            .build();
        let new_btn = gtk::Button::builder().label("New macro").valign(gtk::Align::Center).build();
        new_btn.add_css_class("pill");
        list.set_header_suffix(Some(&new_btn));
        page.add(&list);

        let editor = adw::PreferencesGroup::builder().visible(false).build();
        let steps_label = gtk::Label::builder().xalign(0.0).wrap(true).selectable(true).build();
        steps_label.add_css_class("macro-steps");
        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("card");
        steps_label.set_margin_top(12);
        steps_label.set_margin_bottom(12);
        steps_label.set_margin_start(12);
        steps_label.set_margin_end(12);
        card.append(&steps_label);
        editor.add(&card);
        let record = gtk::ToggleButton::builder().label("Record keys").build();
        record.add_css_class("pill");
        let rec_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        rec_box.set_margin_top(12);
        rec_box.set_margin_bottom(12);
        let rec_hint = gtk::Label::builder()
            .label("Records the keys you press in this window. Click again to stop.")
            .xalign(0.0)
            .wrap(true)
            .hexpand(true)
            .build();
        rec_hint.add_css_class("dim-label");
        rec_box.append(&rec_hint);
        rec_box.append(&record);
        editor.add(&rec_box);

        let opts = adw::PreferencesGroup::new();
        let text = adw::EntryRow::builder()
            .title("Or type the text it should type (as on a US keyboard)")
            .show_apply_button(true)
            .build();
        let delay = adw::SpinRow::builder()
            .title("Pause between keys")
            .subtitle("Milliseconds")
            .adjustment(&gtk::Adjustment::new(20.0, 0.0, 2000.0, 5.0, 50.0, 0.0))
            .build();
        let keep_timing = adw::SwitchRow::builder()
            .title("Keep the recorded timing")
            .subtitle("Off: use the pause above between all keys")
            .active(true)
            .build();
        let repeat = adw::SpinRow::builder()
            .title("Plays per press")
            .subtitle("For keys set to play it on each press")
            .adjustment(&gtk::Adjustment::new(1.0, 1.0, 999.0, 1.0, 10.0, 0.0))
            .build();
        opts.add(&text);
        super::widgets::compact_spin(&delay, 4);
        super::widgets::compact_spin(&repeat, 3);
        opts.add(&delay);
        opts.add(&keep_timing);
        opts.add(&repeat);
        opts.set_margin_bottom(12);
        editor.add(&opts);

        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let delete = gtk::Button::builder().label("Delete macro").build();
        delete.add_css_class("pill");
        delete.add_css_class("destructive-action");
        let spacer = gtk::Box::builder().hexpand(true).build();
        let save = gtk::Button::builder().label("Save to keyboard").build();
        save.add_css_class("pill");
        save.add_css_class("suggested-action");
        bar.append(&delete);
        bar.append(&spacer);
        bar.append(&save);
        editor.add(&bar);
        page.add(&editor);

        let assign = adw::PreferencesGroup::builder()
            .title("Put it on a key")
            .description("Keys with a macro show it on the Keymap page, where “Back to default” takes it off again.")
            .visible(false)
            .build();
        let layers = toggle_group(&[("base".into(), "Base layer".into()), ("fn".into(), "Fn layer".into())]);
        let lrow = adw::ActionRow::builder().title("Layer").build();
        lrow.add_suffix(&layers);
        assign.add(&lrow);
        let kind = adw::ComboRow::builder()
            .title("How the key plays it")
            .model(&gtk::StringList::new(&KINDS.map(|k| k.1)))
            .build();
        assign.add(&kind);
        let view = KeyboardView::new(false);
        let hint = gtk::Label::new(Some("Click the key that should play this macro."));
        let kb_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        kb_box.set_margin_top(12);
        kb_box.append(&keyboard_card(&view, &hint));
        assign.add(&kb_box);
        let abar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        abar.set_margin_top(12);
        let assign_note = gtk::Label::builder().xalign(0.0).wrap(true).hexpand(true).build();
        assign_note.add_css_class("dim-label");
        let put = gtk::Button::builder().label("Put on this key").build();
        put.add_css_class("pill");
        put.add_css_class("suggested-action");
        abar.append(&assign_note);
        abar.append(&put);
        assign.add(&abar);
        page.add(&assign);

        let me = Self {
            page,
            ctx,
            all: Rc::default(),
            loaded: Rc::default(),
            recorded: Rc::default(),
            failed: Rc::default(),
            skipped: Rc::default(),
            list,
            list_rows: Rc::default(),
            new_btn,
            editor,
            edit: Rc::default(),
            steps_label,
            record,
            text,
            delay,
            keep_timing,
            repeat,
            save,
            delete,
            recording: Rc::default(),
            assign,
            view,
            layers,
            kind,
            put,
            assign_note,
        };
        me.wire();
        me.refresh_list();
        me
    }

    fn wire(&self) {
        // A recording takes every key pressed in the window: it stops when the page
        // isn't shown any more, so it never goes on out of sight.
        let m = self.clone();
        self.page.connect_unmap(move |_| m.record.set_active(false));
        // Read the slots the first time the page is shown.
        let m = self.clone();
        self.page.connect_map(move |_| {
            if !m.loaded.get() && m.ctx.snap.borrow().is_some() {
                m.loaded.set(true);
                m.ctx.send_always(Cmd::LoadMacros);
            }
        });
        let m = self.clone();
        self.new_btn.connect_clicked(move |_| {
            let free = m.all.borrow().iter().find(|x| x.steps.is_empty()).map(|x| x.slot);
            match free {
                Some(slot) => m.open_checked(Macro { slot, repeat: 1, steps: Vec::new() }),
                None => m.ctx.toast("All 8 macro slots are in use"),
            }
        });
        let m = self.clone();
        self.record.connect_toggled(move |b| {
            if b.is_active() {
                m.start_recording();
            } else {
                m.stop_recording();
            }
        });
        let m = self.clone();
        self.text.connect_apply(move |e| {
            let text = e.text();
            let steps = macros::from_text(&text, m.delay.value() as u16);
            if let Some(x) = m.edit.borrow_mut().as_mut() {
                x.steps = steps;
            }
            *m.skipped.borrow_mut() = macros::untypable(&text);
            *m.recorded.borrow_mut() = None;
            m.refresh_editor();
        });
        // Timing options apply to the open macro right away, not only to the next recording.
        let m = self.clone();
        self.keep_timing.connect_active_notify(move |_| m.retime());
        let m = self.clone();
        self.delay.connect_value_notify(move |_| m.retime());
        let m = self.clone();
        self.repeat.connect_value_notify(move |r| {
            if let Some(x) = m.edit.borrow_mut().as_mut() {
                x.repeat = r.value() as u16;
            }
            m.refresh_buttons();
        });
        let m = self.clone();
        self.save.connect_clicked(move |_| {
            let Some(x) = m.edit.borrow().clone() else { return };
            if m.macro_changed(&x) && !x.steps.is_empty() && !macros::balanced(&x.steps) {
                m.ask_unbalanced(x);
            } else {
                m.save_macro(x);
            }
        });
        let m = self.clone();
        self.delete.connect_clicked(move |_| {
            let Some(slot) = m.edit.borrow().as_ref().map(|x| x.slot) else { return };
            let used = m.keys_using(slot);
            let dialog = adw::AlertDialog::builder()
                .heading(format!("Delete {}?", macro_label(slot)))
                .body(if used.is_empty() {
                    "It isn't on any key.".to_string()
                } else {
                    format!("It's still on {}. Those keys will do nothing until you change them on the Keymap page.", used.join(", "))
                })
                .build();
            dialog.add_responses(&[("cancel", "Cancel"), ("delete", "Delete")]);
            dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
            dialog.set_default_response(Some("cancel"));
            dialog.set_close_response("cancel");
            let m2 = m.clone();
            dialog.connect_response(None, move |_, r| {
                if r == "delete" {
                    m2.ctx.send_always(Cmd::SaveMacro(Macro { slot, repeat: 0, steps: Vec::new() }));
                }
            });
            dialog.present(Some(&m.page));
        });
        let m = self.clone();
        self.kind.connect_selected_notify(move |_| m.refresh_buttons());
        let m = self.clone();
        self.view.connect_selection_changed(move || m.refresh_buttons());
        let m = self.clone();
        self.layers.connect_active_name_notify(move |_| m.refresh_buttons());
        let m = self.clone();
        self.put.connect_clicked(move |_| {
            let Some(slot) = m.edit.borrow().as_ref().map(|x| x.slot) else { return };
            let Some(&pos) = m.view.selected_positions().first() else { return };
            m.ctx.send_always(Cmd::SetKey { pos, layer: m.layer(), action: format!("Macro({slot}{})", m.kind_suffix()) });
        });
    }

    /// Write the open macro (if it changed) and how its keys play it.
    fn save_macro(&self, x: Macro) {
        if self.macro_changed(&x) && !x.steps.is_empty() {
            self.ctx.send_always(Cmd::SaveMacro(x.clone()));
        }
        // A new play mode goes to every key that already plays this macro.
        let suffix = self.kind_suffix();
        for u in self.kind_changes(x.slot) {
            self.ctx.send_always(Cmd::SetKey { pos: u.pos, layer: u.layer, action: format!("Macro({}{suffix})", x.slot) });
        }
    }

    /// Before saving a macro that leaves keys held down: let them go at its end, or
    /// save it as it is only when asked to.
    fn ask_unbalanced(&self, x: Macro) {
        let held: Vec<String> = {
            let fixed = macros::release_held(&x.steps);
            fixed[x.steps.len()..].iter().map(|s| macros::key_name(s.code)).collect()
        };
        let dialog = adw::AlertDialog::builder()
            .heading("Let go of the keys at the end?")
            .body(format!(
                "This macro presses {} and never lets go, so after it plays the computer sees {} held down until you press {} yourself.",
                held.join(", "),
                if held.len() == 1 { "it" } else { "them" },
                if held.len() == 1 { "it" } else { "them" },
            ))
            .build();
        dialog.add_responses(&[("cancel", "Cancel"), ("as-is", "Save as it is"), ("release", "Let go at the end")]);
        dialog.set_response_appearance("as-is", adw::ResponseAppearance::Destructive);
        dialog.set_response_appearance("release", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("release"));
        dialog.set_close_response("cancel");
        let m = self.clone();
        dialog.connect_response(None, move |_, r| match r {
            "release" => {
                let mut fixed = x.clone();
                fixed.steps = macros::release_held(&x.steps);
                *m.recorded.borrow_mut() = None;
                if let Some(e) = m.edit.borrow_mut().as_mut() {
                    e.steps = fixed.steps.clone();
                }
                m.refresh_editor();
                m.save_macro(fixed);
            }
            "as-is" => m.save_macro(x.clone()),
            _ => {}
        });
        dialog.present(Some(&self.page));
    }

    /// Open `x`, first asking whether to drop the open macro's unsaved changes.
    fn open_checked(&self, x: Macro) {
        // A recording in progress is part of the open macro's changes.
        self.record.set_active(false);
        let open = self.edit.borrow().clone();
        let unsaved = open.as_ref().filter(|e| !e.steps.is_empty() && self.macro_changed(e));
        let Some(open) = unsaved else {
            self.open(x);
            return;
        };
        let dialog = adw::AlertDialog::builder()
            .heading("Discard your changes?")
            .body(format!("{} has changes that aren't saved on the keyboard yet.", macro_label(open.slot)))
            .build();
        dialog.add_responses(&[("cancel", "Keep editing"), ("discard", "Discard")]);
        dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let m = self.clone();
        dialog.connect_response(None, move |_, r| {
            if r == "discard" {
                m.open(x.clone());
            }
        });
        dialog.present(Some(&self.page));
    }

    fn kind_suffix(&self) -> &'static str {
        KINDS.get(self.kind.selected() as usize).map_or("", |k| k.0)
    }

    /// Keys that play macro `slot` some other way than the one picked.
    fn kind_changes(&self, slot: u8) -> Vec<Use> {
        let want = self.kind.selected();
        self.uses(slot).into_iter().filter(|u| u.kind as u32 != want).collect()
    }

    /// The open macro differs from what the keyboard has in its slot.
    fn macro_changed(&self, x: &Macro) -> bool {
        self.stored(x.slot).is_none_or(|s| s.steps != x.steps || (s.repeat != x.repeat && !x.steps.is_empty()))
    }

    fn layer(&self) -> KeyLayer {
        if self.layers.active_name().as_deref() == Some("fn") { KeyLayer::Fn } else { KeyLayer::Base }
    }

    fn start_recording(&self) {
        let Some(root) = self.page.root().map(|r| r.upcast::<gtk::Widget>()) else { return };
        let controller = gtk::EventControllerKey::new();
        controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        let rec = self.recording.clone();
        let m = self.clone();
        controller.connect_key_pressed(move |_, _, code, _| {
            if let Some(r) = rec.borrow_mut().as_mut()
                && let Some(h) = macros::evdev_to_hid(code.saturating_sub(8)) {
                    // Ignore auto-repeat while a key is held.
                    let held = r.events.iter().rev().find(|e| e.0 == h).is_some_and(|e| e.1);
                    if !held {
                        r.events.push((h, true, r.start.elapsed().as_millis() as u64));
                    }
                }
            m.show_recording();
            gtk::glib::Propagation::Stop
        });
        let rec = self.recording.clone();
        let m = self.clone();
        controller.connect_key_released(move |_, _, code, _| {
            if let Some(r) = rec.borrow_mut().as_mut()
                && let Some(h) = macros::evdev_to_hid(code.saturating_sub(8))
                    && r.events.iter().any(|e| e.0 == h) {
                        r.events.push((h, false, r.start.elapsed().as_millis() as u64));
                    }
            m.show_recording();
        });
        root.add_controller(controller.clone());
        // Keys pressed in other windows don't reach this one: stop instead of missing them.
        let focus = root.downcast_ref::<gtk::Window>().map(|w| {
            let m = self.clone();
            let id = w.connect_is_active_notify(move |w| {
                if !w.is_active() {
                    m.record.set_active(false);
                }
            });
            (w.clone(), id)
        });
        *self.recording.borrow_mut() = Some(Recording { start: Instant::now(), events: Vec::new(), controller, root, focus });
        self.record.set_label("Stop recording");
        self.record.add_css_class("destructive-action");
        self.show_recording();
    }

    fn stop_recording(&self) {
        let Some(r) = self.recording.borrow_mut().take() else { return };
        r.root.remove_controller(&r.controller);
        if let Some((w, id)) = r.focus {
            w.disconnect(id);
        }
        self.record.set_label("Record keys");
        self.record.remove_css_class("destructive-action");
        if !r.events.is_empty() {
            let steps = macros::from_recording(&r.events, self.keep_timing.is_active(), self.delay.value() as u16);
            if let Some(x) = self.edit.borrow_mut().as_mut() {
                x.steps = steps;
            }
            *self.recorded.borrow_mut() = Some(r.events.clone());
            self.skipped.borrow_mut().clear();
        }
        self.refresh_editor();
    }

    fn show_recording(&self) {
        if let Some(r) = self.recording.borrow().as_ref() {
            let steps = macros::from_recording(&r.events, false, 0);
            self.steps_label.set_label(&if steps.is_empty() {
                "Recording… press the keys now.".to_string()
            } else {
                format!("Recording… {}", macros::describe(&steps))
            });
        }
    }

    /// Re-time the open macro: the same pause everywhere, or its recorded timing.
    fn retime(&self) {
        let pause = self.delay.value() as u16;
        let keep = self.keep_timing.is_active();
        let recorded = self.recorded.borrow().clone();
        if let Some(x) = self.edit.borrow_mut().as_mut() {
            match (keep, recorded) {
                (false, _) => {
                    x.steps = macros::one_key_at_a_time(&x.steps);
                    macros::even_timing(&mut x.steps, pause);
                }
                (true, Some(ev)) => x.steps = macros::from_recording(&ev, true, pause),
                // A macro read from the keyboard has no recording to go back to.
                (true, _) => return,
            }
        } else {
            return;
        }
        self.refresh_editor();
    }

    fn open(&self, x: Macro) {
        self.record.set_active(false);
        *self.recorded.borrow_mut() = None;
        self.skipped.borrow_mut().clear();
        self.repeat.set_value(x.repeat.max(1) as f64);
        self.text.set_text("");
        // Show how the keys with this macro play it now.
        if let Some(u) = self.uses(x.slot).first() {
            self.kind.set_selected(u.kind as u32);
        }
        *self.edit.borrow_mut() = Some(x);
        self.editor.set_visible(true);
        self.assign.set_visible(true);
        self.refresh_editor();
    }

    fn stored(&self, slot: u8) -> Option<Macro> {
        self.all.borrow().iter().find(|x| x.slot == slot).cloned()
    }

    fn refresh_editor(&self) {
        let Some(x) = self.edit.borrow().clone() else { return };
        self.editor.set_title(&macro_label(x.slot));
        let mut text = macros::describe(&x.steps);
        if !x.steps.is_empty() && !macros::balanced(&x.steps) {
            text.push_str("\n\nSome keys are never let go; the computer would see them held down.");
        }
        let skipped = self.skipped.borrow();
        if !skipped.is_empty() {
            let chars: Vec<String> = skipped.iter().map(|c| format!("“{c}”")).collect();
            text.push_str(&format!(
                "\n\nLeft out, a macro can't type {}: it types as a US keyboard, without accents, other scripts or emoji.",
                chars.join(" ")
            ));
        }
        drop(skipped);
        if macros::uses_modifiers(&x.steps) && macros::input_method_running() {
            text.push_str(
                "\n\nShift, Ctrl, Alt and Super in a macro don't reach apps while an input method (fcitx5 or IBus) runs: \
                 the keyboard sends them separately from the other keys, and Hyprland then drops them, so “!” types “1”.",
            );
        }
        self.steps_label.set_label(&text);
        self.refresh_buttons();
    }

    fn refresh_buttons(&self) {
        let x = self.edit.borrow().clone();
        let Some(x) = x else { return };
        let stored = self.stored(x.slot);
        let saved = stored.as_ref().is_some_and(|s| !s.steps.is_empty());
        let changed = self.macro_changed(&x);
        let kind_changes = if saved { self.kind_changes(x.slot) } else { Vec::new() };
        let recording = self.recording.borrow().is_some();
        self.save.set_sensitive(!recording && ((changed && !x.steps.is_empty()) || !kind_changes.is_empty()));
        self.delete.set_sensitive(saved);
        let sel = self.view.selected_positions();
        let key_ok = sel.first().is_some_and(|&p| {
            let snap = self.ctx.snap.borrow();
            self.layer() == KeyLayer::Fn || snap.as_ref().is_some_and(|s| crate::device::keeps_fn(s, p, "Disabled"))
        });
        self.put.set_sensitive(saved && !changed && key_ok);
        let names = |v: &[Use]| v.iter().map(|u| u.name.clone()).collect::<Vec<_>>().join(", ");
        self.assign_note.set_label(&if !saved || changed {
            "Save the macro first.".to_string()
        } else if sel.is_empty() && !kind_changes.is_empty() {
            format!("“Save to keyboard” changes how {} plays it.", names(&kind_changes))
        } else if sel.is_empty() {
            let used = self.keys_using(x.slot);
            if used.is_empty() { "Not on any key yet.".into() } else { format!("On {} now.", used.join(", ")) }
        } else if !key_ok {
            crate::device::LAST_FN_KEY.into()
        } else {
            String::new()
        });
    }

    /// Keys that play macro `slot`.
    fn uses(&self, slot: u8) -> Vec<Use> {
        use iot_driver::key_action::KeyAction;
        let snap = self.ctx.snap.borrow();
        let Some(s) = snap.as_ref() else { return Vec::new() };
        let Some(km) = &s.keymap else { return Vec::new() };
        let mut out = Vec::new();
        let check = |slots: &[crate::device::KeySlot], layer: KeyLayer, out: &mut Vec<Use>| {
            for (i, k) in slots.iter().enumerate() {
                if let KeyAction::Macro { index, kind } = KeyAction::from_config_bytes(k.raw)
                    && index == slot {
                        let name = s.key_names.get(i).filter(|n| !n.is_empty()).cloned().unwrap_or(format!("#{i}"));
                        let prefix = if layer == KeyLayer::Fn { "Fn+" } else { "" };
                        // An unknown kind shows as "on each press", so saving sets a known one.
                        let kind = if (kind as usize) < KINDS.len() { kind } else { 0 };
                        out.push(Use { pos: i as u8, layer, kind, name: format!("{prefix}{name}") });
                    }
            }
        };
        check(&km.base, KeyLayer::Base, &mut out);
        if let Some(f) = &km.fn_layer {
            check(f, KeyLayer::Fn, &mut out);
        }
        out
    }

    /// Keys (as "Q" or "Fn+Q") that play macro `slot`.
    fn keys_using(&self, slot: u8) -> Vec<String> {
        self.uses(slot).into_iter().map(|u| u.name).collect()
    }

    fn refresh_list(&self) {
        for w in self.list_rows.borrow_mut().drain(..) {
            self.list.remove(&w);
        }
        let mut rows: Vec<gtk::Widget> = Vec::new();
        let all = self.all.borrow().clone();
        let used: Vec<&Macro> = all.iter().filter(|x| !x.steps.is_empty()).collect();
        self.new_btn.set_sensitive(self.loaded.get() && !all.is_empty());
        if all.is_empty() && self.failed.get() {
            let r = adw::ActionRow::builder().title("Couldn't read the macros from the keyboard").build();
            let retry = gtk::Button::builder().label("Try again").valign(gtk::Align::Center).build();
            retry.add_css_class("pill");
            let m = self.clone();
            retry.connect_clicked(move |_| {
                m.failed.set(false);
                m.loaded.set(true);
                m.refresh_list();
                m.ctx.send_always(Cmd::LoadMacros);
            });
            r.add_suffix(&retry);
            self.list.add(&r);
            rows.push(r.upcast());
        } else if all.is_empty() {
            let r = adw::ActionRow::builder().title("Reading the macros from the keyboard…").build();
            self.list.add(&r);
            rows.push(r.upcast());
        } else if used.is_empty() {
            let r = adw::ActionRow::builder().title("No macros yet").build();
            self.list.add(&r);
            rows.push(r.upcast());
        }
        for x in used {
            const HOW: [&str; 3] = ["", " (toggle)", " (while held)"];
            let keys: Vec<String> = self.uses(x.slot).into_iter().map(|u| format!("{}{}", u.name, HOW[u.kind as usize])).collect();
            let mut sub = macros::describe(&x.steps);
            if x.repeat > 1 {
                sub.push_str(&format!(", {} times", x.repeat));
            }
            sub.push_str(&if keys.is_empty() { " · not on a key".to_string() } else { format!(" · on {}", keys.join(", ")) });
            let r = adw::ActionRow::builder()
                .title(macro_label(x.slot))
                .subtitle(gtk::glib::markup_escape_text(&sub).as_str())
                .activatable(true)
                .build();
            r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            let m = self.clone();
            let x2 = x.clone();
            r.connect_activated(move |_| m.open_checked(x2.clone()));
            self.list.add(&r);
            rows.push(r.upcast());
        }
        *self.list_rows.borrow_mut() = rows;
    }

    /// Macros arrived from the keyboard: all slots, or one that was just saved.
    pub fn macros(&self, got: Vec<Macro>) {
        if got.is_empty() {
            // Reading failed: offer to try again instead of waiting forever.
            self.loaded.set(false);
            self.all.borrow_mut().clear();
            self.failed.set(true);
            self.refresh_list();
            return;
        }
        self.failed.set(false);
        let open = self.edit.borrow().as_ref().map(|x| x.slot);
        let before = open.and_then(|s| self.stored(s));
        {
            let mut all = self.all.borrow_mut();
            if got.len() == MACRO_SLOTS.len() {
                *all = got.clone();
            } else {
                for x in &got {
                    match all.iter_mut().find(|a| a.slot == x.slot) {
                        Some(a) => *a = x.clone(),
                        None => all.push(x.clone()),
                    }
                }
            }
        }
        // The open macro was saved, deleted or restored: show what the keyboard has now.
        if let Some(slot) = open {
            let changed = self.stored(slot) != before;
            if got.iter().any(|x| x.slot == slot) && (got.len() < MACRO_SLOTS.len() || changed) {
                let now = self.stored(slot).unwrap_or_default();
                if now.steps.is_empty() {
                    *self.edit.borrow_mut() = None;
                    self.editor.set_visible(false);
                    self.assign.set_visible(false);
                } else {
                    *self.edit.borrow_mut() = Some(now);
                    self.refresh_editor();
                }
            }
        }
        self.refresh_list();
        #[cfg(debug_assertions)]
        if got.len() == MACRO_SLOTS.len() {
            // FNKY60_OPEN_MACRO=<slot>: open that macro right away (for screenshots).
            if let Some(x) = std::env::var("FNKY60_OPEN_MACRO").ok().and_then(|v| v.parse::<u8>().ok()).and_then(|s| self.stored(s)) {
                self.open(x);
            }
        }
    }

    /// Every macro slot as last read from the keyboard (empty if not read yet).
    pub fn all(&self) -> Vec<Macro> {
        self.all.borrow().clone()
    }

    /// Read the macros if that hasn't happened yet (the Keymap page offers them too).
    pub fn ensure_loaded(&self) {
        if !self.loaded.get() && self.ctx.snap.borrow().is_some() {
            self.loaded.set(true);
            self.ctx.send_always(Cmd::LoadMacros);
        }
    }

    pub fn update(&self, s: &Snapshot) {
        self.view.set_key_names(&s.key_names);
        if !self.loaded.get() && self.page.is_mapped() {
            self.loaded.set(true);
            self.ctx.send_always(Cmd::LoadMacros);
        }
        // Keymap changes (a macro put on a key) show in the list and the note.
        let m = self.clone();
        gtk::glib::idle_add_local_once(move || {
            m.refresh_list();
            m.refresh_buttons();
        });
    }

    /// The keyboard was unplugged: read the macros again next time.
    pub fn reset(&self) {
        // A recording keeps a key handler on the whole window: take it off first.
        self.record.set_active(false);
        self.stop_recording();
        self.loaded.set(false);
        self.failed.set(false);
        self.all.borrow_mut().clear();
        *self.edit.borrow_mut() = None;
        self.editor.set_visible(false);
        self.assign.set_visible(false);
        self.refresh_list();
    }
}
