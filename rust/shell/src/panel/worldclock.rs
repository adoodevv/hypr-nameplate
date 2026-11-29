//! The world clock: Omarchy 4.5's Elsewhen (MIT, by Jason Fried), opened
//! from the globe on the bar. A curved line says the time here; under
//! "World (globe) Clock", one card per city with its weather, its date, its
//! time and offset, and a strip of its day: drag along a strip to move every
//! clock, click a time for 12/24 hours, an offset for UTC, a temperature for
//! °F/°C. "+ Add a city" searches zones and places; click the line at the
//! top to say where you are. The model is nameplate::elsewhen.

use super::{background, clear, hbox, label, later, vbox, Anchor, Panel, OM_PADDING};
use gtk::prelude::*;
use gtk::{cairo, gdk, glib, pango};
use nameplate::elsewhen::{self as ew, City, Fact, Option_, Probe, Settings, Sun};
use nameplate::sys;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const WIDTH: i32 = 340;
const MARKER: (f64, f64, f64) = (
    0xE5 as f64 / 255.0,
    0xC7 as f64 / 255.0,
    0x36 as f64 / 255.0,
);

type Rgb = (f64, f64, f64);

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_millis() as f64)
}

fn mix(a: Rgb, b: Rgb, t: f64) -> Rgb {
    (
        a.0 + (b.0 - a.0) * t,
        a.1 + (b.1 - a.1) * t,
        a.2 + (b.2 - a.2) * t,
    )
}

fn darker(c: Rgb, f: f64) -> Rgb {
    (c.0 / f, c.1 / f, c.2 / f)
}

/// The theme's colours, as Elsewhen derives its own.
#[derive(Clone, Copy)]
struct Palette {
    bg: Rgb,
    fg: Rgb,
    dim: Rgb,
    fainter: Rgb,
    accent: Rgb,
}

impl Palette {
    fn now() -> Palette {
        let colors = super::theme_colors();
        let get = |k: &str| {
            sys::rgb(
                &colors
                    .iter()
                    .find(|(n, _)| n == k)
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default(),
            )
        };
        let fg = get("foreground");
        Palette {
            bg: get("background"),
            fg,
            dim: darker(fg, 1.55),
            fainter: darker(fg, 2.1),
            accent: get("accent"),
        }
    }
}

fn set_rgb(cr: &cairo::Context, c: Rgb, a: f64) {
    cr.set_source_rgba(c.0, c.1, c.2, a);
}

fn pointer(w: &impl IsA<gtk::Widget>) {
    w.connect_realize(|w| {
        if let Some(win) = w.window() {
            win.set_cursor(gdk::Cursor::from_name(&w.display(), "pointer").as_ref());
        }
    });
}

/// A label that is also a link: dim at rest, brighter under the pointer.
fn link(text: &str, classes: &[&str], hover: &'static str) -> (gtk::EventBox, gtk::Label) {
    let ev = gtk::EventBox::new();
    let l = label(text, classes);
    ev.add(&l);
    ev.set_events(gdk::EventMask::ENTER_NOTIFY_MASK | gdk::EventMask::LEAVE_NOTIFY_MASK);
    pointer(&ev);
    let l2 = l.clone();
    ev.connect_enter_notify_event(move |_, _| {
        l2.style_context().add_class(hover);
        glib::Propagation::Proceed
    });
    let l2 = l.clone();
    ev.connect_leave_notify_event(move |_, _| {
        l2.style_context().remove_class(hover);
        glib::Propagation::Proceed
    });
    (ev, l)
}

// ------------------------------------------------------------- city cards --

struct Card {
    frame: gtk::EventBox,
    name: gtk::Label,
    temp: gtk::Label,
    glyph: gtk::Label,
    dateline: gtk::Box,
    date: gtk::Label,
    dot: gtk::Label,
    day: gtk::Label,
    greet: gtk::Label,
    roman: gtk::Label,
    time: gtk::Label,
    mer: gtk::Label,
    abbr: gtk::Label,
    offset: gtk::Label,
    strip: gtk::DrawingArea,
    remove: gtk::DrawingArea,
    hovered: Cell<bool>,
    remove_hot: Cell<bool>,
    /// The sun arrow under the pointer, for its tooltip.
    arrow: Cell<Option<usize>>,
}

pub struct WorldClock {
    /// The whole panel, padding included: the cards' × buttons hang 6px past
    /// a card's right edge into the padding (Elsewhen's place), and an
    /// overlay only draws its children inside itself.
    outer: gtk::Overlay,
    root: gtk::Box,
    palette: Palette,
    caption: gtk::DrawingArea,
    globe: gtk::DrawingArea,
    here_search: Search,
    cards_box: gtk::Box,
    add_search: Search,
    cards: RefCell<Vec<Rc<Card>>>,
    settings: RefCell<Settings>,
    probes: RefCell<HashMap<String, Probe>>,
    facts: RefCell<HashMap<String, Fact>>,
    local_zone: RefCell<String>,
    catalog: RefCell<Vec<String>>,
    hour24_auto: bool,
    units_auto: char,
    scrub: Cell<f64>,
    scrub_hold: RefCell<Option<glib::SourceId>>,
    focus: Cell<Option<usize>>,
    add_selected: Cell<bool>,
    spin: Cell<f64>,
    spin_anim: RefCell<Option<(Instant, f64, f64, u64)>>,
    places: RefCell<HashMap<String, Vec<Option_>>>,
    place_wanted: RefCell<String>,
    place_busy: Cell<bool>,
    place_debounce: RefCell<Option<glib::SourceId>>,
}

/// Elsewhen's CitySearch: a bordered "+ Add a city" button that turns into
/// a field with the matching zones and places under it.
struct Search {
    root: gtk::Box,
    button: gtk::Button,
    field: gtk::Entry,
    list: gtk::Box,
    active: Cell<bool>,
    selected: Cell<usize>,
    matches: RefCell<Vec<Option_>>,
}

impl Search {
    fn new(button_text: Option<&str>, placeholder: &str) -> Search {
        let root = vbox(6);
        let button = gtk::Button::with_label(button_text.unwrap_or(""));
        button.style_context().add_class("om-bordered");
        if button_text.is_some() {
            root.pack_start(&button, false, false, 0);
        }
        let field = gtk::Entry::new();
        field.style_context().add_class("om-field");
        field.set_placeholder_text(Some(placeholder));
        root.pack_start(&field, false, false, 0);
        let list = vbox(2);
        root.pack_start(&list, false, false, 0);
        field.set_no_show_all(true);
        list.set_no_show_all(true);
        if button_text.is_none() {
            root.set_no_show_all(true);
        }
        Search {
            root,
            button,
            field,
            list,
            active: Cell::new(false),
            selected: Cell::new(0),
            matches: RefCell::new(Vec::new()),
        }
    }
}

impl WorldClock {
    pub fn new() -> Rc<Self> {
        let root = vbox(14);
        root.style_context().add_class("om");

        // The hero: the curved line, then World (globe) Clock.
        let hero = vbox(2);
        hero.style_context().add_class("om-ew-hero");
        let caption = gtk::DrawingArea::new();
        caption.set_size_request(-1, 19); // the arc's 6px rise and a 10px line
        caption.add_events(gdk::EventMask::BUTTON_PRESS_MASK);
        hero.pack_start(&caption, false, false, 0);
        let title = hbox(9);
        title.set_halign(gtk::Align::Center);
        title.pack_start(
            &label("World", &["om-title", "om-demibold"]),
            false,
            false,
            0,
        );
        let globe = gtk::DrawingArea::new();
        globe.set_size_request(31, 31);
        globe.set_valign(gtk::Align::Center);
        title.pack_start(&globe, false, false, 0);
        title.pack_start(
            &label("Clock", &["om-title", "om-demibold"]),
            false,
            false,
            0,
        );
        hero.pack_start(&title, false, false, 0);
        root.pack_start(&hero, false, false, 0);

        let here_search = Search::new(None, "Where are you?");
        root.pack_start(&here_search.root, false, false, 0);

        // Each card's × sits on its top edge, over the cards (see `outer`).
        let cards_box = vbox(6);
        cards_box.set_margin_top(11); // room for the first card's ×, given back in CSS
        let list = vbox(14);
        list.pack_start(&cards_box, false, false, 0);
        let add_search = Search::new(Some("+  Add a city"), "Search cities…");
        list.pack_start(&add_search.root, false, false, 0);
        root.pack_start(&list, false, false, 0);

        // Omarchy follows its own language's format; English is en-US: 12-hour.
        let hour24_auto = false;
        let units_auto = {
            let m = ["LC_ALL", "LC_MEASUREMENT", "LANG"]
                .iter()
                .filter_map(|k| std::env::var(k).ok())
                .find(|v| !v.is_empty())
                .unwrap_or_default();
            if m.starts_with("en_US") || m.starts_with("en_LR") || m.starts_with("my_") {
                'F'
            } else {
                'C'
            }
        };
        let outer = gtk::Overlay::new();
        root.set_margin_start(OM_PADDING as i32);
        root.set_margin_end(OM_PADDING as i32);
        root.set_margin_top(OM_PADDING as i32);
        root.set_margin_bottom(OM_PADDING as i32);
        outer.add(&root);
        let me = Rc::new(WorldClock {
            outer,
            root,
            palette: Palette::now(),
            caption,
            globe,
            here_search,
            cards_box,
            add_search,
            cards: RefCell::new(Vec::new()),
            settings: RefCell::new(ew::load()),
            probes: RefCell::new(HashMap::new()),
            facts: RefCell::new(ew::cached_facts()),
            local_zone: RefCell::new(String::new()),
            catalog: RefCell::new(Vec::new()),
            hour24_auto,
            units_auto,
            scrub: Cell::new(0.0),
            scrub_hold: RefCell::new(None),
            focus: Cell::new(None),
            add_selected: Cell::new(false),
            spin: Cell::new(0.0),
            spin_anim: RefCell::new(None),
            places: RefCell::new(HashMap::new()),
            place_wanted: RefCell::new(String::new()),
            place_busy: Cell::new(false),
            place_debounce: RefCell::new(None),
        });
        me.wire_hero();
        me.wire_search(true);
        me.wire_search(false);
        me.wire_overlay();
        me.build_cards();
        me.probe();
        me.refresh_facts();
        // The clocks tick while the panel is open.
        let weak = Rc::downgrade(&me);
        glib::timeout_add_local(Duration::from_secs(1), move || match weak.upgrade() {
            Some(me) => {
                me.update();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        // The zones for the search, in the background.
        let weak = Rc::downgrade(&me);
        background(ew::zone_catalog, move |cat| {
            if let Some(me) = weak.upgrade() {
                *me.catalog.borrow_mut() = cat;
                me.search_changed(true);
                me.search_changed(false);
            }
        });
        me
    }

    fn hour24(&self) -> bool {
        self.settings.borrow().hour24.unwrap_or(self.hour24_auto)
    }

    fn units(&self) -> char {
        self.settings.borrow().units.unwrap_or(self.units_auto)
    }

    fn effective_ms(&self) -> f64 {
        now_ms() + self.scrub.get() * 60_000.0
    }

    fn local_offset(&self) -> i64 {
        let z = self.local_zone.borrow();
        self.probes
            .borrow()
            .get(z.as_str())
            .map(|p| p.offset_minutes)
            .unwrap_or_else(|| {
                glib::DateTime::now_local().map_or(0, |d| d.utc_offset().as_seconds() / 60)
            })
    }

    fn save(&self) {
        let _ = ew::save(&self.settings.borrow());
    }

    // ---------------------------------------------------------- the hero --

    /// "It's 3:16 PM here in Accra", and the scrub's shift when dragging.
    fn here_line(&self) -> String {
        let p = ew::parts(self.effective_ms(), self.local_offset());
        let t = if self.hour24() {
            ew::format_time(&p, true)
        } else {
            format!("{} {}", ew::format_time(&p, false), ew::meridiem(&p))
        };
        let home = self.home_city();
        let mut line = if home.is_empty() {
            format!("It's {t} here")
        } else {
            format!("It's {t} here in {home}")
        };
        let s = ew::scrub_label(self.scrub.get());
        if !s.is_empty() {
            line.push_str("  ");
            line.push_str(&s);
        }
        line
    }

    /// The name for where you are: the one you chose, else your zone's city.
    fn home_city(&self) -> String {
        let zone = self.local_zone.borrow();
        if zone.is_empty() {
            return String::new();
        }
        match &self.settings.borrow().here {
            Some(h) if h.id == *zone => h.label.clone(),
            _ => ew::label_for_zone(&zone),
        }
    }

    /// The longitude the hero globe rests on: the focused city's, else home's.
    fn rest_lon(&self) -> Option<f64> {
        let s = self.settings.borrow();
        let city = match self.focus.get() {
            Some(i) => s.cities.get(i).cloned(),
            None => {
                let zone = self.local_zone.borrow().clone();
                let label = self.home_city();
                s.here.clone().filter(|h| h.id == zone).or_else(|| {
                    s.cities
                        .iter()
                        .find(|c| c.id == zone && c.label == label)
                        .cloned()
                })
            }
        }?;
        city.lon
            .or_else(|| self.facts.borrow().get(&city.key()).map(|f| f.lon))
    }

    fn wire_hero(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.caption.connect_draw(move |area, cr| {
            if let Some(me) = weak.upgrade() {
                let pal = me.palette;
                let color = if me.scrub.get() != 0.0 {
                    pal.accent
                } else {
                    pal.dim
                };
                draw_arc_text(area, cr, &me.here_line(), color);
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        self.caption.connect_button_press_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                if me.focus.get().is_some() {
                    me.focus_on(None);
                } else if me.here_search.active.get() {
                    me.stop_search(true);
                } else if !me.local_zone.borrow().is_empty() {
                    me.start_search(true);
                }
            }
            glib::Propagation::Stop
        });
        pointer(&self.caption);
        let weak = Rc::downgrade(self);
        self.globe.connect_draw(move |area, cr| {
            if let Some(me) = weak.upgrade() {
                let pal = me.palette;
                let marker = me.focus_place();
                draw_globe(area, cr, me.spin.get(), pal, marker);
            }
            glib::Propagation::Stop
        });
    }

    /// The focused city's (or home's) place, for the marker on the globe.
    fn focus_place(&self) -> Option<(f64, f64)> {
        let s = self.settings.borrow();
        let c = match self.focus.get() {
            Some(i) => s.cities.get(i).cloned()?,
            None => {
                let zone = self.local_zone.borrow().clone();
                s.here
                    .clone()
                    .filter(|h| h.id == zone)
                    .or_else(|| s.cities.iter().find(|c| c.id == zone).cloned())?
            }
        };
        c.coords()
            .or_else(|| self.facts.borrow().get(&c.key()).map(|f| (f.lat, f.lon)))
    }

    /// Spin the hero globe to `to`: three turns on opening, the short way after.
    fn spin_to(self: &Rc<Self>, to: f64, opening: bool) {
        let start = if opening {
            to - 1080.0
        } else {
            self.spin.get()
        };
        let target = if opening {
            to
        } else {
            start + ((to - start) % 360.0 + 540.0) % 360.0 - 180.0
        };
        let ms = if opening { 1250 } else { 700 };
        let running = self.spin_anim.borrow().is_some();
        *self.spin_anim.borrow_mut() = Some((Instant::now(), start, target, ms));
        if running {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(16), move || {
            let Some(me) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let Some((t0, a, b, ms)) = *me.spin_anim.borrow() else {
                return glib::ControlFlow::Break;
            };
            let t = (t0.elapsed().as_millis() as f64 / ms as f64).min(1.0);
            // OutQuart on opening, OutCubic for a turn (Qt's easing curves).
            let e = if ms == 1250 {
                1.0 - (1.0 - t).powi(4)
            } else {
                1.0 - (1.0 - t).powi(3)
            };
            me.spin.set(a + (b - a) * e);
            me.globe.queue_draw();
            if t >= 1.0 {
                me.spin_anim.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }

    // -------------------------------------------------------- the cards --

    fn build_cards(self: &Rc<Self>) {
        clear(&self.cards_box);
        for child in self.outer.children() {
            if child != *self.root.upcast_ref::<gtk::Widget>() {
                self.outer.remove(&child);
            }
        }
        let n = self.settings.borrow().cities.len();
        let mut cards = Vec::new();
        for i in 0..n {
            let card = self.card(i);
            self.cards_box.pack_start(&card.frame, false, false, 0);
            self.outer.add_overlay(&card.remove);
            self.outer.set_overlay_pass_through(&card.remove, false);
            cards.push(card);
        }
        *self.cards.borrow_mut() = cards;
        self.outer.show_all();
        self.update();
    }

    fn card(self: &Rc<Self>, i: usize) -> Rc<Card> {
        let frame = gtk::EventBox::new();
        frame.set_visible_window(false);
        frame.set_events(
            gdk::EventMask::ENTER_NOTIFY_MASK
                | gdk::EventMask::LEAVE_NOTIFY_MASK
                | gdk::EventMask::BUTTON_PRESS_MASK
                | gdk::EventMask::BUTTON_RELEASE_MASK,
        );
        let body = vbox(0);
        frame.add(&body);

        // The times sit over the right of the labels, centred on them without
        // making the card taller (Elsewhen anchors them to the labels' centre).
        let top = gtk::Overlay::new();
        top.set_margin_start(12);
        top.set_margin_end(12);
        top.set_margin_top(11);
        let labels = vbox(2);
        labels.set_margin_end(self.time_column_width() + 10);
        let name_line = hbox(7);
        let name = label("", &["om-subtitle", "om-demibold"]);
        name.set_ellipsize(pango::EllipsizeMode::End);
        name_line.pack_start(&name, false, false, 0);
        let (temp_ev, temp) = link("", &["om-caption", "om-ew-dim"], "om-ew-fg");
        let glyph = label("", &["om-body-small", "om-ew-dim"]);
        name_line.pack_end(&glyph, false, false, 0);
        name_line.pack_end(&temp_ev, false, false, 0);
        labels.pack_start(&name_line, false, false, 0);
        let lines = gtk::Stack::new();
        lines.set_homogeneous(true);
        let dateline = hbox(4);
        let date = label("", &["om-caption"]);
        let dot = label("\u{b7}", &["om-caption", "om-ew-fainter"]);
        let day = label("", &["om-caption", "om-ew-dim"]);
        for w in [&date, &dot, &day] {
            dateline.pack_start(w, false, false, 0);
        }
        let greetline = hbox(5);
        let greet = label("", &["om-caption"]);
        let roman = label("", &["om-caption", "om-ew-fainter"]);
        greetline.pack_start(&greet, false, false, 0);
        greetline.pack_start(&roman, false, false, 0);
        lines.add_named(&dateline, "date");
        lines.add_named(&greetline, "greet");
        labels.pack_start(&lines, false, false, 0);
        top.add(&labels);

        let times = vbox(1);
        times.set_valign(gtk::Align::Center);
        let (time_ev, _) = link("", &[], "om-ew-fg");
        let time_line = hbox(3);
        time_line.set_halign(gtk::Align::End);
        let time = label("--:--", &["om-heading", "om-demibold"]);
        let mer = label("", &["om-caption", "om-ew-dim"]);
        mer.set_valign(gtk::Align::End);
        mer.set_margin_bottom(2);
        time_line.pack_start(&time, false, false, 0);
        time_line.pack_start(&mer, false, false, 0);
        time_ev.remove(&time_ev.child().unwrap());
        time_ev.add(&time_line);
        time_ev.set_halign(gtk::Align::End);
        times.pack_start(&time_ev, false, false, 0);
        let (off_ev, _) = link("", &[], "om-ew-hot");
        let off_line = hbox(5);
        let abbr = label("", &["om-caption", "om-ew-fainter", "om-ew-abbr"]);
        let offset = label("", &["om-caption", "om-ew-fainter", "om-ew-off"]);
        off_line.pack_start(&abbr, false, false, 0);
        off_line.pack_start(&offset, false, false, 0);
        off_ev.remove(&off_ev.child().unwrap());
        off_ev.add(&off_line);
        off_ev.set_halign(gtk::Align::End);
        times.pack_start(&off_ev, false, false, 0);
        times.set_halign(gtk::Align::End);
        top.add_overlay(&times);
        body.pack_start(&top, false, false, 0);

        let strip = gtk::DrawingArea::new();
        strip.set_size_request(-1, 18);
        strip.set_margin_start(12);
        strip.set_margin_end(12);
        strip.set_margin_top(2);
        strip.set_margin_bottom(7);
        strip.add_events(
            gdk::EventMask::BUTTON_PRESS_MASK
                | gdk::EventMask::BUTTON_RELEASE_MASK
                | gdk::EventMask::POINTER_MOTION_MASK
                | gdk::EventMask::BUTTON1_MOTION_MASK,
        );
        strip.set_has_tooltip(true);
        strip.connect_realize(|w| {
            if let Some(win) = w.window() {
                win.set_cursor(gdk::Cursor::from_name(&w.display(), "ew-resize").as_ref());
            }
        });
        body.pack_start(&strip, false, false, 0);

        let remove = gtk::DrawingArea::new();
        remove.set_size_request(21, 21);
        remove.set_halign(gtk::Align::Start);
        remove.set_valign(gtk::Align::Start);
        remove.add_events(
            gdk::EventMask::BUTTON_PRESS_MASK
                | gdk::EventMask::ENTER_NOTIFY_MASK
                | gdk::EventMask::LEAVE_NOTIFY_MASK,
        );
        remove.set_tooltip_text(Some("Remove"));
        pointer(&remove);

        let card = Rc::new(Card {
            frame,
            name,
            temp,
            glyph,
            dateline,
            date,
            dot,
            day,
            greet,
            roman,
            time,
            mer,
            abbr,
            offset,
            strip,
            remove,
            hovered: Cell::new(false),
            remove_hot: Cell::new(false),
            arrow: Cell::new(None),
        });

        // The card's colour, by its time of day, lighter when pointed at or picked.
        let weak = Rc::downgrade(self);
        card.frame.connect_draw(move |w, cr| {
            if let Some(me) = weak.upgrade() {
                let picked = me.focus.get() == Some(i) && !me.add_selected.get();
                let hovered = me.cards.borrow().get(i).is_some_and(|c| c.hovered.get());
                let phase = me
                    .row(i)
                    .map_or("day", |r| if r.ready { r.phase } else { "day" });
                let fill = match phase {
                    "day" => 0.10,
                    "night" => 0.035,
                    _ => 0.07,
                };
                let t = if picked {
                    0.15
                } else if hovered {
                    fill + 0.05
                } else {
                    fill
                };
                let pal = me.palette;
                set_rgb(cr, mix(pal.bg, pal.fg, t), 1.0);
                cr.rectangle(
                    0.0,
                    0.0,
                    w.allocated_width() as f64,
                    w.allocated_height() as f64,
                );
                let _ = cr.fill();
            }
            glib::Propagation::Proceed
        });
        let (weak, c) = (Rc::downgrade(self), Rc::downgrade(&card));
        card.frame.connect_enter_notify_event(move |_, _| {
            if let (Some(me), Some(c)) = (weak.upgrade(), c.upgrade()) {
                c.hovered.set(true);
                me.paint_card(&c, i);
            }
            glib::Propagation::Proceed
        });
        let (weak, c) = (Rc::downgrade(self), Rc::downgrade(&card));
        card.frame.connect_leave_notify_event(move |w, e| {
            // Moving onto a child is not leaving.
            if e.detail() == gdk::NotifyType::Inferior || super::still_inside(w, e) {
                return glib::Propagation::Proceed;
            }
            if let (Some(me), Some(c)) = (weak.upgrade(), c.upgrade()) {
                c.hovered.set(false);
                me.paint_card(&c, i);
            }
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(self);
        card.frame.connect_button_release_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                me.focus_on(Some(i));
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        temp_ev.connect_button_press_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                let u = if me.units() == 'C' { 'F' } else { 'C' };
                me.settings.borrow_mut().units = Some(u);
                me.save();
                me.update();
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        time_ev.connect_button_press_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                me.toggle_hour24();
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        off_ev.connect_button_press_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                let utc = !me.settings.borrow().utc_offsets;
                me.settings.borrow_mut().utc_offsets = utc;
                me.save();
                me.update();
            }
            glib::Propagation::Stop
        });

        // The strip: draw it, drag along it to move every clock.
        let weak = Rc::downgrade(self);
        card.strip.connect_draw(move |w, cr| {
            if let Some(me) = weak.upgrade() {
                me.draw_strip(i, w, cr);
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        card.strip.connect_button_press_event(move |w, e| {
            if let Some(me) = weak.upgrade() {
                if let Some(id) = me.scrub_hold.borrow_mut().take() {
                    id.remove();
                }
                me.scrub_to(i, e.position().0 / w.allocated_width().max(1) as f64);
            }
            glib::Propagation::Stop
        });
        let (weak, c) = (Rc::downgrade(self), Rc::downgrade(&card));
        card.strip.connect_motion_notify_event(move |w, e| {
            let (Some(me), Some(c)) = (weak.upgrade(), c.upgrade()) else {
                return glib::Propagation::Proceed;
            };
            if e.state().contains(gdk::ModifierType::BUTTON1_MASK) {
                me.scrub_to(i, e.position().0 / w.allocated_width().max(1) as f64);
            } else {
                let at = me.arrow_at(i, w.allocated_width() as f64, e.position().0);
                if at != c.arrow.get() {
                    c.arrow.set(at);
                    w.trigger_tooltip_query();
                    w.queue_draw();
                }
            }
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(self);
        card.strip.connect_button_release_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                // The moved clocks stay a moment, then come back to now.
                let w2 = Rc::downgrade(&me);
                let id = glib::timeout_add_local_once(Duration::from_millis(2500), move || {
                    if let Some(me) = w2.upgrade() {
                        me.scrub_hold.borrow_mut().take();
                        me.scrub.set(0.0);
                        me.update();
                    }
                });
                if let Some(old) = me.scrub_hold.borrow_mut().replace(id) {
                    old.remove();
                }
            }
            glib::Propagation::Stop
        });
        let (weak, c) = (Rc::downgrade(self), Rc::downgrade(&card));
        card.strip.connect_query_tooltip(move |_, _, _, _, tip| {
            let (Some(me), Some(c)) = (weak.upgrade(), c.upgrade()) else {
                return false;
            };
            let Some(which) = c.arrow.get() else {
                return false;
            };
            let Some(Sun::Normal(rise, set)) = me.sun(i) else {
                return false;
            };
            let h24 = me.hour24();
            tip.set_text(Some(&if which == 0 {
                format!("Sunrise {}", ew::minute_of_day(rise, h24))
            } else {
                format!("Sunset {}", ew::minute_of_day(set, h24))
            }));
            true
        });

        // The ×: on the card's top-right corner while the card is pointed at.
        let (weak, c) = (Rc::downgrade(self), Rc::downgrade(&card));
        card.remove.connect_draw(move |w, cr| {
            if let (Some(me), Some(c)) = (weak.upgrade(), c.upgrade()) {
                let shown = (c.hovered.get() || c.remove_hot.get()) && me.cards.borrow().len() > 1;
                if shown {
                    let hot = c.remove_hot.get();
                    let pal = me.palette;
                    let (cx, cy) = (
                        w.allocated_width() as f64 / 2.0,
                        w.allocated_height() as f64 / 2.0,
                    );
                    let r = 20.35 / 2.0;
                    cr.arc(cx, cy, r - 0.5, 0.0, 2.0 * std::f64::consts::PI);
                    set_rgb(cr, mix(pal.bg, pal.fg, if hot { 0.24 } else { 0.14 }), 1.0);
                    let _ = cr.fill_preserve();
                    set_rgb(cr, mix(pal.bg, pal.fg, if hot { 0.65 } else { 0.35 }), 1.0);
                    cr.set_line_width(1.0);
                    let _ = cr.stroke();
                    let layout = w.create_pango_layout(Some("\u{d7}"));
                    let mut fd = pango::FontDescription::from_string(&font_family());
                    fd.set_absolute_size(11.0 * pango::SCALE as f64);
                    layout.set_font_description(Some(&fd));
                    let (_, lg) = layout.pixel_extents();
                    set_rgb(cr, if hot { pal.fg } else { pal.dim }, 1.0);
                    cr.move_to(cx - lg.width() as f64 / 2.0, cy - lg.height() as f64 / 2.0);
                    pangocairo::functions::show_layout(cr, &layout);
                }
            }
            glib::Propagation::Stop
        });
        for (enter, hot) in [(true, true), (false, false)] {
            let (weak, c) = (Rc::downgrade(self), Rc::downgrade(&card));
            let handler = move |w: &gtk::DrawingArea, _: &gdk::EventCrossing| {
                if let (Some(me), Some(c)) = (weak.upgrade(), c.upgrade()) {
                    c.remove_hot.set(hot);
                    w.queue_draw();
                    me.paint_card(&c, i);
                }
                glib::Propagation::Proceed
            };
            if enter {
                card.remove.connect_enter_notify_event(handler);
            } else {
                card.remove.connect_leave_notify_event(handler);
            }
        }
        let weak = Rc::downgrade(self);
        card.remove.connect_button_press_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                me.remove_city(i);
            }
            glib::Propagation::Stop
        });
        card
    }

    /// Elsewhen's timeColumnWidth: "00:00" in the time's font, and room for "PM".
    fn time_column_width(&self) -> i32 {
        let measure = |text: &str, px: f64, weight: pango::Weight| {
            let l = self.root.create_pango_layout(Some(text));
            let mut fd = pango::FontDescription::from_string(&font_family());
            fd.set_absolute_size(px * pango::SCALE as f64);
            fd.set_weight(weight);
            l.set_font_description(Some(&fd));
            l.pixel_extents().1.width()
        };
        let time = measure("00:00", 16.0, pango::Weight::Semibold);
        if self.hour24() {
            time
        } else {
            time + 3 + measure("PM", 10.0, pango::Weight::Normal)
        }
    }

    fn paint_card(&self, c: &Card, i: usize) {
        let greeting = c.hovered.get() && self.row(i).is_some_and(|r| r.ready);
        if let Some(stack) = c
            .dateline
            .parent()
            .and_then(|p| p.downcast::<gtk::Stack>().ok())
        {
            stack.set_visible_child_name(if greeting { "greet" } else { "date" });
        }
        c.frame.queue_draw();
        c.strip.queue_draw();
        c.remove.queue_draw();
    }

    fn row(&self, i: usize) -> Option<ew::Row> {
        let s = self.settings.borrow();
        let c = s.cities.get(i)?;
        Some(ew::row(
            self.probes.borrow().get(&c.id),
            self.effective_ms(),
            self.local_offset(),
            self.hour24(),
        ))
    }

    fn sun(&self, i: usize) -> Option<Sun> {
        let r = self.row(i).filter(|r| r.ready)?;
        let s = self.settings.borrow();
        let c = s.cities.get(i)?;
        let (lat, lon) = c
            .coords()
            .or_else(|| self.facts.borrow().get(&c.key()).map(|f| (f.lat, f.lon)))?;
        let day = ew::local_midnight_ms(self.effective_ms(), r.offset_minutes);
        Some(ew::sun_times(
            lat,
            lon,
            day + 43_200_000.0,
            r.offset_minutes,
        ))
    }

    /// Which sun arrow (0 rise, 1 set) is under x, while the card is pointed at.
    fn arrow_at(&self, i: usize, width: f64, x: f64) -> Option<usize> {
        let Some(Sun::Normal(rise, set)) = self.sun(i) else {
            return None;
        };
        [(rise, true), (set, false)]
            .iter()
            .enumerate()
            .find_map(|(k, (m, rising))| {
                if !(0.0..=1440.0).contains(m) {
                    return None;
                }
                let bx = arrow_box(m / 1440.0, width, *rising);
                (x >= bx && x <= bx + 14.0).then_some(k)
            })
    }

    fn draw_strip(&self, i: usize, w: &gtk::DrawingArea, cr: &cairo::Context) {
        let Some(r) = self.row(i).filter(|r| r.ready) else {
            return;
        };
        let pal = self.palette;
        let (width, h) = (w.allocated_width() as f64, w.allocated_height() as f64);
        let (track, cy) = (3.0, h / 2.0);
        let pill = |x0: f64, x1: f64| {
            let r2 = track / 2.0;
            cr.new_sub_path();
            cr.arc(
                x0 + r2,
                cy,
                r2,
                std::f64::consts::FRAC_PI_2,
                3.0 * std::f64::consts::FRAC_PI_2,
            );
            cr.arc(
                x1 - r2,
                cy,
                r2,
                -std::f64::consts::FRAC_PI_2,
                std::f64::consts::FRAC_PI_2,
            );
            cr.close_path();
        };
        set_rgb(cr, pal.fg, 0.10);
        pill(0.0, width);
        let _ = cr.fill();
        let sun = self.sun(i);
        let spans = match sun {
            Some(s) => ew::lit_spans(s),
            None => vec![(0.25, 0.75)],
        };
        set_rgb(cr, pal.fg, 0.28);
        for (a, b) in spans {
            pill(width * a, width * a + (width * (b - a)).max(1.0));
            let _ = cr.fill();
        }
        let lit = match sun {
            Some(s) => ew::lit_at(s, r.progress * 1440.0),
            None => r.lit,
        };
        let size = 10.0;
        let x = (width * r.progress - size / 2.0).round() + size / 2.0;
        if lit {
            set_rgb(cr, MARKER, 1.0);
            cr.arc(x, cy, size / 2.0, 0.0, 2.0 * std::f64::consts::PI);
            let _ = cr.fill();
        } else {
            // The moon, in tonight's phase.
            set_rgb(cr, pal.fg, 0.22);
            cr.arc(x, cy, size / 2.0, 0.0, 2.0 * std::f64::consts::PI);
            let _ = cr.fill();
            let pts = ew::moon_outline(ew::moon_phase(self.effective_ms()), size / 2.0, 28);
            if let Some(first) = pts.first() {
                cr.move_to(x + first.0, cy + first.1);
                for p in &pts[1..] {
                    cr.line_to(x + p.0, cy + p.1);
                }
                cr.close_path();
                set_rgb(cr, pal.fg, 1.0);
                let _ = cr.fill();
            }
        }
        // Sunrise and sunset arrows, while the card is pointed at.
        let hovered = self.cards.borrow().get(i).is_some_and(|c| c.hovered.get());
        if let (true, Some(Sun::Normal(rise, set))) = (hovered, sun) {
            let under = self.cards.borrow().get(i).and_then(|c| c.arrow.get());
            for (k, (m, rising)) in [(rise, true), (set, false)].into_iter().enumerate() {
                if !(0.0..=1440.0).contains(&m) {
                    continue;
                }
                let bx = arrow_box(m / 1440.0, width, rising);
                if (bx + 7.0 - x).abs() < 7.0 + size / 2.0 + 4.0 - 7.0 {
                    continue; // covered by the marker
                }
                let layout =
                    w.create_pango_layout(Some(if rising { "\u{2191}" } else { "\u{2193}" }));
                let mut fd = pango::FontDescription::from_string(&font_family());
                fd.set_absolute_size(10.0 * pango::SCALE as f64);
                layout.set_font_description(Some(&fd));
                let (_, lg) = layout.pixel_extents();
                set_rgb(
                    cr,
                    if under == Some(k) {
                        pal.fg
                    } else {
                        pal.fainter
                    },
                    1.0,
                );
                let dy = if rising { -2.0 } else { 2.0 };
                cr.move_to(
                    bx + 7.0 - lg.width() as f64 / 2.0,
                    cy - lg.height() as f64 / 2.0 + dy,
                );
                pangocairo::functions::show_layout(cr, &layout);
            }
        }
    }

    fn scrub_to(&self, i: usize, fraction: f64) {
        let Some(r) = ({
            let s = self.settings.borrow();
            s.cities.get(i).map(|c| {
                ew::row(
                    self.probes.borrow().get(&c.id),
                    now_ms(),
                    self.local_offset(),
                    true,
                )
            })
        }) else {
            return;
        };
        if !r.ready {
            return;
        }
        let p = ew::parts(now_ms(), r.offset_minutes);
        self.scrub
            .set(ew::scrub_delta(fraction, (p.hour * 60 + p.minute) as f64));
        self.update();
    }

    /// Redraw every clock (once a second, and after any change).
    fn update(&self) {
        let s = self.settings.borrow().clone();
        let h24 = self.hour24();
        let units = self.units();
        let facts = self.facts.borrow();
        for (i, c) in self.cards.borrow().iter().enumerate() {
            let Some(city) = s.cities.get(i) else {
                continue;
            };
            let r = self.row(i).unwrap_or_default();
            c.name.set_text(&city.label);
            let fact = facts.get(&city.key());
            c.temp
                .set_text(&ew::format_temp(fact.and_then(|f| f.celsius), units));
            c.glyph
                .set_text(ew::weather_glyph(fact.and_then(|f| f.code)));
            c.temp.set_visible(!c.temp.text().is_empty());
            c.glyph.set_visible(!c.glyph.text().is_empty());
            if r.ready {
                c.date.set_text(&r.date);
                c.day.set_text(&r.day_label);
                let ctx = c.date.style_context();
                if r.day_label.is_empty() {
                    ctx.add_class("om-ew-fainter");
                    ctx.remove_class("om-ew-dim");
                } else {
                    ctx.add_class("om-ew-dim");
                    ctx.remove_class("om-ew-fainter");
                }
                c.time.set_text(&r.time);
                c.mer.set_text(&r.meridiem);
                c.abbr.set_text(&r.abbr);
                c.offset.set_text(&if s.utc_offsets {
                    ew::utc_label(r.offset_minutes)
                } else {
                    r.relative.clone()
                });
                let (g, roman) = ew::greeting(&city.id, r.hour);
                c.greet.set_text(&g);
                c.roman.set_text(&roman);
            } else {
                c.date.set_text("\u{2026}");
                c.time.set_text("--:--");
                c.mer.set_text("");
            }
            c.dot.set_visible(r.ready && !r.day_label.is_empty());
            c.day.set_visible(r.ready && !r.day_label.is_empty());
            c.mer.set_visible(!h24 && !c.mer.text().is_empty());
            c.offset.set_visible(!c.offset.text().is_empty());
            c.roman.set_visible(!c.roman.text().is_empty());
            c.frame.queue_draw();
            c.strip.queue_draw();
        }
        drop(facts);
        self.caption.queue_draw();
    }

    fn wire_overlay(self: &Rc<Self>) {
        // Each × centred on its card's top edge, 4.6px in from the right (Elsewhen's place).
        let weak = Rc::downgrade(self);
        self.outer
            .connect_get_child_position(move |overlay, child| {
                let me = weak.upgrade()?;
                let cards = me.cards.borrow();
                let card = cards
                    .iter()
                    .find(|c| c.remove.upcast_ref::<gtk::Widget>() == child)?;
                // The card's corner in the overlay's own coordinates.
                let (x, y) = card.frame.translate_coordinates(overlay, 0, 0)?;
                let size = 21;
                let cx = x as f64 + card.frame.allocated_width() as f64 - 22.0 * 5.0 / 24.0;
                Some(gdk::Rectangle::new(
                    (cx - size as f64 / 2.0).round() as i32,
                    y - size / 2,
                    size,
                    size,
                ))
            });
    }

    // --------------------------------------------------------- choosing --

    fn focus_on(self: &Rc<Self>, i: Option<usize>) {
        self.add_selected.set(false);
        self.focus.set(i);
        if let Some(lon) = self.rest_lon() {
            self.spin_to(lon, false);
        }
        for (k, c) in self.cards.borrow().iter().enumerate() {
            self.paint_card(c, k);
        }
        self.globe.queue_draw();
        self.update_add_cursor();
    }

    fn toggle_hour24(&self) {
        let h = !self.hour24();
        self.settings.borrow_mut().hour24 = Some(h);
        self.save();
        self.update();
    }

    fn set_cities(self: &Rc<Self>, cities: Vec<City>) {
        if cities == self.settings.borrow().cities {
            return;
        }
        self.settings.borrow_mut().cities = cities;
        self.save();
        self.focus.set(None);
        self.build_cards();
        self.probe();
        self.refresh_facts();
    }

    fn remove_city(self: &Rc<Self>, i: usize) {
        let mut cities = self.settings.borrow().cities.clone();
        if cities.len() > 1 && i < cities.len() {
            cities.remove(i);
            self.set_cities(cities);
        }
    }

    fn move_focus(self: &Rc<Self>, step: i64) {
        let n = self.cards.borrow().len() as i64;
        let at = if self.add_selected.get() {
            n
        } else {
            self.focus.get().map_or(-1, |i| i as i64)
        };
        let count = n + 2; // none, the cities, "Add a city"
        let next = ((at + 1 + step) % count + count) % count - 1;
        if next == n {
            self.focus_on(None);
            self.add_selected.set(true);
            self.update_add_cursor();
        } else {
            self.focus_on(if next < 0 { None } else { Some(next as usize) });
        }
    }

    fn update_add_cursor(&self) {
        let ctx = self.add_search.button.style_context();
        if self.add_selected.get() {
            ctx.add_class("om-cursor");
        } else {
            ctx.remove_class("om-cursor");
        }
    }

    // ----------------------------------------------------------- searches --

    fn search(&self, here: bool) -> &Search {
        if here {
            &self.here_search
        } else {
            &self.add_search
        }
    }

    fn wire_search(self: &Rc<Self>, here: bool) {
        let s = self.search(here);
        let weak = Rc::downgrade(self);
        s.button.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                me.start_search(here);
            }
        });
        let weak = Rc::downgrade(self);
        s.field.connect_changed(move |_| {
            if let Some(me) = weak.upgrade() {
                me.search(here).selected.set(0);
                me.search_changed(here);
                me.request_places(here);
            }
        });
        let weak = Rc::downgrade(self);
        s.field.connect_key_press_event(move |_, e| {
            use gdk::keys::constants as k;
            let Some(me) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let s = me.search(here);
            let n = s.matches.borrow().len();
            let key = e.keyval();
            if key == k::Escape {
                me.stop_search(here);
            } else if key == k::Return || key == k::KP_Enter {
                let pick = s
                    .matches
                    .borrow()
                    .get(s.selected.get().min(n.saturating_sub(1)))
                    .cloned();
                if let Some(m) = pick {
                    me.pick(here, m);
                }
            } else if key == k::Up || key == k::Down {
                if n > 0 {
                    let d = if key == k::Up { n - 1 } else { 1 };
                    s.selected.set((s.selected.get() + d) % n);
                    me.show_matches(here);
                }
            } else {
                return glib::Propagation::Proceed;
            }
            glib::Propagation::Stop
        });
    }

    fn start_search(self: &Rc<Self>, here: bool) {
        self.stop_search(!here);
        let s = self.search(here);
        s.active.set(true);
        s.selected.set(0);
        s.field.set_text("");
        s.button.hide();
        for w in [
            s.root.upcast_ref::<gtk::Widget>(),
            s.field.upcast_ref(),
            s.list.upcast_ref(),
        ] {
            w.set_no_show_all(false);
            w.show();
        }
        s.field.grab_focus();
        self.search_changed(here);
    }

    fn stop_search(self: &Rc<Self>, here: bool) {
        let s = self.search(here);
        if !s.active.replace(false) {
            return;
        }
        s.field.set_text("");
        for w in [s.field.upcast_ref::<gtk::Widget>(), s.list.upcast_ref()] {
            w.set_no_show_all(true);
            w.hide();
        }
        if here {
            s.root.set_no_show_all(true);
            s.root.hide();
        } else {
            s.button.show();
        }
        if let Some(top) = self
            .root
            .toplevel()
            .and_then(|t| t.downcast::<gtk::Window>().ok())
        {
            top.set_focus(None::<&gtk::Widget>);
        }
    }

    fn search_changed(self: &Rc<Self>, here: bool) {
        let s = self.search(here);
        if !s.active.get() {
            return;
        }
        let existing = if here {
            Vec::new()
        } else {
            self.settings.borrow().cities.clone()
        };
        let options = ew::zone_options(&self.catalog.borrow(), &existing);
        let q = s.field.text().to_string();
        let offline = ew::search_zones(&options, &q, 6);
        let key = place_key(&q);
        let places = self.places.borrow().get(&key).cloned().unwrap_or_default();
        let matches = ew::merge_places(&offline, &places, &existing, 10);
        // The offsets of what's listed, for "UTC+5:45".
        let unknown: Vec<String> = matches
            .iter()
            .map(|m| m.value.clone())
            .filter(|z| !self.probes.borrow().contains_key(z))
            .collect();
        if !unknown.is_empty() {
            let weak = Rc::downgrade(self);
            background(
                move || ew::probe(&unknown),
                move |found| {
                    if let Some(me) = weak.upgrade() {
                        if !found.is_empty() {
                            me.probes.borrow_mut().extend(found);
                            me.show_matches(true);
                            me.show_matches(false);
                        }
                    }
                },
            );
        }
        *s.matches.borrow_mut() = matches;
        if s.selected.get() >= s.matches.borrow().len() {
            s.selected.set(0);
        }
        self.show_matches(here);
    }

    fn show_matches(self: &Rc<Self>, here: bool) {
        let s = self.search(here);
        clear(&s.list);
        if !s.active.get() {
            return;
        }
        let matches = s.matches.borrow().clone();
        for (i, m) in matches.iter().enumerate() {
            let b = gtk::Button::new();
            b.style_context().add_class("om-match");
            if i == s.selected.get() {
                b.style_context().add_class("om-cursor");
            }
            b.set_size_request(-1, 28);
            let row = hbox(6);
            row.set_margin_start(10);
            row.set_margin_end(10);
            let name = label(&m.label, &["om-body-small"]);
            name.set_ellipsize(pango::EllipsizeMode::End);
            row.pack_start(&name, false, false, 0);
            if !m.region.is_empty() {
                let r = label(&m.region, &["om-caption", "om-ew-fainter"]);
                r.set_ellipsize(pango::EllipsizeMode::End);
                r.set_valign(gtk::Align::Baseline);
                row.pack_start(&r, true, true, 0);
            }
            let right = hbox(6);
            if m.region.is_empty() {
                right.pack_start(
                    &label(&m.value, &["om-caption", "om-ew-fainter"]),
                    false,
                    false,
                    0,
                );
            }
            if let Some(p) = self.probes.borrow().get(&m.value) {
                right.pack_start(
                    &label(
                        &ew::utc_label(p.offset_minutes),
                        &["om-caption", "om-ew-dim"],
                    ),
                    false,
                    false,
                    0,
                );
            }
            row.pack_end(&right, false, false, 0);
            b.add(&row);
            let weak = Rc::downgrade(self);
            let pick = m.clone();
            b.connect_clicked(move |_| {
                if let Some(me) = weak.upgrade() {
                    me.pick(here, pick.clone());
                }
            });
            let weak = Rc::downgrade(self);
            b.connect_enter_notify_event(move |_, _| {
                if let Some(me) = weak.upgrade() {
                    let s = me.search(here);
                    s.selected.set(i);
                    for (k, child) in s.list.children().iter().enumerate() {
                        let ctx = child.style_context();
                        if k == i {
                            ctx.add_class("om-cursor")
                        } else {
                            ctx.remove_class("om-cursor")
                        }
                    }
                }
                glib::Propagation::Proceed
            });
            s.list.pack_start(&b, false, false, 0);
        }
        if matches.is_empty() {
            let q = s.field.text().to_string();
            let text = if self.catalog.borrow().is_empty() {
                "Loading zones…"
            } else if !place_key(&q).is_empty()
                && !self.places.borrow().contains_key(&place_key(&q))
            {
                "Searching places…"
            } else {
                "No matches"
            };
            let l = label(text, &["om-caption", "om-ew-fainter"]);
            l.set_xalign(0.5);
            l.set_margin_top(6);
            s.list.pack_start(&l, false, false, 0);
        }
        s.list.show_all();
    }

    /// Ask the geocoder for places 300ms after the typing stops (three letters or more).
    fn request_places(self: &Rc<Self>, here: bool) {
        let key = place_key(&self.search(here).field.text());
        if key.is_empty() || self.places.borrow().contains_key(&key) {
            return;
        }
        *self.place_wanted.borrow_mut() = key;
        if let Some(id) = self.place_debounce.borrow_mut().take() {
            id.remove();
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_millis(300), move || {
            if let Some(me) = weak.upgrade() {
                me.place_debounce.borrow_mut().take();
                me.lookup_places();
            }
        });
        *self.place_debounce.borrow_mut() = Some(id);
    }

    fn lookup_places(self: &Rc<Self>) {
        let q = self.place_wanted.borrow().clone();
        if q.is_empty() || self.places.borrow().contains_key(&q) || self.place_busy.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        let asked = q.clone();
        background(
            move || ew::search_places(&asked),
            move |found| {
                if let Some(me) = weak.upgrade() {
                    me.place_busy.set(false);
                    me.places.borrow_mut().insert(q, found);
                    me.search_changed(true);
                    me.search_changed(false);
                    me.lookup_places(); // the latest query wins
                }
            },
        );
    }

    fn pick(self: &Rc<Self>, here: bool, m: Option_) {
        self.stop_search(here);
        let mut city = City::new(&m.label, &m.value);
        city.lat = m.lat;
        city.lon = m.lon;
        city.region = m.region;
        if here {
            self.set_here(city);
        } else {
            let cities = ew::add_city(&self.settings.borrow().cities, city);
            self.set_cities(cities);
        }
    }

    /// Where you are: the name for your zone, or, picked in another zone,
    /// the system clock moves there too (timedatectl asks for your password).
    fn set_here(self: &Rc<Self>, city: City) {
        let local = self.local_zone.borrow().clone();
        if local.is_empty() {
            return;
        }
        let bare = city.label == ew::label_for_zone(&city.id) && city.lat.is_none();
        let here = if bare { None } else { Some(city.clone()) };
        if city.id != local {
            let weak = Rc::downgrade(self);
            let zone = city.id.clone();
            background(
                move || {
                    super::run(
                        "timedatectl",
                        &["set-timezone", &zone],
                        None,
                        Duration::from_secs(120),
                    )
                },
                move |ran| {
                    let Some(me) = weak.upgrade() else { return };
                    if matches!(ran, super::Ran::Ok(_)) {
                        *me.local_zone.borrow_mut() = city.id.clone();
                        me.settings.borrow_mut().here = here;
                        me.save();
                        super::notify(
                            "World clock",
                            &format!("Now in {}, and the clock is on {}", city.label, city.id),
                        );
                        nameplate::watch::refresh(&["clock"]);
                        me.probe();
                    } else {
                        super::notify(
                            "World clock",
                            &format!("Couldn't move the clock to {}", city.id),
                        );
                    }
                },
            );
            return;
        }
        // Same zone: rename the card that was home, if there is one.
        let mut s = self.settings.borrow_mut();
        let old = self.home_city();
        if let Some(at) = s
            .cities
            .iter()
            .position(|c| c.id == local && c.label == old)
        {
            if !s
                .cities
                .iter()
                .any(|c| c.id == local && c.label == city.label)
            {
                s.cities[at] = city.clone();
            }
        }
        s.here = here;
        drop(s);
        self.save();
        self.build_cards();
        self.refresh_facts();
    }

    // ---------------------------------------------------------- the data --

    /// Each city's offset now (and, the first time, the candidates for the first list).
    fn probe(self: &Rc<Self>) {
        let mut ids: Vec<String> = self
            .settings
            .borrow()
            .cities
            .iter()
            .map(|c| c.id.clone())
            .collect();
        let seeding = ids.is_empty();
        if seeding {
            ids.extend(ew::seed_zone_ids());
        }
        let weak = Rc::downgrade(self);
        background(
            move || {
                let local = ew::local_zone();
                let mut all = ids;
                if !local.is_empty() {
                    all.push(local.clone());
                }
                (local, ew::probe(&all))
            },
            move |(local, found)| {
                let Some(me) = weak.upgrade() else { return };
                let first = me.local_zone.borrow().is_empty();
                *me.local_zone.borrow_mut() = local.clone();
                me.probes.borrow_mut().extend(found);
                if me.settings.borrow().cities.is_empty() {
                    let offsets = me
                        .probes
                        .borrow()
                        .iter()
                        .map(|(k, p)| (k.clone(), p.offset_minutes))
                        .collect();
                    let home = me
                        .settings
                        .borrow()
                        .here
                        .clone()
                        .filter(|h| h.id == local)
                        .unwrap_or_else(|| City::new(&ew::label_for_zone(&local), &local));
                    let seeded = if local.is_empty() {
                        ew::seed(&City::default(), &offsets)
                    } else {
                        ew::seed(&home, &offsets)
                    };
                    me.settings.borrow_mut().cities = seeded;
                    me.save();
                    me.build_cards();
                    me.probe();
                    me.refresh_facts();
                    return;
                }
                me.update();
                if first {
                    me.opening_spin();
                }
            },
        );
    }

    fn opening_spin(self: &Rc<Self>) {
        match self.rest_lon() {
            Some(lon) => self.spin_to(lon, true),
            // Without coordinates yet, wait a little for the weather's.
            None => later(1500, self, |me| {
                me.spin_to(me.rest_lon().unwrap_or(0.0), true)
            }),
        }
    }

    fn refresh_facts(self: &Rc<Self>) {
        let cities = self.settings.borrow().cities.clone();
        if cities.is_empty() {
            return;
        }
        let weak = Rc::downgrade(self);
        background(
            move || ew::refresh_facts(&cities, (now_ms() / 1000.0) as u64),
            move |facts| {
                if let Some(me) = weak.upgrade() {
                    *me.facts.borrow_mut() = facts;
                    me.update();
                    me.globe.queue_draw();
                }
            },
        );
    }
}

fn place_key(q: &str) -> String {
    let q = q.split_whitespace().collect::<Vec<_>>().join(" ");
    if q.chars().count() >= 3 {
        q.to_lowercase()
    } else {
        String::new()
    }
}

fn font_family() -> String {
    sys::read(sys::app_dir().join("font"))
        .map(|f| f.trim().replace('"', ""))
        .filter(|f| !f.is_empty())
        .unwrap_or_else(|| "JetBrainsMono Nerd Font".into())
}

/// Where a sun arrow's 14px box sits: tucked 3px under the strip's mark, on
/// the side the sun moves away from.
fn arrow_box(fraction: f64, width: f64, rising: bool) -> f64 {
    let at = width * fraction;
    let pos = if rising { at - 14.0 + 3.0 } else { at - 3.0 };
    pos.clamp(0.0, (width - 14.0).max(0.0))
}

/// Elsewhen's ArcText: the caption's letters along a shallow arc rising 6px.
fn draw_arc_text(area: &gtk::DrawingArea, cr: &cairo::Context, text: &str, color: Rgb) {
    let mut fd = pango::FontDescription::from_string(&font_family());
    fd.set_absolute_size(10.0 * pango::SCALE as f64);
    let glyph = |s: &str| {
        let l = area.create_pango_layout(Some(s));
        l.set_font_description(Some(&fd));
        l
    };
    let chars: Vec<String> = text.chars().map(String::from).collect();
    let layouts: Vec<pango::Layout> = chars.iter().map(|c| glyph(c)).collect();
    let widths: Vec<f64> = layouts
        .iter()
        .map(|l| l.pixel_extents().1.width() as f64)
        .collect();
    let line_h = layouts
        .first()
        .map_or(13.0, |l| l.pixel_extents().1.height() as f64);
    let total: f64 = widths.iter().sum();
    if total <= 0.0 {
        return;
    }
    let sag = 6f64.min(total / 4.0);
    let radius = total * total / (8.0 * sag);
    let half = total / (2.0 * radius);
    let chord = 2.0 * radius * half.sin();
    let mut placed = Vec::new();
    let (mut travelled, mut left, mut right) = (0.0, 0.0f64, chord);
    for w in &widths {
        let a = (travelled + w / 2.0 - total / 2.0) / radius;
        let x = chord / 2.0 + radius * a.sin() - w / 2.0;
        placed.push((x, radius * (1.0 - a.cos()), a));
        left = left.min(x);
        right = right.max(x + w);
        travelled += w;
    }
    let width = right - left;
    let origin = (area.allocated_width() as f64 - width) / 2.0;
    set_rgb(cr, color, 1.0);
    for (k, l) in layouts.iter().enumerate() {
        let (x, y, a) = placed[k];
        let w = widths[k];
        cr.save().ok();
        cr.translate(origin + x - left + w / 2.0, y + line_h / 2.0);
        cr.rotate(a);
        cr.move_to(-w / 2.0, -line_h / 2.0);
        pangocairo::functions::show_layout(cr, l);
        cr.restore().ok();
    }
}

/// Elsewhen's MiniGlobe, drawn bold: a disc, its graticule, the land, a
/// marker for where you are, tilted on the earth's axis.
fn draw_globe(
    area: &gtk::DrawingArea,
    cr: &cairo::Context,
    spin: f64,
    pal: Palette,
    marker: Option<(f64, f64)>,
) {
    let (w, h) = (
        area.allocated_width() as f64,
        area.allocated_height() as f64,
    );
    let r = w.min(h) / 2.0 - 1.0;
    if r <= 0.0 {
        return;
    }
    let tau = 2.0 * std::f64::consts::PI;
    cr.translate(w / 2.0, h / 2.0);
    cr.rotate(ew::AXIAL_TILT.to_radians());
    cr.arc(0.0, 0.0, r, 0.0, tau);
    set_rgb(cr, mix(pal.bg, pal.fg, 0.16), 1.0);
    let _ = cr.fill();
    cr.save().ok();
    cr.arc(0.0, 0.0, r, 0.0, tau);
    cr.clip();
    let show_land = w >= 22.0;
    let stroke = |pts: &[(f64, f64)]| {
        for seg in ew::visible_segments(pts, spin, 0.0, r) {
            cr.move_to(seg[0].x, seg[0].y);
            for p in &seg[1..] {
                cr.line_to(p.x, p.y);
            }
        }
    };
    for lon in [-90.0, 0.0] {
        let pts: Vec<(f64, f64)> = (0..=30).map(|k| (-90.0 + 6.0 * k as f64, lon)).collect();
        stroke(&pts);
    }
    let pts: Vec<(f64, f64)> = (0..=60).map(|k| (0.0, -180.0 + 6.0 * k as f64)).collect();
    stroke(&pts);
    cr.set_line_width((r * 0.055).max(1.0));
    set_rgb(cr, pal.fg, if show_land { 0.42 } else { 0.85 });
    let _ = cr.stroke();
    if show_land {
        for ring in ew::land() {
            if ring.len() < 40 {
                continue;
            }
            let poly = ew::clip_ring(ring, spin, 0.0, r);
            if poly.len() < 3 {
                continue;
            }
            cr.move_to(poly[0].0, poly[0].1);
            for p in &poly[1..] {
                cr.line_to(p.0, p.1);
            }
            cr.close_path();
        }
        set_rgb(cr, pal.fg, 1.0);
        let _ = cr.fill();
    }
    if let Some((lat, lon)) = marker {
        let mp = ew::project(lat, lon, spin, 0.0, r);
        if mp.visible {
            let mr = (r * 0.13).max(1.6);
            cr.arc(mp.x, mp.y, mr, 0.0, tau);
            set_rgb(cr, pal.accent, 1.0);
            let _ = cr.fill_preserve();
            cr.set_line_width((r * 0.04).max(1.0));
            set_rgb(cr, pal.bg, 0.5);
            let _ = cr.stroke();
            cr.arc(mp.x, mp.y, mr * 1.9, 0.0, tau);
            cr.set_line_width((r * 0.045).max(1.0));
            set_rgb(cr, pal.accent, 0.65);
            let _ = cr.stroke();
        }
    }
    cr.restore().ok();
    cr.arc(0.0, 0.0, r, 0.0, tau);
    cr.set_line_width((r * 0.095).max(1.0));
    set_rgb(cr, pal.fg, 1.0);
    let _ = cr.stroke();
}

impl Panel for WorldClock {
    fn root(&self) -> gtk::Widget {
        self.outer.clone().upcast()
    }
    /// The padding is inside `outer` (as margins), so the × can reach into it.
    fn width(&self) -> i32 {
        WIDTH + 2 * OM_PADDING as i32
    }
    fn padding(&self) -> u32 {
        0
    }
    fn anchor(&self) -> Anchor {
        Anchor::Under
    }
    fn shown(self: Rc<Self>) {
        self.here_search.root.hide();
        self.add_search.field.hide();
        self.add_search.list.hide();
    }
    fn on_key(self: Rc<Self>, event: &gdk::EventKey) -> bool {
        use gdk::keys::constants as k;
        if self.here_search.active.get() || self.add_search.active.get() {
            return false; // the field has the keys
        }
        let key = event.keyval();
        let text = key.to_unicode().map(|c| c.to_ascii_lowercase());
        let alt = event.state().contains(gdk::ModifierType::MOD1_MASK);
        if key == k::Escape {
            if self.scrub.get() != 0.0 {
                self.scrub.set(0.0);
                self.update();
                return true;
            }
            return false; // closes the panel
        }
        if key == k::Down || text == Some('j') {
            self.move_focus(1);
        } else if key == k::Up || text == Some('k') {
            self.move_focus(-1);
        } else if key == k::Left || key == k::Right || text == Some('h') || text == Some('l') {
            let step = if key == k::Left || text == Some('h') {
                -60.0
            } else {
                60.0
            };
            if let Some(id) = self.scrub_hold.borrow_mut().take() {
                id.remove();
            }
            self.scrub.set(self.scrub.get().round() + step);
            self.update();
        } else if key == k::Return || key == k::KP_Enter || key == k::space {
            if self.add_selected.get() {
                self.start_search(false);
            }
        } else if key == k::Delete || key == k::BackSpace {
            if let (Some(i), false) = (self.focus.get(), self.add_selected.get()) {
                if self.cards.borrow().len() > 1 {
                    self.remove_city(i);
                    let n = self.cards.borrow().len();
                    self.focus_on(Some(i.min(n.saturating_sub(1))));
                }
            }
        } else if text == Some('r') {
            self.probe();
            self.refresh_facts();
        } else if text == Some('t') && alt {
            let u = if self.units() == 'C' { 'F' } else { 'C' };
            self.settings.borrow_mut().units = Some(u);
            self.save();
            self.update();
        } else if text == Some('t') {
            self.toggle_hour24();
        } else if text == Some('+') || text == Some('a') {
            self.start_search(false);
        } else if text == Some('w') {
            self.start_search(true);
        } else {
            return false;
        }
        true
    }
}
