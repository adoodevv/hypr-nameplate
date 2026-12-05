//! Omarchy 4.6's big globe (Elsewhen's Globe.qml), for the world clock: an
//! orthographic globe with the coastlines, a graticule, the day/night line
//! and the major city of every zone, gold where the sun is up. Drag to turn
//! it (and throw it), click a city to pick it and turn it to face you.
//! Names drop out while it moves, as Omarchy's do, to keep it smooth.
//!
//! The panel owns everything around it (the zoom from the hero globe, the
//! footer, the jump box); this is the disc.

use gtk::prelude::*;
use gtk::{cairo, gdk, glib, pango};
use nameplate::elsewhen::{self as ew, GlobeCity, Placed, Plot};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

pub type Rgb = (f64, f64, f64);
/// Told the name and zone of a city picked or tapped.
type CityHook = RefCell<Option<Box<dyn Fn(&str, &str)>>>;

#[derive(Clone, Copy)]
pub struct Colors {
    pub fg: Rgb,
    pub bg: Rgb,
    pub accent: Rgb,
    pub daylight: Rgb,
}

const DRAG_SPIN_RATE: f64 = 0.45; // degrees per pixel
const DRAG_TILT_RATE: f64 = 0.35;
const DRAG_LAT_LIMIT: f64 = 80.0;
const FLY_LAT_LIMIT: f64 = 70.0;
const THROW_DECAY: f64 = 0.96; // per 16 ms
const FLIGHT_MS: f64 = 800.0;
/// The caption size, and Omarchy's estimate of a character's width in it.
const CAPTION: f64 = 10.0;

struct Flight {
    start: Instant,
    spin: (f64, f64),
    lat: (f64, f64),
}

fn mix(a: Rgb, b: Rgb, t: f64) -> Rgb {
    (
        a.0 + (b.0 - a.0) * t,
        a.1 + (b.1 - a.1) * t,
        a.2 + (b.2 - a.2) * t,
    )
}

fn rgba(cr: &cairo::Context, c: Rgb, a: f64) {
    cr.set_source_rgba(c.0, c.1, c.2, a);
}

fn out_cubic(t: f64) -> f64 {
    1.0 - (1.0 - t).powi(3)
}

pub struct Globe {
    pub area: gtk::DrawingArea,
    colors: Cell<Colors>,
    font: String,
    /// Every city on it: home, the built-in ones, tracked and jumped-to.
    cities: RefCell<Vec<GlobeCity>>,
    home: RefCell<String>,
    tracked: RefCell<Vec<String>>,
    pub spin: Cell<f64>,
    pub view_lat: Cell<f64>,
    velocity: Cell<f64>,
    dragging: Cell<bool>,
    moved: Cell<bool>,
    last: Cell<(f64, f64)>,
    /// "label|zone" of the picked city: an index would move as cities land.
    selected: RefCell<String>,
    /// Waiting for a city to join before picking it.
    pending: RefCell<String>,
    flight: RefCell<Option<Flight>>,
    ticking: Cell<bool>,
    last_tick: Cell<Option<Instant>>,
    /// The panel's zoom is running: draw the light version.
    pub transitioning: Cell<bool>,
    now_ms: Cell<f64>,
    on_select: CityHook,
    on_tap: CityHook,
}

fn key(c: &GlobeCity) -> String {
    format!("{}|{}", c.0, c.1)
}

impl Globe {
    pub fn new(colors: Colors, font: String) -> Rc<Globe> {
        let area = gtk::DrawingArea::new();
        area.set_hexpand(true);
        area.set_vexpand(true);
        area.add_events(
            gdk::EventMask::BUTTON_PRESS_MASK
                | gdk::EventMask::BUTTON_RELEASE_MASK
                | gdk::EventMask::POINTER_MOTION_MASK
                | gdk::EventMask::LEAVE_NOTIFY_MASK,
        );
        let g = Rc::new(Globe {
            area,
            colors: Cell::new(colors),
            font,
            cities: RefCell::new(Vec::new()),
            home: RefCell::new(String::new()),
            tracked: RefCell::new(Vec::new()),
            spin: Cell::new(20.0),
            view_lat: Cell::new(20.0),
            velocity: Cell::new(0.0),
            dragging: Cell::new(false),
            moved: Cell::new(false),
            last: Cell::new((0.0, 0.0)),
            selected: RefCell::new(String::new()),
            pending: RefCell::new(String::new()),
            flight: RefCell::new(None),
            ticking: Cell::new(false),
            last_tick: Cell::new(None),
            transitioning: Cell::new(false),
            now_ms: Cell::new(0.0),
            on_select: RefCell::new(None),
            on_tap: RefCell::new(None),
        });
        g.wire();
        g
    }

    pub fn on_select(&self, f: impl Fn(&str, &str) + 'static) {
        *self.on_select.borrow_mut() = Some(Box::new(f));
    }
    pub fn on_tap(&self, f: impl Fn(&str, &str) + 'static) {
        *self.on_tap.borrow_mut() = Some(Box::new(f));
    }

    /// The cities (merged by the panel), home's name and the tracked names.
    pub fn set_cities(self: &Rc<Self>, cities: Vec<GlobeCity>, home: &str, tracked: Vec<String>) {
        *self.cities.borrow_mut() = cities;
        *self.home.borrow_mut() = home.to_lowercase();
        *self.tracked.borrow_mut() = tracked.iter().map(|t| t.to_lowercase()).collect();
        let pending = self.pending.borrow().clone();
        if !pending.is_empty() {
            if let Some(i) = self.index_of_key(&pending) {
                self.pending.borrow_mut().clear();
                self.pick(i, true);
            }
        }
        self.area.queue_draw();
    }

    pub fn set_now(&self, ms: f64) {
        self.now_ms.set(ms);
        self.area.queue_draw();
    }

    /// The picked city, if any.
    pub fn selected(&self) -> Option<GlobeCity> {
        let k = self.selected.borrow().clone();
        self.cities.borrow().iter().find(|c| key(c) == k).cloned()
    }

    pub fn is_home(&self, name: &str) -> bool {
        let h = self.home.borrow();
        !h.is_empty() && name.to_lowercase() == *h
    }
    pub fn is_tracked(&self, name: &str) -> bool {
        self.tracked.borrow().contains(&name.to_lowercase())
    }

    fn index_of_key(&self, k: &str) -> Option<usize> {
        self.cities.borrow().iter().position(|c| key(c) == k)
    }

    pub fn index_of(&self, label: &str, zone: &str) -> Option<usize> {
        self.cities
            .borrow()
            .iter()
            .position(|c| c.0 == label && c.1 == zone)
    }

    fn reduced(&self) -> bool {
        self.dragging.get()
            || self.flight.borrow().is_some()
            || self.transitioning.get()
            || self.velocity.get().abs() > 0.01
    }

    pub fn radius(w: f64, h: f64) -> f64 {
        (w.min(h) / 2.0 - 6.0).max(40.0)
    }

    /// Near-side cities, most important first, thinned so the dots don't touch.
    fn plotted(&self, r: f64) -> Vec<Plot> {
        let cities = self.cities.borrow();
        let sel = self.selected.borrow().clone();
        let mut cand: Vec<Plot> = cities
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                let p = ew::project(c.2, c.3, self.spin.get(), self.view_lat.get(), r);
                if !p.visible {
                    return None;
                }
                let (phi, lam, p0) = (
                    c.2.to_radians(),
                    (c.3 - self.spin.get()).to_radians(),
                    self.view_lat.get().to_radians(),
                );
                let cosc = p0.sin() * phi.sin() + p0.cos() * phi.cos() * lam.cos();
                let keep = self.is_home(&c.0) || self.is_tracked(&c.0) || key(c) == sel;
                Some(Plot {
                    index: i,
                    x: p.x,
                    y: p.y,
                    cosc,
                    rank: c.4,
                    keep,
                })
            })
            .collect();
        cand.sort_by(|a, b| {
            b.keep
                .cmp(&a.keep)
                .then(a.rank.cmp(&b.rank))
                .then(b.cosc.total_cmp(&a.cosc))
        });
        ew::declutter(&cand, 19.0)
    }

    /// Up to 14 names beside their dots, none on the rim or overlapping.
    fn labels(&self, plots: &[Plot], w: f64) -> Vec<Placed> {
        if self.reduced() {
            return Vec::new();
        }
        let cities = self.cities.borrow();
        let cand: Vec<(usize, usize, f64, f64, u8, f64)> = plots
            .iter()
            .filter(|p| p.cosc >= 0.12)
            .map(|p| {
                let rank = if p.keep { 0 } else { p.rank };
                (p.index, cities[p.index].0.chars().count(), p.x, p.y, rank, p.cosc)
            })
            .collect();
        ew::layout_labels(&cand, CAPTION * 0.62, CAPTION + 3.0, 14, w / 2.0 - 4.0, 6.0)
    }

    /// The city at a point measured from the disc's centre: its name counts as
    /// part of it, and wins over a neighbouring dot.
    pub fn hit_at(&self, px: f64, py: f64) -> Option<usize> {
        let (w, h) = self.size();
        let r = Globe::radius(w, h);
        let plots = self.plotted(r);
        for l in self.labels(&plots, w) {
            if px >= l.x - 3.0 && px <= l.x + l.w + 3.0 && py >= l.y - 3.0 && py <= l.y + l.h + 3.0 {
                return Some(l.index);
            }
        }
        let mut best = None;
        let mut best_d = 13.0;
        for p in &plots {
            let d = (px - p.x).hypot(py - p.y);
            if d < best_d {
                best_d = d;
                best = Some(p.index);
            }
        }
        best
    }

    fn size(&self) -> (f64, f64) {
        (
            self.area.allocated_width() as f64,
            self.area.allocated_height() as f64,
        )
    }

    /// Pick city `i` (and turn it to face you); None clears.
    pub fn pick(self: &Rc<Self>, i: usize, fly: bool) {
        let c = self.cities.borrow().get(i).cloned();
        let Some(c) = c else {
            return;
        };
        let changed = *self.selected.borrow() != key(&c);
        *self.selected.borrow_mut() = key(&c);
        if fly {
            self.fly_to(c.2, c.3);
        }
        if changed {
            if let Some(f) = self.on_select.borrow().as_ref() {
                f(&c.0, &c.1);
            }
        }
        self.area.queue_draw();
    }

    pub fn clear_pick(&self) {
        self.selected.borrow_mut().clear();
        self.area.queue_draw();
    }

    /// Turn to (lat, lon) over 800 ms, the short way round.
    pub fn fly_to(self: &Rc<Self>, lat: f64, lon: f64) {
        self.velocity.set(0.0);
        let spin = self.spin.get();
        *self.flight.borrow_mut() = Some(Flight {
            start: Instant::now(),
            spin: (spin, spin + ew::shortest_turn(spin, lon)),
            lat: (
                self.view_lat.get(),
                lat.clamp(-FLY_LAT_LIMIT, FLY_LAT_LIMIT),
            ),
        });
        self.tick();
    }

    /// Go to a city by name and zone, or to the place picked for it; one not
    /// on the globe yet is picked once the panel adds it (`set_cities`).
    /// Returns false when the panel should add it.
    pub fn go_to(self: &Rc<Self>, label: &str, zone: &str, place: Option<(f64, f64)>) -> bool {
        let found = self.index_of(label, zone).filter(|&i| match place {
            Some((la, lo)) => {
                let c = &self.cities.borrow()[i];
                (c.2 - la).abs() < 0.5 && (c.3 - lo).abs() < 0.5
            }
            None => true,
        });
        if let Some(i) = found {
            self.pending.borrow_mut().clear();
            self.pick(i, true);
            return true;
        }
        if let Some((la, lo)) = place {
            self.fly_to(la, lo);
        }
        *self.pending.borrow_mut() = format!("{label}|{zone}");
        false
    }

    /// One animation tick at a time: the flight, then the throw's coasting.
    fn tick(self: &Rc<Self>) {
        if self.ticking.replace(true) {
            return;
        }
        self.last_tick.set(Some(Instant::now()));
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(std::time::Duration::from_millis(16), move || {
            let Some(g) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let now = Instant::now();
            let dt = g
                .last_tick
                .replace(Some(now))
                .map_or(16.0, |t| now.duration_since(t).as_secs_f64() * 1000.0);
            let mut busy = false;
            let done = {
                let flight = g.flight.borrow();
                match flight.as_ref() {
                    Some(f) => {
                        let t = (f.start.elapsed().as_secs_f64() * 1000.0 / FLIGHT_MS).min(1.0);
                        let e = out_cubic(t);
                        g.spin.set(f.spin.0 + (f.spin.1 - f.spin.0) * e);
                        g.view_lat.set(f.lat.0 + (f.lat.1 - f.lat.0) * e);
                        busy = true;
                        t >= 1.0
                    }
                    None => false,
                }
            };
            if done {
                g.flight.borrow_mut().take();
            }
            if !g.dragging.get() && g.velocity.get().abs() > 0.01 && g.flight.borrow().is_none() {
                let steps = dt / 16.0;
                g.spin.set(g.spin.get() + g.velocity.get() * steps);
                g.velocity.set(g.velocity.get() * THROW_DECAY.powf(steps));
                busy = true;
            }
            g.area.queue_draw();
            if busy || g.flight.borrow().is_some() {
                glib::ControlFlow::Continue
            } else {
                g.velocity.set(0.0);
                g.ticking.set(false);
                g.area.queue_draw(); // the names come back
                glib::ControlFlow::Break
            }
        });
    }

    fn wire(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.area.connect_draw(move |w, cr| {
            if let Some(g) = weak.upgrade() {
                let (width, height) = (w.allocated_width() as f64, w.allocated_height() as f64);
                cr.translate(width / 2.0, height / 2.0);
                g.paint(cr, width, height);
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        self.area.connect_button_press_event(move |_, e| {
            if let Some(g) = weak.upgrade() {
                if e.button() == 1 {
                    g.last.set(e.position());
                    g.moved.set(false);
                    g.dragging.set(true);
                    g.velocity.set(0.0);
                    g.flight.borrow_mut().take();
                    g.set_cursor("grabbing");
                }
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        self.area.connect_motion_notify_event(move |w, e| {
            let Some(g) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let (x, y) = e.position();
            if g.dragging.get() {
                let (lx, ly) = g.last.get();
                let (dx, dy) = (x - lx, y - ly);
                if dx.abs() + dy.abs() > 2.0 {
                    g.moved.set(true);
                }
                g.spin.set(g.spin.get() - dx * DRAG_SPIN_RATE);
                g.view_lat.set(
                    (g.view_lat.get() + dy * DRAG_TILT_RATE).clamp(-DRAG_LAT_LIMIT, DRAG_LAT_LIMIT),
                );
                g.velocity.set(-dx * DRAG_SPIN_RATE);
                g.last.set((x, y));
                w.queue_draw();
            } else {
                let (cw, ch) = g.size();
                let over = g.hit_at(x - cw / 2.0, y - ch / 2.0).is_some();
                g.set_cursor(if over { "pointer" } else { "grab" });
            }
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(self);
        self.area.connect_button_release_event(move |_, e| {
            let Some(g) = weak.upgrade() else {
                return glib::Propagation::Stop;
            };
            if e.button() != 1 || !g.dragging.replace(false) {
                return glib::Propagation::Stop;
            }
            g.set_cursor("grab");
            if g.moved.get() {
                g.tick(); // the throw coasts on
                return glib::Propagation::Stop;
            }
            g.velocity.set(0.0);
            let (x, y) = e.position();
            let (cw, ch) = g.size();
            match g.hit_at(x - cw / 2.0, y - ch / 2.0) {
                Some(i) => {
                    g.pick(i, true);
                    let c = g.cities.borrow().get(i).cloned();
                    if let (Some(c), Some(f)) = (c, g.on_tap.borrow().as_ref()) {
                        f(&c.0, &c.1);
                    }
                }
                None => g.clear_pick(),
            }
            glib::Propagation::Stop
        });
    }

    fn set_cursor(&self, name: &str) {
        if let Some(win) = self.area.window() {
            win.set_cursor(gdk::Cursor::from_name(&self.area.display(), name).as_ref());
        }
    }

    /// The globe, drawn about the origin (the caller has translated to the
    /// disc's centre) in a canvas `w` x `h`.
    pub fn paint(&self, cr: &cairo::Context, w: f64, h: f64) {
        let c = self.colors.get();
        let r = Globe::radius(w, h);
        let (spin, vlat) = (self.spin.get(), self.view_lat.get());
        let reduced = self.reduced();
        let tau = std::f64::consts::TAU;

        // The ocean.
        cr.new_path();
        cr.arc(0.0, 0.0, r, 0.0, tau);
        rgba(cr, mix(c.bg, c.fg, 0.05), 1.0);
        let _ = cr.fill_preserve();
        cr.set_line_width(1.0);
        rgba(cr, c.fg, 0.22);
        let _ = cr.stroke();

        let stroke_path = |pts: &[(f64, f64)]| {
            for seg in ew::visible_segments(pts, spin, vlat, r) {
                cr.move_to(seg[0].x, seg[0].y);
                for p in &seg[1..] {
                    cr.line_to(p.x, p.y);
                }
            }
        };
        // A graticule every 30 degrees, or 60 while it moves.
        let step = if reduced { 60 } else { 30 };
        let mut lon = -180;
        while lon < 180 {
            let pts: Vec<(f64, f64)> = (0..=60).map(|k| (-90.0 + 3.0 * k as f64, lon as f64)).collect();
            stroke_path(&pts);
            lon += step;
        }
        let mut lat = -60;
        while lat <= 60 {
            let pts: Vec<(f64, f64)> = (0..=120).map(|k| (lat as f64, -180.0 + 3.0 * k as f64)).collect();
            stroke_path(&pts);
            lat += step;
        }
        cr.set_line_width(1.0);
        rgba(cr, c.fg, 0.10);
        let _ = cr.stroke();

        // The land, filled, no coastline stroke.
        let mut polys: Vec<Vec<(f64, f64)>> = Vec::new();
        for ring in ew::land() {
            let poly = ew::clip_ring(ring, spin, vlat, r);
            if poly.len() < 3 {
                continue;
            }
            cr.move_to(poly[0].0, poly[0].1);
            for p in &poly[1..] {
                cr.line_to(p.0, p.1);
            }
            cr.close_path();
            polys.push(poly);
        }
        rgba(cr, mix(c.bg, c.fg, 0.92), 1.0);
        let _ = cr.fill();

        // The day/night line.
        let ms = if self.now_ms.get() > 0.0 { self.now_ms.get() } else { now_ms() };
        let sub = ew::subsolar(ms);
        stroke_path(&ew::terminator(sub, 180));
        cr.set_line_width(1.0);
        rgba(cr, c.daylight, 0.55);
        let _ = cr.stroke();

        // Cities: gold by day, dark by night, each edged in the other tone.
        let plots = self.plotted(r);
        let cities = self.cities.borrow();
        let sel = self.selected.borrow().clone();
        for p in &plots {
            let city = &cities[p.index];
            let day = ew::is_daylight(city.2, city.3, sub);
            let is_sel = key(city) == sel;
            cr.new_path();
            cr.arc(p.x, p.y, if is_sel { 3.6 } else { 2.2 }, 0.0, tau);
            if day {
                rgba(cr, c.daylight, 1.0);
            } else {
                rgba(cr, c.bg, 0.92);
            }
            let _ = cr.fill_preserve();
            cr.set_line_width(1.2);
            if day {
                rgba(cr, c.bg, 0.7);
            } else {
                rgba(cr, c.fg, 0.85);
            }
            let _ = cr.stroke();
            if self.is_home(&city.0) {
                cr.arc(p.x, p.y, 3.4, 0.0, tau);
                rgba(cr, c.accent, 1.0);
                let _ = cr.fill_preserve();
                cr.set_line_width(1.2);
                rgba(cr, c.bg, 0.5);
                let _ = cr.stroke();
                cr.arc(p.x, p.y, 6.4, 0.0, tau);
                cr.set_line_width(1.4);
                rgba(cr, c.accent, 0.65);
                let _ = cr.stroke();
            } else if self.is_tracked(&city.0) {
                cr.arc(p.x, p.y, 4.6, 0.0, tau);
                cr.set_line_width(1.3);
                rgba(cr, c.accent, 1.0);
                let _ = cr.stroke();
            }
            if is_sel {
                cr.arc(p.x, p.y, 7.5, 0.0, tau);
                cr.set_line_width(1.4);
                rgba(cr, if day { c.daylight } else { c.fg }, 1.0);
                let _ = cr.stroke();
            }
        }

        // Names: light over the sea, then dark clipped to the land.
        let labels = self.labels(&plots, w);
        if labels.is_empty() {
            return;
        }
        let layout = pangocairo::functions::create_layout(cr);
        let draw_names = |ink: Rgb| {
            rgba(cr, ink, 1.0);
            for l in &labels {
                let name = &cities[l.index].0;
                let mut fd = pango::FontDescription::from_string(&self.font);
                fd.set_absolute_size(CAPTION * pango::SCALE as f64);
                if self.is_home(name) || self.is_tracked(name) {
                    fd.set_weight(pango::Weight::Bold);
                }
                layout.set_font_description(Some(&fd));
                layout.set_text(name);
                let (_, logical) = layout.pixel_extents();
                cr.move_to(l.x, l.y + l.h / 2.0 - logical.height() as f64 / 2.0);
                pangocairo::functions::show_layout(cr, &layout);
            }
        };
        draw_names(c.fg);
        let _ = cr.save();
        for poly in &polys {
            cr.move_to(poly[0].0, poly[0].1);
            for p in &poly[1..] {
                cr.line_to(p.0, p.1);
            }
            cr.close_path();
        }
        cr.clip();
        draw_names(c.bg);
        let _ = cr.restore();
    }

    /// Whether the city is in daylight now (for the footer's mark).
    pub fn daylight_at(&self, lat: f64, lon: f64) -> bool {
        ew::is_daylight(lat, lon, ew::subsolar(now_ms()))
    }
}

pub fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_millis() as f64)
}
