use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;

use super::widgets::{keyboard_card, scale_row};
use super::{Ctx, Debounce};
use crate::device::{Cmd, Led, Snapshot};
use crate::ledcolor;
use crate::keyboard_view::KeyboardView;

/// Effects that run on the keyboard by themselves. Music, screen sync and
/// per-key pictures need the PC to stream data, so they are left out for now.
const MODES: [(u8, &str); 22] = [
    (0, "Off"),
    (1, "Constant"),
    (2, "Breathing"),
    (3, "Neon"),
    (4, "Wave"),
    (5, "Ripple"),
    (6, "Raindrop"),
    (7, "Snake"),
    (8, "Reactive"),
    (9, "Converge"),
    (10, "Sine wave"),
    (11, "Kaleidoscope"),
    (12, "Line wave"),
    (13, "Your own key colors"),
    (14, "Laser"),
    (15, "Circle wave"),
    (16, "Starry"),
    (17, "Aurora"),
    (18, "Flash away"),
    (19, "Layered"),
    (23, "Train"),
    (24, "Fireworks"),
];

/// Effect used for Off when the keyboard has none to keep (Constant).
const DARK_DEFAULT: u8 = 1;

#[derive(Clone)]
pub struct Lighting {
    pub page: adw::PreferencesPage,
    ctx: Rc<Ctx>,
    view: KeyboardView,
    mode: adw::ComboRow,
    modes: gtk::StringList,
    /// A mode the keyboard is in that MODES doesn't list (music or screen sync, set by
    /// the vendor app). It gets its own entry after MODES, so it is kept, not replaced.
    other: Rc<Cell<Option<u8>>>,
    /// Brightness to go back to when an effect is picked after Off.
    last_brightness: Rc<Cell<u8>>,
    /// The effect kept on the keyboard while the lights are off.
    dark_mode: Rc<Cell<u8>>,
    brow: adw::ActionRow,
    srow: adw::ActionRow,
    color_group: adw::PreferencesGroup,
    brightness: gtk::Scale,
    speed: gtk::Scale,
    color: gtk::ColorDialogButton,
    rainbow: adw::SwitchRow,
}

impl Lighting {
    pub fn new(ctx: Rc<Ctx>) -> Self {
        let page = adw::PreferencesPage::new();

        let view = KeyboardView::new(true);
        view.set_selectable(false);
        let hint = gtk::Label::new(Some("Preview of the current lighting. Painting single keys comes in a later version."));
        let kg = adw::PreferencesGroup::new();
        kg.add(&keyboard_card(&view, &hint));
        page.add(&kg);

        let g = adw::PreferencesGroup::builder().title("Effect").build();
        let names: Vec<&str> = MODES.iter().map(|m| m.1).collect();
        let modes = gtk::StringList::new(&names);
        let mode = adw::ComboRow::builder().title("Effect").model(&modes).build();
        let (brow, brightness) = scale_row("Brightness", None, (0.0, 4.0, 1.0), 0);
        let (srow, speed) = scale_row("Speed", None, (0.0, 4.0, 1.0), 0);
        for s in [&brightness, &speed] {
            for v in 0..=4 {
                s.add_mark(v as f64, gtk::PositionType::Bottom, None);
            }
            s.set_draw_value(false);
        }
        g.add(&mode);
        g.add(&brow);
        g.add(&srow);
        page.add(&g);

        let cg = adw::PreferencesGroup::builder().title("Color").build();
        let color = gtk::ColorDialogButton::new(Some(gtk::ColorDialog::builder().with_alpha(false).build()));
        color.set_valign(gtk::Align::Center);
        let crow = adw::ActionRow::builder().title("Color").subtitle("Used when the rainbow cycle is off").build();
        crow.add_suffix(&color);
        let rainbow = adw::SwitchRow::builder().title("Rainbow cycle").build();
        cg.add(&crow);
        cg.add(&rainbow);
        page.add(&cg);

        let me = Self {
            page,
            ctx: ctx.clone(),
            view,
            mode,
            modes,
            other: Rc::default(),
            last_brightness: Rc::new(Cell::new(4)),
            dark_mode: Rc::new(Cell::new(DARK_DEFAULT)),
            brow,
            srow,
            color_group: cg,
            brightness,
            speed,
            color,
            rainbow,
        };

        let deb = Rc::new(Debounce::default());
        let send = {
            let me = me.clone();
            let ctx = ctx.clone();
            move |delay: u64| {
                me.preview();
                if ctx.syncing() {
                    return;
                }
                let led = me.current();
                let ctx = ctx.clone();
                deb.run(delay, move || ctx.send(Cmd::SetLed(led)));
            }
        };
        let s = send.clone();
        let m = me.clone();
        me.mode.connect_selected_notify(move |_| {
            // Off keeps the effect and sets brightness 0 (see `current`); the slider
            // keeps showing the brightness an effect picked after Off gets back.
            if !m.ctx.syncing() && !m.off_selected() && m.brightness.value().round() == 0.0 {
                m.brightness.set_value(m.last_brightness.get() as f64);
            }
            m.refresh_rows();
            s(0);
        });
        let s = send.clone();
        me.brightness.connect_value_changed(move |_| s(250));
        let s = send.clone();
        me.speed.connect_value_changed(move |_| s(250));
        let s = send.clone();
        me.color.connect_rgba_notify(move |_| s(150));
        let s = send;
        me.rainbow.connect_active_notify(move |_| s(0));
        me
    }

    /// What to send the keyboard. On this keyboard mode 0 ("Off") only stops the
    /// animation and leaves the lights on (checked 2027-01-02); brightness 0 turns
    /// them off, so Off is the current effect at brightness 0.
    fn current(&self) -> Led {
        // An unchanged color goes back exactly as the keyboard has it (its screen
        // color may only be a guess, which wouldn't convert back to the same value).
        let picked = self.picked();
        let had = self.ctx.snap.borrow().as_ref().and_then(|s| s.led).map(|l| l.rgb);
        let rgb = match had {
            Some(v) if ledcolor::screen_for(v) == picked => v,
            _ => ledcolor::led_for(picked),
        };
        let led = self.state(rgb);
        if self.off_selected() { Led { mode: self.dark_mode.get(), brightness: 0, ..led } } else { led }
    }

    /// The controls as a Led, with color `rgb` as given.
    fn state(&self, rgb: [u8; 3]) -> Led {
        Led {
            mode: self.selected_mode(),
            brightness: self.brightness.value().round() as u8,
            speed: self.speed.value().round() as u8,
            rgb,
            dazzle: self.rainbow.is_active(),
            slot: self.ctx.snap.borrow().as_ref().and_then(|s| s.led).map_or(0, |l| l.slot),
        }
    }

    /// The color picked, as it looks on screen.
    fn picked(&self) -> [u8; 3] {
        let c = self.color.rgba();
        [c.red(), c.green(), c.blue()].map(|v| (v * 255.0).round() as u8)
    }

    /// "Off" is the first effect in the list.
    fn off_selected(&self) -> bool {
        self.mode.selected() == 0
    }

    /// The mode picked in the Effect row; with nothing picked, what the keyboard has.
    fn selected_mode(&self) -> u8 {
        let i = self.mode.selected() as usize;
        match (MODES.get(i), self.other.get()) {
            (Some(m), _) => m.0,
            (None, Some(o)) if i == MODES.len() => o,
            _ => self.ctx.snap.borrow().as_ref().and_then(|s| s.led).map_or(0, |l| l.mode),
        }
    }

    /// Brightness, speed and color do nothing while the lights are off.
    fn refresh_rows(&self) {
        let on = !self.off_selected();
        self.brow.set_sensitive(on);
        self.srow.set_sensitive(on);
        self.color_group.set_sensitive(on);
    }

    /// Show roughly what the keyboard shows, from the controls (not the keyboard).
    fn preview(&self) {
        // The picked color as it looks on screen, not what the LEDs get.
        let led = self.state(self.picked());
        let led = if self.off_selected() { Led { brightness: 0, ..led } } else { led };
        let level = 0.25 + led.brightness as f64 * 0.1875;
        let base = (0.086, 0.086, 0.086);
        let mix = |c: (f64, f64, f64)| {
            (base.0 + (c.0 - base.0) * level, base.1 + (c.1 - base.1) * level, base.2 + (c.2 - base.2) * level)
        };
        let rgb = (led.rgb[0] as f64 / 255.0, led.rgb[1] as f64 / 255.0, led.rgb[2] as f64 / 255.0);
        let mut updates = Vec::new();
        self.view.for_each_key(|i, _, k| {
            // Mode 13 shows a stored color slot; the Key colors page previews that.
            let c = if led.mode == 0 || led.brightness == 0 || led.mode == 13 {
                None
            } else if led.dazzle {
                let hue = (k.x + k.def.width / 2.0) / crate::layout::ROW_UNITS;
                Some(mix(hsv(hue * 0.92, 0.45, 1.0)))
            } else {
                Some(mix(rgb))
            };
            updates.push((i, c));
        });
        for (i, c) in updates {
            self.view.set_color(i, c);
        }
        self.view.redraw();
    }

    pub fn update(&self, s: &Snapshot) {
        self.view.set_key_names(&s.key_names);
        self.page.set_sensitive(s.led.is_some());
        let Some(led) = s.led else { return };
        let extra = MODES.len() as u32;
        // Brightness 0 is how the lights are off; mode 0 at any other brightness is
        // an effect stopped where it was (the lights stay on), so it isn't shown as Off.
        let found = if led.brightness == 0 { Some(0) } else { MODES.iter().skip(1).position(|m| m.0 == led.mode).map(|i| i + 1) };
        if led.brightness == 0 {
            self.dark_mode.set(if led.mode == 0 { DARK_DEFAULT } else { led.mode });
        } else if led.mode != 0 {
            self.dark_mode.set(led.mode);
        }
        match found {
            Some(i) => {
                self.mode.set_selected(i as u32);
                if self.other.take().is_some() {
                    self.modes.remove(extra);
                }
            }
            None => {
                let label = if led.mode == 0 { "Stopped effect".to_string() } else { format!("Other effect ({})", led.mode) };
                if self.other.replace(Some(led.mode)).is_some() {
                    self.modes.splice(extra, 1, &[label.as_str()]);
                } else {
                    self.modes.append(&label);
                }
                self.mode.set_selected(extra);
            }
        }
        if led.brightness > 0 {
            self.last_brightness.set(led.brightness);
        }
        // While off, the slider shows the brightness the lights come back at.
        self.brightness.set_value(if led.brightness == 0 { self.last_brightness.get() } else { led.brightness } as f64);
        self.speed.set_value(led.speed as f64);
        let [r, g, b] = ledcolor::screen_for(led.rgb).map(|v| v as f32 / 255.0);
        self.color.set_rgba(&gtk::gdk::RGBA::new(r, g, b, 1.0));
        self.rainbow.set_active(led.dazzle);
        self.refresh_rows();
        self.preview();
    }
}

fn hsv(h: f64, s: f64, v: f64) -> (f64, f64, f64) {
    let i = (h * 6.0).floor();
    let f = h * 6.0 - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - f * s), v * (1.0 - (1.0 - f) * s));
    match i as i64 % 6 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    }
}
