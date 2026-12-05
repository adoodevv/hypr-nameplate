//! Omarchy 4.6's display panel (plugins/panels/monitor): one screen at a
//! time. The hero names it (with its resolution, refresh rate and pixel
//! density) and, with several screens, holds a picker; then BRIGHTNESS (the
//! built-in backlight), TEXT SIZE at Omarchy's stops, SCALE, RESOLUTION and
//! REFRESH RATE for the shown screen, and LAYOUT: Mirror | Extend and a map
//! of the screens to drag into place, right-click to rotate.
//!
//! bin/display does the work and remembers it across logins, as Omarchy's
//! omarchy-monitor-state, omarchy-hyprland-monitor-{scaling,resolution,
//! rotate,layout,internal-mirror} and omarchy-display-text-size do.

use super::slider::Slider;
use super::{background, clear, hbox, label, run_text, still_inside, vbox, Panel, OM_PADDING};
use gtk::prelude::*;
use gtk::{cairo, gdk, glib, pango};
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
const LAPTOP: &str = "\u{f0322}";
const MONITOR: &str = "\u{f0379}";
/// The room around a slider's track in its 30px row, which the pill rows and
/// the map are padded by so every section shows the same gap (sliderInset).
const INSET: i32 = 13;

#[derive(Clone, Debug, Default, PartialEq)]
struct Screen {
    name: String,
    make: String,
    model: String,
    internal: bool,
    enabled: bool,
    focused: bool,
    width: i64,
    height: i64,
    phys_w: f64,
    phys_h: f64,
    refresh: f64,
    scale: String,
    x: i64,
    y: i64,
    transform: i64,
    mirror_of: String,
    modes: Vec<String>,
}

impl Screen {
    fn mirroring(&self) -> bool {
        !self.mirror_of.is_empty() && self.mirror_of != "none"
    }

    /// Model.displayTitle: the built-in screen, else its model (unless that's
    /// a hex code), else its make, else its connector.
    fn title(&self) -> String {
        if self.internal {
            return "Built-in Display".into();
        }
        let model = self.model.trim();
        let hex = model
            .trim_start_matches("0x")
            .chars()
            .all(|c| c.is_ascii_hexdigit());
        if !model.is_empty() && !hex {
            return model.to_string();
        }
        if !self.make.trim().is_empty() {
            return self.make.trim().to_string();
        }
        self.name.clone()
    }

    /// Model.displaySpecs: "1920×1080 · 60 Hz · 144 ppi".
    fn specs(&self) -> String {
        let mut parts = Vec::new();
        if self.width > 0 && self.height > 0 {
            parts.push(format!("{}×{}", self.width, self.height));
        }
        let hz = self.refresh.round() as i64;
        if hz > 0 {
            parts.push(format!("{hz} Hz"));
        }
        let ppi = pixel_density(self.width, self.height, self.phys_w, self.phys_h);
        if ppi > 0 {
            parts.push(format!("{ppi} ppi"));
        }
        parts.join(" · ")
    }

    fn glyph(&self) -> &'static str {
        if self.internal {
            LAPTOP
        } else {
            MONITOR
        }
    }

    /// Model.logicalRect: the screen's place in logical pixels, turned on its side.
    fn rect(&self) -> Rect {
        let scale: f64 = self.scale.parse().ok().filter(|s: &f64| *s > 0.0).unwrap_or(1.0);
        let (mut w, mut h) = (
            (self.width as f64 / scale).round() as i64,
            (self.height as f64 / scale).round() as i64,
        );
        if self.transform % 2 == 1 {
            std::mem::swap(&mut w, &mut h);
        }
        Rect {
            name: self.name.clone(),
            x: self.x,
            y: self.y,
            w,
            h,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Data {
    screens: Vec<Screen>,
    brightness: Option<i64>,
    text: i64,
}

impl Data {
    fn enabled(&self) -> Vec<&Screen> {
        self.screens
            .iter()
            .filter(|s| s.enabled && s.width > 0)
            .collect()
    }
    fn mirroring(&self) -> bool {
        self.screens.iter().any(|s| s.enabled && s.mirroring())
    }
    /// The built-in screen is on and another is plugged in.
    fn can_mirror(&self) -> bool {
        self.screens.iter().any(|s| s.internal && s.enabled)
            && self.screens.iter().any(|s| !s.internal)
    }
    /// Rects of the screens that sit somewhere (mirrors sit on their source).
    fn rects(&self) -> Vec<Rect> {
        self.enabled()
            .into_iter()
            .filter(|s| !s.mirroring())
            .map(Screen::rect)
            .collect()
    }
    /// Who mirrors each screen.
    fn mirrored_by(&self, name: &str) -> Vec<String> {
        self.screens
            .iter()
            .filter(|s| s.enabled && s.mirror_of == name)
            .map(|s| s.name.clone())
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Rect {
    name: String,
    x: i64,
    y: i64,
    w: i64,
    h: i64,
}

fn overlaps(a: &Rect, b: &Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

/// (x, y, w, h) around all the rects.
fn bounds(rects: &[Rect]) -> (i64, i64, i64, i64) {
    if rects.is_empty() {
        return (0, 0, 1, 1);
    }
    let x = rects.iter().map(|r| r.x).min().unwrap_or(0);
    let y = rects.iter().map(|r| r.y).min().unwrap_or(0);
    let right = rects.iter().map(|r| r.x + r.w).max().unwrap_or(1);
    let bottom = rects.iter().map(|r| r.y + r.h).max().unwrap_or(1);
    (x, y, (right - x).max(1), (bottom - y).max(1))
}

fn normalize_layout(rects: &[Rect]) -> Vec<Rect> {
    let (bx, by, _, _) = bounds(rects);
    rects
        .iter()
        .map(|r| Rect {
            x: r.x - bx,
            y: r.y - by,
            ..r.clone()
        })
        .collect()
}

fn same_layout(a: &[Rect], b: &[Rect]) -> bool {
    a.len() == b.len()
        && a.iter().all(|r| {
            b.iter()
                .any(|o| o.name == r.name && o.x == r.x && o.y == r.y)
        })
}

/// Model.alignAlong: slide along an edge, snapping to its start, middle or end.
fn align_along(pos: f64, size: i64, start: i64, length: i64, snap: f64) -> i64 {
    let aligned = pos
        .min((start + length - 1) as f64)
        .max((start - size + 1) as f64)
        .round();
    let targets = [
        start as f64,
        start as f64 + (length - size) as f64 / 2.0,
        (start + length - size) as f64,
    ];
    let mut best = aligned;
    let mut best_distance = snap;
    for t in targets {
        let d = (aligned - t).abs();
        if d <= best_distance {
            best = t.round();
            best_distance = d;
        }
    }
    best as i64
}

/// Model.dropDisplay: put `name` against the nearest free edge of another
/// screen, close to (x, y), snapping to edges and centres.
fn drop_display(rects: &[Rect], name: &str, x: f64, y: f64, snap: f64) -> Option<Vec<Rect>> {
    let moving = rects.iter().find(|r| r.name == name)?.clone();
    let others: Vec<&Rect> = rects.iter().filter(|r| r.name != name).collect();
    if others.is_empty() {
        return None;
    }
    let mut best: Option<Rect> = None;
    let mut best_distance = f64::INFINITY;
    for o in &others {
        let ay = align_along(y, moving.h, o.y, o.h, snap);
        let ax = align_along(x, moving.w, o.x, o.w, snap);
        for (cx, cy) in [
            (o.x - moving.w, ay),
            (o.x + o.w, ay),
            (ax, o.y - moving.h),
            (ax, o.y + o.h),
        ] {
            let placed = Rect {
                x: cx,
                y: cy,
                ..moving.clone()
            };
            if others.iter().any(|r| overlaps(&placed, r)) {
                continue;
            }
            let d = ((cx as f64 - x).powi(2) + (cy as f64 - y).powi(2)).sqrt();
            if d < best_distance {
                best_distance = d;
                best = Some(placed);
            }
        }
    }
    let best = best?;
    Some(normalize_layout(
        &rects
            .iter()
            .map(|r| if r.name == name { best.clone() } else { r.clone() })
            .collect::<Vec<_>>(),
    ))
}

/// Model.placeDisplay: beside the others, on one side, centred.
fn place_display(rects: &[Rect], name: &str, side: &str) -> Option<Vec<Rect>> {
    let moving = rects.iter().find(|r| r.name == name)?;
    let others: Vec<Rect> = rects.iter().filter(|r| r.name != name).cloned().collect();
    if others.is_empty() {
        return None;
    }
    let (bx, by, bw, bh) = bounds(&others);
    let cx = (bx as f64 + (bw - moving.w) as f64 / 2.0).round();
    let cy = (by as f64 + (bh - moving.h) as f64 / 2.0).round();
    let (px, py) = match side {
        "left" => ((bx - moving.w) as f64, cy),
        "right" => ((bx + bw) as f64, cy),
        "above" => (cx, (by - moving.h) as f64),
        _ => (cx, (by + bh) as f64),
    };
    drop_display(rects, name, px, py, f64::INFINITY)
}

/// Model.pixelDensity: only when the panel's two directions agree.
fn pixel_density(w: i64, h: i64, pw: f64, ph: f64) -> i64 {
    if !(w > 0 && h > 0 && pw > 0.0 && ph > 0.0) {
        return 0;
    }
    let across = w as f64 / (pw / 25.4);
    let down = h as f64 / (ph / 25.4);
    if (across - down).abs() / across.max(down) > 0.1 {
        return 0;
    }
    let ppi = ((across + down) / 2.0).round() as i64;
    if (50..=600).contains(&ppi) {
        ppi
    } else {
        0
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

/// Model.matchingScaleIndex: the preset that lands on the screen's scale.
fn scale_index(scales: &[&str], s: &Screen) -> Option<usize> {
    let now: f64 = s.scale.parse().ok()?;
    scales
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

fn mode_size(mode: &str) -> Option<(i64, i64)> {
    let (size, _) = mode.split_once('@')?;
    let (w, h) = size.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// Model.resolutionOptions: the native size and smaller modes of its shape,
/// 1080p and up, at most five, smallest first (the current one always in).
fn resolution_options(s: &Screen) -> Vec<String> {
    let mut sizes: Vec<(i64, i64)> = Vec::new();
    for m in &s.modes {
        if let Some(size) = mode_size(m) {
            if size.0 > 0 && size.1 > 0 && !sizes.contains(&size) {
                sizes.push(size);
            }
        }
    }
    if sizes.is_empty() {
        return Vec::new();
    }
    sizes.sort_by(|a, b| (b.0 * b.1).cmp(&(a.0 * a.1)).then(b.0.cmp(&a.0)));
    let native = sizes[0];
    let aspect = native.0 as f64 / native.1 as f64;
    let mut options: Vec<(i64, i64)> = sizes
        .iter()
        .filter(|(w, h)| *h >= 1080 && (*w as f64 / *h as f64 - aspect).abs() < 0.01)
        .take(5)
        .copied()
        .collect();
    let current = (s.width, s.height);
    if sizes.contains(&current) && !options.contains(&current) {
        options.push(current);
        options.sort_by_key(|o| std::cmp::Reverse(o.0 * o.1));
    }
    options.reverse();
    options.iter().map(|(w, h)| format!("{w}x{h}")).collect()
}

/// Model.resolutionLabel: "1080p", "1440p", "4K", "5K2K"...
fn resolution_label(res: &str) -> String {
    let Some((w, h)) = res
        .split_once('x')
        .and_then(|(w, h)| Some((w.parse::<i64>().ok()?, h.parse::<i64>().ok()?)))
    else {
        return res.to_string();
    };
    if h >= 4320 {
        "8K".into()
    } else if w >= 6000 {
        "6K".into()
    } else if w >= 5120 && h >= 2880 {
        "5K".into()
    } else if w >= 5120 && h >= 2160 {
        "5K2K".into()
    } else if w >= 3840 && h >= 2160 {
        "4K".into()
    } else {
        format!("{h}p")
    }
}

/// Model.refreshOptions: whole rates of 60 Hz and up at the current size,
/// shown only when there's more than 60 Hz to have. (label, exact rate)
fn refresh_options(s: &Screen) -> Vec<(i64, String)> {
    let prefix = format!("{}x{}@", s.width, s.height);
    let mut rates: Vec<(i64, f64)> = Vec::new();
    for m in &s.modes {
        let Some(rest) = m.strip_prefix(&prefix) else {
            continue;
        };
        let Ok(rate) = rest.trim_end_matches("Hz").parse::<f64>() else {
            continue;
        };
        if rate < 59.5 {
            continue;
        }
        let whole = rate.round() as i64;
        match rates.iter_mut().find(|(w, _)| *w == whole) {
            Some(r) if rate > r.1 => r.1 = rate,
            Some(_) => {}
            None => rates.push((whole, rate)),
        }
    }
    rates.sort_by_key(|r| r.0);
    if rates.len() < 2 || rates.last().map_or(true, |r| r.0 <= 60) {
        return Vec::new();
    }
    rates
        .into_iter()
        .map(|(w, r)| (w, normalize(r)))
        .collect()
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
            make: m.str_of("make").to_string(),
            model: m.str_of("model").to_string(),
            internal: m.get("internal").and_then(Value::as_bool).unwrap_or(false),
            enabled: !m.get("disabled").and_then(Value::as_bool).unwrap_or(false),
            focused: m.get("focused").and_then(Value::as_bool).unwrap_or(false),
            width: num(m.get("width")) as i64,
            height: num(m.get("height")) as i64,
            phys_w: num(m.get("physicalWidth")),
            phys_h: num(m.get("physicalHeight")),
            refresh: num(m.get("refreshRate")),
            scale: normalize(num(m.get("scale"))),
            x: num(m.get("x")) as i64,
            y: num(m.get("y")) as i64,
            transform: num(m.get("transform")) as i64,
            mirror_of: m.str_of("mirrorOf").to_string(),
            modes: m
                .get("availableModes")
                .map(|a| {
                    a.as_array()
                        .iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
        })
        .collect();
    Some(Data {
        screens,
        brightness: v
            .get("brightness")
            .and_then(Value::as_f64)
            .map(|b| b as i64),
        text: v.get("text").and_then(Value::as_f64).map_or(12, |t| t as i64),
    })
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

fn separator() -> gtk::Box {
    let s = vbox(0);
    s.style_context().add_class("om-hairline");
    s.set_size_request(-1, 1);
    s
}

/// A section title with its reading on the right, 6px in.
fn header_row(title: &str) -> (gtk::Box, gtk::Label) {
    let row = hbox(0);
    // Omarchy's title sits a pixel under its reading.
    let t = label(title, &["om-caption", "om-bold", "om-dim14"]);
    t.set_margin_top(1);
    t.set_margin_bottom(1);
    row.pack_start(&t, false, false, 0);
    let value = label("", &["om-caption", "om-bold", "om-dim14"]);
    value.set_margin_end(6);
    value.set_valign(gtk::Align::Start);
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

/// A pill section: title (and reading), then a row of pills, padded like a
/// slider's track (6 + 13 above the pills, 13 under them).
fn pill_section(title: &str) -> (gtk::Box, gtk::Label, gtk::Box) {
    let section = vbox(6 + INSET);
    section.set_margin_bottom(INSET);
    let (head, value) = header_row(title);
    section.pack_start(&head, false, false, 0);
    let pills = gtk::Box::new(gtk::Orientation::Horizontal, 3);
    pills.set_homogeneous(true);
    section.pack_start(&pills, false, false, 0);
    (section, value, pills)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Spot {
    Picker(usize),
    Brightness,
    Text,
    Scale(usize),
    Resolution(usize),
    Refresh(usize),
    Mirror(usize),
    Layout,
}

impl Spot {
    fn section(self) -> u8 {
        match self {
            Spot::Picker(_) => 0,
            Spot::Brightness => 1,
            Spot::Text => 2,
            Spot::Scale(_) => 3,
            Spot::Resolution(_) => 4,
            Spot::Refresh(_) => 5,
            Spot::Mirror(_) => 6,
            Spot::Layout => 7,
        }
    }
}

/// The map's drag in progress: which screen, from where (map pixels).
#[derive(Clone, Debug)]
struct Drag {
    name: String,
    press: (f64, f64),
    now: (f64, f64),
}

pub struct Display {
    outer: gtk::Overlay,
    scroller: gtk::ScrolledWindow,
    column: gtk::Box,
    hero_icon: gtk::Label,
    hero_title: gtk::Label,
    hero_specs: gtk::Label,
    picker: gtk::Box,
    bright_parts: Vec<gtk::Widget>,
    bright_pct: gtk::Label,
    bright: Slider,
    bright_row: gtk::EventBox,
    text_px: gtk::Label,
    text: Slider,
    text_row: gtk::EventBox,
    scale_parts: Vec<gtk::Widget>,
    scale_pills: gtk::Box,
    res_parts: Vec<gtk::Widget>,
    res_value: gtk::Label,
    res_pills: gtk::Box,
    rate_parts: Vec<gtk::Widget>,
    rate_value: gtk::Label,
    rate_pills: gtk::Box,
    layout_parts: Vec<gtk::Widget>,
    mirror_links: gtk::Box,
    map: gtk::DrawingArea,
    hint: gtk::Label,
    rotate_menu: gtk::Box,
    rotate_catcher: gtk::EventBox,
    rotate_for: RefCell<String>,
    rotate_at: Cell<(i32, i32)>,
    data: RefCell<Data>,
    shown: RefCell<Option<Data>>,
    selected: RefCell<String>,
    cursor: Cell<Option<Spot>>,
    pending_text: Cell<Option<usize>>,
    pending_rects: RefCell<Option<Vec<Rect>>>,
    pending_mirror: Cell<Option<bool>>,
    drag: RefCell<Option<Drag>>,
    map_hot: Cell<bool>,
    bright_timer: RefCell<Option<glib::SourceId>>,
}

impl Display {
    pub fn new(_route: Option<&str>) -> Rc<Self> {
        let column = vbox(14);
        column.style_context().add_class("om");

        // Hero: the shown screen, and the picker.
        let hero = hbox(14);
        let hero_icon = super::hero_icon(LAPTOP);
        hero.pack_start(&hero_icon, false, false, 0);
        let labels = vbox(1);
        labels.set_valign(gtk::Align::Center);
        // Qt sets this pair a pixel and two higher in the same height.
        let hero_title = label("Display", &["om-title", "om-bold", "om-lift1"]);
        hero_title.set_ellipsize(pango::EllipsizeMode::End);
        labels.pack_start(&hero_title, false, false, 0);
        let hero_specs = label(
            "",
            &["om-caption", "om-bold", "om-dim14", "om-wide"],
        );
        hero_specs.set_margin_bottom(1);
        hero_specs.set_ellipsize(pango::EllipsizeMode::End);
        labels.pack_start(&hero_specs, false, false, 0);
        hero.pack_start(&labels, true, true, 0);
        let picker = hbox(14);
        picker.set_valign(gtk::Align::Center);
        picker.set_margin_end(6);
        picker.set_margin_start(8);
        hero.pack_end(&picker, false, false, 0);
        column.pack_start(&hero, false, false, 0);

        // BRIGHTNESS
        let b_sep = separator();
        column.pack_start(&b_sep, false, false, 0);
        let b_section = vbox(6);
        let (b_head, bright_pct) = header_row("BRIGHTNESS");
        b_section.pack_start(&b_head, false, false, 0);
        column.pack_start(&b_section, false, false, 0);

        // TEXT SIZE
        column.pack_start(&separator(), false, false, 0);
        let t_section = vbox(6);
        let (t_head, text_px) = header_row("TEXT SIZE");
        t_section.pack_start(&t_head, false, false, 0);
        column.pack_start(&t_section, false, false, 0);

        // SCALE, RESOLUTION, REFRESH RATE
        let s_sep = separator();
        column.pack_start(&s_sep, false, false, 0);
        let (s_section, _, scale_pills) = pill_section("SCALE");
        column.pack_start(&s_section, false, false, 0);
        let r_sep = separator();
        column.pack_start(&r_sep, false, false, 0);
        let (r_section, res_value, res_pills) = pill_section("RESOLUTION");
        column.pack_start(&r_section, false, false, 0);
        let f_sep = separator();
        column.pack_start(&f_sep, false, false, 0);
        let (f_section, rate_value, rate_pills) = pill_section("REFRESH RATE");
        column.pack_start(&f_section, false, false, 0);

        // LAYOUT: Mirror | Extend, the map, and its hint.
        let l_sep = separator();
        column.pack_start(&l_sep, false, false, 0);
        let l_section = vbox(6);
        let l_head = hbox(0);
        let l_title = label("LAYOUT", &["om-caption", "om-bold", "om-dim14"]);
        l_title.set_margin_top(1);
        l_title.set_margin_bottom(1);
        l_head.pack_start(&l_title, false, false, 0);
        let mirror_links = hbox(14);
        mirror_links.set_margin_end(6);
        mirror_links.set_valign(gtk::Align::Start);
        l_head.pack_end(&mirror_links, false, false, 0);
        l_section.pack_start(&l_head, false, false, 0);
        let map = gtk::DrawingArea::new();
        map.set_margin_start(6);
        map.set_margin_end(6);
        map.set_margin_top(INSET);
        map.set_margin_bottom(INSET);
        map.add_events(
            gdk::EventMask::BUTTON_PRESS_MASK
                | gdk::EventMask::BUTTON_RELEASE_MASK
                | gdk::EventMask::POINTER_MOTION_MASK
                | gdk::EventMask::ENTER_NOTIFY_MASK
                | gdk::EventMask::LEAVE_NOTIFY_MASK,
        );
        l_section.pack_start(&map, false, false, 0);
        let hint = label("", &["om-caption", "om-dim155"]);
        hint.set_xalign(0.5);
        hint.set_line_wrap(true);
        hint.set_justify(gtk::Justification::Center);
        hint.set_opacity(0.0);
        l_section.pack_start(&hint, false, false, 0);
        column.pack_start(&l_section, false, false, 0);

        let scroller =
            gtk::ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
        scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroller.add(&column);

        // The rotate menu floats over the panel where it was asked for; a
        // click anywhere else closes it.
        let outer = gtk::Overlay::new();
        outer.add(&scroller);
        let rotate_catcher = gtk::EventBox::new();
        rotate_catcher.set_visible_window(false);
        rotate_catcher.set_no_show_all(true);
        outer.add_overlay(&rotate_catcher);
        let rotate_menu = vbox(0);
        rotate_menu.style_context().add_class("om-menu");
        rotate_menu.set_halign(gtk::Align::Start);
        rotate_menu.set_valign(gtk::Align::Start);
        rotate_menu.set_no_show_all(true);
        outer.add_overlay(&rotate_menu);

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
                outer,
                scroller,
                column,
                hero_icon,
                hero_title,
                hero_specs,
                picker,
                bright_parts: vec![b_sep.upcast(), b_section.upcast()],
                bright_pct,
                bright,
                bright_row,
                text_px,
                text,
                text_row,
                scale_parts: vec![s_sep.upcast(), s_section.upcast()],
                scale_pills,
                res_parts: vec![r_sep.upcast(), r_section.upcast()],
                res_value,
                res_pills,
                rate_parts: vec![f_sep.upcast(), f_section.upcast()],
                rate_value,
                rate_pills,
                layout_parts: vec![l_sep.upcast(), l_section.upcast()],
                mirror_links,
                map,
                hint,
                rotate_menu,
                rotate_catcher,
                rotate_for: RefCell::new(String::new()),
                rotate_at: Cell::new((0, 0)),
                data: RefCell::new(Data::default()),
                shown: RefCell::new(None),
                selected: RefCell::new(String::new()),
                cursor: Cell::new(None),
                pending_text: Cell::new(None),
                pending_rects: RefCell::new(None),
                pending_mirror: Cell::new(None),
                drag: RefCell::new(None),
                map_hot: Cell::new(false),
                bright_timer: RefCell::new(None),
            }
        });
        me.hover(&me.bright_row.clone().upcast(), Spot::Brightness);
        me.hover(&me.bright.area.clone().upcast(), Spot::Brightness);
        me.hover(&me.text_row.clone().upcast(), Spot::Text);
        me.hover(&me.text.area.clone().upcast(), Spot::Text);
        me.wire_map();
        me.wire_rotate_menu();
        // Measured once shown: hidden widgets have no height.
        let weak = Rc::downgrade(&me);
        me.column.connect_map(move |_| {
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                if let Some(me) = weak.upgrade() {
                    me.fit();
                }
            });
        });
        me.show(read());
        // Omarchy re-reads every 5 s while open.
        super::every(5000, &me, |me| me.refresh());
        me
    }

    /// As tall as the content, up to what fits under the bar; past that it scrolls.
    fn fit(&self) {
        let (_, natural) = self.column.preferred_height_for_width(380);
        let cap = gdk::Display::default()
            .and_then(|d| d.primary_monitor().or_else(|| d.monitor(0)))
            .map_or(640, |m| m.geometry().height() - 120);
        let h = natural.min(cap.max(200));
        if self.scroller.min_content_height() != h {
            self.scroller.set_max_content_height(-1);
            self.scroller.set_min_content_height(h);
            self.scroller.set_max_content_height(h);
        }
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
        if self.bright.dragging.get() || self.text.dragging.get() || self.drag.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        background(read, move |d| {
            if let Some(me) = weak.upgrade() {
                me.show(d);
            }
        });
    }

    /// The shown screen: the one picked, else the focused one, else the first.
    fn current(&self) -> Option<Screen> {
        let d = self.data.borrow();
        let on = d.enabled();
        let selected = self.selected.borrow();
        on.iter()
            .find(|s| s.name == *selected)
            .or_else(|| on.iter().find(|s| s.focused))
            .or_else(|| on.first())
            .map(|s| (*s).clone())
    }

    fn brightness_shown(&self) -> Option<i64> {
        let cur = self.current()?;
        cur.internal.then_some(self.data.borrow().brightness).flatten()
    }

    fn mirror_shown(&self) -> bool {
        self.pending_mirror
            .get()
            .unwrap_or_else(|| self.data.borrow().mirroring())
    }

    /// The rects the map shows: a move in flight, else where the screens are.
    fn shown_rects(&self) -> Vec<Rect> {
        self.pending_rects
            .borrow()
            .clone()
            .unwrap_or_else(|| self.data.borrow().rects())
    }

    fn layout_movable(&self) -> bool {
        self.data.borrow().rects().len() > 1
    }

    fn show(self: &Rc<Self>, d: Data) {
        // A pending move or mirror switch lasts until a read shows it.
        if let Some(rects) = self.pending_rects.borrow().as_ref() {
            if same_layout(&normalize_layout(&d.rects()), rects) {
                self.pending_rects.replace(None);
            }
        }
        if self.pending_mirror.get() == Some(d.mirroring()) {
            self.pending_mirror.set(None);
        }
        let changed = self.shown.borrow().as_ref() != Some(&d);
        *self.data.borrow_mut() = d.clone();
        let cur = self.current();

        // Hero
        if let Some(c) = &cur {
            self.hero_icon.set_text(c.glyph());
            self.hero_title.set_text(&c.title());
            self.hero_specs.set_text(&c.specs());
        }
        super::reveal(&self.hero_specs, cur.as_ref().is_some_and(|c| !c.specs().is_empty()));

        // Brightness
        let bright = self.brightness_shown();
        for w in &self.bright_parts {
            super::reveal(w, bright.is_some());
        }
        if let Some(b) = bright {
            if !self.bright.dragging.get() && self.bright_timer.borrow().is_none() {
                self.bright_pct.set_text(&format!("{b}%"));
                self.bright.set(b as f64);
            }
        }

        // Text size: the stop just chosen until the change lands.
        let landed = nearest(&TEXT_STOPS, d.text);
        if self.pending_text.get() == Some(landed) {
            self.pending_text.set(None);
        }
        let stop = self.pending_text.get().unwrap_or(landed);
        if !self.text.dragging.get() {
            self.text.set(stop as f64);
            self.text_px.set_text(&format!(
                "{}px",
                if self.pending_text.get().is_some() {
                    TEXT_STOPS[stop]
                } else {
                    d.text
                }
            ));
        }

        if changed {
            self.build_picker();
            self.build_pills();
            self.build_mirror_links();
        }
        let (scales, ress, rates) = cur.as_ref().map_or((0, 0, 0), |c| {
            let r = resolution_options(c);
            (
                available_scales(c.width, c.height).len(),
                if r.len() > 1 { r.len() } else { 0 },
                refresh_options(c).len(),
            )
        });
        for (parts, on) in [
            (&self.scale_parts, scales > 0),
            (&self.res_parts, ress > 0),
            (&self.rate_parts, rates > 0),
        ] {
            for w in parts {
                super::reveal(w, on);
            }
        }
        if let Some(c) = &cur {
            self.res_value.set_text(&format!("{}×{}", c.width, c.height));
            self.rate_value
                .set_text(&format!("{} Hz", c.refresh.round() as i64));
        }

        // Layout
        let mirror_available = d.can_mirror();
        let layout_shown = self.layout_movable() || mirror_available;
        for w in &self.layout_parts {
            super::reveal(w, layout_shown);
        }
        super::reveal(&self.mirror_links, mirror_available);
        self.hint.set_text(if self.layout_movable() {
            "ctrl+arrows or drag to arrange · r to rotate"
        } else {
            "r or right-click to rotate"
        });
        self.size_map();
        self.map.queue_draw();

        *self.shown.borrow_mut() = Some(d);
        self.paint_cursor();
        self.fit();
    }

    fn build_picker(self: &Rc<Self>) {
        clear(&self.picker);
        let screens: Vec<Screen> = self.data.borrow().enabled().into_iter().cloned().collect();
        if screens.len() < 2 {
            super::reveal(&self.picker, false);
            return;
        }
        let cur = self.current().map(|c| c.name).unwrap_or_default();
        for (i, s) in screens.iter().enumerate() {
            let ev = gtk::EventBox::new();
            ev.set_visible_window(false);
            // Each in a 14px box, as Omarchy's (a Nerd Font icon spills
            // out of its one monospace cell otherwise).
            let l = label(s.glyph(), &["om-title", "om-pick"]);
            l.set_size_request(14, -1);
            l.set_xalign(0.0);
            if s.name == cur {
                l.style_context().add_class("om-pick-current");
            }
            ev.add(&l);
            ev.set_tooltip_text(Some(&format!("{} · {}", s.title(), s.name)));
            pointer(&ev);
            self.hover(&ev.clone().upcast(), Spot::Picker(i));
            let weak = Rc::downgrade(self);
            let name = s.name.clone();
            ev.connect_button_press_event(move |_, _| {
                if let Some(me) = weak.upgrade() {
                    me.select(&name);
                }
                glib::Propagation::Stop
            });
            self.picker.pack_start(&ev, false, false, 0);
        }
        super::reveal(&self.picker, true);
    }

    fn select(self: &Rc<Self>, name: &str) {
        *self.selected.borrow_mut() = name.to_string();
        self.shown.replace(None); // rebuild for the newly shown screen
        let d = self.data.borrow().clone();
        self.show(d);
    }

    fn pill(self: &Rc<Self>, text: &str, active: bool, spot: Spot, act: impl Fn(&Rc<Self>) + 'static) -> gtk::Button {
        let b = gtk::Button::with_label(text);
        b.style_context().add_class("om-pill");
        b.style_context().add_class("om-scale");
        if active {
            b.style_context().add_class("om-active");
        }
        pointer(&b);
        let weak = Rc::downgrade(self);
        b.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                act(&me);
            }
        });
        self.hover(&b.clone().upcast(), spot);
        b
    }

    fn build_pills(self: &Rc<Self>) {
        for b in [&self.scale_pills, &self.res_pills, &self.rate_pills] {
            clear(b);
        }
        let Some(c) = self.current() else {
            return;
        };
        let scales = available_scales(c.width, c.height);
        let active = scale_index(&scales, &c);
        for (i, preset) in scales.into_iter().enumerate() {
            let shown = clean_scale(preset.parse().unwrap_or(1.0), c.width, c.height)
                .unwrap_or_else(|| preset.to_string());
            let name = c.name.clone();
            let b = self.pill(&format!("{shown}x"), active == Some(i), Spot::Scale(i), move |me| {
                me.set_scale(&name, preset)
            });
            self.scale_pills.pack_start(&b, true, true, 0);
        }
        let current = format!("{}x{}", c.width, c.height);
        let ress = resolution_options(&c);
        if ress.len() > 1 {
            for (i, res) in ress.into_iter().enumerate() {
                let name = c.name.clone();
                let r = res.clone();
                let b = self.pill(&resolution_label(&res), res == current, Spot::Resolution(i), move |me| {
                    me.set_mode(&name, &r)
                });
                self.res_pills.pack_start(&b, true, true, 0);
            }
        }
        for (i, (whole, rate)) in refresh_options(&c).into_iter().enumerate() {
            let name = c.name.clone();
            let mode = format!("{current}@{rate}");
            let b = self.pill(
                &whole.to_string(),
                c.refresh.round() as i64 == whole,
                Spot::Refresh(i),
                move |me| me.set_mode(&name, &mode),
            );
            self.rate_pills.pack_start(&b, true, true, 0);
        }
        for b in [&self.scale_pills, &self.res_pills, &self.rate_pills] {
            b.show_all();
        }
    }

    /// Mirror | Extend: words, the current one in the accent (MirrorLink).
    fn build_mirror_links(self: &Rc<Self>) {
        clear(&self.mirror_links);
        let mirroring = self.mirror_shown();
        for (i, (word, mirror)) in [("Mirror", true), ("Extend", false)].into_iter().enumerate() {
            let ev = gtk::EventBox::new();
            ev.set_visible_window(false);
            let l = label(word, &["om-caption", "om-link"]);
            if mirroring == mirror {
                l.style_context().add_class("om-link-current");
            }
            ev.add(&l);
            pointer(&ev);
            self.hover(&ev.clone().upcast(), Spot::Mirror(i));
            let weak = Rc::downgrade(self);
            ev.connect_button_press_event(move |_, _| {
                if let Some(me) = weak.upgrade() {
                    me.set_mirror(mirror);
                }
                glib::Propagation::Stop
            });
            self.mirror_links.pack_start(&ev, false, false, 0);
        }
        self.mirror_links.show_all();
    }

    fn set_cursor(&self, c: Option<Spot>) {
        if self.cursor.replace(c) != c {
            self.paint_cursor();
        }
    }

    fn paint_cursor(&self) {
        let c = self.cursor.get();
        let mark = |w: &gtk::Widget, class: &str, on: bool| {
            let target = w
                .clone()
                .downcast::<gtk::EventBox>()
                .ok()
                .and_then(|e| e.child())
                .unwrap_or_else(|| w.clone());
            let ctx = target.style_context();
            if on {
                ctx.add_class(class)
            } else {
                ctx.remove_class(class)
            }
        };
        mark(&self.bright_row.clone().upcast(), "om-cursor", c == Some(Spot::Brightness));
        mark(&self.text_row.clone().upcast(), "om-cursor", c == Some(Spot::Text));
        for (pills, f) in [
            (&self.scale_pills, Spot::Scale as fn(usize) -> Spot),
            (&self.res_pills, Spot::Resolution),
            (&self.rate_pills, Spot::Refresh),
        ] {
            for (i, w) in pills.children().iter().enumerate() {
                mark(w, "om-cursor", c == Some(f(i)));
            }
        }
        for (i, w) in self.picker.children().iter().enumerate() {
            mark(w, "om-pick-hot", c == Some(Spot::Picker(i)));
        }
        for (i, w) in self.mirror_links.children().iter().enumerate() {
            mark(w, "om-link-hot", c == Some(Spot::Mirror(i)));
        }
        self.hint.set_opacity(
            if self.map_hot.get() || c == Some(Spot::Layout) {
                1.0
            } else {
                0.0
            },
        );
        self.map.queue_draw();
    }

    // ------------------------------------------------------------- map --

    /// LayoutMap's scale: the screens at most 80% of the width and 100px tall.
    fn map_geometry(&self, width: f64) -> (f64, f64, f64, (i64, i64, i64, i64), i64) {
        let rects = self.shown_rects();
        let b = bounds(&rects);
        let ratio = (width * 0.8 / b.2 as f64).min(100.0 / b.3 as f64);
        let d = self.data.borrow();
        let depth = rects
            .iter()
            .map(|r| d.mirrored_by(&r.name).len() as i64)
            .max()
            .unwrap_or(0);
        let height = b.3 as f64 * ratio + depth as f64 * 6.0;
        let off_x = (width - b.2 as f64 * ratio - depth as f64 * 6.0) / 2.0;
        let off_y = (height - b.3 as f64 * ratio + depth as f64 * 6.0) / 2.0;
        (ratio, off_x, off_y, b, depth)
    }

    fn size_map(&self) {
        // Width is the panel's content less 12px; height follows from it.
        let width = 380.0 - 12.0;
        let (ratio, _, _, b, depth) = self.map_geometry(width);
        let h = (b.3 as f64 * ratio + depth as f64 * 6.0).ceil() as i32;
        self.map.set_size_request(-1, h.max(20));
    }

    /// The rect under a point of the map, and that rect's top-left on it.
    fn rect_at(&self, x: f64, y: f64) -> Option<(Rect, f64, f64)> {
        let width = self.map.allocated_width() as f64;
        let (ratio, ox, oy, b, _) = self.map_geometry(width);
        self.shown_rects().into_iter().find_map(|r| {
            let rx = ox + (r.x - b.0) as f64 * ratio;
            let ry = oy + (r.y - b.1) as f64 * ratio;
            let (rw, rh) = ((r.w as f64 * ratio - 2.0).max(4.0), (r.h as f64 * ratio - 2.0).max(4.0));
            (x >= rx && x < rx + rw && y >= ry && y < ry + rh).then_some((r, rx, ry))
        })
    }

    fn wire_map(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.map.connect_draw(move |w, cr| {
            if let Some(me) = weak.upgrade() {
                me.draw_map(w, cr);
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        self.map.connect_button_press_event(move |_, e| {
            let Some(me) = weak.upgrade() else {
                return glib::Propagation::Stop;
            };
            let (x, y) = e.position();
            let Some((r, _, _)) = me.rect_at(x, y) else {
                return glib::Propagation::Stop;
            };
            if e.button() == 3 {
                let (mx, my) = me
                    .map
                    .translate_coordinates(&me.outer, x as i32, y as i32)
                    .unwrap_or((0, 0));
                me.open_rotate_menu(&r.name, mx, my);
            } else if e.button() == 1 {
                *me.drag.borrow_mut() = Some(Drag {
                    name: r.name.clone(),
                    press: (x, y),
                    now: (x, y),
                });
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        self.map.connect_motion_notify_event(move |w, e| {
            if let Some(me) = weak.upgrade() {
                let can_drag = me.layout_movable() && me.pending_rects.borrow().is_none();
                if let Some(d) = me.drag.borrow_mut().as_mut() {
                    if can_drag {
                        d.now = e.position();
                    }
                }
                let over = me.rect_at(e.position().0, e.position().1).is_some();
                let name = match (over, can_drag, me.drag.borrow().is_some()) {
                    (_, true, true) => "grabbing",
                    (true, true, false) => "grab",
                    (true, false, _) => "pointer",
                    _ => "default",
                };
                if let Some(win) = w.window() {
                    win.set_cursor(gdk::Cursor::from_name(&w.display(), name).as_ref());
                }
                w.queue_draw();
            }
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(self);
        self.map.connect_button_release_event(move |w, e| {
            let Some(me) = weak.upgrade() else {
                return glib::Propagation::Stop;
            };
            if e.button() != 1 {
                return glib::Propagation::Stop;
            }
            let Some(d) = me.drag.borrow_mut().take() else {
                return glib::Propagation::Stop;
            };
            let moved = (d.now.0 - d.press.0).abs() + (d.now.1 - d.press.1).abs() > 3.0;
            if moved {
                let width = w.allocated_width() as f64;
                let (ratio, ox, oy, b, _) = me.map_geometry(width);
                if let Some(r) = me.shown_rects().into_iter().find(|r| r.name == d.name) {
                    let rx = ox + (r.x - b.0) as f64 * ratio + d.now.0 - d.press.0;
                    let ry = oy + (r.y - b.1) as f64 * ratio + d.now.1 - d.press.1;
                    let x = b.0 as f64 + (rx - ox) / ratio;
                    let y = b.1 as f64 + (ry - oy) / ratio;
                    let rects = me.data.borrow().rects();
                    if let Some(next) = drop_display(&rects, &d.name, x, y, 8.0 / ratio) {
                        me.apply_layout(next);
                    }
                }
            } else {
                me.select(&d.name);
            }
            w.queue_draw();
            glib::Propagation::Stop
        });
        for hot in [true, false] {
            let weak = Rc::downgrade(self);
            let f = move |_: &gtk::DrawingArea, _: &gdk::EventCrossing| {
                if let Some(me) = weak.upgrade() {
                    me.map_hot.set(hot);
                    if hot && me.layout_movable() {
                        me.set_cursor(Some(Spot::Layout));
                    } else {
                        me.paint_cursor();
                    }
                }
                glib::Propagation::Proceed
            };
            if hot {
                self.map.connect_enter_notify_event(f);
            } else {
                self.map.connect_leave_notify_event(f);
            }
        }
    }

    fn draw_map(&self, w: &gtk::DrawingArea, cr: &cairo::Context) {
        let fg = super::fg_rgb();
        let bg = super::bg_rgb();
        let accent = super::accent_rgb();
        let width = w.allocated_width() as f64;
        let (ratio, ox, oy, b, _) = self.map_geometry(width);
        let current = self.current().map(|c| c.name).unwrap_or_default();
        let movable = self.layout_movable();
        let cursor_here = self.cursor.get() == Some(Spot::Layout);
        let drag = self.drag.borrow().clone();
        let dim = (fg.0 / 1.6, fg.1 / 1.6, fg.2 / 1.6);
        let layout = pangocairo::functions::create_layout(cr);
        let d = self.data.borrow();
        let mut rects = self.shown_rects();
        // The one being dragged on top.
        if let Some(dr) = &drag {
            rects.sort_by_key(|r| r.name == dr.name);
        }
        for r in &rects {
            let (dx, dy) = match &drag {
                Some(dr) if dr.name == r.name => (dr.now.0 - dr.press.0, dr.now.1 - dr.press.1),
                _ => (0.0, 0.0),
            };
            let x = (ox + (r.x - b.0) as f64 * ratio + dx).round();
            let y = (oy + (r.y - b.1) as f64 * ratio + dy).round();
            let rw = (r.w as f64 * ratio - 2.0).max(4.0).round();
            let rh = (r.h as f64 * ratio - 2.0).max(4.0).round();
            let is_current = movable && r.name == current;
            let mirrors = d.mirrored_by(&r.name);
            // Screens mirroring this one, stacked up and to the right behind it.
            for (i, _) in mirrors.iter().enumerate().rev() {
                let off = (i + 1) as f64 * 6.0;
                cr.set_source_rgb(bg.0, bg.1, bg.2);
                cr.rectangle(x + off, y - off, rw, rh);
                let _ = cr.fill();
                cr.set_source_rgba(fg.0, fg.1, fg.2, 0.08);
                cr.rectangle(x + off, y - off, rw, rh);
                let _ = cr.fill();
                cr.set_source_rgb(dim.0, dim.1, dim.2);
                cr.set_line_width(1.0);
                cr.rectangle(x + off + 0.5, y - off + 0.5, rw - 1.0, rh - 1.0);
                let _ = cr.stroke();
            }
            cr.set_source_rgb(bg.0, bg.1, bg.2);
            cr.rectangle(x, y, rw, rh);
            let _ = cr.fill();
            cr.set_source_rgba(fg.0, fg.1, fg.2, if is_current { 0.18 } else { 0.08 });
            cr.rectangle(x, y, rw, rh);
            let _ = cr.fill();
            let line = if is_current && cursor_here { 2.0 } else { 1.0 };
            if is_current {
                cr.set_source_rgb(accent.0, accent.1, accent.2);
            } else {
                cr.set_source_rgb(dim.0, dim.1, dim.2);
            }
            cr.set_line_width(line);
            cr.rectangle(x + line / 2.0, y + line / 2.0, rw - line, rh - line);
            let _ = cr.stroke();
            // Its name (and its mirrors'), centred, 10px, bold when shown.
            let text = std::iter::once(r.name.clone())
                .chain(mirrors)
                .collect::<Vec<_>>()
                .join(" + ");
            let mut font = pango::FontDescription::from_string(&super::font_family());
            font.set_absolute_size(10.0 * pango::SCALE as f64);
            if is_current {
                font.set_weight(pango::Weight::Bold);
            }
            layout.set_font_description(Some(&font));
            layout.set_text(&text);
            layout.set_width(((rw - 6.0).max(1.0) * pango::SCALE as f64) as i32);
            layout.set_ellipsize(pango::EllipsizeMode::End);
            layout.set_alignment(pango::Alignment::Center);
            let (_, logical) = layout.pixel_extents();
            cr.set_source_rgb(fg.0, fg.1, fg.2);
            cr.move_to(x + 3.0, y + ((rh - logical.height() as f64) / 2.0).round());
            pangocairo::functions::show_layout(cr, &layout);
        }
    }

    // ---------------------------------------------------- rotate menu --

    fn wire_rotate_menu(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.rotate_catcher.connect_button_press_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                me.close_rotate_menu();
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        self.outer.connect_get_child_position(move |outer, child| {
            let me = weak.upgrade()?;
            if child == me.rotate_catcher.upcast_ref::<gtk::Widget>() {
                let a = outer.allocation();
                return Some(gdk::Rectangle::new(0, 0, a.width(), a.height()));
            }
            if child != me.rotate_menu.upcast_ref::<gtk::Widget>() {
                return None;
            }
            let (_, nat) = me.rotate_menu.preferred_size();
            let a = outer.allocation();
            let (x, y) = me.rotate_at.get();
            Some(gdk::Rectangle::new(
                x.min(a.width() - nat.width).max(0),
                y.min(a.height() - nat.height).max(0),
                nat.width,
                nat.height,
            ))
        });
    }

    fn open_rotate_menu(self: &Rc<Self>, name: &str, x: i32, y: i32) {
        *self.rotate_for.borrow_mut() = name.to_string();
        self.rotate_at.set((x, y));
        clear(&self.rotate_menu);
        let transform = self
            .data
            .borrow()
            .screens
            .iter()
            .find(|s| s.name == name)
            .map_or(0, |s| s.transform % 4);
        for (t, text) in [(0, "Normal"), (1, "90°"), (2, "180°"), (3, "270°")] {
            let row = gtk::Button::new();
            row.style_context().add_class("om-menu-row");
            let inner = hbox(8);
            let l = label(text, &["om-body-small"]);
            inner.pack_start(&l, true, true, 0);
            inner.pack_end(
                &label(if t == transform { "\u{f012c}" } else { "" }, &["om-body-small"]),
                false,
                false,
                0,
            );
            row.add(&inner);
            pointer(&row);
            let weak = Rc::downgrade(self);
            let n = name.to_string();
            row.connect_clicked(move |_| {
                if let Some(me) = weak.upgrade() {
                    me.close_rotate_menu();
                    me.set_rotation(&n, t);
                }
            });
            self.rotate_menu.pack_start(&row, false, false, 0);
        }
        super::reveal(&self.rotate_catcher, true);
        super::reveal(&self.rotate_menu, true);
        self.outer.queue_resize();
    }

    fn close_rotate_menu(&self) {
        super::reveal(&self.rotate_menu, false);
        super::reveal(&self.rotate_catcher, false);
    }

    // --------------------------------------------------------- actions --

    fn run_display(self: &Rc<Self>, args: Vec<String>, what: &'static str) {
        let weak = Rc::downgrade(self);
        background(
            move || {
                let a: Vec<&str> = args.iter().map(String::as_str).collect();
                run_text(&display_bin(), &a, Duration::from_secs(15))
            },
            move |(ok, text)| {
                if !ok {
                    sys::spawn("notify-send", &["-a", "Display", what, &text]);
                }
                if let Some(me) = weak.upgrade() {
                    me.refresh();
                }
            },
        );
    }

    fn set_scale(self: &Rc<Self>, name: &str, preset: &str) {
        let Some(s) = self.data.borrow().screens.iter().find(|s| s.name == name).cloned() else {
            return;
        };
        let value = clean_scale(preset.parse().unwrap_or(1.0), s.width, s.height)
            .unwrap_or_else(|| preset.to_string());
        self.run_display(
            vec!["set".into(), name.into(), "scale".into(), value],
            "Couldn't change the scale",
        );
    }

    /// A resolution ("2560x1440") or a mode with its rate ("2560x1440@143.97").
    fn set_mode(self: &Rc<Self>, name: &str, mode: &str) {
        let mode = if mode.contains('@') {
            mode.to_string()
        } else {
            // The resolution at its fastest rate.
            let best = self
                .data
                .borrow()
                .screens
                .iter()
                .find(|s| s.name == name)
                .and_then(|s| {
                    s.modes
                        .iter()
                        .filter(|m| m.starts_with(&format!("{mode}@")))
                        .filter_map(|m| m.split_once('@').map(|(_, r)| r.trim_end_matches("Hz").to_string()))
                        .filter_map(|r| r.parse::<f64>().ok())
                        .fold(None, |a: Option<f64>, r| Some(a.map_or(r, |a| a.max(r))))
                });
            match best {
                Some(r) => format!("{mode}@{}", normalize(r)),
                None => mode.to_string(),
            }
        };
        self.run_display(
            vec!["set".into(), name.into(), "mode".into(), mode],
            "Couldn't change the resolution",
        );
    }

    fn set_rotation(self: &Rc<Self>, name: &str, transform: i64) {
        self.run_display(
            vec!["set".into(), name.into(), "transform".into(), transform.to_string()],
            "Couldn't rotate the screen",
        );
    }

    fn set_mirror(self: &Rc<Self>, on: bool) {
        if on == self.mirror_shown() {
            return;
        }
        self.pending_mirror.set(Some(on));
        self.build_mirror_links();
        self.run_display(
            vec!["mirror".into(), if on { "on" } else { "off" }.into()],
            "Couldn't switch mirroring",
        );
        // Never hold a switch that didn't happen (Omarchy's 6 s settle).
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_secs(6), move || {
            if let Some(me) = weak.upgrade() {
                if me.pending_mirror.take().is_some() {
                    me.build_mirror_links();
                    me.map.queue_draw();
                }
            }
        });
    }

    fn apply_layout(self: &Rc<Self>, rects: Vec<Rect>) {
        if same_layout(&rects, &normalize_layout(&self.data.borrow().rects())) {
            return;
        }
        let mut args = vec!["layout".to_string()];
        args.extend(rects.iter().map(|r| format!("{}={}x{}", r.name, r.x, r.y)));
        *self.pending_rects.borrow_mut() = Some(rects);
        self.size_map();
        self.map.queue_draw();
        self.run_display(args, "Couldn't move the screen");
        // Back to what's real if the move never shows up.
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_secs(6), move || {
            if let Some(me) = weak.upgrade() {
                if me.pending_rects.take().is_some() {
                    me.size_map();
                    me.map.queue_draw();
                }
            }
        });
    }

    fn place_shown(self: &Rc<Self>, side: &str) {
        let Some(c) = self.current() else {
            return;
        };
        if !self.layout_movable() {
            return;
        }
        let rects = self.data.borrow().rects();
        if let Some(next) = place_display(&rects, &c.name, side) {
            self.apply_layout(next);
        }
    }

    /// While dragging: the number follows, the backlight after 180 ms.
    fn preview_brightness(self: &Rc<Self>, b: i64) {
        self.bright_pct.set_text(&format!("{b}%"));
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
        let level = format!("{b}%");
        sys::spawn("brightnessctl", &["-q", "-c", "backlight", "set", &level]);
    }

    /// Text size changes queue: a quick run of them ends on the last
    /// (Omarchy 4.6's pendingTextSize), and the slider keeps it meanwhile.
    fn set_text_size(self: &Rc<Self>, stop: usize) {
        let stop = stop.min(TEXT_STOPS.len() - 1);
        let busy = self.pending_text.get().is_some();
        self.pending_text.set(Some(stop));
        self.text.set(stop as f64);
        self.text_px.set_text(&format!("{}px", TEXT_STOPS[stop]));
        if busy {
            return; // the change in flight picks this one up when it's done
        }
        self.apply_text_size(stop);
    }

    fn apply_text_size(self: &Rc<Self>, stop: usize) {
        let px = TEXT_STOPS[stop].to_string();
        let weak = Rc::downgrade(self);
        background(
            move || run_text(&display_bin(), &["text", &px], Duration::from_secs(15)),
            move |_| {
                if let Some(me) = weak.upgrade() {
                    match me.pending_text.get() {
                        Some(next) if next != stop => me.apply_text_size(next),
                        _ => me.refresh(),
                    }
                }
            },
        );
    }

    // -------------------------------------------------------- keyboard --

    /// Cursor stops by section, top to bottom (Omarchy's visibleSections).
    fn sections(&self) -> Vec<Vec<Spot>> {
        let mut s = Vec::new();
        let screens = self.data.borrow().enabled().len();
        if screens > 1 {
            s.push((0..screens).map(Spot::Picker).collect());
        }
        if self.brightness_shown().is_some() {
            s.push(vec![Spot::Brightness]);
        }
        s.push(vec![Spot::Text]);
        for (pills, f) in [
            (&self.scale_pills, Spot::Scale as fn(usize) -> Spot),
            (&self.res_pills, Spot::Resolution),
            (&self.rate_pills, Spot::Refresh),
        ] {
            let n = pills.children().len();
            if n > 0 && pills.parent().is_some_and(|p| p.is_visible()) {
                s.push((0..n).map(f).collect());
            }
        }
        if self.mirror_links.is_visible() {
            s.push(vec![Spot::Mirror(0), Spot::Mirror(1)]);
        }
        if self.layout_movable() {
            s.push(vec![Spot::Layout]);
        }
        s
    }
}

impl Panel for Display {
    fn root(&self) -> gtk::Widget {
        self.outer.clone().upcast()
    }
    fn width(&self) -> i32 {
        380
    }
    fn padding(&self) -> u32 {
        OM_PADDING
    }
    /// Up and down between sections, left and right within one (or turn a
    /// slider); Return picks; r rotates the shown screen; ctrl+arrows move it.
    fn on_key(self: Rc<Self>, event: &gdk::EventKey) -> bool {
        use gdk::keys::constants as k;
        let key = event.keyval();
        if self.rotate_menu.is_visible() {
            if key == k::Escape {
                self.close_rotate_menu();
                return true;
            }
            return false;
        }
        if event.state().contains(gdk::ModifierType::CONTROL_MASK) {
            let side = if key == k::Left {
                "left"
            } else if key == k::Right {
                "right"
            } else if key == k::Up {
                "above"
            } else if key == k::Down {
                "below"
            } else {
                ""
            };
            if !side.is_empty() {
                self.place_shown(side);
                return true;
            }
        }
        if key == k::r || key == k::R {
            if let Some(c) = self.current() {
                let (x, y) = self
                    .map
                    .translate_coordinates(&self.outer, self.map.allocated_width() / 2, self.map.allocated_height() / 2)
                    .filter(|_| self.map.is_visible())
                    .unwrap_or((self.outer.allocated_width() / 2, 60));
                self.open_rotate_menu(&c.name, x, y);
                return true;
            }
        }
        let sections = self.sections();
        let at = self
            .cursor
            .get()
            .and_then(|c| sections.iter().position(|s| s.iter().any(|x| x.section() == c.section())));
        if key == k::Up || key == k::Down {
            let next = match at {
                None => sections
                    .iter()
                    .position(|s| matches!(s[0], Spot::Brightness | Spot::Scale(_)))
                    .unwrap_or(0),
                Some(i) if key == k::Up => i.saturating_sub(1),
                Some(i) => (i + 1).min(sections.len().saturating_sub(1)),
            };
            let spot = sections.get(next).and_then(|s| {
                // Land on the active pill or the shown screen where there is one.
                let cur = self.current().map(|c| c.name).unwrap_or_default();
                let names: Vec<String> = self.data.borrow().enabled().iter().map(|s| s.name.clone()).collect();
                s.iter()
                    .copied()
                    .find(|x| match x {
                        Spot::Picker(i) => names.get(*i) == Some(&cur),
                        Spot::Mirror(i) => (*i == 0) == self.mirror_shown(),
                        _ => false,
                    })
                    .or_else(|| s.first().copied())
            });
            self.set_cursor(spot);
            return true;
        }
        let Some(spot) = self.cursor.get() else {
            return false;
        };
        let right = key == k::Right;
        if key == k::Left || right {
            let step: i64 = if right { 1 } else { -1 };
            match spot {
                Spot::Brightness => {
                    let b = self.data.borrow().brightness.unwrap_or(50);
                    self.set_brightness(b + step * 5);
                }
                Spot::Text => {
                    let now = self.text.value.get().round() as i64;
                    let next = (now + step).clamp(0, TEXT_STOPS.len() as i64 - 1);
                    self.set_text_size(next as usize);
                }
                Spot::Picker(i) => {
                    let names: Vec<String> =
                        self.data.borrow().enabled().iter().map(|s| s.name.clone()).collect();
                    let next = (i as i64 + step).clamp(0, names.len() as i64 - 1) as usize;
                    if let Some(n) = names.get(next) {
                        self.select(n);
                        self.set_cursor(Some(Spot::Picker(next)));
                    }
                }
                other => {
                    if let Some(section) = sections.iter().find(|s| s.contains(&other)) {
                        let i = section.iter().position(|x| *x == other).unwrap_or(0) as i64;
                        let next = (i + step).clamp(0, section.len() as i64 - 1) as usize;
                        self.set_cursor(Some(section[next]));
                    }
                }
            }
            return true;
        }
        if key == k::Return || key == k::KP_Enter || key == k::space {
            let pick = |pills: &gtk::Box, i: usize| {
                if let Some(b) = pills.children().get(i).and_then(|w| w.clone().downcast::<gtk::Button>().ok()) {
                    b.clicked();
                }
            };
            match spot {
                Spot::Scale(i) => pick(&self.scale_pills, i),
                Spot::Resolution(i) => pick(&self.res_pills, i),
                Spot::Refresh(i) => pick(&self.rate_pills, i),
                Spot::Mirror(i) => self.set_mirror(i == 0),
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

    fn screen(name: &str, w: i64, h: i64, modes: &[&str]) -> Screen {
        Screen {
            name: name.into(),
            internal: name.starts_with("eDP"),
            enabled: true,
            width: w,
            height: h,
            scale: "1".into(),
            modes: modes.iter().map(|m| m.to_string()).collect(),
            ..Screen::default()
        }
    }

    #[test]
    fn scales_like_omarchy() {
        assert_eq!(clean_scale(1.25, 1920, 1080).as_deref(), Some("1.25"));
        assert_eq!(clean_scale(1.25, 1366, 768).as_deref(), Some("2"));
        assert_eq!(
            available_scales(1920, 1080),
            ["1", "1.25", "1.6", "2", "3", "4"]
        );
        assert_eq!(nearest(&TEXT_STOPS, 13), 3);
        assert_eq!(normalize(1.2500001), "1.25");
    }

    #[test]
    fn modes_like_omarchy() {
        let s = screen(
            "DP-1",
            2560,
            1440,
            &[
                "2560x1440@143.97Hz",
                "2560x1440@120.00Hz",
                "2560x1440@59.95Hz",
                "1920x1080@60.00Hz",
                "1280x720@60.00Hz",
            ],
        );
        assert_eq!(resolution_options(&s), ["1920x1080", "2560x1440"]);
        assert_eq!(resolution_label("2560x1440"), "1440p");
        assert_eq!(resolution_label("5120x2160"), "5K2K");
        let rates: Vec<i64> = refresh_options(&s).iter().map(|r| r.0).collect();
        assert_eq!(rates, [60, 120, 144]);
        // A 60 Hz laptop panel offers no choice.
        let lap = screen("eDP-1", 1920, 1080, &["1920x1080@60.00Hz", "1920x1080@48.00Hz"]);
        assert!(refresh_options(&lap).is_empty());
        assert_eq!(resolution_options(&lap), ["1920x1080"]);
        assert_eq!(pixel_density(1920, 1080, 340.0, 190.0), 144);
    }

    #[test]
    fn layout_snaps_beside() {
        let rects = vec![
            Rect { name: "eDP-1".into(), x: 0, y: 0, w: 1536, h: 864 },
            Rect { name: "DP-1".into(), x: 1536, y: 0, w: 2560, h: 1440 },
        ];
        // Dragged to the left of the laptop: DP-1 lands against its left edge.
        let next = drop_display(&rects, "DP-1", -2600.0, 0.0, 50.0).unwrap();
        let dp = next.iter().find(|r| r.name == "DP-1").unwrap();
        let ed = next.iter().find(|r| r.name == "eDP-1").unwrap();
        assert_eq!(dp.x + dp.w, ed.x);
        assert_eq!((dp.x, dp.y), (0, 0));
        // Placed above, centred.
        let above = place_display(&rects, "DP-1", "above").unwrap();
        let dp = above.iter().find(|r| r.name == "DP-1").unwrap();
        let ed = above.iter().find(|r| r.name == "eDP-1").unwrap();
        assert_eq!(dp.y + dp.h, ed.y);
    }
}
