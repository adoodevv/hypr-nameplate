//! The calendar under the clock, as Omarchy 4.5's: today's date large, how
//! much of the year is gone, and a month grid with ISO week numbers. Arrows
//! (or [ ]) move by month, up and down (or { }) by year, t or Return come back
//! to today, w (or a click on the W) starts weeks on Monday or Sunday. A
//! double-click on the year's bar asks your birth year and lifespan for a
//! second bar: Omarchy's memento mori.
//!
//! Settings in ~/.config/nameplate/calendar.json: {"weekStartDay", "birthYear", "lifeExpectancy"}.

use super::{clear, hbox, label, vbox, Anchor, Panel, OM_PADDING};
use gtk::prelude::*;
use gtk::{gdk, glib};
use nameplate::json::{self, Value};
use nameplate::sys;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const CELL_W: i32 = 52;
const CELL_H: i32 = 34;
const SPACING: i32 = 2;
const WEEK_W: i32 = 32;
const GUTTER: i32 = 14;
const GRID_W: i32 = WEEK_W + SPACING + GUTTER + SPACING + 7 * CELL_W + 6 * SPACING;
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];

/// Days since 1970-01-01 for a date (month 0-11).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let (y, m) = (y - i64::from(m < 2), m as i64 + 1);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d as i64 - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m - 1, d)
}

fn weekday(days: i64) -> u32 {
    (days + 4).rem_euclid(7) as u32
}

/// ISO 8601 week number.
pub fn iso_week(y: i64, m: u32, d: u32) -> u32 {
    let days = days_from_civil(y, m, d);
    let wd = match weekday(days) {
        0 => 7,
        w => w as i64,
    };
    let thursday = days + 4 - wd;
    let (ty, _, _) = civil_from_days(thursday);
    ((thursday - days_from_civil(ty, 0, 1)) / 7 + 1) as u32
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Day {
    day: u32,
    in_month: bool,
    weekend: bool,
    today: bool,
}

/// Six weeks from the one holding the 1st, each with its ISO week (from its Thursday).
fn month_grid(y: i64, m: u32, week_start: u32, today: (i64, u32, u32)) -> Vec<(u32, Vec<Day>)> {
    let first = days_from_civil(y, m, 1);
    let leading = (weekday(first) + 7 - week_start) % 7;
    let mut cursor = first - leading as i64;
    (0..6)
        .map(|_| {
            let mut thursday = None;
            let days = (0..7)
                .map(|_| {
                    let (cy, cm, cd) = civil_from_days(cursor);
                    let wd = weekday(cursor);
                    if wd == 4 {
                        thursday = Some((cy, cm, cd));
                    }
                    cursor += 1;
                    Day {
                        day: cd,
                        in_month: cy == y && cm == m,
                        weekend: wd == 0 || wd == 6,
                        today: (cy, cm, cd) == today,
                    }
                })
                .collect::<Vec<_>>();
            let (ty, tm, td) = thursday.unwrap_or((y, m, 1));
            (iso_week(ty, tm, td), days)
        })
        .collect()
}

/// How far through the year, 0..1 (the 1st of January is 0).
fn year_progress(y: i64, m: u32, d: u32) -> f64 {
    let total = (days_from_civil(y + 1, 0, 1) - days_from_civil(y, 0, 1)) as f64;
    ((days_from_civil(y, m, d) - days_from_civil(y, 0, 1)) as f64 / total).clamp(0.0, 1.0)
}

#[derive(Clone, Copy, Default)]
struct Settings {
    week_start: Option<u32>,
    birth_year: i64,
    life: i64,
}

fn settings_file() -> std::path::PathBuf {
    sys::app_dir().join("calendar.json")
}

fn load() -> Settings {
    let v = sys::read(settings_file())
        .and_then(|t| json::parse(&t))
        .unwrap_or(Value::Null);
    let day = |s: &str| {
        [
            "sunday",
            "monday",
            "tuesday",
            "wednesday",
            "thursday",
            "friday",
            "saturday",
        ]
        .iter()
        .position(|d| d.starts_with(&s.to_lowercase()) && s.len() >= 3)
        .map(|i| i as u32)
    };
    Settings {
        week_start: v.get("weekStartDay").and_then(|x| {
            x.as_f64()
                .map(|n| (n as i64).rem_euclid(7) as u32)
                .or_else(|| day(x.as_str()?))
        }),
        birth_year: v.get("birthYear").and_then(Value::as_f64).unwrap_or(0.0) as i64,
        life: v
            .get("lifeExpectancy")
            .and_then(Value::as_f64)
            .unwrap_or(0.0) as i64,
    }
}

fn save(s: &Settings) {
    let mut parts = Vec::new();
    if let Some(w) = s.week_start {
        parts.push(format!(
            "\"weekStartDay\": \"{}\"",
            [
                "sunday",
                "monday",
                "tuesday",
                "wednesday",
                "thursday",
                "friday",
                "saturday"
            ][w as usize]
        ));
    }
    if s.birth_year > 0 {
        parts.push(format!("\"birthYear\": {}", s.birth_year));
        parts.push(format!(
            "\"lifeExpectancy\": {}",
            if s.life > 0 { s.life } else { 90 }
        ));
    }
    let _ = sys::write_atomic(settings_file(), &format!("{{{}}}\n", parts.join(", ")));
}

/// The first day of the week for this locale (Sunday for en_US, Monday for most).
fn locale_week_start() -> u32 {
    let first = sys::output("locale", &["first_weekday"]).unwrap_or_default();
    match first.trim().parse::<u32>() {
        Ok(n @ 1..=7) => {
            // glibc counts from week-1stday (19971130, a Sunday)
            (n - 1) % 7
        }
        _ => 1,
    }
}

pub struct Calendar {
    root: gtk::Box,
    hero: gtk::EventBox,
    year_box: gtk::Box,
    life_row: gtk::Box,
    life_edit: gtk::Box,
    born: gtk::Entry,
    live_to: gtk::Entry,
    grid: gtk::Box,
    month_label: gtk::Label,
    today: (i64, u32, u32),
    view: Cell<(i64, u32)>,
    settings: RefCell<Settings>,
}

/// Omarchy's 6px progress track (fg at 0.12) filled in the foreground.
fn progress_bar(fraction: f64) -> gtk::DrawingArea {
    let bar = gtk::DrawingArea::new();
    bar.set_size_request(-1, 6);
    bar.set_valign(gtk::Align::Center);
    bar.connect_draw(move |w, cr| {
        let colors = super::theme_colors();
        let fg = sys::rgb(
            &colors
                .iter()
                .find(|(n, _)| n == "foreground")
                .map(|(_, v)| v.clone())
                .unwrap_or_default(),
        );
        let (ww, hh) = (w.allocated_width() as f64, w.allocated_height() as f64);
        cr.set_source_rgba(fg.0, fg.1, fg.2, 0.12);
        cr.rectangle(0.0, 0.0, ww, hh);
        let _ = cr.fill();
        cr.set_source_rgba(fg.0, fg.1, fg.2, 1.0);
        cr.rectangle(0.0, 0.0, (ww * fraction).round(), hh);
        let _ = cr.fill();
        glib::Propagation::Stop
    });
    bar
}

impl Calendar {
    pub fn new() -> Rc<Self> {
        let root = vbox(8);
        root.style_context().add_class("om");
        let now = glib::DateTime::now_local().ok();
        let today = now.as_ref().map_or((1970, 0, 1), |n| {
            (
                n.year() as i64,
                n.month() as u32 - 1,
                n.day_of_month() as u32,
            )
        });

        // "󰃭 November 27"
        let hero = gtk::EventBox::new();
        let hero_row = hbox(22);
        hero_row.set_halign(gtk::Align::Center);
        let icon = label("\u{f00ed}", &["om-cal-icon"]);
        icon.set_valign(gtk::Align::Baseline);
        hero_row.pack_start(&icon, false, false, 0);
        super::fit_ink(&icon);
        let date = label(
            &format!("{} {}", MONTHS[today.1 as usize], today.2),
            &["om-cal-date"],
        );
        date.set_valign(gtk::Align::Baseline);
        hero_row.pack_start(&date, false, false, 0);
        hero.add(&hero_row);
        hero.set_tooltip_text(Some("Back to today"));
        root.pack_start(&hero, false, false, 0);

        // The year's bar, and the life's when set.
        let year_box = hbox(12);
        year_box.set_halign(gtk::Align::Center);
        year_box.set_size_request(GRID_W, -1);
        year_box.set_margin_top(6);
        year_box.pack_start(
            &label(
                &today.0.to_string(),
                &["om-body-small", "om-dim15", "om-spaced"],
            ),
            false,
            false,
            0,
        );
        let p = year_progress(today.0, today.1, today.2);
        year_box.pack_start(&progress_bar(p), true, true, 0);
        year_box.pack_start(
            &label(&format!("{}%", (p * 100.0).round()), &["om-body-small"]),
            false,
            false,
            0,
        );
        let year_ev = gtk::EventBox::new();
        year_ev.add(&year_box);
        root.pack_start(&year_ev, false, false, 0);
        let life_edit = hbox(10);
        life_edit.set_halign(gtk::Align::Center);
        life_edit.pack_start(
            &label("BORN", &["om-body-small", "om-dim15", "om-spaced"]),
            false,
            false,
            0,
        );
        let born = gtk::Entry::new();
        born.style_context().add_class("om-field");
        born.set_placeholder_text(Some("year"));
        born.set_width_chars(4);
        life_edit.pack_start(&born, false, false, 0);
        let lt = label("LIVE TO", &["om-body-small", "om-dim15", "om-spaced"]);
        lt.set_margin_start(6);
        life_edit.pack_start(&lt, false, false, 0);
        let live_to = gtk::Entry::new();
        live_to.style_context().add_class("om-field");
        live_to.set_placeholder_text(Some("90"));
        live_to.set_width_chars(3);
        life_edit.pack_start(&live_to, false, false, 0);
        life_edit.set_no_show_all(true);
        root.pack_start(&life_edit, false, false, 0);
        let life_row = hbox(12);
        life_row.set_halign(gtk::Align::Center);
        life_row.set_size_request(GRID_W, -1);
        life_row.set_no_show_all(true);
        root.pack_start(&life_row, false, false, 0);

        let grid = vbox(3);
        grid.set_halign(gtk::Align::Center);
        grid.set_margin_top(18);
        grid.add_events(gdk::EventMask::SCROLL_MASK);
        let grid_ev = gtk::EventBox::new();
        grid_ev.add(&grid);
        grid_ev.add_events(gdk::EventMask::SCROLL_MASK | gdk::EventMask::SMOOTH_SCROLL_MASK);
        root.pack_start(&grid_ev, false, false, 0);

        // ‹ NOVEMBER 2026 ›, the arrows 8px outside the grid's edges.
        let nav = hbox(0);
        nav.set_halign(gtk::Align::Center);
        nav.set_size_request(GRID_W + 16, -1);
        let month_label = label("", &["om-body", "om-dim14", "om-spaced"]);
        month_label.set_xalign(0.5);
        let prev = gtk::Button::with_label("\u{f0141}");
        let next = gtk::Button::with_label("\u{f0142}");
        for (b, tip) in [(&prev, "Previous month"), (&next, "Next month")] {
            b.style_context().add_class("om-action");
            b.set_tooltip_text(Some(tip));
            b.set_valign(gtk::Align::Center);
        }
        nav.pack_start(&prev, false, false, 0);
        nav.pack_end(&next, false, false, 0);
        nav.pack_start(&month_label, true, true, 0);
        root.pack_start(&nav, false, false, 0);

        let me = Rc::new(Calendar {
            root,
            hero,
            year_box,
            life_row,
            life_edit,
            born,
            live_to,
            grid,
            month_label,
            today,
            view: Cell::new((today.0, today.1)),
            settings: RefCell::new(load()),
        });
        let weak = Rc::downgrade(&me);
        prev.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                me.move_month(-1);
            }
        });
        let weak = Rc::downgrade(&me);
        next.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                me.move_month(1);
            }
        });
        let weak = Rc::downgrade(&me);
        me.hero.connect_button_press_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                me.go_today();
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(&me);
        grid_ev.connect_scroll_event(move |_, e| {
            if let Some(me) = weak.upgrade() {
                let dy = match e.direction() {
                    gdk::ScrollDirection::Up => -1.0,
                    gdk::ScrollDirection::Down => 1.0,
                    _ => e.delta().1,
                };
                if dy != 0.0 {
                    me.move_month(if dy < 0.0 { -1 } else { 1 });
                }
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(&me);
        year_ev.connect_button_press_event(move |_, e| {
            if e.event_type() == gdk::EventType::DoubleButtonPress {
                if let Some(me) = weak.upgrade() {
                    me.edit_life();
                }
            }
            glib::Propagation::Stop
        });
        for (a, b) in [
            (me.born.clone(), me.live_to.clone()),
            (me.live_to.clone(), me.born.clone()),
        ] {
            let weak = Rc::downgrade(&me);
            a.connect_key_press_event(move |_, e| {
                use gdk::keys::constants as k;
                let Some(me) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                let key = e.keyval();
                if key == k::Escape {
                    me.stop_editing();
                } else if key == k::Tab || key == k::ISO_Left_Tab {
                    b.grab_focus();
                } else if key == k::Return || key == k::KP_Enter {
                    me.commit_life();
                } else {
                    return glib::Propagation::Proceed;
                }
                glib::Propagation::Stop
            });
        }
        me.show_grid();
        me.show_life();
        me
    }

    fn week_start(&self) -> u32 {
        self.settings
            .borrow()
            .week_start
            .unwrap_or_else(locale_week_start)
    }

    fn move_month(self: &Rc<Self>, delta: i64) {
        let (y, m) = self.view.get();
        let t = y * 12 + m as i64 + delta;
        self.view.set((t.div_euclid(12), t.rem_euclid(12) as u32));
        self.show_grid();
    }

    fn move_year(self: &Rc<Self>, delta: i64) {
        let (y, m) = self.view.get();
        self.view.set((y + delta, m));
        self.show_grid();
    }

    fn go_today(self: &Rc<Self>) {
        self.view.set((self.today.0, self.today.1));
        self.show_grid();
    }

    fn toggle_week_start(self: &Rc<Self>) {
        let next = if self.week_start() == 1 { 0 } else { 1 };
        self.settings.borrow_mut().week_start = Some(next);
        save(&self.settings.borrow());
        self.show_grid();
    }

    fn show_grid(self: &Rc<Self>) {
        let (y, m) = self.view.get();
        let current = (y, m) == (self.today.0, self.today.1);
        let ctx = self.hero.style_context();
        if current {
            ctx.remove_class("om-link")
        } else {
            ctx.add_class("om-link")
        }
        self.month_label
            .set_text(&format!("{} {y}", MONTHS[m as usize]).to_uppercase());
        clear(&self.grid);
        let start = self.week_start();
        // The header: W, a gutter, the weekdays.
        let head = hbox(SPACING);
        let w = gtk::Button::with_label("W");
        w.style_context().add_class("om-weekstart");
        w.set_size_request(WEEK_W, 16);
        let next_day = if start == 1 { "Sunday" } else { "Monday" };
        w.set_tooltip_text(Some(&format!("Start weeks on {next_day}")));
        let weak = Rc::downgrade(self);
        w.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                me.toggle_week_start();
            }
        });
        head.pack_start(&w, false, false, 0);
        let gap = vbox(0);
        gap.set_size_request(GUTTER, 16);
        head.pack_start(&gap, false, false, 0);
        for i in 0..7 {
            let d = label(
                DAYS[((start + i) % 7) as usize],
                &["om-caption", "om-bold", "om-dim15", "om-spaced"],
            );
            d.set_size_request(CELL_W, 16);
            d.set_xalign(0.5);
            head.pack_start(&d, false, false, 0);
        }
        self.grid.pack_start(&head, false, false, 0);
        let weeks = month_grid(y, m, start, self.today);
        let body = gtk::Overlay::new();
        let rows = vbox(3);
        for (week, days) in weeks {
            let row = hbox(SPACING);
            let wl = label(&week.to_string(), &["om-caption", "om-cal-week"]);
            wl.set_size_request(WEEK_W, CELL_H);
            wl.set_xalign(0.5);
            row.pack_start(&wl, false, false, 0);
            let gap = vbox(0);
            gap.set_size_request(GUTTER, CELL_H);
            row.pack_start(&gap, false, false, 0);
            for d in days {
                let tone = if !d.in_month {
                    "om-cal-out"
                } else if d.weekend {
                    "om-cal-weekend"
                } else {
                    "om-fg"
                };
                let mut classes = vec!["om-body", tone];
                if d.today {
                    classes.push("om-bold");
                }
                let l = label(&d.day.to_string(), &classes);
                l.set_xalign(0.5);
                let cell = vbox(0);
                cell.set_size_request(CELL_W, CELL_H);
                if d.today {
                    cell.style_context().add_class("om-cal-today");
                }
                cell.pack_start(&l, true, true, 0);
                row.pack_start(&cell, false, false, 0);
            }
            rows.pack_start(&row, false, false, 0);
        }
        body.add(&rows);
        // The faint line between the week numbers and the days.
        let line = vbox(0);
        line.style_context().add_class("om-cal-line");
        line.set_size_request(1, -1);
        line.set_halign(gtk::Align::Start);
        line.set_margin_start(WEEK_W + SPACING + (GUTTER - 1) / 2);
        body.add_overlay(&line);
        body.set_overlay_pass_through(&line, true);
        self.grid.pack_start(&body, false, false, 0);
        self.grid.show_all();
    }

    fn show_life(&self) {
        clear(&self.life_row);
        let s = *self.settings.borrow();
        let (y, _, _) = self.today;
        let born = if (y - 120..=y).contains(&s.birth_year) {
            s.birth_year
        } else {
            0
        };
        if born == 0 {
            self.life_row.set_no_show_all(true);
            self.life_row.hide();
            return;
        }
        let span = if (1..=150).contains(&s.life) {
            s.life
        } else {
            90
        };
        let age = y - born;
        let p = (age as f64 / span as f64).clamp(0.0, 1.0);
        self.life_row.pack_start(
            &label("LIFE", &["om-body-small", "om-dim15", "om-spaced"]),
            false,
            false,
            0,
        );
        self.life_row.pack_start(&progress_bar(p), true, true, 0);
        self.life_row.pack_start(
            &label(&format!("{}%", (p * 100.0).round()), &["om-body-small"]),
            false,
            false,
            0,
        );
        self.life_row.set_tooltip_text(Some("Memento Mori"));
        self.life_row.set_no_show_all(false);
        self.life_row.show_all();
    }

    fn edit_life(&self) {
        let s = *self.settings.borrow();
        self.born.set_text(&if s.birth_year > 0 {
            s.birth_year.to_string()
        } else {
            String::new()
        });
        self.live_to.set_text(&if s.birth_year > 0 && s.life > 0 {
            s.life.to_string()
        } else {
            String::new()
        });
        self.year_box.hide();
        self.life_edit.set_no_show_all(false);
        self.life_edit.show_all();
        self.born.grab_focus();
    }

    fn stop_editing(&self) {
        self.life_edit.hide();
        self.life_edit.set_no_show_all(true);
        self.year_box.show();
        if let Some(top) = self
            .root
            .toplevel()
            .and_then(|t| t.downcast::<gtk::Window>().ok())
        {
            top.set_focus(None::<&gtk::Widget>);
        }
    }

    /// A birth year (or nothing, to clear it) and a lifespan, 90 when blank.
    fn commit_life(&self) {
        let born: i64 = self.born.text().trim().parse().unwrap_or(0);
        let life: i64 = self.live_to.text().trim().parse().unwrap_or(90);
        {
            let mut s = self.settings.borrow_mut();
            let y = self.today.0;
            s.birth_year = if (y - 120..=y).contains(&born) {
                born
            } else {
                0
            };
            s.life = if (1..=150).contains(&life) { life } else { 90 };
        }
        save(&self.settings.borrow());
        self.stop_editing();
        self.show_life();
    }
}

impl Panel for Calendar {
    fn root(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }
    fn width(&self) -> i32 {
        560
    }
    fn padding(&self) -> u32 {
        OM_PADDING
    }
    fn anchor(&self) -> Anchor {
        Anchor::Under
    }
    fn shown(self: Rc<Self>) {
        self.life_edit.hide();
    }
    fn on_key(self: Rc<Self>, event: &gdk::EventKey) -> bool {
        use gdk::keys::constants as k;
        if self.born.has_focus() || self.live_to.has_focus() {
            return false;
        }
        let key = event.keyval();
        match (key, key.to_unicode()) {
            (k::Left, _) | (_, Some('[')) | (_, Some('h')) => self.move_month(-1),
            (k::Right, _) | (_, Some(']')) | (_, Some('l')) => self.move_month(1),
            (k::Up, _) | (_, Some('{')) | (_, Some('k')) => self.move_year(-1),
            (k::Down, _) | (_, Some('}')) | (_, Some('j')) => self.move_year(1),
            (k::Return, _) | (k::KP_Enter, _) | (_, Some('t')) | (_, Some('T')) => self.go_today(),
            (_, Some('w')) | (_, Some('W')) => self.toggle_week_start(),
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weeks_and_progress() {
        assert_eq!(iso_week(2026, 10, 2), 45);
        assert_eq!(iso_week(2021, 0, 3), 53); // 3 Jan 2021 belongs to 2020's week 53
        assert_eq!(iso_week(2024, 11, 30), 1);
        let g = month_grid(2026, 10, 0, (2026, 10, 27));
        assert_eq!(g[0].0, 45);
        assert_eq!(g[0].1[0].day, 1); // November 2026 starts on a Sunday
        assert!(g[3].1[5].today && g[3].1[5].day == 27);
        assert!(!g[4].1[2].in_month); // 1 December
        assert_eq!((year_progress(2026, 10, 27) * 100.0).round(), 90.0);
        let monday = month_grid(2026, 10, 1, (0, 0, 0));
        assert_eq!(monday[0].1[0].day, 26); // 26 October
    }
}
