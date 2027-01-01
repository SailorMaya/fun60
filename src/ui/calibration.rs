//! The calibration dialog, opened from Settings.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;

use super::Ctx;
use super::widgets::keyboard_card;
use crate::calibrate::CalState;
use crate::device::Cmd;
use crate::keyboard_view::KeyboardView;

const DONE: (f64, f64, f64) = (0.89, 0.62, 0.84);
const TODO: (f64, f64, f64) = (0.30, 0.30, 0.32);

#[derive(Clone)]
pub struct Calibration {
    ctx: Rc<Ctx>,
    dialog: adw::Dialog,
    step: gtk::Label,
    text: gtk::Label,
    view: KeyboardView,
    progress: gtk::ProgressBar,
    start: gtk::Button,
    finish: gtk::Button,
    running: Rc<Cell<bool>>,
    /// Layout index → matrix position, for coloring keys.
    keys: Rc<RefCell<Vec<(usize, u8)>>>,
}

impl Calibration {
    pub fn new(ctx: Rc<Ctx>) -> Self {
        let step = gtk::Label::builder().xalign(0.0).wrap(true).build();
        step.add_css_class("title-2");
        let text = gtk::Label::builder().xalign(0.0).wrap(true).build();
        let view = KeyboardView::new(false);
        view.set_selectable(false);
        let hint = gtk::Label::new(Some("Keys turn pink once they've been pressed all the way down."));
        let progress = gtk::ProgressBar::builder().show_text(true).build();
        let start = gtk::Button::builder().label("Start calibration").build();
        start.add_css_class("pill");
        start.add_css_class("suggested-action");
        let finish = gtk::Button::builder().label("Finish now").visible(false).build();
        finish.add_css_class("pill");
        let buttons = gtk::Box::builder().spacing(12).halign(gtk::Align::Center).build();
        buttons.append(&start);
        buttons.append(&finish);

        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .margin_top(12)
            .margin_bottom(24)
            .margin_start(24)
            .margin_end(24)
            .build();
        body.append(&step);
        body.append(&text);
        body.append(&keyboard_card(&view, &hint));
        body.append(&progress);
        body.append(&buttons);

        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&adw::HeaderBar::new());
        tv.set_content(Some(&body));
        let dialog = adw::Dialog::builder().title("Calibration").content_width(900).child(&tv).build();

        let me = Self {
            ctx,
            dialog,
            step,
            text,
            view,
            progress,
            start,
            finish,
            running: Rc::default(),
            keys: Rc::default(),
        };
        let m = me.clone();
        me.start.connect_clicked(move |_| {
            m.running.set(true);
            m.dialog.set_can_close(false);
            m.start.set_visible(false);
            m.step.set_label("Starting…");
            m.ctx.send_always(Cmd::CalibrateStart);
        });
        let m = me.clone();
        me.finish.connect_clicked(move |_| {
            m.finish.set_sensitive(false);
            m.ctx.send_always(Cmd::CalibrateFinish);
        });
        let m = me.clone();
        me.dialog.connect_close_attempt(move |_| {
            if m.running.get() {
                m.text.set_label("Calibration is running: press the remaining keys or use Finish now.");
            }
        });
        me
    }

    /// Open the dialog on its first screen.
    pub fn present(&self, parent: &impl IsA<gtk::Widget>) {
        let Some(names) = self.ctx.snap.borrow().as_ref().map(|s| s.key_names.clone()) else { return };
        self.view.set_key_names(&names);
        let mut keys = Vec::new();
        self.view.for_each_key(|i, pos, _| keys.push((i, pos)));
        *self.keys.borrow_mut() = keys;
        self.paint(&[]);
        self.step.set_label("Calibrate the keys");
        self.text.set_label(
            "The keyboard measures every switch at rest and pressed all the way down, so actuation points and Rapid Trigger are accurate.\n\n\
             1. Take your hands off the keyboard for 3 seconds.\n\
             2. Press every key all the way down, one at a time or several at once, until all are pink. \
             It finishes by itself when the last key is done.\n\n\
             While calibrating, this keyboard doesn't type anywhere (your other keyboard still does). \
             Your actuation points, key assignments and lighting stay as they are.",
        );
        self.progress.set_visible(false);
        self.start.set_label("Start calibration");
        self.start.set_visible(true);
        self.finish.set_visible(false);
        self.dialog.present(Some(parent));
    }

    fn paint(&self, done: &[u8]) {
        for &(i, pos) in self.keys.borrow().iter() {
            self.view.set_color(i, Some(if done.contains(&pos) { DONE } else { TODO }));
        }
        self.view.redraw();
    }

    pub fn state(&self, st: CalState) {
        match st {
            CalState::Released { secs_left } => {
                self.step.set_label(&format!("Step 1 of 2: hands off ({secs_left})"));
                self.text.set_label("Don't touch the keyboard while it measures the keys at rest.");
                self.progress.set_visible(false);
            }
            CalState::Pressed { done, total, idle_finish_in } => {
                self.step.set_label("Step 2 of 2: press every key all the way down");
                let mut t = String::from("Press each key firmly to the bottom. Pink keys are done.");
                if let Some(s) = idle_finish_in {
                    t.push_str(&format!("\n\nNo new key for a while: it finishes by itself in {s} s."));
                }
                self.text.set_label(&t);
                self.progress.set_visible(true);
                self.progress.set_fraction(done.len() as f64 / total.max(1) as f64);
                self.progress.set_text(Some(&format!("{} of {total} keys", done.len())));
                self.finish.set_visible(true);
                self.finish.set_sensitive(true);
                self.paint(&done);
            }
            CalState::Finished { done, total, missing } => {
                self.end();
                // The last key may have finished it: show the final count and keys.
                self.paint(&done);
                self.progress.set_visible(true);
                self.progress.set_fraction(done.len() as f64 / total.max(1) as f64);
                self.progress.set_text(Some(&format!("{} of {total} keys", done.len())));
                let done = done.len();
                if missing.is_empty() {
                    self.step.set_label("Calibration done");
                    self.text.set_label(&format!("All {total} keys are calibrated and saved on the keyboard."));
                } else {
                    self.step.set_label(&format!("Calibration saved for {done} of {total} keys"));
                    self.text.set_label(&format!(
                        "Not pressed all the way: {}.\n\nCalibrate again to include them.",
                        missing.join(", ")
                    ));
                }
                self.start.set_label("Calibrate again");
                self.start.set_visible(true);
            }
            CalState::Failed(e) => {
                self.end();
                self.progress.set_visible(false);
                self.step.set_label("Calibration stopped");
                self.text.set_label(&e);
                self.start.set_label("Try again");
                self.start.set_visible(true);
            }
        }
    }

    fn end(&self) {
        self.running.set(false);
        self.dialog.set_can_close(true);
        self.finish.set_visible(false);
    }
}
