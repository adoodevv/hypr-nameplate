//! Omarchy 4.5's display panel (plugins/panels/monitor): the screen icon over
//! a name for the brightness, then BRIGHTNESS (with a backlight), TEXT SIZE at
//! Omarchy's stops, the SCALE presets for the focused screen, and DISPLAYS to
//! switch screens on and off when there are several.
//!
//! bin/display does the work and remembers it across logins, as Omarchy's
//! omarchy-monitor-state, omarchy-display-text-size and
//! omarchy-hyprland-monitor-scaling do; brightness is the built-in backlight
//! (brightnessctl).

use super::slider::Slider;
use super::{background, clear, hbox, label, run_text, still_inside, vbox, Panel, OM_PADDING};
use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use nameplate::json::{self, Value};
use nameplate::sys;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

/// Omarchy's text sizes (px), one notch each.
const TEXT_STOPS: [i64; 7] = [9, 10, 11, 12, 14, 16, 20];
/// Omarchy's scale presets; those a mode can't use exactly are folded into
/// the nearest one it can (availableScales).
const SCALE_PRESETS: [&str; 6] = ["1", "1.25", "1.6", "2", "3", "4"];

#[derive(Clone, Debug, Default, PartialEq)]
struct Screen {
    name: String,
    internal: bool,
    enabled: bool,
    focused: bool,
    width: i64,
    height: i64,
    scale: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Data {
    screens: Vec<Screen>,
    brightness: Option<i64>,
    text: i64,
}

impl Data {
    fn focused(&self) -> Option<&Screen> {
        self.screens
            .iter()
            .find(|s| s.focused)
            .or_else(|| self.screens.iter().find(|s| s.enabled))
    }
    fn enabled_count(&self) -> usize {
        self.screens.iter().filter(|s| s.enabled).count()
    }
    /// The backlight is the built-in screen's, so only while that's the one in use.
    fn brightness_here(&self) -> Option<i64> {
        self.brightness
            .filter(|_| self.focused().map_or(true, |s| s.internal))
    }
}

fn display_bin() -> String {
    sys::bin("display").to_string_lossy().into_owned()
}

/// Model.normalizeScale: "1.250000" -> "1.25".
fn normalize(scale: f64) -> String {
    let r = (scale * 100.0).round() / 100.0;
    let s = format!("{r}");
    s.strip_suffix(".0").map(String::from).unwrap_or(s)
}

/// Model.cleanScale: the nearest scale at or above `scale` that divides the
/// mode into whole pixels (Hyprland refuses the rest).
fn clean_scale(scale: f64, width: i64, height: i64) -> Option<String> {
    if scale <= 0.0 || width <= 0 || height <= 0 {
        return None;
    }
    let gcd = |mut a: i64, mut b: i64| {
        while b != 0 {
            (a, b) = (b, a % b);
        }
        a
    };
    let divisor = gcd(width * 120, height * 120);
    let mut units = ((scale * 120.0).round() as i64).min(divisor).max(1);
    while divisor % units != 0 {
        units += 1;
    }
    Some(normalize(units as f64 / 120.0))
}

/// Model.availableScales: one preset per scale the mode can take, the closest.
fn available_scales(width: i64, height: i64) -> Vec<&'static str> {
    let mut best: Vec<(String, usize, f64)> = Vec::new();
    for (i, p) in SCALE_PRESETS.iter().enumerate() {
        let requested: f64 = p.parse().unwrap_or(1.0);
        let Some(effective) = clean_scale(requested, width, height) else {
            return SCALE_PRESETS.to_vec();
        };
        let distance = (requested - effective.parse::<f64>().unwrap_or(requested)).abs();
        match best.iter_mut().find(|(e, _, _)| *e == effective) {
            Some(b) if distance < b.2 => *b = (effective, i, distance),
            Some(_) => {}
            None => best.push((effective, i, distance)),
        }
    }
    best.sort_by_key(|b| b.1);
    best.into_iter().map(|b| SCALE_PRESETS[b.1]).collect()
}

/// Model.brightnessName.
fn brightness_name(p: i64) -> &'static str {
    match p {
        p if p >= 95 => "Sun blast",
        p if p >= 80 => "Solar flare",
        p if p >= 65 => "Golden hour",
        p if p >= 45 => "Even day",
        p if p >= 30 => "Soft glow",
        p if p >= 20 => "Lamp light",
        p if p >= 10 => "Candlelit",
        _ => "Night owl",
    }
}

fn nearest(stops: &[i64], value: i64) -> usize {
    (0..stops.len())
        .min_by_key(|&i| (stops[i] - value).abs())
        .unwrap_or(0)
}

fn parse_data(v: &Value) -> Option<Data> {
    let num = |v: Option<&Value>| match v {
        Some(Value::Number(n)) => *n,
        Some(Value::Str(s)) => s.parse().unwrap_or(0.0),
        _ => 0.0,
    };
    let screens = v
        .get("screens")?
        .as_array()
        .iter()
        .map(|m| Screen {
            name: m.str_of("name").to_string(),
            internal: m.get("internal").and_then(Value::as_bool).unwrap_or(false),
            enabled: !m.get("disabled").and_then(Value::as_bool).unwrap_or(false),
            focused: m.get("focused").and_then(Value::as_bool).unwrap_or(false),
            width: num(m.get("width")) as i64,
            height: num(m.get("height")) as i64,
            scale: normalize(num(m.get("scale"))),
        })
        .collect();
    Some(Data {
        screens,
        brightness: v
            .get("brightness")
            .and_then(Value::as_f64)
            .map(|b| b as i64),
        text: v
            .get("text")
            .and_then(Value::as_f64)
            .map_or(12, |t| t as i64),
    })
}

fn separator() -> gtk::Box {
    let s = vbox(0);
    s.style_context().add_class("om-hairline");
    s.set_size_request(-1, 1);
    s
}

/// A section title with its reading on the right, 6px in.
fn header_row(title: &str) -> (gtk::Box, gtk::Label) {
    let row = hbox(0);
    let t = label(title, &["om-caption", "om-bold", "om-dim14"]);
    t.set_margin_bottom(2);
    row.pack_start(&t, false, false, 0);
    let value = label("", &["om-caption", "om-bold", "om-dim14"]);
    value.set_margin_end(6);
    value.set_valign(gtk::Align::Center);
    row.pack_end(&value, false, false, 0);
    (row, value)
}

/// A slider in its row: 22px plus 8, 6px in from each side.
fn slider_row(s: &Slider) -> gtk::EventBox {
    let ev = gtk::EventBox::new();
    ev.set_visible_window(false);
    let b = hbox(0);
    b.style_context().add_class("om-slider-row");
    s.area.set_margin_start(6);
    s.area.set_margin_end(6);
    s.area.set_margin_top(4);
    s.area.set_margin_bottom(4);
    b.pack_start(&s.area, true, true, 0);
    ev.add(&b);
    ev
}

fn pointer(w: &impl IsA<gtk::Widget>) {
    w.connect_realize(|w| {
        if let Some(win) = w.window() {
            win.set_cursor(gdk::Cursor::from_name(&w.display(), "pointer").as_ref());
        }
    });
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Spot {
    Brightness,
    Text,
    Scale(usize),
    Screen(usize),
}

pub struct Display {
    root: gtk::Box,
    hero_icon: gtk::Label,
    status: gtk::Label,
    bright_parts: Vec<gtk::Widget>,
    bright_pct: gtk::Label,
    bright: Slider,
    bright_row: gtk::EventBox,
    text_px: gtk::Label,
    text: Slider,
    text_row: gtk::EventBox,
    scale_monitor: gtk::Label,
    pills: gtk::Box,
    screen_parts: Vec<gtk::Widget>,
    screens: gtk::Box,
    data: RefCell<Data>,
    shown: RefCell<Option<Data>>,
    cursor: Cell<Option<Spot>>,
    pending_text: Cell<Option<usize>>,
    bright_timer: RefCell<Option<glib::SourceId>>,
}

impl Display {
    pub fn new(_route: Option<&str>) -> Rc<Self> {
        let root = vbox(14);
        root.style_context().add_class("om");

        // Hero
        let hero = hbox(14);
        let hero_icon = label("\u{f0379}", &["om-display"]);
        hero_icon.set_valign(gtk::Align::Center);
        hero.pack_start(&hero_icon, false, false, 0);
        let labels = vbox(2);
        labels.set_valign(gtk::Align::Center);
        labels.pack_start(&label("Display", &["om-title", "om-bold"]), false, false, 0);
        let status = label(
            "",
            &[
                "om-caption",
                "om-bold",
                "om-dim14",
                "om-wide",
                "om-gtk-trim",
            ],
        );
        status.set_ellipsize(pango::EllipsizeMode::End);
        labels.pack_start(&status, false, false, 0);
        hero.pack_start(&labels, true, true, 0);
        root.pack_start(&hero, false, false, 0);

        // BRIGHTNESS
        let b_sep = separator();
        root.pack_start(&b_sep, false, false, 0);
        let b_section = vbox(6);
        let (b_head, bright_pct) = header_row("BRIGHTNESS");
        b_section.pack_start(&b_head, false, false, 0);
        root.pack_start(&b_section, false, false, 0);

        // TEXT SIZE
        root.pack_start(&separator(), false, false, 0);
        let t_section = vbox(6);
        let (t_head, text_px) = header_row("TEXT SIZE");
        t_section.pack_start(&t_head, false, false, 0);
        root.pack_start(&t_section, false, false, 0);

        // SCALE
        root.pack_start(&separator(), false, false, 0);
        let s_section = vbox(10);
        let (s_head, scale_monitor) = header_row("SCALE");
        s_section.pack_start(&s_head, false, false, 0);
        let pills = gtk::Box::new(gtk::Orientation::Horizontal, 3);
        pills.set_homogeneous(true);
        s_section.pack_start(&pills, false, false, 0);
        root.pack_start(&s_section, false, false, 0);

        // DISPLAYS
        let d_sep = separator();
        root.pack_start(&d_sep, false, false, 0);
        let d_section = vbox(10);
        let d_head = label("DISPLAYS", &["om-caption", "om-bold", "om-dim14"]);
        d_head.set_margin_bottom(2);
        d_section.pack_start(&d_head, false, false, 0);
        let screens = vbox(6);
        d_section.pack_start(&screens, false, false, 0);
        root.pack_start(&d_section, false, false, 0);
        // Omarchy ends the column with a 4px spacer.
        let end = vbox(0);
        end.set_size_request(-1, 4);
        root.pack_start(&end, false, false, 0);

        let me = Rc::new_cyclic(|weak: &std::rc::Weak<Display>| {
            let w = weak.clone();
            let bright = Slider::new(
                1.0,
                100.0,
                1.0,
                move |v| {
                    if let Some(me) = w.upgrade() {
                        me.preview_brightness(v as i64);
                    }
                },
                || {},
            );
            let w = weak.clone();
            bright.on_release(move |v| {
                if let Some(me) = w.upgrade() {
                    me.set_brightness(v as i64);
                }
            });
            let bright_row = slider_row(&bright);
            b_section.pack_start(&bright_row, false, false, 0);
            let w = weak.clone();
            let text = Slider::new(
                0.0,
                (TEXT_STOPS.len() - 1) as f64,
                1.0,
                move |v| {
                    if let Some(me) = w.upgrade() {
                        me.text_px
                            .set_text(&format!("{}px", TEXT_STOPS[v.round() as usize]));
                    }
                },
                || {},
            );
            text.ticks.set(TEXT_STOPS.len());
            let w = weak.clone();
            text.on_release(move |v| {
                if let Some(me) = w.upgrade() {
                    me.set_text_size(v.round() as usize);
                }
            });
            let text_row = slider_row(&text);
            t_section.pack_start(&text_row, false, false, 0);
            Display {
                root,
                hero_icon,
                status,
                bright_parts: vec![b_sep.upcast(), b_section.upcast()],
                bright_pct,
                bright,
                bright_row,
                text_px,
                text,
                text_row,
                scale_monitor,
                pills,
                screen_parts: vec![d_sep.upcast(), d_section.upcast()],
                screens,
                data: RefCell::new(Data::default()),
                shown: RefCell::new(None),
                cursor: Cell::new(None),
                pending_text: Cell::new(None),
                bright_timer: RefCell::new(None),
            }
        });
        me.hover(&me.bright_row.clone().upcast(), Spot::Brightness);
        me.hover(&me.bright.area.clone().upcast(), Spot::Brightness);
        me.hover(&me.text_row.clone().upcast(), Spot::Text);
        me.hover(&me.text.area.clone().upcast(), Spot::Text);
        // First paint from what's known now, then Omarchy's 5s refresh.
        me.show(read());
        super::every(5000, &me, |me| me.refresh());
        me
    }

    fn hover(self: &Rc<Self>, w: &gtk::Widget, spot: Spot) {
        w.add_events(gdk::EventMask::ENTER_NOTIFY_MASK | gdk::EventMask::LEAVE_NOTIFY_MASK);
        let weak = Rc::downgrade(self);
        w.connect_enter_notify_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                me.set_cursor(Some(spot));
            }
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(self);
        w.connect_leave_notify_event(move |w, e| {
            if e.detail() != gdk::NotifyType::Inferior && !still_inside(w, e) {
                if let Some(me) = weak.upgrade() {
                    if me.cursor.get() == Some(spot) {
                        me.set_cursor(None);
                    }
                }
            }
            glib::Propagation::Proceed
        });
    }

    fn refresh(self: &Rc<Self>) {
        if self.bright.dragging.get() || self.text.dragging.get() {
            return;
        }
        let weak = Rc::downgrade(self);
        background(read, move |d| {
            if let Some(me) = weak.upgrade() {
                me.show(d);
            }
        });
    }

    fn show(self: &Rc<Self>, d: Data) {
        let several = d.screens.len() > 1;
        self.hero_icon
            .set_text(if several { "\u{f037a}" } else { "\u{f0379}" });
        let bright = d.brightness_here();
        self.status.set_text(&match bright {
            Some(b) => brightness_name(b).to_uppercase(),
            None => "FIXED BRIGHTNESS".into(),
        });
        for w in &self.bright_parts {
            super::reveal(w, bright.is_some());
        }
        if let Some(b) = bright {
            self.bright_pct.set_text(&format!("{b}%"));
            if !self.bright.dragging.get() && self.bright_timer.borrow().is_none() {
                self.bright.set(b as f64);
            }
        }
        // The text size: the stop just chosen until the change lands.
        let stop = self
            .pending_text
            .get()
            .unwrap_or_else(|| nearest(&TEXT_STOPS, d.text));
        if self.pending_text.get() == Some(nearest(&TEXT_STOPS, d.text)) {
            self.pending_text.set(None);
        }
        self.text_px.set_text(&format!(
            "{}px",
            if self.pending_text.get().is_some() {
                TEXT_STOPS[stop]
            } else {
                d.text
            }
        ));
        if !self.text.dragging.get() {
            self.text.set(stop as f64);
        }
        let focused = d.focused().cloned().unwrap_or_default();
        self.scale_monitor.set_text(&focused.name);
        super::reveal(
            &self.scale_monitor,
            !focused.name.is_empty() && d.enabled_count() > 1,
        );
        let rebuild = self
            .shown
            .borrow()
            .as_ref()
            .map_or(true, |old| old.screens != d.screens);
        *self.data.borrow_mut() = d.clone();
        if rebuild {
            self.build_pills();
            self.build_screens();
        }
        for w in &self.screen_parts {
            super::reveal(w, several);
        }
        *self.shown.borrow_mut() = Some(d);
        self.paint_cursor();
    }

    fn scales(&self) -> Vec<&'static str> {
        let d = self.data.borrow();
        match d.focused() {
            Some(s) => available_scales(s.width, s.height),
            None => SCALE_PRESETS.to_vec(),
        }
    }

    /// Model.matchingScaleIndex: the preset that lands on the screen's scale.
    fn active_scale(&self) -> Option<usize> {
        let d = self.data.borrow();
        let s = d.focused()?;
        let now: f64 = s.scale.parse().ok()?;
        self.scales()
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                clean_scale(p.parse().unwrap_or(1.0), s.width, s.height).as_deref()
                    == Some(s.scale.as_str())
            })
            .min_by(|a, b| {
                let d = |p: &str| (p.parse::<f64>().unwrap_or(0.0) - now).abs();
                d(a.1).total_cmp(&d(b.1))
            })
            .map(|(i, _)| i)
    }

    fn build_pills(self: &Rc<Self>) {
        clear(&self.pills);
        let (w, h) = {
            let d = self.data.borrow();
            d.focused().map_or((0, 0), |s| (s.width, s.height))
        };
        let active = self.active_scale();
        for (i, preset) in self.scales().into_iter().enumerate() {
            let shown = clean_scale(preset.parse().unwrap_or(1.0), w, h)
                .unwrap_or_else(|| preset.to_string());
            let b = gtk::Button::with_label(&format!("{shown}x"));
            b.style_context().add_class("om-pill");
            b.style_context().add_class("om-scale");
            if active == Some(i) {
                b.style_context().add_class("om-active");
            }
            pointer(&b);
            let weak = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(me) = weak.upgrade() {
                    me.set_scale(preset);
                }
            });
            self.hover(&b.clone().upcast(), Spot::Scale(i));
            self.pills.pack_start(&b, true, true, 0);
        }
        self.pills.show_all();
    }

    fn build_screens(self: &Rc<Self>) {
        clear(&self.screens);
        let d = self.data.borrow().clone();
        let enabled = d.enabled_count();
        for (i, s) in d.screens.iter().enumerate() {
            let can_toggle = !s.enabled || enabled > 1;
            let ev = gtk::EventBox::new();
            ev.set_visible_window(false);
            ev.add_events(gdk::EventMask::BUTTON_RELEASE_MASK);
            let row = hbox(8);
            row.style_context().add_class("om-audio-row");
            if s.focused {
                row.style_context().add_class("om-current");
            }
            let glyph = label("\u{f0379}", &["om-title", "om-gtk-trim"]);
            glyph.set_size_request(22, -1);
            glyph.set_xalign(0.5);
            row.pack_start(&glyph, false, false, 0);
            let name = label(
                &if s.focused {
                    format!("{} · focused", s.name)
                } else {
                    s.name.clone()
                },
                &["om-body"],
            );
            name.set_ellipsize(pango::EllipsizeMode::End);
            row.pack_start(&name, true, true, 0);
            let check = label(if s.enabled { "\u{f012c}" } else { "" }, &["om-subtitle"]);
            check.set_size_request(14, -1);
            check.set_xalign(1.0);
            row.pack_end(&check, false, false, 0);
            row.set_opacity(if can_toggle { 1.0 } else { 0.45 });
            ev.add(&row);
            if can_toggle {
                pointer(&ev);
            }
            self.hover(&ev.clone().upcast(), Spot::Screen(i));
            let weak = Rc::downgrade(self);
            let (name, on) = (s.name.clone(), s.enabled);
            ev.connect_button_release_event(move |_, e| {
                if e.button() == 1 && can_toggle {
                    if let Some(me) = weak.upgrade() {
                        me.toggle_screen(&name, on);
                    }
                }
                glib::Propagation::Stop
            });
            self.screens.pack_start(&ev, false, false, 0);
        }
        self.screens.show_all();
    }

    fn set_cursor(&self, c: Option<Spot>) {
        if self.cursor.replace(c) != c {
            self.paint_cursor();
        }
    }

    fn paint_cursor(&self) {
        let c = self.cursor.get();
        let mark = |w: &gtk::Widget, on: bool| {
            let target = w
                .clone()
                .downcast::<gtk::EventBox>()
                .ok()
                .and_then(|e| e.child())
                .unwrap_or_else(|| w.clone());
            let ctx = target.style_context();
            if on {
                ctx.add_class("om-cursor")
            } else {
                ctx.remove_class("om-cursor")
            }
        };
        mark(
            &self.bright_row.clone().upcast(),
            c == Some(Spot::Brightness),
        );
        mark(&self.text_row.clone().upcast(), c == Some(Spot::Text));
        for (i, w) in self.pills.children().iter().enumerate() {
            mark(w, c == Some(Spot::Scale(i)));
        }
        for (i, w) in self.screens.children().iter().enumerate() {
            mark(w, c == Some(Spot::Screen(i)));
        }
    }

    /// While dragging: the number and name follow, the backlight after 180ms.
    fn preview_brightness(self: &Rc<Self>, b: i64) {
        self.bright_pct.set_text(&format!("{b}%"));
        self.status.set_text(&brightness_name(b).to_uppercase());
        if let Some(id) = self.bright_timer.borrow_mut().take() {
            id.remove();
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_millis(180), move || {
            if let Some(me) = weak.upgrade() {
                me.bright_timer.borrow_mut().take();
                me.set_brightness(b);
            }
        });
        *self.bright_timer.borrow_mut() = Some(id);
    }

    fn set_brightness(self: &Rc<Self>, b: i64) {
        let b = b.clamp(1, 100);
        if let Some(id) = self.bright_timer.borrow_mut().take() {
            id.remove();
        }
        self.data.borrow_mut().brightness = Some(b);
        self.bright.set(b as f64);
        self.bright_pct.set_text(&format!("{b}%"));
        self.status.set_text(&brightness_name(b).to_uppercase());
        let level = format!("{b}%");
        sys::spawn("brightnessctl", &["-q", "-c", "backlight", "set", &level]);
    }

    fn set_text_size(self: &Rc<Self>, stop: usize) {
        let stop = stop.min(TEXT_STOPS.len() - 1);
        self.pending_text.set(Some(stop));
        self.text.set(stop as f64);
        self.text_px.set_text(&format!("{}px", TEXT_STOPS[stop]));
        let px = TEXT_STOPS[stop].to_string();
        let weak = Rc::downgrade(self);
        background(
            move || run_text(&display_bin(), &["text", &px], Duration::from_secs(15)),
            move |_| {
                if let Some(me) = weak.upgrade() {
                    me.refresh();
                }
            },
        );
    }

    fn set_scale(self: &Rc<Self>, preset: &str) {
        let Some(s) = self.data.borrow().focused().cloned() else {
            return;
        };
        let value = clean_scale(preset.parse().unwrap_or(1.0), s.width, s.height)
            .unwrap_or_else(|| preset.to_string());
        let weak = Rc::downgrade(self);
        background(
            move || {
                run_text(
                    &display_bin(),
                    &["set", &s.name, "scale", &value],
                    Duration::from_secs(15),
                )
            },
            move |(ok, text)| {
                if !ok {
                    sys::spawn(
                        "notify-send",
                        &["-a", "Display", "Couldn't change the scale", &text],
                    );
                }
                if let Some(me) = weak.upgrade() {
                    me.refresh();
                }
            },
        );
    }

    /// Switch a screen off, or back on (never the last one on).
    fn toggle_screen(self: &Rc<Self>, name: &str, enabled: bool) {
        if enabled && self.data.borrow().enabled_count() <= 1 {
            return;
        }
        if !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return;
        }
        let expr = format!(
            "hl.monitor({{ output = \"{name}\", disabled = {} }})",
            if enabled { "true" } else { "false" }
        );
        let weak = Rc::downgrade(self);
        background(
            move || run_text("hyprctl", &["eval", &expr], Duration::from_secs(10)),
            move |_| {
                if let Some(me) = weak.upgrade() {
                    me.refresh();
                }
            },
        );
    }

    /// Cursor stops top to bottom (the scale presets are one row).
    fn spots(&self) -> Vec<Spot> {
        let d = self.data.borrow();
        let mut v = Vec::new();
        if d.brightness_here().is_some() {
            v.push(Spot::Brightness);
        }
        v.push(Spot::Text);
        v.push(Spot::Scale(self.active_scale().unwrap_or(0)));
        if d.screens.len() > 1 {
            v.extend((0..d.screens.len()).map(Spot::Screen));
        }
        v
    }
}

fn read() -> Data {
    let (ok, text) = run_text(&display_bin(), &[], Duration::from_secs(15));
    if ok {
        json::parse(&text)
            .and_then(|v| parse_data(&v))
            .unwrap_or_default()
    } else {
        Data::default()
    }
}

impl Panel for Display {
    fn root(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }
    fn width(&self) -> i32 {
        380
    }
    fn padding(&self) -> u32 {
        OM_PADDING
    }
    /// Up and down between the sections; left and right move a slider or
    /// walk the scale presets; Return picks a preset or switches a screen.
    fn on_key(self: Rc<Self>, event: &gdk::EventKey) -> bool {
        use gdk::keys::constants as k;
        let key = event.keyval();
        let spots = self.spots();
        let same = |a: Spot, b: Spot| matches!((a, b), (Spot::Scale(_), Spot::Scale(_))) || a == b;
        if key == k::Up || key == k::Down {
            let at = self
                .cursor
                .get()
                .and_then(|c| spots.iter().position(|s| same(*s, c)));
            let next = match at {
                None => 0,
                Some(i) if key == k::Up => i.saturating_sub(1),
                Some(i) => (i + 1).min(spots.len().saturating_sub(1)),
            };
            self.set_cursor(spots.get(next).copied());
            return true;
        }
        let Some(spot) = self.cursor.get() else {
            return false;
        };
        let right = key == k::Right;
        if key == k::Left || right {
            match spot {
                Spot::Brightness => {
                    let b = self.data.borrow().brightness.unwrap_or(50);
                    self.set_brightness(b + if right { 5 } else { -5 });
                }
                Spot::Text => {
                    let now = self.text.value.get().round() as i64;
                    let next =
                        (now + if right { 1 } else { -1 }).clamp(0, TEXT_STOPS.len() as i64 - 1);
                    self.set_text_size(next as usize);
                }
                Spot::Scale(i) => {
                    let n = self.scales().len();
                    let next = if right {
                        (i + 1).min(n.saturating_sub(1))
                    } else {
                        i.saturating_sub(1)
                    };
                    self.set_cursor(Some(Spot::Scale(next)));
                }
                Spot::Screen(_) => {}
            }
            return true;
        }
        if key == k::Return || key == k::KP_Enter || key == k::space {
            match spot {
                Spot::Scale(i) => {
                    if let Some(p) = self.scales().get(i).copied() {
                        self.set_scale(p);
                    }
                }
                Spot::Screen(i) => {
                    let s = self.data.borrow().screens.get(i).cloned();
                    if let Some(s) = s {
                        self.toggle_screen(&s.name, s.enabled);
                    }
                }
                _ => {}
            }
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_like_omarchy() {
        assert_eq!(clean_scale(1.25, 1920, 1080).as_deref(), Some("1.25"));
        // 1366x768 can't take 1.25: the next scale that fits.
        assert_eq!(clean_scale(1.25, 1366, 768).as_deref(), Some("2"));
        assert_eq!(
            available_scales(1920, 1080),
            ["1", "1.25", "1.6", "2", "3", "4"]
        );
        assert_eq!(nearest(&TEXT_STOPS, 13), 3);
        assert_eq!(brightness_name(70), "Golden hour");
        assert_eq!(normalize(1.2500001), "1.25");
    }
}
