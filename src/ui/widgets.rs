//! Small row builders shared by the pages.

use adw::prelude::*;

/// A read-only "label: value" row.
pub fn info_row(title: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(title).subtitle("–").build();
    row.add_css_class("property");
    row.set_subtitle_selectable(true);
    row
}

/// A row with a slider on the right.
pub fn scale_row(
    title: &str,
    subtitle: Option<&str>,
    (min, max, step): (f64, f64, f64),
    digits: i32,
) -> (adw::ActionRow, gtk::Scale) {
    let row = adw::ActionRow::builder().title(title).build();
    if let Some(s) = subtitle {
        row.set_subtitle(s);
    }
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, min, max, step);
    scale.set_digits(digits);
    scale.set_draw_value(true);
    scale.set_value_pos(gtk::PositionType::Left);
    scale.set_width_request(260);
    scale.set_valign(gtk::Align::Center);
    scale.set_hexpand(true);
    scale.update_property(&[gtk::accessible::Property::Label(title)]);
    row.add_suffix(&scale);
    (row, scale)
}

/// A segmented control with one toggle per (name, label).
pub fn toggle_group(items: &[(String, String)]) -> adw::ToggleGroup {
    let g = adw::ToggleGroup::new();
    g.set_valign(gtk::Align::Center);
    fill_toggle_group(&g, items);
    g
}

pub fn fill_toggle_group(g: &adw::ToggleGroup, items: &[(String, String)]) {
    g.remove_all();
    for (name, label) in items {
        g.add(adw::Toggle::builder().name(name.as_str()).label(label.as_str()).build());
    }
}

/// The drawn keyboard inside a card, with a hint line above it.
pub fn keyboard_card(view: &crate::keyboard_view::KeyboardView, hint: &gtk::Label) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 12);
    b.add_css_class("card");
    b.add_css_class("keyboard-card");
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    hint.add_css_class("dim-label");
    b.append(hint);
    b.append(&view.area);
    b
}

/// Make a spin row's number box small and round (see `row.spin` in style.css):
/// by default it is as wide as a text entry, whatever the numbers need.
pub fn compact_spin(row: &adw::SpinRow, chars: i32) {
    fn find(w: &gtk::Widget) -> Option<gtk::SpinButton> {
        if let Ok(s) = w.clone().downcast::<gtk::SpinButton>() {
            return Some(s);
        }
        let mut c = w.first_child();
        while let Some(child) = c {
            if let Some(s) = find(&child) {
                return Some(s);
            }
            c = child.next_sibling();
        }
        None
    }
    if let Some(spin) = find(row.upcast_ref()) {
        spin.set_width_chars(chars);
        spin.set_max_width_chars(chars);
        // It takes the row's spare room (the title doesn't): keep it at the far end.
        spin.set_hexpand(true);
        spin.set_halign(gtk::Align::End);
        spin.set_valign(gtk::Align::Center);
        gtk::prelude::EditableExt::set_alignment(&spin, 0.5);
    }
}

/// The keyboard at the bottom of the sidebar: name, connection and a status dot.
#[derive(Clone)]
pub struct DeviceCard {
    pub widget: gtk::Box,
    dot: gtk::Box,
    name: gtk::Label,
    detail: gtk::Label,
}

impl DeviceCard {
    pub fn new() -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        widget.add_css_class("device-card");
        let icon_box = gtk::Overlay::new();
        let bubble = gtk::CenterBox::new();
        bubble.set_orientation(gtk::Orientation::Vertical);
        bubble.add_css_class("device-icon");
        bubble.set_valign(gtk::Align::Center);
        let icon = gtk::Image::from_icon_name("input-keyboard-symbolic");
        icon.set_halign(gtk::Align::Center);
        bubble.set_center_widget(Some(&icon));
        icon_box.set_child(Some(&bubble));
        let dot = gtk::Box::new(gtk::Orientation::Vertical, 0);
        dot.add_css_class("device-dot");
        dot.set_halign(gtk::Align::End);
        dot.set_valign(gtk::Align::End);
        icon_box.add_overlay(&dot);
        icon_box.set_valign(gtk::Align::Center);
        widget.append(&icon_box);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_valign(gtk::Align::Center);
        text.set_hexpand(true);
        let name = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["device-name"]).build();
        let detail = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["dim-label", "caption"]).build();
        text.append(&name);
        text.append(&detail);
        widget.append(&text);
        let me = Self { widget, dot, name, detail };
        me.disconnected();
        me
    }

    pub fn connected(&self, model: &str, connection: &str, firmware: &str) {
        self.name.set_label(model);
        self.detail.set_label(&format!("{connection}\nFirmware {firmware}"));
        self.dot.add_css_class("on");
        self.widget.remove_css_class("off");
        self.widget.update_property(&[gtk::accessible::Property::Label(&format!("{model}, connected by {connection}"))]);
    }

    pub fn disconnected(&self) {
        self.name.set_label("Not connected");
        self.detail.set_label("Plug in the keyboard");
        self.dot.remove_css_class("on");
        self.widget.add_css_class("off");
        self.widget.update_property(&[gtk::accessible::Property::Label("Keyboard not connected")]);
    }
}
