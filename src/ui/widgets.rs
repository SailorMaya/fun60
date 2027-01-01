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
