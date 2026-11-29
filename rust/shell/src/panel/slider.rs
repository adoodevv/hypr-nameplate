//! Omarchy's PanelSlider (shell/Ui/PanelSlider.qml), drawn with cairo: a 4px
//! round track (the foreground at 0.18) filled in the foreground, a 14px knob
//! ringed 2px in the background that grows by 15% under the pointer, 22px
//! tall, with optional tick marks at each step (the text size's stops).

use gtk::prelude::*;
use gtk::{cairo, gdk, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

type Callback = Rc<RefCell<Option<Box<dyn Fn(f64)>>>>;

#[derive(Clone)]
pub struct Slider {
    pub area: gtk::DrawingArea,
    pub value: Rc<Cell<f64>>,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub hot: Rc<Cell<bool>>,
    pub dragging: Rc<Cell<bool>>,
    /// Drawn at half strength (Omarchy dims a muted channel's slider).
    pub dim: Rc<Cell<bool>>,
    /// Tick marks across the track, one per stop (0 or 1 for none).
    pub ticks: Rc<Cell<usize>>,
    released: Callback,
}

impl Slider {
    /// `moved` runs as the knob moves (pressed, dragged, scrolled);
    /// `right` on a right click.
    pub fn new(
        min: f64,
        max: f64,
        step: f64,
        moved: impl Fn(f64) + 'static,
        right: impl Fn() + 'static,
    ) -> Slider {
        let area = gtk::DrawingArea::new();
        area.set_size_request(-1, 22);
        area.add_events(
            gdk::EventMask::BUTTON_PRESS_MASK
                | gdk::EventMask::BUTTON_RELEASE_MASK
                | gdk::EventMask::POINTER_MOTION_MASK
                | gdk::EventMask::ENTER_NOTIFY_MASK
                | gdk::EventMask::LEAVE_NOTIFY_MASK
                | gdk::EventMask::SCROLL_MASK
                | gdk::EventMask::SMOOTH_SCROLL_MASK,
        );
        area.connect_realize(|w| {
            if let Some(win) = w.window() {
                win.set_cursor(gdk::Cursor::from_name(&w.display(), "pointer").as_ref());
            }
        });
        let s = Slider {
            area,
            value: Rc::new(Cell::new(min)),
            min,
            max,
            step,
            hot: Rc::new(Cell::new(false)),
            dragging: Rc::new(Cell::new(false)),
            dim: Rc::new(Cell::new(false)),
            ticks: Rc::new(Cell::new(0)),
            released: Rc::new(RefCell::new(None)),
        };
        let me = s.clone();
        s.area.connect_draw(move |w, cr| {
            me.draw(w, cr);
            glib::Propagation::Stop
        });
        let moved = Rc::new(moved);
        let (me, m) = (s.clone(), moved.clone());
        s.area.connect_button_press_event(move |w, e| {
            if e.button() == 3 {
                right();
            } else if e.button() == 1 {
                me.dragging.set(true);
                let v = me.value_at(w, e.position().0);
                me.set(v);
                m(v);
            }
            glib::Propagation::Stop
        });
        let (me, m) = (s.clone(), moved.clone());
        s.area.connect_motion_notify_event(move |w, e| {
            if me.dragging.get() {
                let v = me.value_at(w, e.position().0);
                if (v - me.value.get()).abs() > 1e-9 {
                    me.set(v);
                    m(v);
                }
            }
            glib::Propagation::Proceed
        });
        let me = s.clone();
        s.area.connect_button_release_event(move |_, e| {
            if e.button() == 1 && me.dragging.replace(false) {
                if let Some(f) = me.released.borrow().as_ref() {
                    f(me.value.get());
                }
            }
            me.area.queue_draw();
            glib::Propagation::Stop
        });
        let (me, m) = (s.clone(), moved);
        s.area.connect_scroll_event(move |_, e| {
            let up = match e.direction() {
                gdk::ScrollDirection::Up => true,
                gdk::ScrollDirection::Down => false,
                _ => e.delta().1 < 0.0,
            };
            let v = (me.value.get() + if up { me.step } else { -me.step }).clamp(me.min, me.max);
            me.set(v);
            m(v);
            if let Some(f) = me.released.borrow().as_ref() {
                f(v);
            }
            glib::Propagation::Stop
        });
        for hot in [true, false] {
            let me = s.clone();
            let f = move |_: &gtk::DrawingArea, _: &gdk::EventCrossing| {
                me.hot.set(hot);
                me.area.queue_draw();
                glib::Propagation::Proceed
            };
            if hot {
                s.area.connect_enter_notify_event(f);
            } else {
                s.area.connect_leave_notify_event(f);
            }
        }
        s
    }

    /// Run `f` with the value when the knob is let go (or scrolled).
    pub fn on_release(&self, f: impl Fn(f64) + 'static) {
        *self.released.borrow_mut() = Some(Box::new(f));
    }

    fn value_at(&self, w: &gtk::DrawingArea, x: f64) -> f64 {
        let knob = 14.0;
        let width = (w.allocated_width() as f64 - knob).max(1.0);
        let fraction = ((x - knob / 2.0) / width).clamp(0.0, 1.0);
        let raw = self.min + fraction * (self.max - self.min);
        ((raw - self.min) / self.step).round() * self.step + self.min
    }

    pub fn set(&self, v: f64) {
        self.value.set(v.clamp(self.min, self.max));
        self.area.queue_draw();
    }

    fn draw(&self, w: &gtk::DrawingArea, cr: &cairo::Context) {
        let fg = super::fg_rgb();
        let bg = super::bg_rgb();
        let alpha = if self.dim.get() { 0.5 } else { 1.0 };
        let (ww, hh) = (w.allocated_width() as f64, w.allocated_height() as f64);
        let knob = 14.0;
        let (x0, tw, th) = (knob / 2.0, ww - knob, 4.0);
        let ty = ((hh - th) / 2.0).round();
        let bar = |x: f64, width: f64| {
            let r = th / 2.0;
            cr.new_sub_path();
            cr.arc(
                x + width - r,
                ty + r,
                r,
                -std::f64::consts::FRAC_PI_2,
                std::f64::consts::FRAC_PI_2,
            );
            cr.arc(
                x + r,
                ty + r,
                r,
                std::f64::consts::FRAC_PI_2,
                3.0 * std::f64::consts::FRAC_PI_2,
            );
            cr.close_path();
        };
        cr.set_source_rgba(fg.0, fg.1, fg.2, 0.18 * alpha);
        bar(x0, tw);
        let _ = cr.fill();
        let range = (self.max - self.min).max(1e-9);
        let progress = ((self.value.get() - self.min) / range).clamp(0.0, 1.0);
        if progress > 0.0 {
            cr.set_source_rgba(fg.0, fg.1, fg.2, alpha);
            bar(x0, (tw * progress).max(th));
            let _ = cr.fill();
        }
        // Ticks: 2px wide, 4px taller than the track, in the background colour.
        let ticks = self.ticks.get();
        if ticks > 1 {
            cr.set_source_rgba(bg.0, bg.1, bg.2, 1.0);
            for i in 0..ticks {
                let x = (x0 + tw * i as f64 / (ticks - 1) as f64 - 1.0).round();
                cr.rectangle(x, ty - 2.0, 2.0, th + 4.0);
            }
            let _ = cr.fill();
        }
        let scale = if self.hot.get() || self.dragging.get() {
            1.15
        } else {
            1.0
        };
        let r = knob / 2.0 * scale;
        let (cx, cy) = (x0 + tw * progress, ty + th / 2.0);
        cr.set_source_rgba(bg.0, bg.1, bg.2, alpha);
        cr.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        cr.set_source_rgba(fg.0, fg.1, fg.2, alpha);
        cr.arc(cx, cy, r - 2.0 * scale, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
    }
}
