//! Drawn 60% keyboard: click keys to select them, with optional per-key colors,
//! small second labels (like "1.20") and live key-travel fill.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{cairo, pango};

use crate::layout::{self, PlacedKey, ROW_UNITS};

/// Space between keys.
const GAP: f64 = 5.0;
/// Largest key unit (1u plus its gap) at interface size 1, so a wide window
/// doesn't draw huge keys.
const MAX_UNIT: f64 = 58.0;
/// Case around the keys: its edge to the outermost keys.
const CASE_PAD: f64 = 10.0;
/// Narrowest width the view asks for.
const MIN_WIDTH: f64 = 640.0;

/// Where the keyboard is drawn in a view `w` wide: 1u keys are square, so the
/// whole board keeps the keyboard's shape at any width.
#[derive(Clone, Copy)]
struct Frame {
    /// One key unit, gap included.
    u: f64,
    /// Top-left corner of the case.
    x: f64,
    y: f64,
}

impl Frame {
    fn new(w: f64) -> Self {
        let max = MAX_UNIT * crate::ui::appearance::factor();
        let u = ((w - 2.0 * CASE_PAD + GAP) / ROW_UNITS).clamp(1.0, max);
        Frame { u, x: ((w - Self::case_w(u)) / 2.0).max(0.0).floor(), y: 0.0 }
    }
    fn case_w(u: f64) -> f64 {
        ROW_UNITS * u - GAP + 2.0 * CASE_PAD
    }
    fn case_h(u: f64) -> f64 {
        layout::ROWS.len() as f64 * u - GAP + 2.0 * CASE_PAD
    }
    /// Height the view needs at width `w`.
    fn height_for(w: f64) -> i32 {
        Self::case_h(Self::new(w).u).ceil() as i32
    }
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
        area.set_content_height(Frame::height_for(MIN_WIDTH));
        // The height follows the width, so the keys keep their shape.
        area.connect_resize(|a, w, _| {
            let h = Frame::height_for(w as f64);
            if a.content_height() != h {
                // A size change asked for during layout is dropped: ask once it's done.
                let a = a.downgrade();
                gtk::glib::idle_add_local_once(move || {
                    if let Some(a) = a.upgrade() {
                        a.set_content_height(h);
                    }
                });
            }
        });
        // Follow the interface size (Settings → App).
        if let Some(s) = gtk::Settings::default() {
            let a = area.downgrade();
            s.connect_gtk_xft_dpi_notify(move |_| {
                if let Some(a) = a.upgrade() {
                    a.set_content_height(Frame::height_for(a.width().max(MIN_WIDTH as i32) as f64));
                    a.queue_draw();
                }
            });
        }
        area.set_content_width(MIN_WIDTH as i32);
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

fn geometry(f: Frame, k: &PlacedKey) -> (f64, f64, f64, f64) {
    let x = f.x + CASE_PAD + k.x * f.u;
    let y = f.y + CASE_PAD + k.row as f64 * f.u;
    (x, y, k.def.width * f.u - GAP, f.u - GAP)
}

/// A shorter label for keys whose name doesn't fit on the key.
fn short_label(label: &str) -> Option<&'static str> {
    match label {
        "Backspace" => Some("Bksp"),
        _ => None,
    }
}

fn hit(st: &State, w: f64, x: f64, y: f64) -> Option<usize> {
    let f = Frame::new(w);
    st.keys.iter().position(|k| {
        let (kx, ky, kw, kh) = geometry(f, k);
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
    let frame = Frame::new(w);
    // Smaller keys get smaller text, so labels still fit.
    let scale = (frame.u / (MAX_UNIT * f)).clamp(0.75, 1.0);
    let font = pango::FontDescription::from_string(&format!("Sans Bold {:.1}", 9.5 * f * scale));
    let small = pango::FontDescription::from_string(&format!("Sans Bold {:.1}", 7.5 * f * scale));
    let radius = (frame.u * 0.13).clamp(4.0, 8.0);

    // The keyboard's case, with a lighter edge.
    let (cw, ch) = (Frame::case_w(frame.u), Frame::case_h(frame.u));
    rounded(cr, frame.x + 0.5, frame.y + 0.5, cw - 1.0, ch - 1.0, radius + CASE_PAD * 0.8);
    cr.set_source_rgb(0.055, 0.055, 0.055);
    let _ = cr.fill_preserve();
    cr.set_source_rgb(0.24, 0.24, 0.24);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    for (i, k) in st.keys.iter().enumerate() {
        let (x, y, kw, kh) = geometry(frame, k);
        let configurable = k.pos.is_some();
        let bg = st.colors[i].unwrap_or(if configurable { (0.15, 0.15, 0.15) } else { (0.10, 0.10, 0.10) });
        let lum = 0.2126 * bg.0 + 0.7152 * bg.1 + 0.0722 * bg.2;
        let fg = if lum > 0.5 { (0.07, 0.07, 0.07) } else if configurable { (0.93, 0.93, 0.93) } else { (0.56, 0.56, 0.56) };

        rounded(cr, x, y, kw, kh, radius);
        cr.set_source_rgb(bg.0, bg.1, bg.2);
        let _ = cr.fill_preserve();
        cr.set_source_rgb(0.2, 0.2, 0.2);
        cr.set_line_width(1.0);
        let _ = cr.stroke();

        // Live travel fill from the bottom.
        let fill = st.fills[i];
        if fill > 0.0 {
            cr.save().ok();
            rounded(cr, x, y, kw, kh, radius);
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
            rounded(cr, x + 2.5, y + 2.5, kw - 5.0, kh - 5.0, (radius - 2.0).max(2.0));
            cr.set_source_rgb(0.07, 0.07, 0.07);
            cr.set_line_width(2.0);
            let _ = cr.stroke();
            rounded(cr, x + 1.0, y + 1.0, kw - 2.0, kh - 2.0, (radius - 1.0).max(2.0));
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
        if let (true, Some(short)) = (layout.is_ellipsized(), short_label(k.def.label)) {
            layout.set_text(short);
        }
        let (_, lh) = layout.pixel_size();
        let sub = st.subs[i].as_ref();
        let total = lh as f64 + if sub.is_some() { 13.0 * scale } else { 0.0 };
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


#[cfg(test)]
mod tests {
    use super::*;

    fn all_names() -> Vec<String> {
        layout::ROWS.iter().flat_map(|r| r.iter().map(|k| k.name.to_string())).collect()
    }

    /// The board keeps its shape: 1u keys are square at any width, and it fits the view.
    #[test]
    fn keys_are_square_and_fit() {
        for w in [640.0, 900.0, 1400.0, 3000.0] {
            let f = Frame::new(w);
            let keys = layout::place(&all_names());
            for k in &keys {
                let (x, y, kw, kh) = geometry(f, k);
                assert!(x >= 0.0 && x + kw <= w, "{} fits in {w}", k.def.label);
                assert!(y + kh <= Frame::height_for(w) as f64);
                if k.def.width == 1.0 {
                    assert!((kw - kh).abs() < 1e-9, "{} is square at {w}", k.def.label);
                }
            }
            // Every row ends at the same place.
            let ends: Vec<f64> = (0..5)
                .map(|r| keys.iter().filter(|k| k.row == r).map(|k| { let g = geometry(f, k); g.0 + g.2 }).fold(0.0, f64::max))
                .collect();
            assert!(ends.iter().all(|e| (e - ends[0]).abs() < 1e-9), "{ends:?}");
        }
    }

    /// FNKY60_RENDER_DIR=<dir> cargo test render: raw images of the board at a few widths.
    #[test]
    fn render() {
        let Some(dir) = std::env::var_os("FNKY60_RENDER_DIR") else { return };
        let names = all_names();
        for (w, lit) in [(640, true), (900, true), (1400, false)] {
            let mut st = State { multi: true, selectable: true, ..Default::default() };
            st.keys = layout::place(&names);
            let n = st.keys.len();
            st.colors = vec![None; n];
            st.subs = vec![None; n];
            st.fills = vec![0.0; n];
            st.markers = vec![None; n];
            st.tooltips = vec![None; n];
            for (i, k) in st.keys.iter().enumerate() {
                if lit {
                    let h = (k.x + k.def.width / 2.0) / ROW_UNITS;
                    let c = |o: f64| 0.6 + 0.4 * ((h + o) * std::f64::consts::TAU).cos().abs();
                    st.colors[i] = Some((c(0.0), c(0.33), c(0.66)));
                } else {
                    st.subs[i] = Some(("1.20".into(), k.def.label == "W"));
                    if ["W", "A", "S", "D"].contains(&k.def.label) {
                        st.selected.insert(i);
                        st.markers[i] = Some(0.35);
                        st.fills[i] = 0.6;
                    }
                }
            }
            let h = Frame::height_for(w as f64) + 40;
            let mut surf = cairo::ImageSurface::create(cairo::Format::ARgb32, w, h).unwrap();
            let cr = cairo::Context::new(&surf).unwrap();
            cr.set_source_rgb(0.118, 0.118, 0.118);
            cr.paint().unwrap();
            draw(&st, &cr, w as f64, h as f64);
            drop(cr);
            // Raw BGRA rows (cairo here has no PNG support): keyboard-<w>x<h>-<stride>.bgra
            let stride = surf.stride();
            let path = std::path::Path::new(&dir).join(format!("keyboard-{w}x{h}-{stride}.bgra"));
            std::fs::write(path, &*surf.data().unwrap()).unwrap();
        }
    }
}
