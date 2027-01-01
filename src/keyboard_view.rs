//! Drawn 60% keyboard: click keys to select them, with optional per-key colors,
//! small second labels (like "1.20") and live key-travel fill.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{cairo, pango};

use crate::layout::{self, PlacedKey, ROW_UNITS};

const GAP: f64 = 6.0;
const ROW_H: f64 = 52.0;

/// Row height at the chosen interface size.
fn row_h() -> f64 {
    ROW_H * crate::ui::appearance::factor()
}
const PINK: (f64, f64, f64) = (0.933, 0.757, 0.922);

#[derive(Default)]
struct State {
    keys: Vec<PlacedKey>,
    selected: BTreeSet<usize>,
    multi: bool,
    selectable: bool,
    colors: Vec<Option<(f64, f64, f64)>>,
    subs: Vec<Option<(String, bool)>>,
    /// Pressed depth per key, 0..1.
    fills: Vec<f64>,
    /// Where the key types, 0..1 of travel.
    markers: Vec<Option<f64>>,
    tooltips: Vec<Option<String>>,
    on_change: Vec<Box<dyn Fn()>>,
}

#[derive(Clone)]
pub struct KeyboardView {
    pub area: gtk::DrawingArea,
    st: Rc<RefCell<State>>,
}

impl KeyboardView {
    pub fn new(multi: bool) -> Self {
        let area = gtk::DrawingArea::new();
        area.set_content_height((row_h() * 5.0 + GAP * 4.0) as i32);
        // Follow the interface size (Settings → App).
        if let Some(s) = gtk::Settings::default() {
            let a = area.downgrade();
            s.connect_gtk_xft_dpi_notify(move |_| {
                if let Some(a) = a.upgrade() {
                    a.set_content_height((row_h() * 5.0 + GAP * 4.0) as i32);
                    a.queue_draw();
                }
            });
        }
        area.set_content_width(640);
        area.set_hexpand(true);
        area.set_cursor_from_name(Some("pointer"));
        area.set_has_tooltip(true);
        area.add_css_class("keyboard-view");
        area.update_property(&[gtk::accessible::Property::Label("Keyboard keys")]);
        let st = Rc::new(RefCell::new(State { multi, selectable: true, ..Default::default() }));
        let view = Self { area, st };
        view.set_key_names(&[]);

        let st = view.st.clone();
        view.area.set_draw_func(move |_, cr, w, h| draw(&st.borrow(), cr, w as f64, h as f64));

        let click = gtk::GestureClick::new();
        let v = view.clone();
        click.connect_pressed(move |_, _, x, y| v.click(x, y));
        view.area.add_controller(click);

        let v = view.clone();
        view.area.connect_query_tooltip(move |area, x, y, _, tip| {
            let st = v.st.borrow();
            let Some(i) = hit(&st, area.width() as f64, x as f64, y as f64) else { return false };
            let k = &st.keys[i];
            let extra = st.tooltips.get(i).cloned().flatten();
            let text = match (k.pos, extra) {
                (None, _) => format!("{}: handled by the keyboard itself", k.def.label),
                (Some(_), Some(e)) => format!("{}: {e}", k.def.label),
                (Some(_), None) => k.def.label.to_string(),
            };
            tip.set_text(Some(&text));
            true
        });
        view
    }

    pub fn set_key_names(&self, names: &[String]) {
        let mut st = self.st.borrow_mut();
        st.keys = layout::place(names);
        let n = st.keys.len();
        st.colors = vec![None; n];
        st.subs = vec![None; n];
        st.fills = vec![0.0; n];
        st.markers = vec![None; n];
        st.tooltips = vec![None; n];
        st.selected.retain(|&i| i < n);
        drop(st);
        self.area.queue_draw();
    }

    /// Run `f` for every key with a matrix position: (flat index, position, key).
    pub fn for_each_key(&self, mut f: impl FnMut(usize, u8, &PlacedKey)) {
        for (i, k) in self.st.borrow().keys.iter().enumerate() {
            if let Some(p) = k.pos {
                f(i, p, k);
            }
        }
    }

    pub fn set_color(&self, i: usize, c: Option<(f64, f64, f64)>) {
        if let Some(slot) = self.st.borrow_mut().colors.get_mut(i) {
            *slot = c;
        }
    }
    pub fn set_sub(&self, i: usize, s: Option<(String, bool)>) {
        if let Some(slot) = self.st.borrow_mut().subs.get_mut(i) {
            *slot = s;
        }
    }
    pub fn set_marker(&self, i: usize, m: Option<f64>) {
        if let Some(slot) = self.st.borrow_mut().markers.get_mut(i) {
            *slot = m;
        }
    }
    pub fn set_tooltip(&self, i: usize, t: Option<String>) {
        if let Some(slot) = self.st.borrow_mut().tooltips.get_mut(i) {
            *slot = t;
        }
    }
    pub fn set_selectable(&self, on: bool) {
        self.st.borrow_mut().selectable = on;
        self.area.set_cursor_from_name(if on { Some("pointer") } else { None });
    }
    pub fn redraw(&self) {
        self.area.queue_draw();
    }

    /// Live depth for a matrix position, 0..1.
    pub fn set_depth(&self, pos: u8, frac: f64) {
        let mut st = self.st.borrow_mut();
        if let Some(i) = st.keys.iter().position(|k| k.pos == Some(pos)) {
            st.fills[i] = frac.clamp(0.0, 1.0);
            drop(st);
            self.area.queue_draw();
        }
    }
    pub fn clear_depth(&self) {
        self.st.borrow_mut().fills.iter_mut().for_each(|f| *f = 0.0);
        self.area.queue_draw();
    }

    pub fn selected_positions(&self) -> Vec<u8> {
        let st = self.st.borrow();
        st.selected.iter().filter_map(|&i| st.keys[i].pos).collect()
    }
    pub fn selected_labels(&self) -> Vec<&'static str> {
        let st = self.st.borrow();
        st.selected.iter().map(|&i| st.keys[i].def.label).collect()
    }
    /// Select every configurable key (multi-select views only).
    pub fn select_all(&self) {
        {
            let mut st = self.st.borrow_mut();
            if !st.multi {
                return;
            }
            st.selected = st.keys.iter().enumerate().filter(|(_, k)| k.pos.is_some()).map(|(i, _)| i).collect();
        }
        self.area.queue_draw();
        self.changed();
    }
    pub fn clear_selection(&self) {
        self.st.borrow_mut().selected.clear();
        self.area.queue_draw();
        self.changed();
    }
    pub fn connect_selection_changed(&self, f: impl Fn() + 'static) {
        self.st.borrow_mut().on_change.push(Box::new(f));
    }

    fn changed(&self) {
        // Callbacks may borrow the view again, so take them out while running.
        let cbs = std::mem::take(&mut self.st.borrow_mut().on_change);
        for cb in &cbs {
            cb();
        }
        let mut st = self.st.borrow_mut();
        let added = std::mem::replace(&mut st.on_change, cbs);
        st.on_change.extend(added);
    }

    fn click(&self, x: f64, y: f64) {
        let w = self.area.width() as f64;
        {
            let mut st = self.st.borrow_mut();
            let Some(i) = hit(&st, w, x, y) else { return };
            if st.keys[i].pos.is_none() || !st.selectable {
                return;
            }
            if st.selected.contains(&i) {
                st.selected.remove(&i);
            } else {
                if !st.multi {
                    st.selected.clear();
                }
                st.selected.insert(i);
            }
        }
        self.area.queue_draw();
        self.changed();
    }
}

fn geometry(w: f64, k: &PlacedKey) -> (f64, f64, f64, f64) {
    let u = w / ROW_UNITS;
    let x = k.x * u + GAP / 2.0;
    let y = k.row as f64 * (row_h() + GAP);
    (x, y, k.def.width * u - GAP, row_h())
}

fn hit(st: &State, w: f64, x: f64, y: f64) -> Option<usize> {
    st.keys.iter().position(|k| {
        let (kx, ky, kw, kh) = geometry(w, k);
        x >= kx && x <= kx + kw && y >= ky && y <= ky + kh
    })
}

fn rounded(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    use std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

fn draw(st: &State, cr: &cairo::Context, w: f64, _h: f64) {
    let f = crate::ui::appearance::factor();
    let font = pango::FontDescription::from_string(&format!("Sans Bold {:.1}", 9.5 * f));
    let small = pango::FontDescription::from_string(&format!("Sans Bold {:.1}", 7.5 * f));
    for (i, k) in st.keys.iter().enumerate() {
        let (x, y, kw, kh) = geometry(w, k);
        let configurable = k.pos.is_some();
        let bg = st.colors[i].unwrap_or(if configurable { (0.15, 0.15, 0.15) } else { (0.10, 0.10, 0.10) });
        let lum = 0.2126 * bg.0 + 0.7152 * bg.1 + 0.0722 * bg.2;
        let fg = if lum > 0.5 { (0.07, 0.07, 0.07) } else if configurable { (0.93, 0.93, 0.93) } else { (0.56, 0.56, 0.56) };

        rounded(cr, x, y, kw, kh, 8.0);
        cr.set_source_rgb(bg.0, bg.1, bg.2);
        let _ = cr.fill_preserve();
        cr.set_source_rgb(0.2, 0.2, 0.2);
        cr.set_line_width(1.0);
        let _ = cr.stroke();

        // Live travel fill from the bottom.
        let fill = st.fills[i];
        if fill > 0.0 {
            cr.save().ok();
            rounded(cr, x, y, kw, kh, 8.0);
            cr.clip();
            cr.rectangle(x, y + kh * (1.0 - fill), kw, kh * fill);
            cr.set_source_rgba(PINK.0, PINK.1, PINK.2, 0.45);
            let _ = cr.fill();
            cr.restore().ok();
        }
        if let Some(m) = st.markers[i] {
            cr.save().ok();
            cr.set_source_rgb(PINK.0, PINK.1, PINK.2);
            cr.set_line_width(2.0);
            cr.set_dash(&[4.0, 3.0], 0.0);
            // Depth is drawn from the bottom up, so the line is measured from the bottom too.
            let ly = y + kh * (1.0 - m.clamp(0.0, 1.0));
            cr.move_to(x + 4.0, ly);
            cr.line_to(x + kw - 4.0, ly);
            let _ = cr.stroke();
            cr.restore().ok();
        }

        if st.selected.contains(&i) {
            // Dark under pink, so the outline also shows on pink keys.
            rounded(cr, x + 2.5, y + 2.5, kw - 5.0, kh - 5.0, 6.0);
            cr.set_source_rgb(0.07, 0.07, 0.07);
            cr.set_line_width(2.0);
            let _ = cr.stroke();
            rounded(cr, x + 1.0, y + 1.0, kw - 2.0, kh - 2.0, 7.0);
            cr.set_source_rgb(PINK.0, PINK.1, PINK.2);
            cr.set_line_width(2.5);
            let _ = cr.stroke();
        }

        let layout = pangocairo::functions::create_layout(cr);
        layout.set_font_description(Some(&font));
        layout.set_text(k.def.label);
        layout.set_width(((kw - 4.0) * pango::SCALE as f64) as i32);
        layout.set_ellipsize(pango::EllipsizeMode::End);
        layout.set_alignment(pango::Alignment::Center);
        let (_, lh) = layout.pixel_size();
        let sub = st.subs[i].as_ref();
        let total = lh as f64 + if sub.is_some() { 13.0 } else { 0.0 };
        let ty = y + (kh - total) / 2.0;
        cr.set_source_rgb(fg.0, fg.1, fg.2);
        cr.move_to(x + 2.0, ty);
        pangocairo::functions::show_layout(cr, &layout);

        if let Some((text, accent)) = sub {
            let l2 = pangocairo::functions::create_layout(cr);
            l2.set_font_description(Some(&small));
            l2.set_text(text);
            l2.set_width(((kw - 4.0) * pango::SCALE as f64) as i32);
            l2.set_alignment(pango::Alignment::Center);
            let c = if *accent { PINK } else if lum > 0.5 { (0.2, 0.2, 0.2) } else { (0.66, 0.66, 0.66) };
            cr.set_source_rgb(c.0, c.1, c.2);
            cr.move_to(x + 2.0, ty + lh as f64 + 1.0);
            pangocairo::functions::show_layout(cr, &l2);
        }
    }
}

