//! The world clock: Omarchy 4.5's Elsewhen (MIT, by Jason Fried), opened
//! from the globe on the bar. A curved line says the time here; under
//! "World (globe) Clock", one card per city with its weather, its date, its
//! time and offset, and a strip of its day: drag along a strip to move every
//! clock, click a time for 12/24 hours, an offset for UTC, a temperature for
//! °F/°C. "+ Add a city" searches zones and places; click the line at the
//! top to say where you are. The model is nameplate::elsewhen.

use super::globe::{self, Globe};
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

/// The globe's stage (Omarchy's globeStageHeight), its footer and the gap over the jump box.
const GLOBE_STAGE: i32 = 378;
const FOOTER: i32 = 34;
/// The room over the stage for the first card's ×, which the globe keeps too.
const STAGE_TOP: i32 = 11;
/// The little globe's disc radius, where the big one grows from.
const HERO_DISC_R: f64 = 14.5;

/// Which city search: adding a city, "Where are you?", or the globe's jump.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Which {
    Add,
    Here,
    Jump,
}

impl Which {
    const ALL: [Which; 3] = [Which::Add, Which::Here, Which::Jump];
}

/// A card as it looked when the globe came in, knocked aside as an image.
struct Shot {
    surface: cairo::ImageSurface,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

/// The zoom between the list (0) and the globe (1) under way.
struct ZoomAnim {
    start: Instant,
    from: f64,
    to: f64,
    ms: f64,
}

fn out_quart(t: f64) -> f64 {
    1.0 - (1.0 - t).powi(4)
}

fn in_out_cubic(t: f64) -> f64 {
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// The globe's footer: the picked city, its time and whose it is, then its
/// zone and offset (click to switch the offsets, as on the cards).
struct Footer {
    root: gtk::Box,
    dot: gtk::DrawingArea,
    name: gtk::Label,
    clock: gtk::Label,
    badge: gtk::Label,
    zone: gtk::Label,
    offset: gtk::Label,
    row2: gtk::EventBox,
    daylight: Cell<bool>,
}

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
    jump_search: Search,
    /// The list or the globe (Omarchy 4.6's zoom between them).
    stage: gtk::Box,
    list_wrap: gtk::Box,
    globe_stage: gtk::Overlay,
    big: Rc<Globe>,
    footer: Footer,
    /// Over the whole panel while the zoom runs: the cards knocked aside and
    /// the globe growing out of the little one, which may start above the stage.
    anim: gtk::DrawingArea,
    globe_mode: Cell<bool>,
    zoom: Cell<f64>,
    zoom_anim: RefCell<Option<ZoomAnim>>,
    shots: RefCell<Vec<Shot>>,
    list_h: Cell<f64>,
    /// Cities jumped to on the globe; never saved.
    session: RefCell<Vec<City>>,
    zone_tab: String,
    globe_probed: Cell<bool>,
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
    hero_hot: Cell<bool>,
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
    /// The field with its cancel cross inside on the right (Omarchy 4.6).
    field_box: gtk::Overlay,
    cancel: gtk::Button,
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
        field.style_context().add_class("om-field-room1");
        field.set_placeholder_text(Some(placeholder));
        let field_box = gtk::Overlay::new();
        field_box.add(&field);
        let cancel = gtk::Button::with_label("\u{2715}");
        for c in ["om-action", "om-action-22", "om-action-small", "om-dim-action"] {
            cancel.style_context().add_class(c);
        }
        cancel.set_tooltip_text(Some("Cancel"));
        cancel.set_can_focus(false);
        cancel.set_halign(gtk::Align::End);
        cancel.set_valign(gtk::Align::Center);
        cancel.set_margin_end(4);
        pointer(&cancel);
        field_box.add_overlay(&cancel);
        root.pack_start(&field_box, false, false, 0);
        let list = vbox(2);
        root.pack_start(&list, false, false, 0);
        field_box.set_no_show_all(true);
        list.set_no_show_all(true);
        if button_text.is_none() {
            root.set_no_show_all(true);
        }
        Search {
            root,
            button,
            field,
            field_box,
            cancel,
            list,
            active: Cell::new(false),
            selected: Cell::new(0),
            matches: RefCell::new(Vec::new()),
        }
    }
}

impl Footer {
    fn new() -> Footer {
        let root = vbox(1);
        root.set_size_request(-1, FOOTER);
        root.set_valign(gtk::Align::Center);
        let inner = vbox(1);
        inner.set_valign(gtk::Align::Center);
        let row1 = hbox(7);
        row1.set_halign(gtk::Align::Center);
        let named = hbox(4);
        let dot = gtk::DrawingArea::new();
        dot.set_size_request(6, 6);
        dot.set_valign(gtk::Align::Center);
        named.pack_start(&dot, false, false, 0);
        let name = label("", &["om-caption", "om-demibold"]);
        named.pack_start(&name, false, false, 0);
        row1.pack_start(&named, false, false, 0);
        let clock = label("", &["om-caption", "om-ew-dim"]);
        row1.pack_start(&clock, false, false, 0);
        let badge = label("", &["om-caption", "om-accent"]);
        row1.pack_start(&badge, false, false, 0);
        inner.pack_start(&row1, false, false, 0);
        let row2 = gtk::EventBox::new();
        row2.set_halign(gtk::Align::Center);
        let r2 = hbox(6);
        let zone = label("", &["om-caption", "om-ew-fainter", "om-ew-zone"]);
        r2.pack_start(&zone, false, false, 0);
        let offset = label("", &["om-caption", "om-ew-dim", "om-ew-off"]);
        r2.pack_start(&offset, false, false, 0);
        row2.add(&r2);
        pointer(&row2);
        {
            let (z, o) = (zone.clone(), offset.clone());
            row2.connect_enter_notify_event(move |_, _| {
                z.style_context().add_class("om-ew-hot");
                o.style_context().add_class("om-ew-hot");
                glib::Propagation::Proceed
            });
            let (z, o) = (zone.clone(), offset.clone());
            row2.connect_leave_notify_event(move |_, _| {
                z.style_context().remove_class("om-ew-hot");
                o.style_context().remove_class("om-ew-hot");
                glib::Propagation::Proceed
            });
        }
        inner.pack_start(&row2, false, false, 0);
        root.pack_start(&inner, true, true, 0);
        Footer {
            root,
            dot,
            name,
            clock,
            badge,
            zone,
            offset,
            row2,
            daylight: Cell::new(false),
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
        caption.set_size_request(-1, 21); // the arc's 6px rise and a 10px line, as Qt sets it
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
        cards_box.set_margin_top(STAGE_TOP); // room for the first card's ×, given back in CSS
        let list = vbox(14);
        list.pack_start(&cards_box, false, false, 0);
        let add_search = Search::new(Some("+  Add a city"), "Search cities…");
        list.pack_start(&add_search.root, false, false, 0);
        let stage = vbox(0);
        stage.pack_start(&list, false, false, 0);

        // The globe's stage: the disc, its footer, then "Jump to a city",
        // whose matches float over the globe so it never resizes mid-search.
        let palette = Palette::now();
        let big = Globe::new(
            globe::Colors {
                fg: palette.fg,
                bg: palette.bg,
                accent: palette.accent,
                daylight: MARKER,
            },
            font_family(),
        );
        let globe_stage = gtk::Overlay::new();
        globe_stage.set_size_request(-1, GLOBE_STAGE);
        globe_stage.set_margin_top(STAGE_TOP);
        let gcol = vbox(0);
        gcol.pack_start(&big.area, true, true, 0);
        let footer = Footer::new();
        gcol.pack_start(&footer.root, false, false, 0);
        let jump_search = Search::new(Some("Jump to a city"), "Search cities…");
        jump_search.root.set_margin_top(4);
        jump_search.root.remove(&jump_search.list);
        gcol.pack_start(&jump_search.root, false, false, 0);
        globe_stage.add(&gcol);
        let results = vbox(0);
        results.style_context().add_class("om-ew-jump-results");
        results.set_valign(gtk::Align::End);
        results.pack_start(&jump_search.list, false, false, 0);
        jump_search.list.set_margin_start(4);
        jump_search.list.set_margin_end(4);
        jump_search.list.set_margin_top(4);
        jump_search.list.set_margin_bottom(4);
        globe_stage.add_overlay(&results);
        {
            // Over the field, whatever its height.
            let results1 = results.clone();
            jump_search.root.connect_size_allocate(move |_, a| {
                let want = a.height() + 4 + 4;
                if results1.margin_bottom() != want {
                    results1.set_margin_bottom(want);
                }
            });
            let results2 = results.clone();
            jump_search.list.connect_show(move |_| results2.show());
            let results3 = results.clone();
            jump_search.list.connect_hide(move |_| results3.hide());
        }
        results.set_no_show_all(true);
        globe_stage.set_no_show_all(true);
        stage.pack_start(&globe_stage, false, false, 0);
        root.pack_start(&stage, false, false, 0);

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
        let anim = gtk::DrawingArea::new();
        anim.set_no_show_all(true);
        root.set_margin_start(OM_PADDING as i32);
        root.set_margin_end(OM_PADDING as i32);
        root.set_margin_top(OM_PADDING as i32);
        root.set_margin_bottom(OM_PADDING as i32);
        outer.add(&root);
        let me = Rc::new(WorldClock {
            outer,
            root,
            palette,
            caption,
            globe,
            here_search,
            cards_box,
            add_search,
            jump_search,
            stage,
            list_wrap: list,
            globe_stage,
            big,
            footer,
            anim,
            globe_mode: Cell::new(false),
            zoom: Cell::new(0.0),
            zoom_anim: RefCell::new(None),
            shots: RefCell::new(Vec::new()),
            list_h: Cell::new(0.0),
            session: RefCell::new(Vec::new()),
            zone_tab: sys::read("/usr/share/zoneinfo/zone1970.tab").unwrap_or_default(),
            globe_probed: Cell::new(false),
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
            hero_hot: Cell::new(false),
            spin_anim: RefCell::new(None),
            places: RefCell::new(HashMap::new()),
            place_wanted: RefCell::new(String::new()),
            place_busy: Cell::new(false),
            place_debounce: RefCell::new(None),
        });
        me.wire_hero();
        for w in Which::ALL {
            me.wire_search(w);
        }
        me.wire_globe();
        me.wire_overlay();
        me.build_cards();
        me.probe();
        me.refresh_facts();
        // The clocks tick while the panel is open.
        let weak = Rc::downgrade(&me);
        glib::timeout_add_local(Duration::from_secs(1), move || match weak.upgrade() {
            Some(me) => {
                me.update();
                if me.globe_mode.get() {
                    me.big.set_now(now_ms());
                    me.show_footer();
                }
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        // The zones for the search, in the background.
        let weak = Rc::downgrade(&me);
        background(ew::zone_catalog, move |cat| {
            if let Some(me) = weak.upgrade() {
                *me.catalog.borrow_mut() = cat;
                for w in Which::ALL {
                    me.search_changed(w);
                }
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
                    me.stop_search(Which::Here);
                } else if !me.local_zone.borrow().is_empty() && !me.globe_mode.get() {
                    me.start_search(Which::Here);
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
                let z = me.zoom.get();
                let big_opacity = (z / 0.12).clamp(0.0, 1.0);
                if big_opacity < 1.0 {
                    cr.save().ok();
                    cr.push_group();
                    draw_globe(area, cr, me.spin.get(), pal, marker);
                    let _ = cr.pop_group_to_source();
                    let _ = cr.paint_with_alpha(1.0 - big_opacity);
                    cr.restore().ok();
                }
                let cross = ((z - 0.2) / 0.35).clamp(0.0, 1.0);
                if cross > 0.0 {
                    let layout = area.create_pango_layout(Some("\u{00d7}"));
                    let mut fd = pango::FontDescription::from_string(&font_family());
                    let size = (area.allocated_width() as f64 * 0.8).round();
                    fd.set_absolute_size(size * pango::SCALE as f64);
                    layout.set_font_description(Some(&fd));
                    let (_, ext) = layout.pixel_extents();
                    let c = if me.hero_hot.get() { pal.fg } else { pal.dim };
                    cr.set_source_rgba(c.0, c.1, c.2, cross);
                    cr.move_to(
                        (area.allocated_width() as f64 - ext.width() as f64) / 2.0 - ext.x() as f64,
                        (area.allocated_height() as f64 - ext.height() as f64) / 2.0 - ext.y() as f64,
                    );
                    pangocairo::functions::show_layout(cr, &layout);
                }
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
        // The zoom's layer, over the cards' × buttons.
        self.outer.add_overlay(&self.anim);
        self.outer.set_overlay_pass_through(&self.anim, true);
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

    fn search(&self, which: Which) -> &Search {
        match which {
            Which::Here => &self.here_search,
            Which::Add => &self.add_search,
            Which::Jump => &self.jump_search,
        }
    }

    fn wire_search(self: &Rc<Self>, which: Which) {
        let s = self.search(which);
        let weak = Rc::downgrade(self);
        s.button.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                me.start_search(which);
            }
        });
        let weak = Rc::downgrade(self);
        s.cancel.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                me.stop_search(which);
            }
        });
        let weak = Rc::downgrade(self);
        s.field.connect_changed(move |_| {
            if let Some(me) = weak.upgrade() {
                me.search(which).selected.set(0);
                me.search_changed(which);
                me.request_places(which);
            }
        });
        let weak = Rc::downgrade(self);
        s.field.connect_key_press_event(move |_, e| {
            use gdk::keys::constants as k;
            let Some(me) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let s = me.search(which);
            let n = s.matches.borrow().len();
            let key = e.keyval();
            if key == k::Escape {
                me.stop_search(which);
            } else if key == k::Return || key == k::KP_Enter {
                let pick = s
                    .matches
                    .borrow()
                    .get(s.selected.get().min(n.saturating_sub(1)))
                    .cloned();
                if let Some(m) = pick {
                    me.pick(which, m);
                }
            } else if key == k::Up || key == k::Down {
                if n > 0 {
                    let d = if key == k::Up { n - 1 } else { 1 };
                    s.selected.set((s.selected.get() + d) % n);
                    me.show_matches(which);
                }
            } else {
                return glib::Propagation::Proceed;
            }
            glib::Propagation::Stop
        });
    }

    fn start_search(self: &Rc<Self>, which: Which) {
        for other in Which::ALL {
            if other != which {
                self.stop_search(other);
            }
        }
        let s = self.search(which);
        s.active.set(true);
        s.selected.set(0);
        s.field.set_text("");
        s.button.hide();
        for w in [
            s.root.upcast_ref::<gtk::Widget>(),
            s.field_box.upcast_ref(),
            s.list.upcast_ref(),
        ] {
            w.set_no_show_all(false);
            w.show();
        }
        s.field_box.show_all();
        s.field.grab_focus();
        self.search_changed(which);
    }

    fn stop_search(self: &Rc<Self>, which: Which) {
        let s = self.search(which);
        if !s.active.replace(false) {
            return;
        }
        s.field.set_text("");
        for w in [s.field_box.upcast_ref::<gtk::Widget>(), s.list.upcast_ref()] {
            w.set_no_show_all(true);
            w.hide();
        }
        if which == Which::Here {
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

    fn search_changed(self: &Rc<Self>, which: Which) {
        let s = self.search(which);
        if !s.active.get() {
            return;
        }
        // Adding leaves out what's already there; the globe's jump reaches
        // anywhere, five at most (Omarchy's jump box).
        let existing = if which == Which::Add {
            self.settings.borrow().cities.clone()
        } else {
            Vec::new()
        };
        let limit = if which == Which::Jump { 5 } else { 10 };
        let options = ew::zone_options(&self.catalog.borrow(), &existing);
        let q = s.field.text().to_string();
        let offline = ew::search_zones(&options, &q, 6);
        let key = place_key(&q);
        let places = self.places.borrow().get(&key).cloned().unwrap_or_default();
        let matches = ew::merge_places(&offline, &places, &existing, limit);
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
                            for w in Which::ALL {
                                me.show_matches(w);
                            }
                        }
                    }
                },
            );
        }
        *s.matches.borrow_mut() = matches;
        if s.selected.get() >= s.matches.borrow().len() {
            s.selected.set(0);
        }
        self.show_matches(which);
    }

    fn show_matches(self: &Rc<Self>, which: Which) {
        let s = self.search(which);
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
                    me.pick(which, pick.clone());
                }
            });
            let weak = Rc::downgrade(self);
            b.connect_enter_notify_event(move |_, _| {
                if let Some(me) = weak.upgrade() {
                    let s = me.search(which);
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
    fn request_places(self: &Rc<Self>, which: Which) {
        let key = place_key(&self.search(which).field.text());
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
                    for w in Which::ALL {
                        me.search_changed(w);
                    }
                    me.lookup_places(); // the latest query wins
                }
            },
        );
    }

    fn pick(self: &Rc<Self>, which: Which, m: Option_) {
        self.stop_search(which);
        let mut city = City::new(&m.label, &m.value);
        city.lat = m.lat;
        city.lon = m.lon;
        city.region = m.region;
        match which {
            Which::Here => self.set_here(city),
            Which::Add => {
                let cities = ew::add_city(&self.settings.borrow().cities, city);
                self.set_cities(cities);
            }
            Which::Jump => self.jump_to(city),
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

    // --------------------------------------------------------- the globe --

    fn wire_globe(self: &Rc<Self>) {
        // The little globe opens and closes the big one (shift: a third the speed).
        self.globe.add_events(
            gdk::EventMask::BUTTON_PRESS_MASK
                | gdk::EventMask::ENTER_NOTIFY_MASK
                | gdk::EventMask::LEAVE_NOTIFY_MASK,
        );
        pointer(&self.globe);
        let weak = Rc::downgrade(self);
        self.globe.connect_button_press_event(move |_, e| {
            if let Some(me) = weak.upgrade() {
                if e.button() == 1 {
                    let slow = e.state().contains(gdk::ModifierType::SHIFT_MASK);
                    me.set_globe_mode(!me.globe_mode.get(), slow);
                }
            }
            glib::Propagation::Stop
        });
        for hot in [true, false] {
            let weak = Rc::downgrade(self);
            let f = move |w: &gtk::DrawingArea, _: &gdk::EventCrossing| {
                if let Some(me) = weak.upgrade() {
                    me.hero_hot.set(hot);
                    w.queue_draw();
                }
                glib::Propagation::Proceed
            };
            if hot {
                self.globe.connect_enter_notify_event(f);
            } else {
                self.globe.connect_leave_notify_event(f);
            }
        }
        // A city picked on the globe is picked in the list too; one tapped in
        // this machine's zone becomes here.
        let weak = Rc::downgrade(self);
        self.big.on_select(move |label, zone| {
            if let Some(me) = weak.upgrade() {
                let i = me
                    .settings
                    .borrow()
                    .cities
                    .iter()
                    .position(|c| c.label == label && c.id == zone);
                if let Some(i) = i {
                    if me.focus.get() != Some(i) {
                        me.focus_on(Some(i));
                    }
                }
                me.show_footer();
            }
        });
        let weak = Rc::downgrade(self);
        self.big.on_tap(move |label, zone| {
            if let Some(me) = weak.upgrade() {
                me.claim_home(label, zone);
                me.show_footer();
            }
        });
        // The footer's offset switches the offsets, as on the cards.
        let weak = Rc::downgrade(self);
        self.footer.row2.connect_button_press_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                let utc = !me.settings.borrow().utc_offsets;
                me.settings.borrow_mut().utc_offsets = utc;
                me.save();
                me.update();
                me.show_footer();
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        self.footer.dot.connect_draw(move |w, cr| {
            if let Some(me) = weak.upgrade() {
                let size = w.allocated_width().min(w.allocated_height()) as f64;
                let (cx, cy) = (w.allocated_width() as f64 / 2.0, w.allocated_height() as f64 / 2.0);
                if me.footer.daylight.get() {
                    set_rgb(cr, MARKER, 1.0);
                    cr.arc(cx, cy, size / 2.0, 0.0, std::f64::consts::TAU);
                    let _ = cr.fill();
                } else {
                    let pal = me.palette;
                    set_rgb(cr, pal.fg, 0.22);
                    cr.arc(cx, cy, size / 2.0, 0.0, std::f64::consts::TAU);
                    let _ = cr.fill();
                    let pts = ew::moon_outline(ew::moon_phase(now_ms()), size / 2.0, 20);
                    if let Some(first) = pts.first() {
                        cr.move_to(cx + first.0, cy + first.1);
                        for p in &pts[1..] {
                            cr.line_to(cx + p.0, cy + p.1);
                        }
                        cr.close_path();
                        set_rgb(cr, pal.fg, 1.0);
                        let _ = cr.fill();
                    }
                }
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        self.anim.connect_draw(move |_, cr| {
            if let Some(me) = weak.upgrade() {
                me.draw_zoom(cr);
            }
            glib::Propagation::Stop
        });
    }

    /// The list zooms into the globe (800 ms) or back (500 ms).
    fn set_globe_mode(self: &Rc<Self>, on: bool, slow: bool) {
        if on == self.globe_mode.get() {
            return;
        }
        if on {
            self.add_selected.set(false);
            self.update_add_cursor();
            self.stop_search(Which::Here);
            self.stop_search(Which::Add);
            if self.zoom.get() == 0.0 {
                self.take_shots();
            }
            self.sync_globe();
            self.probe_globe();
        } else {
            self.stop_search(Which::Jump);
        }
        self.globe_mode.set(on);
        let ms = if on { 800.0 } else { 500.0 } * if slow { 3.0 } else { 1.0 };
        *self.zoom_anim.borrow_mut() = Some(ZoomAnim {
            start: Instant::now(),
            from: self.zoom.get(),
            to: if on { 1.0 } else { 0.0 },
            ms,
        });
        if on {
            self.show_focus_on_globe();
        }
        self.list_wrap.hide();
        self.globe_stage.hide();
        self.big.transitioning.set(true);
        self.anim.set_no_show_all(false);
        self.anim.show();

        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(16), move || {
            let Some(me) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let done = {
                let anim = me.zoom_anim.borrow();
                let Some(a) = anim.as_ref() else {
                    return glib::ControlFlow::Break;
                };
                let t = (a.start.elapsed().as_secs_f64() * 1000.0 / a.ms).min(1.0);
                let e = if a.to > a.from { out_quart(t) } else { in_out_cubic(t) };
                me.zoom.set(a.from + (a.to - a.from) * e);
                t >= 1.0
            };
            let z = me.zoom.get();
            let full = (GLOBE_STAGE + STAGE_TOP) as f64;
            let h = me.list_h.get() + (full - me.list_h.get()) * z;
            me.stage.set_size_request(-1, h.round().max(1.0) as i32);
            me.anim.queue_draw();
            me.globe.queue_draw();
            if !done {
                return glib::ControlFlow::Continue;
            }
            me.zoom_anim.borrow_mut().take();
            me.finish_zoom();
            glib::ControlFlow::Break
        });
    }

    fn finish_zoom(self: &Rc<Self>) {
        self.big.transitioning.set(false);
        self.anim.hide();
        self.anim.set_no_show_all(true);
        self.stage.set_size_request(-1, -1);
        if self.globe_mode.get() {
            self.globe_stage.set_no_show_all(false);
            self.globe_stage.show_all();
            self.jump_search.field_box.hide();
            self.jump_search.list.hide();
            self.show_footer();
        } else {
            self.globe_stage.set_no_show_all(true);
            self.globe_stage.hide();
            self.list_wrap.show();
            self.shots.borrow_mut().clear();
        }
        self.globe.queue_draw();
    }

    /// The cards (and "Add a city") as they look now, to knock aside.
    fn take_shots(&self) {
        let mut shots = Vec::new();
        let mut parts: Vec<gtk::Widget> = self.cards_box.children();
        parts.push(self.add_search.root.clone().upcast());
        for w in parts {
            let a = w.allocation();
            if a.width() <= 1 || a.height() <= 1 || !w.is_visible() {
                continue;
            }
            let Some((x, y)) = w.translate_coordinates(&self.stage, 0, 0) else {
                continue;
            };
            let Ok(surface) = cairo::ImageSurface::create(cairo::Format::ARgb32, a.width(), a.height())
            else {
                continue;
            };
            if let Ok(cr) = cairo::Context::new(&surface) {
                w.draw(&cr);
            }
            shots.push(Shot {
                surface,
                x: x as f64,
                y: y as f64,
                w: a.width() as f64,
                h: a.height() as f64,
            });
        }
        self.list_h.set(self.list_wrap.allocated_height() as f64);
        *self.shots.borrow_mut() = shots;
    }

    /// The canvas the disc sits in: the stage less the footer and the jump box.
    fn disc_canvas(&self) -> (f64, f64) {
        let jump = self.jump_search.root.preferred_height().1.max(30) + 4;
        (
            self.stage.allocated_width() as f64,
            (GLOBE_STAGE - FOOTER - jump) as f64,
        )
    }

    /// One frame of the zoom: the cards knocked aside one after another, the
    /// globe grown from the little one in the header.
    fn draw_zoom(&self, cr: &cairo::Context) {
        let Some((sx, sy)) = self.stage.translate_coordinates(&self.outer, 0, 0) else {
            return;
        };
        let (sx, sy) = (sx as f64, sy as f64);
        let z = self.zoom.get();
        let sw = self.stage.allocated_width() as f64;
        let sh = self.stage.allocated_height() as f64;
        let fall = self.list_h.get() + 220.0;
        // The cards, clipped to the stage (12px over its top and right, for the ×s).
        cr.save().ok();
        cr.rectangle(sx, sy - 12.0, sw + 12.0, sh + 12.0);
        cr.clip();
        for (i, s) in self.shots.borrow().iter().enumerate() {
            let p = ew::knock_at(i, z);
            if p >= 1.0 {
                continue;
            }
            let side = ew::knock_side(i);
            cr.save().ok();
            cr.translate(
                sx + s.x + p * side * 95.0 + s.w / 2.0,
                sy + s.y + p * p * fall + s.h / 2.0,
            );
            cr.rotate((p * side * ew::KNOCK_TILT).to_radians());
            let k = 1.0 - ew::KNOCK_SHRINK * p;
            cr.scale(k, k);
            let _ = cr.set_source_surface(&s.surface, -s.w / 2.0, -s.h / 2.0);
            let _ = cr.paint();
            cr.restore().ok();
        }
        cr.restore().ok();
        // The globe, scaled about its disc and carried from the little one.
        let opacity = (z / 0.12).clamp(0.0, 1.0);
        if opacity <= 0.0 {
            return;
        }
        let (cw, ch) = self.disc_canvas();
        let (dcx, dcy) = (cw / 2.0, STAGE_TOP as f64 + ch / 2.0);
        let r = Globe::radius(cw, ch);
        let start = HERO_DISC_R / r;
        let scale = start + (1.0 - start) * z;
        let (hx, hy) = self
            .globe
            .translate_coordinates(&self.stage, 0, 0)
            .map(|(x, y)| {
                (
                    x as f64 + self.globe.allocated_width() as f64 / 2.0,
                    y as f64 + self.globe.allocated_height() as f64 / 2.0,
                )
            })
            .unwrap_or((dcx, 0.0));
        cr.save().ok();
        cr.translate(
            sx + dcx + (hx - dcx) * (1.0 - z),
            sy + dcy + (hy - dcy) * (1.0 - z),
        );
        cr.scale(scale, scale);
        cr.push_group();
        self.big.paint(cr, cw, ch);
        let _ = cr.pop_group_to_source();
        let _ = cr.paint_with_alpha(opacity);
        cr.restore().ok();
    }

    /// Home's coordinates: where "here" is known to be.
    fn home_place(&self) -> Option<(f64, f64)> {
        let zone = self.local_zone.borrow().clone();
        if zone.is_empty() {
            return None;
        }
        let label = self.home_city();
        let s = self.settings.borrow();
        let c = s
            .here
            .clone()
            .filter(|h| h.id == zone)
            .or_else(|| s.cities.iter().find(|c| c.id == zone && c.label == label).cloned())
            .unwrap_or_else(|| City::new(&label, &zone));
        c.coords()
            .or_else(|| self.facts.borrow().get(&c.key()).map(|f| (f.lat, f.lon)))
            .or_else(|| ew::zone_tab_coords(&self.zone_tab, &zone))
    }

    fn place_of(&self, c: &City) -> Option<(f64, f64)> {
        c.coords()
            .or_else(|| self.facts.borrow().get(&c.key()).map(|f| (f.lat, f.lon)))
    }

    /// Home, the globe's own cities, the tracked ones and those jumped to.
    fn sync_globe(&self) {
        let home = self.home_place().map(|(la, lo)| {
            (self.home_city(), self.local_zone.borrow().clone(), la, lo, 0u8)
        });
        let s = self.settings.borrow();
        let tracked: Vec<ew::GlobeCity> = s
            .cities
            .iter()
            .filter_map(|c| {
                let (la, lo) = self.place_of(c)?;
                Some((c.label.clone(), c.id.clone(), la, lo, 0u8))
            })
            .collect();
        let session: Vec<ew::GlobeCity> = self
            .session
            .borrow()
            .iter()
            .filter_map(|c| {
                let (la, lo) = self
                    .place_of(c)
                    .or_else(|| ew::zone_tab_coords(&self.zone_tab, &c.id))?;
                Some((c.label.clone(), c.id.clone(), la, lo, 1u8))
            })
            .collect();
        let merged = ew::merge_cities(home.as_ref(), ew::globe_cities(), &tracked, &session);
        let names = s.cities.iter().map(|c| c.label.clone()).collect();
        drop(s);
        let home_name = if home.is_some() { self.home_city() } else { String::new() };
        self.big.set_cities(merged, &home_name, names);
    }

    /// The globe's zones' offsets, for the footer (once a showing).
    fn probe_globe(self: &Rc<Self>) {
        if self.globe_probed.replace(true) {
            return;
        }
        let mut zones: Vec<String> = ew::globe_cities().iter().map(|c| c.1.clone()).collect();
        zones.sort();
        zones.dedup();
        let weak = Rc::downgrade(self);
        background(
            move || ew::probe(&zones),
            move |found| {
                if let Some(me) = weak.upgrade() {
                    me.probes.borrow_mut().extend(found);
                    me.show_footer();
                }
            },
        );
    }

    /// The globe opens on the list's picked city where it's known, else home.
    fn show_focus_on_globe(self: &Rc<Self>) {
        let focus = self
            .focus
            .get()
            .and_then(|i| self.settings.borrow().cities.get(i).cloned());
        if let Some(c) = focus {
            if let Some(p) = self.place_of(&c) {
                self.big.go_to(&c.label, &c.id, Some(p));
                return;
            }
        }
        if let Some((la, lo)) = self.home_place() {
            let zone = self.local_zone.borrow().clone();
            if let Some(i) = self.big.index_of(&self.home_city(), &zone) {
                self.big.pick(i, true);
            } else {
                self.big.fly_to(la, lo);
            }
        }
    }

    /// A city tapped on the globe in this machine's zone becomes here.
    fn claim_home(self: &Rc<Self>, label: &str, zone: &str) {
        let local = self.local_zone.borrow().clone();
        let chosen = self
            .settings
            .borrow()
            .here
            .clone()
            .filter(|h| h.id == local)
            .map(|h| h.label)
            .unwrap_or_default();
        let Some(stored) = ew::home_city_after_tap(label, zone, &chosen, &local) else {
            return;
        };
        if stored.is_empty() {
            self.set_here(City::new(&ew::label_for_zone(&local), &local));
            return;
        }
        let known = {
            let s = self.settings.borrow();
            s.cities
                .iter()
                .chain(self.session.borrow().iter())
                .find(|c| c.label == label && c.id == zone)
                .cloned()
        };
        let mut pick = City::new(&stored, zone);
        let place = known.as_ref().and_then(|k| self.place_of(k)).or_else(|| {
            self.big
                .index_of(label, zone)
                .and_then(|_| self.big.selected())
                .map(|c| (c.2, c.3))
        });
        if let Some((la, lo)) = place {
            pick.lat = Some(la);
            pick.lon = Some(lo);
        }
        if let Some(k) = known {
            pick.region = k.region;
        }
        self.set_here(pick);
        self.sync_globe();
    }

    /// The jump box's pick: there if it's on the globe, else it joins for now.
    fn jump_to(self: &Rc<Self>, city: City) {
        let place = city.coords();
        if self.big.go_to(&city.label, &city.id, place) {
            return;
        }
        let exists = self
            .session
            .borrow()
            .iter()
            .any(|c| c.label == city.label && c.id == city.id);
        if !exists {
            self.session.borrow_mut().push(city);
        }
        self.sync_globe();
    }

    fn show_footer(&self) {
        let f = &self.footer;
        let Some(c) = self.big.selected().filter(|_| self.globe_mode.get()) else {
            f.root.set_opacity(0.0);
            return;
        };
        f.root.set_opacity(1.0);
        f.name.set_text(&c.0);
        f.daylight.set(self.big.daylight_at(c.2, c.3));
        f.dot.queue_draw();
        let offset = self.probes.borrow().get(&c.1).map(|p| p.offset_minutes);
        let hour24 = self.hour24();
        f.clock.set_text(&offset.map_or(String::new(), |off| {
            let p = ew::parts(now_ms(), off);
            let t = ew::format_time(&p, hour24);
            if hour24 {
                t
            } else {
                format!("{t} {}", ew::meridiem(&p))
            }
        }));
        f.badge.set_text(if self.big.is_home(&c.0) {
            "home"
        } else if self.big.is_tracked(&c.0) {
            "tracked"
        } else {
            ""
        });
        f.zone.set_text(&c.1);
        f.offset.set_text(&offset.map_or(String::new(), |off| {
            if self.settings.borrow().utc_offsets {
                ew::utc_label(off)
            } else {
                ew::relative_offset(off, self.local_offset())
            }
        }));
        for l in [&f.clock, &f.badge, &f.offset] {
            l.set_visible(!l.text().is_empty());
        }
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
                    me.sync_globe();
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
        self.add_search.field_box.hide();
        self.add_search.list.hide();
        self.jump_search.field_box.hide();
        self.jump_search.list.hide();
    }
    fn on_key(self: Rc<Self>, event: &gdk::EventKey) -> bool {
        use gdk::keys::constants as k;
        if Which::ALL.iter().any(|w| self.search(*w).active.get()) {
            return false; // the field has the keys
        }
        let key = event.keyval();
        let text = key.to_unicode().map(|c| c.to_ascii_lowercase());
        let alt = event.state().contains(gdk::ModifierType::MOD1_MASK);
        // Escape unwinds one layer: a shifted time, the globe, then the panel.
        if key == k::Escape {
            if self.scrub.get() != 0.0 {
                self.scrub.set(0.0);
                self.update();
                return true;
            }
            if self.globe_mode.get() {
                self.set_globe_mode(false, false);
                return true;
            }
            return false; // closes the panel
        }
        let globe = self.globe_mode.get();
        // On the globe: "j" or "+" jumps, up and down walk the cities on it.
        if globe && (text == Some('j') || text == Some('+')) {
            self.start_search(Which::Jump);
            return true;
        }
        if globe && (key == k::Down || key == k::Up || text == Some('k')) {
            self.move_focus(if key == k::Down { 1 } else { -1 });
            if self.add_selected.replace(false) {
                self.update_add_cursor();
                self.move_focus(if key == k::Down { 1 } else { -1 });
            }
            self.show_focus_on_globe();
            return true;
        }
        if globe && matches!(text, Some('a') | Some('w') | Some('p')) {
            return true;
        }
        // Space toggles the globe (Return, unless on "Add a city", does nothing).
        if key == k::space && !self.add_selected.get() {
            self.set_globe_mode(!globe, false);
            return true;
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
                self.start_search(Which::Add);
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
            self.start_search(Which::Add);
        } else if text == Some('w') {
            self.start_search(Which::Here);
        } else {
            return false;
        }
        true
    }
}
