//! The weather, as Omarchy 4.5's weather panel lays it out: the icon and the
//! temperature large, the place (click it to search for another) with how it
//! feels, the wind and the humidity, then the next three days. The reading
//! comes from nameplate::weather (Open-Meteo, wttr.in standing in).

use super::{background, clear, fit_ink, hbox, label, vbox, Anchor, Panel};
use gtk::prelude::*;
use gtk::{gdk, glib};
use nameplate::weather::{self, Found, Place, Report};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

const MARKER: &str = "\u{f041}"; // nf-fa-map_marker
const SAVING: &str = "\u{f0996}";
/// Omarchy's "use my location" (crosshairs-gps).
const AUTO: &str = "\u{f01a4}";

pub struct Weather {
    root: gtk::Box,
    icon: gtk::Label,
    temp: gtk::Label,
    unit: gtk::Label,
    place: gtk::EventBox,
    place_text: gtk::Label,
    editor: gtk::Box,
    field: gtk::Entry,
    auto_button: gtk::Button,
    clear_button: gtk::Button,
    saving_mark: gtk::Label,
    stats: gtk::Box,
    feels: gtk::Label,
    wind: gtk::Label,
    humid: gtk::Label,
    suggestions: gtk::Box,
    fetching: gtk::Label,
    rule: gtk::Box,
    days: gtk::Box,
    report: RefCell<Option<Report>>,
    editing: Cell<bool>,
    saving: Cell<bool>,
    found: RefCell<Vec<Found>>,
    selected: Cell<usize>,
    /// The query typed last, and whether a search is running.
    query: RefCell<String>,
    searching: Cell<bool>,
    debounce: RefCell<Option<glib::SourceId>>,
}

/// Omarchy's stat: a small spaced caption over a value.
fn stat(caption: &str) -> (gtk::Box, gtk::Label) {
    let col = vbox(4);
    col.pack_start(&label(caption, &["om-caption-small"]), false, false, 0);
    let value = label("", &["om-title"]);
    value.set_margin_bottom(1);
    col.pack_start(&value, false, false, 0);
    (col, value)
}

impl Weather {
    pub fn new() -> Rc<Self> {
        let root = vbox(14);
        root.style_context().add_class("om");

        // The hero: icon and temperature at the left, place and stats at the right.
        let hero = hbox(0);
        let left = hbox(16);
        left.set_margin_start(16);
        left.set_valign(gtk::Align::Center);
        let icon = label("—", &["om-hero-icon"]);
        left.pack_start(&icon, false, false, 0);
        let temps = hbox(2);
        temps.set_valign(gtk::Align::Center);
        let temp = label("—", &["om-hero-temp"]);
        temp.set_valign(gtk::Align::Start);
        temps.pack_start(&temp, false, false, 0);
        let unit = label("", &["om-display"]);
        unit.set_valign(gtk::Align::Start);
        unit.set_margin_top(10);
        temps.pack_start(&unit, false, false, 0);
        left.pack_start(&temps, false, false, 0);
        hero.pack_start(&left, false, false, 0);

        let right = vbox(12);
        right.set_margin_end(21);
        right.set_valign(gtk::Align::Center);
        let place = gtk::EventBox::new();
        let place_row = hbox(6);
        place_row.pack_start(&label(MARKER, &["om-dim14", "om-body"]), false, false, 0);
        let place_text = label("", &["om-dim14", "om-body", "om-spaced"]);
        place_row.pack_start(&place_text, false, false, 0);
        place_row.set_margin_top(1);
        place_row.style_context().add_class("om-pull1");
        place.add(&place_row);
        right.pack_start(&place, false, false, 0);

        // Omarchy 4.6: the field as wide as the stats under it (190 at the
        // least), its buttons inside on the right, so nothing moves when it
        // takes the place line's spot.
        let editor = hbox(0);
        // Qt sets it 2px lower, the stats where they were.
        editor.set_margin_top(2);
        editor.style_context().add_class("om-pull2");
        let field_box = gtk::Overlay::new();
        let field = gtk::Entry::new();
        field.style_context().add_class("om-field");
        field.set_placeholder_text(Some("Search city"));
        field.set_size_request(190, -1);
        // No wider than that of its own: the stats set the width.
        field.set_width_chars(1);
        field_box.add(&field);
        let actions = hbox(2);
        actions.set_halign(gtk::Align::End);
        actions.set_valign(gtk::Align::Center);
        actions.set_margin_end(4);
        let small = |text: &str, tip: &str, extra: Option<&str>| {
            let b = gtk::Button::with_label(text);
            b.style_context().add_class("om-action");
            b.style_context().add_class("om-action-22");
            if let Some(c) = extra {
                b.style_context().add_class(c);
            }
            b.set_tooltip_text(Some(tip));
            b.set_can_focus(false);
            b.connect_realize(|w| {
                if let Some(win) = w.window() {
                    win.set_cursor(gdk::Cursor::from_name(&w.display(), "pointer").as_ref());
                }
            });
            b
        };
        let auto_button = small(AUTO, "Use my location", None);
        let clear_button = small("✕", "Cancel", Some("om-action-small"));
        actions.pack_start(&auto_button, false, false, 0);
        actions.pack_start(&clear_button, false, false, 0);
        field_box.add_overlay(&actions);
        // Saving: a mark where the buttons were.
        let saving_mark = label(SAVING, &["om-dim14", "om-body-small"]);
        saving_mark.set_halign(gtk::Align::End);
        saving_mark.set_valign(gtk::Align::Center);
        saving_mark.set_margin_end(13);
        saving_mark.set_no_show_all(true);
        field_box.add_overlay(&saving_mark);
        editor.pack_start(&field_box, true, true, 0);
        right.pack_start(&editor, false, false, 0);

        let stats = hbox(36);
        let (feels_col, feels) = stat("FEELS");
        let (wind_col, wind) = stat("WIND");
        let (humid_col, humid) = stat("HUMID");
        for c in [&feels_col, &wind_col, &humid_col] {
            stats.pack_start(c, false, false, 0);
        }
        right.pack_start(&stats, false, false, 0);
        hero.pack_end(&right, false, false, 0);
        root.pack_start(&hero, false, false, 0);

        let suggestions = vbox(0);
        root.pack_start(&suggestions, false, false, 0);
        let fetching = label(
            "Fetching forecast…",
            &["om-dim15", "om-body-small", "om-italic"],
        );
        root.pack_start(&fetching, false, false, 0);
        let rule = vbox(0);
        rule.style_context().add_class("om-hairline");
        rule.set_size_request(-1, 1);
        root.pack_start(&rule, false, false, 0);
        let days = hbox(44);
        days.set_halign(gtk::Align::Center);
        root.pack_start(&days, false, false, 0);

        let me = Rc::new(Weather {
            root,
            icon,
            temp,
            unit,
            place,
            place_text,
            editor,
            field,
            auto_button,
            clear_button,
            saving_mark,
            stats,
            feels,
            wind,
            humid,
            suggestions,
            fetching,
            rule,
            days,
            report: RefCell::new(None),
            editing: Cell::new(false),
            saving: Cell::new(false),
            found: RefCell::new(Vec::new()),
            selected: Cell::new(0),
            query: RefCell::new(String::new()),
            searching: Cell::new(false),
            debounce: RefCell::new(None),
        });
        me.connect();
        // The last reading at once, then a fresh one (Omarchy fetches on every open).
        if let Some((r, _)) = weather::cached() {
            me.show(Some(r));
        } else {
            me.show(None);
        }
        me.refresh(true);
        me
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.place.connect_button_press_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                me.start_editing();
            }
            glib::Propagation::Stop
        });
        self.place.connect_realize(|w| {
            if let Some(win) = w.window() {
                win.set_cursor(gdk::Cursor::from_name(&w.display(), "pointer").as_ref());
            }
        });
        let weak = Rc::downgrade(self);
        self.auto_button.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                if !me.saving.get() {
                    me.save(Place::default());
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.clear_button.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                me.cancel_editing();
            }
        });
        let weak = Rc::downgrade(self);
        self.field.connect_changed(move |_| {
            if let Some(me) = weak.upgrade() {
                if me.editing.get() && !me.saving.get() {
                    me.schedule_search();
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.field.connect_key_press_event(move |_, event| {
            use gdk::keys::constants as k;
            let Some(me) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let n = me.found.borrow().len();
            let key = event.keyval();
            if key == k::Escape {
                me.cancel_editing();
            } else if key == k::Down {
                if me.selected.get() + 1 < n {
                    me.selected.set(me.selected.get() + 1);
                    me.show_found();
                }
            } else if key == k::Up {
                if me.selected.get() > 0 {
                    me.selected.set(me.selected.get() - 1);
                    me.show_found();
                }
            } else if key == k::Return || key == k::KP_Enter {
                me.commit();
            } else {
                return glib::Propagation::Proceed;
            }
            glib::Propagation::Stop
        });
    }

    fn refresh(self: &Rc<Self>, force: bool) {
        let weak = Rc::downgrade(self);
        background(
            move || weather::report(force),
            move |r| {
                if let Some(me) = weak.upgrade() {
                    if me.saving.get() {
                        me.saving.set(false);
                        me.cancel_editing();
                    }
                    if r.is_some() || me.report.borrow().is_none() {
                        me.show(r);
                    }
                }
            },
        );
    }

    fn show(self: &Rc<Self>, r: Option<Report>) {
        *self.report.borrow_mut() = r.clone();
        let r = r.unwrap_or_default();
        let imp = r.imperial();
        let c = r.current.clone();
        self.icon
            .set_text(if r.icon().is_empty() { "—" } else { r.icon() });
        fit_ink(&self.icon);
        match &c {
            Some(c) => {
                self.temp
                    .set_text(&weather::to_unit(c.temp_c, imp).to_string());
                self.unit.set_text(if imp { "°F" } else { "°C" });
                let unit = if imp { "°F" } else { "°C" };
                self.feels.set_text(&c.feels_c.map_or(String::new(), |f| {
                    format!("{}{unit}", weather::to_unit(f, imp))
                }));
                self.wind.set_text(&c.wind_kmh.map_or(String::new(), |w| {
                    if imp {
                        format!("{} mph", (w * 0.621371).round())
                    } else {
                        format!("{} km/h", w.round())
                    }
                }));
                self.humid.set_text(
                    &c.humidity
                        .map_or(String::new(), |h| format!("{}%", h.round())),
                );
            }
            None => {
                self.temp.set_text("—");
                self.unit.set_text("");
            }
        }
        reveal(&self.stats, c.is_some());
        reveal(&self.fetching, c.is_none());
        self.place_text.set_text(&r.name.to_uppercase());
        self.sync_editor();

        clear(&self.days);
        for d in &r.days {
            let day = hbox(10);
            let glyph = label(&d.icon, &["om-display"]);
            day.pack_start(&glyph, false, false, 0);
            fit_ink(&glyph);
            let col = vbox(2);
            col.set_valign(gtk::Align::Center);
            col.pack_start(
                &label(
                    &day_name(&d.date).to_uppercase(),
                    &["om-dim14", "om-caption", "om-spaced"],
                ),
                false,
                false,
                0,
            );
            let temps = hbox(6);
            let t = |v: Option<f64>| {
                v.map_or(String::new(), |v| format!("{}°", weather::to_unit(v, imp)))
            };
            temps.pack_start(&label(&t(d.max_c), &["om-body"]), false, false, 0);
            temps.pack_start(
                &label(&t(d.min_c), &["om-dim15", "om-body"]),
                false,
                false,
                0,
            );
            col.pack_start(&temps, false, false, 0);
            day.pack_start(&col, false, false, 0);
            self.days.pack_start(&day, false, false, 0);
        }
        reveal(&self.rule, !r.days.is_empty());
        reveal(&self.days, !r.days.is_empty());
    }

    /// The place line or the search field, whichever is showing.
    fn sync_editor(self: &Rc<Self>) {
        let editing = self.editing.get();
        // As wide as the stats it sits over, 190 at the least.
        let stats_w = self.stats.allocated_width().max(self.stats.preferred_width().1);
        self.field.set_size_request(stats_w.max(190), -1);
        reveal(&self.place, !editing && !self.place_text.text().is_empty());
        reveal(&self.editor, editing);
        let saving = self.saving.get();
        self.field.set_sensitive(!saving);
        // "Use my location" only when a city is set; nothing but the mark while saving.
        let configured = !weather::place().is_auto();
        self.auto_button.set_visible(!saving && configured);
        self.clear_button.set_visible(!saving);
        self.saving_mark.set_visible(saving);
        let ctx = self.field.style_context();
        for c in ["om-field-room1", "om-field-room2"] {
            ctx.remove_class(c);
        }
        if !saving {
            ctx.add_class(if configured { "om-field-room2" } else { "om-field-room1" });
        }
        self.show_found();
    }

    fn start_editing(self: &Rc<Self>) {
        self.editing.set(true);
        self.saving.set(false);
        self.found.borrow_mut().clear();
        self.selected.set(0);
        let p = weather::place();
        self.field.set_text(if p.is_auto() { "" } else { &p.name });
        self.sync_editor();
        self.field.grab_focus();
        self.field.select_region(0, -1);
    }

    fn cancel_editing(self: &Rc<Self>) {
        self.editing.set(false);
        self.saving.set(false);
        self.found.borrow_mut().clear();
        if let Some(id) = self.debounce.borrow_mut().take() {
            id.remove();
        }
        self.sync_editor();
        if let Some(top) = self
            .root
            .toplevel()
            .and_then(|t| t.downcast::<gtk::Window>().ok())
        {
            top.set_focus(None::<&gtk::Widget>);
        }
    }

    /// Return in the field: the highlighted match, or the typed name alone;
    /// nothing typed goes back to finding the place automatically.
    fn commit(self: &Rc<Self>) {
        let text = self.field.text().trim().to_string();
        if text.is_empty() {
            self.save(Place::default());
            return;
        }
        let pick = self.found.borrow().get(self.selected.get()).cloned();
        self.save(match pick {
            Some(f) => Place {
                name: f.name,
                latitude: Some(f.latitude),
                longitude: Some(f.longitude),
                country: f.country,
            },
            None => Place {
                name: text,
                ..Place::default()
            },
        });
    }

    fn save(self: &Rc<Self>, place: Place) {
        if weather::set_place(&place).is_err() {
            return;
        }
        if place.is_auto() {
            self.cancel_editing();
        } else {
            self.saving.set(true);
            self.found.borrow_mut().clear();
            self.sync_editor();
        }
        nameplate_refresh();
        self.refresh(true);
    }

    /// Search 300 ms after the typing stops; one search at a time, the latest text wins.
    fn schedule_search(self: &Rc<Self>) {
        if let Some(id) = self.debounce.borrow_mut().take() {
            id.remove();
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_millis(300), move || {
            if let Some(me) = weak.upgrade() {
                me.debounce.borrow_mut().take();
                me.search();
            }
        });
        *self.debounce.borrow_mut() = Some(id);
    }

    fn search(self: &Rc<Self>) {
        let q = self.field.text().trim().to_string();
        if q.chars().count() < 2 {
            self.found.borrow_mut().clear();
            self.show_found();
            return;
        }
        *self.query.borrow_mut() = q.clone();
        if self.searching.replace(true) {
            return; // the running one looks again when it ends
        }
        let weak = Rc::downgrade(self);
        background(
            move || (weather::search(&q), q),
            move |(found, asked)| {
                let Some(me) = weak.upgrade() else {
                    return;
                };
                me.searching.set(false);
                if me.editing.get() {
                    *me.found.borrow_mut() = found;
                    me.selected.set(0);
                    me.show_found();
                }
                if *me.query.borrow() != asked {
                    me.search();
                }
            },
        );
    }

    fn show_found(self: &Rc<Self>) {
        clear(&self.suggestions);
        let show = self.editing.get() && !self.saving.get() && !self.found.borrow().is_empty();
        if show {
            let me_found = self.found.borrow().clone();
            for (i, f) in me_found.into_iter().enumerate() {
                let b = gtk::Button::new();
                b.style_context().add_class("om-suggestion");
                if i == self.selected.get() {
                    b.style_context().add_class("om-selected");
                }
                let row = hbox(8);
                row.set_margin_start(16);
                row.pack_start(&label(&f.name, &["om-body", "om-name"]), false, false, 0);
                if !f.region.is_empty() {
                    let r = label(&f.region, &["om-dim15", "om-body-small"]);
                    r.set_valign(gtk::Align::Center);
                    row.pack_start(&r, false, false, 0);
                }
                b.add(&row);
                let weak = Rc::downgrade(self);
                b.connect_clicked(move |_| {
                    if let Some(me) = weak.upgrade() {
                        me.save(Place {
                            name: f.name.clone(),
                            latitude: Some(f.latitude),
                            longitude: Some(f.longitude),
                            country: f.country.clone(),
                        });
                    }
                });
                // Pointing at a row selects it, so Return and the mouse agree.
                let weak = Rc::downgrade(self);
                b.connect_enter_notify_event(move |_, _| {
                    if let Some(me) = weak.upgrade() {
                        me.selected.set(i);
                        for (n, child) in me.suggestions.children().iter().enumerate() {
                            let ctx = child.style_context();
                            if n == i {
                                ctx.add_class("om-selected")
                            } else {
                                ctx.remove_class("om-selected")
                            }
                        }
                    }
                    glib::Propagation::Proceed
                });
                self.suggestions.pack_start(&b, false, false, 0);
            }
        }
        reveal(&self.suggestions, show);
    }
}

/// Show a widget and everything in it, or hide it so the window's
/// `show_all` leaves it hidden.
fn reveal(w: &impl IsA<gtk::Widget>, on: bool) {
    w.set_no_show_all(!on);
    if on {
        w.show_all();
    } else {
        w.hide();
    }
}

/// Tell the bar's weather item to read the new place.
fn nameplate_refresh() {
    nameplate::watch::refresh(&["weather"]);
}

/// "Saturday" for "2026-11-28".
fn day_name(date: &str) -> String {
    let mut parts = date.split('-').filter_map(|p| p.parse::<i32>().ok());
    let (Some(y), Some(m), Some(d)) = (parts.next(), parts.next(), parts.next()) else {
        return String::new();
    };
    glib::DateTime::from_local(y, m, d, 12, 0, 0.0)
        .ok()
        .and_then(|t| t.format("%A").ok())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

impl Panel for Weather {
    fn root(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }
    fn width(&self) -> i32 {
        480
    }
    fn padding(&self) -> u32 {
        super::OM_PADDING
    }
    fn anchor(&self) -> Anchor {
        Anchor::Under
    }
    fn on_key(self: Rc<Self>, event: &gdk::EventKey) -> bool {
        // Return opens the place search, as in Omarchy.
        let key = event.keyval();
        if !self.editing.get()
            && (key == gdk::keys::constants::Return || key == gdk::keys::constants::KP_Enter)
        {
            self.start_editing();
            return true;
        }
        false
    }
    fn shown(self: Rc<Self>) {
        self.sync_editor();
    }
}
