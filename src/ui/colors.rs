//! Per-key colors: the keyboard stores 5 color slots and shows one in LED mode 13.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;

use super::Ctx;
use super::widgets::{keyboard_card, toggle_group};
use crate::device::{COLOR_SLOTS, Cmd, Led, MODE_OWN_COLORS, Snapshot};
use crate::ledcolor;
use crate::keyboard_view::KeyboardView;

/// Quick colors next to the color picker.
const SWATCHES: [(&str, [u8; 3]); 6] = [
    ("Pink", [0xEE, 0xC1, 0xEB]),
    ("White", [0xFF, 0xFF, 0xFF]),
    ("Red", [0xFF, 0x30, 0x30]),
    ("Green", [0x30, 0xFF, 0x60]),
    ("Blue", [0x30, 0x80, 0xFF]),
    ("Off", [0, 0, 0]),
];

#[derive(Clone)]
pub struct Colors {
    pub page: adw::PreferencesPage,
    ctx: Rc<Ctx>,
    view: KeyboardView,
    slots: adw::ToggleGroup,
    slot: Rc<Cell<u8>>,
    /// The slot's colors as edited here, RGB per matrix position.
    data: Rc<RefCell<Option<Vec<u8>>>>,
    /// As last read from the keyboard.
    stored: Rc<RefCell<Option<Vec<u8>>>>,
    /// The same, as the keyboard holds it (LED colors).
    stored_led: Rc<RefCell<Option<Vec<u8>>>>,
    picker: gtk::ColorDialogButton,
    paint: gtk::Button,
    show: gtk::Button,
    save: gtk::Button,
    undo: gtk::Button,
    status: gtk::Label,
    /// Set while the slot buttons are changed from code.
    quiet: Rc<Cell<bool>>,
    /// A slot has been picked since the keyboard connected (on the first snapshot).
    /// Kept apart from `data`, which is also empty while a picked slot loads.
    started: Rc<Cell<bool>>,
    /// A LoadColors was sent and hasn't been answered (by colors or an error).
    loading: Rc<Cell<bool>>,
}

impl Colors {
    pub fn new(ctx: Rc<Ctx>) -> Self {
        let page = adw::PreferencesPage::new();

        let top = adw::PreferencesGroup::builder()
            .description("The keyboard stores 5 sets of key colors. Paint one here, save it, then show it on the keyboard.")
            .build();
        let items: Vec<(String, String)> = (0..COLOR_SLOTS).map(|i| (i.to_string(), (i + 1).to_string())).collect();
        let slots = toggle_group(&items);
        let srow = adw::ActionRow::builder().title("Color slot").build();
        srow.add_suffix(&slots);
        top.add(&srow);
        let show = gtk::Button::builder().label("Show on the keyboard").valign(gtk::Align::Center).build();
        show.add_css_class("pill");
        let show_row = adw::ActionRow::builder()
            .title("Lighting")
            .subtitle("Switches the lighting to this slot's colors")
            .build();
        show_row.add_suffix(&show);
        top.add(&show_row);
        page.add(&top);

        let view = KeyboardView::new(true);
        let hint = gtk::Label::new(Some("Click keys to pick them, then paint them. Black keys stay dark."));
        let kg = adw::PreferencesGroup::new();
        kg.add(&keyboard_card(&view, &hint));

        let tools = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        tools.set_margin_top(12);
        let all = gtk::Button::builder().label("All keys").build();
        all.add_css_class("pill");
        let none = gtk::Button::builder().label("None").build();
        none.add_css_class("pill");
        tools.append(&all);
        tools.append(&none);
        let spacer = gtk::Box::builder().hexpand(true).build();
        tools.append(&spacer);
        let swatches = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        swatches.set_valign(gtk::Align::Center);
        tools.append(&swatches);
        let picker = gtk::ColorDialogButton::new(Some(gtk::ColorDialog::builder().with_alpha(false).build()));
        picker.set_rgba(&gtk::gdk::RGBA::new(0.933, 0.757, 0.922, 1.0));
        picker.set_valign(gtk::Align::Center);
        picker.set_tooltip_text(Some("Paint color"));
        tools.append(&picker);
        let paint = gtk::Button::builder().label("Paint").build();
        paint.add_css_class("pill");
        paint.add_css_class("suggested-action");
        tools.append(&paint);
        kg.add(&tools);
        page.add(&kg);

        let sg = adw::PreferencesGroup::new();
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let status = gtk::Label::builder().xalign(0.0).hexpand(true).wrap(true).build();
        status.add_css_class("dim-label");
        let undo = gtk::Button::builder().label("Undo changes").build();
        undo.add_css_class("pill");
        let save = gtk::Button::builder().label("Save to keyboard").build();
        save.add_css_class("pill");
        save.add_css_class("suggested-action");
        bar.append(&status);
        bar.append(&undo);
        bar.append(&save);
        sg.add(&bar);
        page.add(&sg);

        let me = Self {
            page,
            ctx,
            view,
            slots,
            slot: Rc::new(Cell::new(0)),
            data: Rc::default(),
            stored: Rc::default(),
            stored_led: Rc::default(),
            picker,
            paint,
            show,
            save,
            undo,
            status,
            quiet: Rc::new(Cell::new(false)),
            started: Rc::default(),
            loading: Rc::default(),
        };

        for (name, rgb) in SWATCHES {
            let b = gtk::Button::builder().tooltip_text(name).build();
            b.add_css_class("swatch");
            b.add_css_class("circular");
            let area = gtk::DrawingArea::builder().content_width(18).content_height(18).build();
            area.set_draw_func(move |_, cr, w, h| {
                cr.arc(w as f64 / 2.0, h as f64 / 2.0, 8.0, 0.0, std::f64::consts::TAU);
                cr.set_source_rgb(rgb[0] as f64 / 255.0, rgb[1] as f64 / 255.0, rgb[2] as f64 / 255.0);
                let _ = cr.fill_preserve();
                cr.set_source_rgb(0.4, 0.4, 0.4);
                cr.set_line_width(1.0);
                let _ = cr.stroke();
            });
            b.set_child(Some(&area));
            let m = me.clone();
            b.connect_clicked(move |_| {
                let [r, g, bl] = rgb.map(|v| v as f32 / 255.0);
                m.picker.set_rgba(&gtk::gdk::RGBA::new(r, g, bl, 1.0));
                m.paint_selected();
            });
            swatches.append(&b);
        }

        let m = me.clone();
        all.connect_clicked(move |_| m.view.select_all());
        let m = me.clone();
        none.connect_clicked(move |_| m.view.clear_selection());
        let m = me.clone();
        me.paint.connect_clicked(move |_| m.paint_selected());
        let m = me.clone();
        me.view.connect_selection_changed(move || m.refresh_state());
        let m = me.clone();
        me.undo.connect_clicked(move |_| {
            let stored = m.stored.borrow().clone();
            *m.data.borrow_mut() = stored;
            m.refresh_view();
        });
        let m = me.clone();
        me.save.connect_clicked(move |_| {
            if let Some(data) = m.data.borrow().clone() {
                m.status.set_label("Saving…");
                m.save.set_sensitive(false);
                // The page works in screen colors; the keyboard gets LED values.
                // Keys left as they were keep the keyboard's exact values.
                let was = m.stored.borrow().clone().unwrap_or_default();
                let raw = m.stored_led.borrow().clone().unwrap_or_default();
                let data = data
                    .chunks(3)
                    .enumerate()
                    .flat_map(|(i, p)| {
                        let r = i * 3..i * 3 + 3;
                        match (p, was.get(r.clone()), raw.get(r)) {
                            (p, Some(w), Some(l)) if p == w => l.to_vec(),
                            ([r, g, b], ..) => ledcolor::led_for([*r, *g, *b]).to_vec(),
                            (rest, ..) => rest.to_vec(),
                        }
                    })
                    .collect();
                m.ctx.send_always(Cmd::SaveColors { slot: m.slot.get(), data });
            }
        });
        let m = me.clone();
        me.show.connect_clicked(move |_| {
            let Some(cur) = m.ctx.snap.borrow().as_ref().and_then(|s| s.led) else { return };
            m.ctx.send_always(Cmd::SetLed(Led {
                mode: MODE_OWN_COLORS,
                brightness: if cur.brightness == 0 { 4 } else { cur.brightness },
                dazzle: false,
                slot: m.slot.get(),
                ..cur
            }));
        });
        let m = me.clone();
        me.slots.connect_active_name_notify(move |g| {
            if m.quiet.get() {
                return;
            }
            let Some(n) = g.active_name().and_then(|n| n.parse::<u8>().ok()) else { return };
            if n == m.slot.get() {
                return;
            }
            if m.dirty() {
                m.ask_discard(n);
            } else {
                m.switch_to(n);
            }
        });
        me.refresh_state();
        me
    }

    fn dirty(&self) -> bool {
        let (d, s) = (self.data.borrow(), self.stored.borrow());
        d.is_some() && *d != *s
    }

    fn ask_discard(&self, to: u8) {
        let dialog = adw::AlertDialog::builder()
            .heading("Discard your changes?")
            .body(format!("Slot {} has colors that aren't saved yet.", self.slot.get() + 1))
            .build();
        dialog.add_responses(&[("cancel", "Keep editing"), ("discard", "Discard")]);
        dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let m = self.clone();
        dialog.connect_response(None, move |_, r| {
            if r == "discard" {
                m.switch_to(to);
            } else {
                m.set_slot_buttons(m.slot.get());
            }
        });
        dialog.present(Some(&self.page));
    }

    fn set_slot_buttons(&self, slot: u8) {
        self.quiet.set(true);
        self.slots.set_active_name(Some(&slot.to_string()));
        self.quiet.set(false);
    }

    fn switch_to(&self, slot: u8) {
        self.slot.set(slot);
        self.set_slot_buttons(slot);
        *self.data.borrow_mut() = None;
        *self.stored.borrow_mut() = None;
        *self.stored_led.borrow_mut() = None;
        self.refresh_view();
        self.load(slot);
    }

    fn load(&self, slot: u8) {
        self.loading.set(true);
        self.ctx.send_always(Cmd::LoadColors(slot));
    }

    /// A command failed; if it was the load, the next snapshot asks again.
    pub fn error(&self) {
        self.loading.set(false);
        self.refresh_state();
    }

    fn paint_selected(&self) {
        let c = self.picker.rgba();
        let rgb = [c.red(), c.green(), c.blue()].map(|v| (v * 255.0).round() as u8);
        // Remembered now, so the slot shows this color once it's saved and read back.
        ledcolor::led_for(rgb);
        {
            let mut d = self.data.borrow_mut();
            let Some(d) = d.as_mut() else { return };
            for pos in self.view.selected_positions() {
                let i = pos as usize * 3;
                if let Some(px) = d.get_mut(i..i + 3) {
                    px.copy_from_slice(&rgb);
                }
            }
        }
        self.refresh_view();
    }

    /// The keyboard's colors for a slot arrived.
    pub fn colors(&self, slot: u8, mut data: Vec<u8>) {
        self.loading.set(false);
        if slot != self.slot.get() {
            return;
        }
        // An empty slot reads as all 0xFF; show it as all dark rather than all white.
        if data.iter().all(|&b| b == 0xFF) {
            data.fill(0);
        }
        *self.stored_led.borrow_mut() = Some(data.clone());
        // The keyboard has LED colors: show the screen colors they were made from.
        for px in data.as_chunks_mut::<3>().0 {
            *px = ledcolor::screen_for(*px);
        }
        let keep_edits = self.dirty();
        *self.stored.borrow_mut() = Some(data.clone());
        if !keep_edits {
            *self.data.borrow_mut() = Some(data);
        }
        self.refresh_view();
    }

    fn refresh_view(&self) {
        let data = self.data.borrow().clone();
        let mut keys = Vec::new();
        self.view.for_each_key(|i, pos, _| keys.push((i, pos)));
        for (i, pos) in keys {
            let px = data.as_ref().and_then(|d| d.get(pos as usize * 3..pos as usize * 3 + 3));
            let c = px.filter(|p| p.iter().any(|&v| v > 0)).map(|p| (p[0] as f64 / 255.0, p[1] as f64 / 255.0, p[2] as f64 / 255.0));
            self.view.set_color(i, c);
            self.view.set_tooltip(i, px.map(|p| format!("#{:02X}{:02X}{:02X}", p[0], p[1], p[2])));
        }
        self.view.redraw();
        self.refresh_state();
    }

    pub fn refresh_state(&self) {
        let loaded = self.data.borrow().is_some();
        let dirty = self.dirty();
        let sel = self.view.selected_positions().len();
        self.paint.set_sensitive(loaded && sel > 0);
        self.save.set_sensitive(dirty);
        self.undo.set_sensitive(dirty);
        let snap = self.ctx.snap.borrow();
        let showing = snap.as_ref().and_then(|s| s.led).is_some_and(|l| l.mode == MODE_OWN_COLORS && l.slot == self.slot.get());
        self.show.set_sensitive(!showing && snap.is_some());
        self.show.set_label(if showing { "Showing now" } else { "Show on the keyboard" });
        let text = if !loaded {
            "Reading the colors from the keyboard…".to_string()
        } else if dirty {
            "Not saved yet.".to_string()
        } else if sel > 0 {
            format!("{sel} key{} picked.", if sel == 1 { "" } else { "s" })
        } else {
            "Saved on the keyboard.".to_string()
        };
        self.status.set_label(&text);
    }

    /// The keyboard went away: read the slot again when it's back.
    pub fn reset(&self) {
        *self.data.borrow_mut() = None;
        *self.stored.borrow_mut() = None;
        *self.stored_led.borrow_mut() = None;
        self.started.set(false);
        self.loading.set(false);
        self.view.clear_selection();
        self.refresh_view();
    }

    pub fn update(&self, s: &Snapshot) {
        self.view.set_key_names(&s.key_names);
        if !self.started.replace(true) {
            // Start on the slot the keyboard shows, if it shows one.
            let slot = s.led.filter(|l| l.mode == MODE_OWN_COLORS).map_or(0, |l| l.slot.min(COLOR_SLOTS - 1));
            self.slot.set(slot);
            self.set_slot_buttons(slot);
            self.load(slot);
        } else if !self.loading.get() && self.stored.borrow().is_none() && self.data.borrow().is_none() {
            // The picked slot's read failed: ask again for that slot, never a different one.
            self.load(self.slot.get());
        }
        self.refresh_view();
        // The Show button depends on the new snapshot, which is stored after this.
        let m = self.clone();
        gtk::glib::idle_add_local_once(move || m.refresh_state());
    }
}
