use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use iot_driver::key_action::{CONSUMER_KEYS, KeyAction};

use super::Ctx;
use super::widgets::{keyboard_card, toggle_group};
use crate::device::{Cmd, KeyLayer, Snapshot, default_action, fn_keys, keeps_fn};
use crate::keyboard_view::KeyboardView;

/// Firmware actions offered besides plain keys and media keys.
const SPECIAL: [&str; 13] = [
    "Fn",
    "Disabled",
    "Win Lock",
    "Game Mode",
    "Fn Lock",
    "NKRO Toggle",
    "WASD Swap",
    "BT Pairing",
    "LED Brightness Up",
    "LED Brightness Down",
    "LED Speed Up",
    "LED Speed Down",
    "Report Mode",
];

#[derive(Clone)]
pub struct Keymap {
    pub page: adw::PreferencesPage,
    ctx: Rc<Ctx>,
    view: KeyboardView,
    layers: adw::ToggleGroup,
    layer: Rc<Cell<KeyLayer>>,
    sel_group: adw::PreferencesGroup,
    search: gtk::SearchEntry,
    flow: adw::WrapBox,
    buttons: Rc<RefCell<HashMap<String, gtk::Button>>>,
    reset: gtk::Button,
    note: gtk::Label,
    fn_list: gtk::Label,
    /// Chips for the macros saved on the keyboard, first in the list.
    macro_chips: Rc<RefCell<Vec<(String, gtk::Button)>>>,
}

impl Keymap {
    pub fn new(ctx: Rc<Ctx>) -> Self {
        let page = adw::PreferencesPage::new();

        let top = adw::PreferencesGroup::new();
        let layers = toggle_group(&[("base".into(), "Base layer".into()), ("fn".into(), "Fn layer".into())]);
        let lrow = adw::ActionRow::builder()
            .title("Layer")
            .subtitle("The Fn layer is what keys do while you hold Fn")
            .build();
        lrow.add_suffix(&layers);
        top.add(&lrow);
        let fn_row = adw::ActionRow::builder()
            .title("Keys that work as Fn")
            .subtitle("Any key can be Fn, the Fn key can be something else; one key always stays Fn.")
            .build();
        let fn_list = gtk::Label::builder().wrap(true).xalign(1.0).build();
        fn_list.add_css_class("dim-label");
        fn_row.add_suffix(&fn_list);
        top.add(&fn_row);
        page.add(&top);

        let view = KeyboardView::new(false);
        let hint = gtk::Label::new(Some(
            "Click a key, then pick what it should do. Pink text shows keys that don't do what their keycap says.",
        ));
        let kg = adw::PreferencesGroup::new();
        kg.add(&keyboard_card(&view, &hint));
        page.add(&kg);

        let sel_group = adw::PreferencesGroup::builder().title("Pick a key").build();
        let reset = gtk::Button::builder().label("Back to the keycap").valign(gtk::Align::Center).build();
        reset.add_css_class("pill");
        sel_group.set_header_suffix(Some(&reset));
        let note = gtk::Label::builder().xalign(0.0).wrap(true).visible(false).build();
        note.add_css_class("dim-label");
        let search = gtk::SearchEntry::builder().placeholder_text("Search, for example Volume, Home, F13").build();
        search.set_margin_bottom(12);
        let flow = adw::WrapBox::builder().child_spacing(8).line_spacing(8).build();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .max_content_height(340)
            .propagate_natural_height(true)
            .child(&flow)
            .build();
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.append(&note);
        body.append(&search);
        body.append(&scroll);
        sel_group.add(&body);
        page.add(&sel_group);

        let me = Self {
            page,
            ctx,
            view,
            layers,
            layer: Rc::new(Cell::new(KeyLayer::Base)),
            sel_group,
            search,
            flow,
            buttons: Rc::new(RefCell::new(HashMap::new())),
            reset,
            note,
            fn_list,
            macro_chips: Rc::default(),
        };
        me.fill_actions();
        me.wire();
        me.layers.set_active_name(Some("base"));
        me.selection_changed();
        me
    }

    /// Every action the app offers, as the driver spells it, in a sensible order.
    fn action_list() -> Vec<String> {
        let mut out = Vec::new();
        let key = |code: u8| KeyAction::Key(monsgeek_transport::protocol::HidUsage::new(code)).to_string();
        // Letters, digits, Enter…Space, symbols, F-keys, navigation, numpad, F13+.
        for code in (0x04..=0x73u8).chain(0xE0..=0xE7) {
            let name = key(code);
            if !name.contains('?') && !name.starts_with("0x") {
                out.push(name);
            }
        }
        for (_, name) in CONSUMER_KEYS {
            out.push(name.to_string());
        }
        out.extend(SPECIAL.iter().map(|s| s.to_string()));
        // Keep only what parses back to the same text, so a click writes exactly what it says.
        out.retain(|s| s.parse::<KeyAction>().is_ok_and(|a| a.to_string() == *s));
        let mut seen = std::collections::HashSet::new();
        out.retain(|s| seen.insert(s.clone()));
        out
    }

    fn fill_actions(&self) {
        for action in Self::action_list() {
            let b = gtk::Button::with_label(&action);
            b.add_css_class("pill");
            b.add_css_class("action-chip");
            let me = self.clone();
            let a = action.clone();
            b.connect_clicked(move |_| {
                if let Some(&pos) = me.view.selected_positions().first() {
                    me.ctx.send(Cmd::SetKey { pos, layer: me.layer.get(), action: a.clone() });
                }
            });
            self.flow.append(&b);
            self.buttons.borrow_mut().insert(action, b);
        }
    }

    /// Offer the saved macros (made on the Macros page) as choices.
    pub fn set_macros(&self, list: &[crate::device::Macro]) {
        if list.is_empty() {
            return; // reading failed; keep what's shown
        }
        for (action, b) in self.macro_chips.borrow_mut().drain(..) {
            self.flow.remove(&b);
            self.buttons.borrow_mut().remove(&action);
        }
        let mut chips = Vec::new();
        for m in list.iter().filter(|m| !m.steps.is_empty()).rev() {
            let action = format!("Macro({})", m.slot);
            let mut label = format!("Macro {}", m.slot as u32 + 1);
            if let Some(p) = crate::macros::text_preview(&m.steps) {
                let p: String = p.trim().chars().take(12).collect();
                label.push_str(&format!(": {p}…"));
            }
            let b = gtk::Button::with_label(&label);
            b.add_css_class("pill");
            b.add_css_class("action-chip");
            b.set_tooltip_text(Some("Plays the macro once per press. Hold or toggle playback: put it on the key from the Macros page."));
            let me = self.clone();
            let a = action.clone();
            b.connect_clicked(move |_| {
                if let Some(&pos) = me.view.selected_positions().first() {
                    me.ctx.send(Cmd::SetKey { pos, layer: me.layer.get(), action: a.clone() });
                }
            });
            self.flow.prepend(&b);
            self.buttons.borrow_mut().insert(action.clone(), b.clone());
            chips.push((action, b));
        }
        *self.macro_chips.borrow_mut() = chips;
        self.filter();
        self.selection_changed();
    }

    fn filter(&self) {
        let q = self.search.text().to_lowercase();
        for (name, b) in self.buttons.borrow().iter() {
            let label = b.label().map(|l| l.to_lowercase()).unwrap_or_default();
            b.set_visible(q.is_empty() || name.to_lowercase().contains(&q) || label.contains(&q));
        }
    }

    fn wire(&self) {
        let me = self.clone();
        self.search.connect_search_changed(move |_| me.filter());

        let me = self.clone();
        self.layers.connect_active_name_notify(move |g| {
            me.layer.set(if g.active_name().as_deref() == Some("fn") { KeyLayer::Fn } else { KeyLayer::Base });
            me.refresh_view();
            me.selection_changed();
        });

        let me = self.clone();
        self.view.connect_selection_changed(move || me.selection_changed());

        let me = self.clone();
        self.reset.connect_clicked(move |_| {
            if let Some(&pos) = me.view.selected_positions().first() {
                me.ctx.send(Cmd::ResetKey { pos, layer: me.layer.get() });
            }
        });
    }

    fn layer_name(&self) -> &'static str {
        match self.layer.get() {
            KeyLayer::Base => "base layer",
            KeyLayer::Fn => "Fn layer",
        }
    }

    fn selection_changed(&self) {
        let snap = self.ctx.snap.borrow();
        self.selection_changed_with(snap.as_ref());
    }

    fn selection_changed_with(&self, s: Option<&Snapshot>) {
        let pos = self.view.selected_positions().first().copied();
        let label = self.view.selected_labels().first().copied();
        for b in self.buttons.borrow().values() {
            b.remove_css_class("suggested-action");
        }
        let (Some(pos), Some(label), Some(s)) = (pos, label, s) else {
            self.sel_group.set_title("Pick a key");
            self.sel_group.set_description(Some("Click a key on the keyboard above."));
            self.set_editable(false, None);
            return;
        };
        let layer = self.layer.get();
        let now = s.slot(pos, layer).map(|k| k.action.clone());
        self.sel_group.set_title(&format!("{label} on the {}", self.layer_name()));
        self.sel_group.set_description(Some(&match &now {
            Some(a) if a == "Disabled" && layer == KeyLayer::Fn => "Now: nothing extra (types its base key)".to_string(),
            Some(a) => format!("Now: {}", friendly(a)),
            None => "Not read from the keyboard".to_string(),
        }));
        if let Some(b) = now.as_ref().and_then(|a| self.buttons.borrow().get(a).cloned()) {
            b.add_css_class("suggested-action");
        }
        if s.keymap.is_none() {
            self.set_editable(false, Some("The key table couldn't be read from the keyboard."));
        } else if layer == KeyLayer::Base && !keeps_fn(s, pos, "Disabled") {
            self.set_editable(
                false,
                Some("This is the only key that works as Fn. Make another key Fn first, then this one can change."),
            );
        } else {
            self.set_editable(true, None);
        }
    }

    fn set_editable(&self, on: bool, note: Option<&str>) {
        self.search.set_sensitive(on);
        self.flow.set_sensitive(on);
        self.reset.set_sensitive(on);
        self.note.set_visible(note.is_some());
        if let Some(n) = note {
            self.note.set_label(n);
        }
    }

    fn refresh_view(&self) {
        let snap = self.ctx.snap.borrow();
        if let Some(s) = snap.as_ref() {
            self.refresh_view_with(s);
        }
    }

    fn refresh_view_with(&self, s: &Snapshot) {
        let layer = self.layer.get();
        let mut updates = Vec::new();
        self.view.for_each_key(|i, pos, _| {
            let name = s.key_names.get(pos as usize).cloned().unwrap_or_default();
            let Some(slot) = s.slot(pos, layer) else {
                updates.push((i, None, None));
                return;
            };
            let default = default_action(&name, layer);
            let is_default = match layer {
                KeyLayer::Base => default.as_deref() == Some(slot.action.as_str()),
                KeyLayer::Fn => slot.action == "Disabled",
            };
            let sub = if is_default { None } else { Some((short(&slot.action), layer == KeyLayer::Base)) };
            let tip = if layer == KeyLayer::Fn && slot.action == "Disabled" {
                "Fn + this key: nothing extra".to_string()
            } else {
                format!("sends {}", slot.action)
            };
            updates.push((i, sub, Some(tip)));
        });
        for (i, sub, tip) in updates {
            self.view.set_sub(i, sub);
            self.view.set_tooltip(i, tip);
        }
        self.view.redraw();
    }

    pub fn update(&self, s: &Snapshot) {
        self.view.set_key_names(&s.key_names);
        let names: Vec<String> = fn_keys(s).iter().map(|&p| keycap_label(s, p)).collect();
        self.fn_list.set_label(&if names.is_empty() { "none".to_string() } else { names.join(", ") });
        self.refresh_view_with(s);
        self.selection_changed_with(Some(s));
    }
}

/// How a key is labelled on the keyboard drawing ("Caps", "Menu"), for lists.
fn keycap_label(s: &Snapshot, pos: u8) -> String {
    crate::layout::place(&s.key_names)
        .iter()
        .find(|k| k.pos == Some(pos))
        .map(|k| k.def.label.to_string())
        .unwrap_or_else(|| s.key_names.get(pos as usize).cloned().unwrap_or_default())
}

/// Fit an action name on a keycap.
/// Macro actions as the Macros page names them ("Macro(0,hold)" is "Macro 1, while held").
fn friendly(a: &str) -> String {
    use iot_driver::key_action::KeyAction;
    match a.parse::<KeyAction>() {
        Ok(KeyAction::Macro { index, kind }) => {
            let how = match kind {
                1 => ", press to start and stop",
                2 => ", repeats while held",
                _ => "",
            };
            format!("Macro {}{how}", index as u32 + 1)
        }
        _ => a.to_string(),
    }
}

fn short(a: &str) -> String {
    if let Ok(iot_driver::key_action::KeyAction::Macro { index, .. }) = a.parse() {
        return format!("Macro {}", index as u32 + 1);
    }
    let s = a
        .replace("Volume ", "Vol ")
        .replace("Brightness", "Bri")
        .replace("Previous", "Prev")
        .replace("Application", "Menu")
        .replace("Escape", "Esc");
    if s.chars().count() > 9 { format!("{}…", s.chars().take(8).collect::<String>()) } else { s }
}
