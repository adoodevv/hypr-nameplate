//! Omarchy 4.5's audio panel (plugins/panels/audio): the speaker over the
//! volume's mood name with a switch that mutes everything; OUTPUT with its
//! slider and devices; INPUT with its slider, a live level meter and devices;
//! SOURCES with a row and slider for each app playing sound.
//!
//! Omarchy reads PipeWire through Quickshell; this reads the same nodes from
//! pactl's JSON (pipewire-pulse) once a second while open, and the level meter
//! from parec. Outputs with every port unplugged are left out, as
//! omarchy-audio-sink-availability does, and choosing one moves the playing
//! apps to it, as omarchy-audio-output-set-default does.

use super::slider::Slider;
use super::{background, clear, hbox, label, still_inside, vbox, Panel, OM_PADDING};
use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use nameplate::json::{self, Value};
use std::cell::{Cell, RefCell};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// After the panel changes a volume, how long to leave the readings alone.
const HANDS_OFF: Duration = Duration::from_millis(1500);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    pub index: u32,
    pub name: String,
    pub label: String,
    pub glyph: &'static str,
    pub volume: f64,
    pub muted: bool,
    pub headphones: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stream {
    pub index: u32,
    pub label: String,
    pub volume: f64,
    pub muted: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub sinks: Vec<Device>,
    pub sources: Vec<Device>,
    pub streams: Vec<Stream>,
    pub sink: String,
    pub source: String,
}

impl State {
    fn sink(&self) -> Option<&Device> {
        self.sinks.iter().find(|d| d.name == self.sink)
    }
    fn source(&self) -> Option<&Device> {
        self.sources.iter().find(|d| d.name == self.source)
    }
    /// Omarchy's anyAudible: the switch reads on while anything can be heard.
    fn any_audible(&self) -> bool {
        self.sink().is_some_and(|d| !d.muted) || self.source().is_some_and(|d| !d.muted)
    }
}

/// Model.outputVolumeName.
fn volume_name(volume: f64, muted: bool) -> &'static str {
    if muted {
        return "Muted";
    }
    match (volume * 100.0).round() as i64 {
        0 => "Silenced",
        p if p >= 100 => "Concert hall",
        p if p >= 85 => "Party mode",
        p if p >= 70 => "Cranked up",
        p if p >= 50 => "Steady groove",
        p if p >= 30 => "Easy listening",
        p if p >= 15 => "Murmur",
        _ => "Whisper",
    }
}

/// outputIcon: the old Waybar speaker glyphs, headphones when they're the output.
fn output_icon(sink: Option<&Device>) -> &'static str {
    let Some(d) = sink else {
        return "";
    };
    if d.headphones {
        return "\u{f02cb}";
    }
    if d.muted {
        return "\u{eee8}";
    }
    match d.volume {
        v if v >= 0.67 => "\u{f028}",
        v if v >= 0.34 => "\u{f027}",
        v if v > 0.0 => "\u{f026}",
        _ => "\u{eee8}",
    }
}

/// Model.friendlyDeviceLabel.
fn friendly(text: &str) -> String {
    let mut s = text.trim().to_string();
    for prefix in ["sof-soundwire ", "built-in audio ", "builtin audio "] {
        if s.to_lowercase().starts_with(prefix) {
            s = s[prefix.len()..].to_string();
        }
    }
    for suffix in [" output", " input"] {
        if s.to_lowercase().ends_with(suffix) {
            s.truncate(s.len() - suffix.len());
        }
    }
    s.replace("Microphones", "Microphone")
}

fn prop<'a>(node: &'a Value, key: &str) -> &'a str {
    node.get("properties").map_or("", |p| p.str_of(key))
}

/// The loudest channel, 0..1 (pactl's "62%").
fn volume_of(node: &Value) -> f64 {
    let Some(Value::Object(channels)) = node.get("volume") else {
        return 0.0;
    };
    channels
        .values()
        .filter_map(|c| {
            c.str_of("value_percent")
                .trim_end_matches('%')
                .trim()
                .parse::<f64>()
                .ok()
        })
        .fold(0.0, f64::max)
        / 100.0
}

/// Model.nodeLabel: the nickname, else the description, made friendlier.
fn device_label(node: &Value) -> String {
    let nick = [
        prop(node, "node.nick"),
        prop(node, "device.profile.description"),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .map(friendly)
    .unwrap_or_default();
    if !nick.is_empty() {
        return nick;
    }
    let d = friendly(node.str_of("description"));
    if d.is_empty() {
        let n = node.str_of("name");
        if n.is_empty() {
            "Unknown".into()
        } else {
            n.to_string()
        }
    } else {
        d
    }
}

fn blob(node: &Value, keys: &[&str]) -> String {
    let mut parts = vec![node.str_of("name"), node.str_of("description")];
    parts.extend(keys.iter().map(|k| prop(node, k)));
    parts.join(" ").to_lowercase()
}

fn is_headphones(node: &Value) -> bool {
    let b = blob(
        node,
        &["device.icon_name", "device.product.name", "node.nick"],
    );
    ["headphone", "headset", "earbud", "earphone", "airpod"]
        .iter()
        .any(|w| b.contains(w))
}

/// Model.sinkGlyph and sourceGlyph.
fn sink_glyph(node: &Value) -> &'static str {
    if is_headphones(node) {
        return "\u{f02cb}";
    }
    let b = blob(node, &["device.icon_name", "device.product.name"]);
    if b.contains("bluetooth") || b.contains("bluez") {
        "\u{f00af}"
    } else if b.contains("hdmi") || b.contains("display") {
        "\u{f0379}"
    } else {
        "\u{f04c3}"
    }
}

fn source_glyph(node: &Value) -> &'static str {
    let b = blob(node, &["device.icon_name"]);
    if b.contains("headset") {
        "\u{f02cb}"
    } else if b.contains("bluetooth") || b.contains("bluez") {
        "\u{f00af}"
    } else if b.contains("webcam") || b.contains("camera") {
        "\u{f0100}"
    } else {
        "\u{f036c}"
    }
}

/// omarchy-audio-sink-availability: a device whose ports are all unplugged
/// is left out (one with no ports at all stays).
fn available(node: &Value) -> bool {
    let ports = node.get("ports").map(Value::as_array).unwrap_or(&[]);
    ports.is_empty()
        || ports
            .iter()
            .any(|p| p.str_of("availability") != "not available")
}

fn device(node: &Value, glyph: &'static str) -> Device {
    Device {
        index: node.get("index").and_then(Value::as_f64).unwrap_or(0.0) as u32,
        name: node.str_of("name").to_string(),
        label: device_label(node),
        glyph,
        volume: volume_of(node),
        muted: node.get("mute").and_then(Value::as_bool).unwrap_or(false),
        headphones: is_headphones(node),
    }
}

/// Model.rawStreamLabel and friendlyStreamLabel (Spotify plays as "audio-src").
fn stream_label(node: &Value) -> String {
    let raw = [
        prop(node, "application.name"),
        prop(node, "media.name"),
        prop(node, "node.name"),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or("")
    .trim()
    .to_string();
    match raw.to_lowercase().as_str() {
        "" => "Stream".into(),
        "spotify" | "audio-src" => "Spotify".into(),
        _ => raw,
    }
}

pub fn parse_state(sinks: &str, sources: &str, inputs: &str, sink: &str, source: &str) -> State {
    let list = |t: &str| {
        json::parse(t)
            .map(|v| v.as_array().to_vec())
            .unwrap_or_default()
    };
    let sinks: Vec<Device> = list(sinks)
        .iter()
        .filter(|n| available(n) || n.str_of("name") == sink)
        .map(|n| device(n, sink_glyph(n)))
        .collect();
    let sources: Vec<Device> = list(sources)
        .iter()
        .filter(|n| {
            let name = n.str_of("name");
            !name.ends_with(".monitor")
                && prop(n, "device.class") != "monitor"
                && (available(n) || name == source)
        })
        .map(|n| device(n, source_glyph(n)))
        .collect();
    let streams = list(inputs)
        .iter()
        .filter(|n| !prop(n, "node.name").starts_with("omarchy_speaker_tuning"))
        .map(|n| Stream {
            index: n.get("index").and_then(Value::as_f64).unwrap_or(0.0) as u32,
            label: stream_label(n),
            volume: volume_of(n),
            muted: n.get("mute").and_then(Value::as_bool).unwrap_or(false),
        })
        .collect();
    State {
        sinks,
        sources,
        streams,
        sink: sink.trim().to_string(),
        source: source.trim().to_string(),
    }
}

fn pactl(args: &[&str]) -> String {
    match super::run("pactl", args, None, Duration::from_secs(3)) {
        super::Ran::Ok(o) => String::from_utf8_lossy(&o).into_owned(),
        _ => String::new(),
    }
}

pub fn read_state() -> State {
    parse_state(
        &pactl(&["-f", "json", "list", "sinks"]),
        &pactl(&["-f", "json", "list", "sources"]),
        &pactl(&["-f", "json", "list", "sink-inputs"]),
        &pactl(&["get-default-sink"]),
        &pactl(&["get-default-source"]),
    )
}

fn spawn_pactl(args: &[&str]) {
    let _ = Command::new("pactl")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|mut c| std::thread::spawn(move || c.wait()));
}

fn percent(v: f64) -> String {
    format!("{}%", (v * 100.0).round() as i64)
}

/// The live level of the default input, from parec (Omarchy's PwNodePeakMonitor).
struct Meter {
    child: Child,
    peak: Arc<AtomicU32>,
}

impl Meter {
    fn start(source: &str) -> Option<Meter> {
        let mut child = Command::new("parec")
            .args([
                "--raw",
                "--format=s16le",
                "--channels=1",
                "--rate=8000",
                "--latency-msec=30",
                "-d",
                source,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut out = child.stdout.take()?;
        let peak = Arc::new(AtomicU32::new(0));
        let p = peak.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 400]; // 25ms at 8kHz
            while let Ok(n) = out.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let loudest = buf[..n - n % 2]
                    .chunks_exact(2)
                    .map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs())
                    .max()
                    .unwrap_or(0);
                p.store((loudest as f32 / 32768.0).to_bits(), Ordering::Relaxed);
            }
        });
        Some(Meter { child, peak })
    }

    fn peak(&self) -> f64 {
        f32::from_bits(self.peak.load(Ordering::Relaxed)) as f64
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Where the cursor is: the switch, a slider, or a row.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Spot {
    Header,
    OutputSlider,
    Sink(usize),
    InputSlider,
    Source(usize),
    Stream(usize),
}

fn pointer(w: &impl IsA<gtk::Widget>) {
    w.connect_realize(|w| {
        if let Some(win) = w.window() {
            win.set_cursor(gdk::Cursor::from_name(&w.display(), "pointer").as_ref());
        }
    });
}

fn separator() -> gtk::Box {
    let s = vbox(0);
    s.style_context().add_class("om-hairline");
    s.set_size_request(-1, 1);
    s
}

fn section_header(text: &str) -> gtk::Label {
    let l = label(text, &["om-caption", "om-bold", "om-dim14"]);
    // Where Omarchy's sits: a pixel higher in the same height as elsewhere.
    l.set_margin_bottom(2);
    l
}

/// A header with the level on the right, 6px in.
fn header_row(title: &str) -> (gtk::Box, gtk::Label) {
    let row = hbox(0);
    row.pack_start(&section_header(title), false, false, 0);
    let pct = label("", &["om-caption", "om-bold", "om-dim14"]);
    pct.set_margin_end(6);
    pct.set_valign(gtk::Align::Center);
    row.pack_end(&pct, false, false, 0);
    (row, pct)
}

pub struct Sound {
    root: gtk::ScrolledWindow,
    column: gtk::Box,
    hero_icon: gtk::Label,
    status: gtk::Label,
    switch: gtk::DrawingArea,
    switch_hot: Cell<bool>,
    out_pct: gtk::Label,
    out_slider: Slider,
    out_row: gtk::EventBox,
    sinks: gtk::Box,
    input_parts: Vec<gtk::Widget>,
    in_pct: gtk::Label,
    in_slider: Slider,
    in_row: gtk::EventBox,
    in_controls: gtk::Box,
    meter: gtk::DrawingArea,
    sources: gtk::Box,
    stream_parts: Vec<gtk::Widget>,
    streams: gtk::Box,
    state: RefCell<State>,
    /// The state the rows were last built from.
    shown_lists: RefCell<Option<State>>,
    stream_sliders: RefCell<Vec<Slider>>,
    cursor: Cell<Option<Spot>>,
    touched: Cell<Option<Instant>>,
    level: RefCell<Option<Meter>>,
    level_shown: Cell<f64>,
}

impl Sound {
    pub fn new() -> Rc<Self> {
        let col = vbox(14);
        col.style_context().add_class("om");

        // Hero: the speaker, "Audio" over the mood, the switch.
        let hero = gtk::Overlay::new();
        let left = hbox(14);
        let hero_icon = super::hero_icon("");
        left.pack_start(&hero_icon, false, false, 0);
        let labels = vbox(2);
        labels.set_valign(gtk::Align::Center);
        labels.pack_start(&label("Audio", &["om-title", "om-bold"]), false, false, 0);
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
        labels.set_margin_end(54 + 12);
        left.pack_start(&labels, true, true, 0);
        hero.add(&left);
        let switch = gtk::DrawingArea::new();
        switch.set_size_request(54, 34);
        switch.set_halign(gtk::Align::End);
        switch.set_valign(gtk::Align::Center);
        switch.add_events(
            gdk::EventMask::BUTTON_PRESS_MASK
                | gdk::EventMask::ENTER_NOTIFY_MASK
                | gdk::EventMask::LEAVE_NOTIFY_MASK,
        );
        pointer(&switch);
        hero.add_overlay(&switch);
        col.pack_start(&hero, false, false, 0);

        // OUTPUT
        col.pack_start(&separator(), false, false, 0);
        let out_section = vbox(6);
        let (out_head, out_pct) = header_row("OUTPUT");
        out_section.pack_start(&out_head, false, false, 0);
        let out_row = gtk::EventBox::new();
        out_row.set_visible_window(false);
        let out_box = hbox(0);
        out_box.style_context().add_class("om-slider-row");
        out_row.add(&out_box);
        out_section.pack_start(&out_row, false, false, 0);
        let sinks = vbox(6);
        out_section.pack_start(&sinks, false, false, 0);
        col.pack_start(&out_section, false, false, 0);

        // INPUT
        let in_sep = separator();
        col.pack_start(&in_sep, false, false, 0);
        let in_section = vbox(6);
        let (in_head, in_pct) = header_row("INPUT");
        in_section.pack_start(&in_head, false, false, 0);
        let in_row = gtk::EventBox::new();
        in_row.set_visible_window(false);
        let in_box = hbox(0);
        in_box.style_context().add_class("om-slider-row");
        let in_controls = vbox(5);
        in_box.pack_start(&in_controls, true, true, 0);
        in_row.add(&in_box);
        in_section.pack_start(&in_row, false, false, 0);
        let meter = gtk::DrawingArea::new();
        meter.set_size_request(-1, 5);
        // Inset like the slider's track (half the 14px knob each side), so the
        // meter starts and ends where the track does (Omarchy 4.6).
        meter.set_margin_start(7);
        meter.set_margin_end(7);
        let sources = vbox(6);
        in_section.pack_start(&sources, false, false, 0);
        col.pack_start(&in_section, false, false, 0);

        // SOURCES
        let st_sep = separator();
        col.pack_start(&st_sep, false, false, 0);
        let st_section = vbox(10);
        // Alone on its line (no reading beside it), so it keeps its own height.
        let st_head = section_header("SOURCES");
        st_head.set_margin_top(1);
        st_head.set_margin_bottom(1);
        st_section.pack_start(&st_head, false, false, 0);
        let streams = vbox(6);
        st_section.pack_start(&streams, false, false, 0);
        col.pack_start(&st_section, false, false, 0);

        // Omarchy caps the panel at 560px and scrolls the rest.
        let root = gtk::ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
        root.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        root.add(&col);

        let me = Rc::new_cyclic(|weak: &std::rc::Weak<Sound>| {
            let (w1, w2) = (weak.clone(), weak.clone());
            let out_slider = Slider::new(
                0.0,
                1.0,
                0.05,
                move |v| {
                    if let Some(me) = w1.upgrade() {
                        me.set_output_volume(v);
                    }
                },
                move || {
                    if let Some(me) = w2.upgrade() {
                        me.toggle_output_mute();
                    }
                },
            );
            out_slider.area.set_margin_start(6);
            out_slider.area.set_margin_end(6);
            out_slider.area.set_margin_top(4);
            out_slider.area.set_margin_bottom(4);
            out_box.pack_start(&out_slider.area, true, true, 0);
            let (w1, w2) = (weak.clone(), weak.clone());
            let in_slider = Slider::new(
                0.0,
                1.0,
                0.05,
                move |v| {
                    if let Some(me) = w1.upgrade() {
                        me.set_input_volume(v);
                    }
                },
                move || {
                    if let Some(me) = w2.upgrade() {
                        me.toggle_input_mute();
                    }
                },
            );
            in_controls.set_margin_start(6);
            in_controls.set_margin_end(6);
            in_controls.pack_start(&in_slider.area, false, false, 0);
            in_controls.pack_start(&meter, false, false, 0);
            Sound {
                root,
                column: col,
                hero_icon,
                status,
                switch,
                switch_hot: Cell::new(false),
                out_pct,
                out_slider,
                out_row,
                sinks,
                input_parts: vec![in_sep.upcast(), in_section.upcast()],
                in_pct,
                in_slider,
                in_row,
                in_controls,
                meter,
                sources,
                stream_parts: vec![st_sep.upcast(), st_section.upcast()],
                streams,
                state: RefCell::new(State::default()),
                shown_lists: RefCell::new(None),
                stream_sliders: RefCell::new(Vec::new()),
                cursor: Cell::new(None),
                touched: Cell::new(None),
                level: RefCell::new(None),
                level_shown: Cell::new(0.0),
            }
        });
        me.wire();
        me.show(read_state());
        // The input's level, while the panel is open.
        let source = me.state.borrow().source.clone();
        if !source.is_empty() {
            *me.level.borrow_mut() = Meter::start(&source);
        }
        super::reveal(&me.meter, me.level.borrow().is_some());
        me.place_input_slider();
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
        super::every(1000, &me, |me| me.poll());
        super::every(33, &me, |me| {
            let peak = me.level.borrow().as_ref().map_or(0.0, Meter::peak);
            // Omarchy eases the bar over 70ms.
            let shown = me.level_shown.get();
            let next = shown + (peak - shown) * 0.6;
            if (next - shown).abs() > 0.002 {
                me.level_shown.set(next);
                me.meter.queue_draw();
            }
        });
        me
    }

    fn wire(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.switch.connect_draw(move |w, cr| {
            if let Some(me) = weak.upgrade() {
                let on = me.state.borrow().any_audible();
                let hot = me.switch_hot.get() || me.cursor.get() == Some(Spot::Header);
                super::network::draw_toggle(w, cr, on, hot, 22.0);
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        self.switch.connect_button_press_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                me.toggle_all();
            }
            glib::Propagation::Stop
        });
        for hot in [true, false] {
            let weak = Rc::downgrade(self);
            let f = move |w: &gtk::DrawingArea, _: &gdk::EventCrossing| {
                if let Some(me) = weak.upgrade() {
                    me.switch_hot.set(hot);
                    if hot {
                        me.set_cursor(Some(Spot::Header));
                    }
                    w.queue_draw();
                }
                glib::Propagation::Proceed
            };
            if hot {
                self.switch.connect_enter_notify_event(f);
            } else {
                self.switch.connect_leave_notify_event(f);
            }
        }
        // A slider takes the pointer from the row around it, so both mark the row.
        self.hover(&self.out_row.clone().upcast(), Spot::OutputSlider);
        self.hover(&self.out_slider.area.clone().upcast(), Spot::OutputSlider);
        self.hover(&self.in_row.clone().upcast(), Spot::InputSlider);
        self.hover(&self.in_slider.area.clone().upcast(), Spot::InputSlider);
        let weak = Rc::downgrade(self);
        self.meter.connect_draw(move |w, cr| {
            if let Some(me) = weak.upgrade() {
                let fg = super::fg_rgb();
                let muted = me.state.borrow().source().is_some_and(|d| d.muted);
                let a = if muted { 0.35 } else { 1.0 };
                let (ww, hh) = (w.allocated_width() as f64, w.allocated_height() as f64);
                cr.set_source_rgba(fg.0, fg.1, fg.2, 0.18 * a);
                cr.rectangle(0.0, 0.0, ww, hh);
                let _ = cr.fill();
                cr.set_source_rgba(fg.0, fg.1, fg.2, a);
                cr.rectangle(
                    0.0,
                    0.0,
                    (ww * me.level_shown.get().clamp(0.0, 1.0)).round(),
                    hh,
                );
                let _ = cr.fill();
            }
            glib::Propagation::Stop
        });
    }

    /// Pointing at a row or slider puts the cursor there (Omarchy's HoverHandler).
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

    fn hands_off(&self) -> bool {
        self.touched.get().is_some_and(|t| t.elapsed() < HANDS_OFF)
            || self.out_slider.dragging.get()
            || self.in_slider.dragging.get()
            || self
                .stream_sliders
                .borrow()
                .iter()
                .any(|s| s.dragging.get())
    }

    fn poll(self: &Rc<Self>) {
        if self.hands_off() {
            return;
        }
        let weak = Rc::downgrade(self);
        background(read_state, move |s| {
            if let Some(me) = weak.upgrade() {
                if !me.hands_off() {
                    me.show(s);
                }
            }
        });
    }

    fn show(self: &Rc<Self>, s: State) {
        let sink = s.sink().cloned();
        let source = s.source().cloned();
        self.hero_icon.set_text(output_icon(sink.as_ref()));
        let out_muted = sink.as_ref().is_some_and(|d| d.muted);
        self.hero_icon
            .set_opacity(if out_muted { 0.5 } else { 1.0 });
        let out_vol = sink.as_ref().map_or(0.0, |d| d.volume);
        self.status
            .set_text(&volume_name(out_vol, out_muted).to_uppercase());
        self.out_pct.set_text(&percent(out_vol.min(1.0)));
        self.out_pct.set_opacity(if out_muted { 0.5 } else { 1.0 });
        self.out_slider.set(out_vol);
        self.out_slider.dim.set(out_muted);
        let in_muted = source.as_ref().is_some_and(|d| d.muted);
        let in_vol = source.as_ref().map_or(0.0, |d| d.volume);
        self.in_pct.set_text(&if source.is_some() {
            percent(in_vol.min(1.0))
        } else {
            "–".into()
        });
        self.in_pct.set_opacity(if in_muted { 0.5 } else { 1.0 });
        self.in_slider.set(in_vol);
        self.in_slider.dim.set(in_muted);
        self.in_row.set_visible(source.is_some());
        let has_input = !s.sources.is_empty() || source.is_some();
        for w in &self.input_parts {
            super::reveal(w, has_input);
        }
        super::reveal(&self.meter, self.level.borrow().is_some());
        let lists = s.clone();
        let rebuild = self.shown_lists.borrow().as_ref().map_or(true, |old| {
            // Rebuild only when a row is added, removed or renamed; volumes
            // just move the sliders.
            let names = |d: &[Device]| {
                d.iter()
                    .map(|x| (x.name.clone(), x.label.clone(), x.glyph))
                    .collect::<Vec<_>>()
            };
            let st = |d: &[Stream]| {
                d.iter()
                    .map(|x| (x.index, x.label.clone()))
                    .collect::<Vec<_>>()
            };
            names(&old.sinks) != names(&lists.sinks)
                || names(&old.sources) != names(&lists.sources)
                || st(&old.streams) != st(&lists.streams)
                || old.sink != lists.sink
                || old.source != lists.source
        });
        *self.state.borrow_mut() = s;
        if rebuild {
            self.build_rows();
        } else {
            self.update_streams();
        }
        *self.shown_lists.borrow_mut() = Some(lists);
        for w in &self.stream_parts {
            super::reveal(w, !self.state.borrow().streams.is_empty());
        }
        self.fit();
        self.switch.queue_draw();
        self.meter.queue_draw();
        self.paint_cursor();
    }

    /// As tall as the content, up to Omarchy's 560px; past that it scrolls.
    /// (A layer-shell panel doesn't follow the scroller's natural height.)
    fn fit(&self) {
        let (_, natural) = self.column.preferred_height_for_width(380);
        let h = natural.min(560 - 2 * OM_PADDING as i32);
        if self.root.min_content_height() != h {
            // GTK wants min <= max at every step: lift the cap first.
            self.root.set_max_content_height(-1);
            self.root.set_min_content_height(h);
            self.root.set_max_content_height(h);
        }
    }

    fn place_input_slider(&self) {
        // Alone, the slider centres in its row like the output's.
        let shown = self.level.borrow().is_some();
        self.in_controls.set_margin_top(if shown { 0 } else { 4 });
        self.in_controls
            .set_margin_bottom(if shown { 8 } else { 4 });
    }

    fn device_row(self: &Rc<Self>, d: &Device, current: bool, spot: Spot) -> gtk::EventBox {
        let ev = gtk::EventBox::new();
        ev.set_visible_window(false);
        ev.add_events(gdk::EventMask::BUTTON_RELEASE_MASK);
        let row = hbox(8);
        row.style_context().add_class("om-audio-row");
        if current {
            row.style_context().add_class("om-current");
        }
        let glyph = label(d.glyph, &["om-title", "om-gtk-trim"]);
        glyph.set_size_request(22, -1);
        glyph.set_xalign(0.5);
        row.pack_start(&glyph, false, false, 0);
        let mut classes = vec!["om-body"];
        if current {
            classes.push("om-bold");
        }
        let name = label(&d.label, &classes);
        name.set_ellipsize(pango::EllipsizeMode::End);
        row.pack_start(&name, true, true, 0);
        ev.add(&row);
        pointer(&ev);
        self.hover(&ev.clone().upcast(), spot);
        let weak = Rc::downgrade(self);
        let name = d.name.clone();
        ev.connect_button_release_event(move |_, e| {
            if e.button() == 1 {
                if let Some(me) = weak.upgrade() {
                    match spot {
                        Spot::Sink(_) => me.set_default_sink(&name),
                        _ => me.set_default_source(&name),
                    }
                }
            }
            glib::Propagation::Stop
        });
        ev
    }

    fn build_rows(self: &Rc<Self>) {
        clear(&self.sinks);
        clear(&self.sources);
        clear(&self.streams);
        let s = self.state.borrow().clone();
        for (i, d) in s.sinks.iter().enumerate() {
            let row = self.device_row(d, d.name == s.sink, Spot::Sink(i));
            self.sinks.pack_start(&row, false, false, 0);
        }
        for (i, d) in s.sources.iter().enumerate() {
            let row = self.device_row(d, d.name == s.source, Spot::Source(i));
            self.sources.pack_start(&row, false, false, 0);
        }
        let mut sliders = Vec::new();
        for (i, st) in s.streams.iter().enumerate() {
            let ev = gtk::EventBox::new();
            ev.set_visible_window(false);
            let outer = vbox(2);
            outer.style_context().add_class("om-audio-row");
            let line = hbox(8);
            let icon = gtk::EventBox::new();
            icon.set_visible_window(false);
            let glyph = label(
                if st.muted { "\u{f075f}" } else { "\u{f057e}" },
                &["om-title", "om-gtk-trim"],
            );
            glyph.set_size_request(22, -1);
            glyph.set_xalign(0.5);
            glyph.set_opacity(if st.muted { 0.5 } else { 1.0 });
            icon.add(&glyph);
            pointer(&icon);
            let weak = Rc::downgrade(self);
            let index = st.index;
            icon.connect_button_press_event(move |_, _| {
                if let Some(me) = weak.upgrade() {
                    me.toggle_stream_mute(index);
                }
                glib::Propagation::Stop
            });
            line.pack_start(&icon, false, false, 0);
            let name = label(&st.label, &["om-body"]);
            name.set_ellipsize(pango::EllipsizeMode::End);
            line.pack_start(&name, true, true, 0);
            let pct = label(&percent(st.volume), &["om-caption", "om-bold", "om-dim15"]);
            pct.set_xalign(1.0);
            pct.set_size_request(36, -1);
            pct.set_opacity(if st.muted { 0.5 } else { 1.0 });
            line.pack_end(&pct, false, false, 0);
            outer.pack_start(&line, false, false, 0);
            let (w1, w2) = (Rc::downgrade(self), Rc::downgrade(self));
            let slider = Slider::new(
                0.0,
                1.5,
                0.05,
                move |v| {
                    if let Some(me) = w1.upgrade() {
                        me.set_stream_volume(index, v);
                    }
                },
                move || {
                    if let Some(me) = w2.upgrade() {
                        me.toggle_stream_mute(index);
                    }
                },
            );
            slider.set(st.volume);
            slider.dim.set(st.muted);
            outer.pack_start(&slider.area, false, false, 0);
            ev.add(&outer);
            self.hover(&ev.clone().upcast(), Spot::Stream(i));
            self.hover(&icon.clone().upcast(), Spot::Stream(i));
            self.hover(&slider.area.clone().upcast(), Spot::Stream(i));
            sliders.push(slider);
            self.streams.pack_start(&ev, false, false, 0);
        }
        *self.stream_sliders.borrow_mut() = sliders;
        self.sinks.show_all();
        self.sources.show_all();
        self.streams.show_all();
    }

    /// Volumes and mutes moved without the rows changing.
    fn update_streams(&self) {
        let s = self.state.borrow();
        for ((st, slider), ev) in s
            .streams
            .iter()
            .zip(self.stream_sliders.borrow().iter())
            .zip(self.streams.children())
        {
            slider.set(st.volume);
            slider.dim.set(st.muted);
            let labels = labels_in(&ev);
            if let [glyph, _, pct, ..] = labels.as_slice() {
                glyph.set_text(if st.muted { "\u{f075f}" } else { "\u{f057e}" });
                glyph.set_opacity(if st.muted { 0.5 } else { 1.0 });
                pct.set_text(&percent(st.volume));
                pct.set_opacity(if st.muted { 0.5 } else { 1.0 });
            }
        }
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
            &self.out_row.clone().upcast(),
            c == Some(Spot::OutputSlider),
        );
        mark(&self.in_row.clone().upcast(), c == Some(Spot::InputSlider));
        for (i, w) in self.sinks.children().iter().enumerate() {
            mark(w, c == Some(Spot::Sink(i)));
        }
        for (i, w) in self.sources.children().iter().enumerate() {
            mark(w, c == Some(Spot::Source(i)));
        }
        for (i, w) in self.streams.children().iter().enumerate() {
            mark(w, c == Some(Spot::Stream(i)));
        }
        self.switch.queue_draw();
    }

    fn touch(&self) {
        self.touched.set(Some(Instant::now()));
    }

    fn set_output_volume(self: &Rc<Self>, v: f64) {
        self.touch();
        let name = self.state.borrow().sink.clone();
        if let Some(d) = self
            .state
            .borrow_mut()
            .sinks
            .iter_mut()
            .find(|d| d.name == name)
        {
            d.volume = v;
        }
        spawn_pactl(&["set-sink-volume", &name, &percent(v)]);
        let s = self.state.borrow().clone();
        self.show(s);
        nameplate::watch::refresh(&["sound"]);
    }

    fn set_input_volume(self: &Rc<Self>, v: f64) {
        self.touch();
        let name = self.state.borrow().source.clone();
        if let Some(d) = self
            .state
            .borrow_mut()
            .sources
            .iter_mut()
            .find(|d| d.name == name)
        {
            d.volume = v;
        }
        spawn_pactl(&["set-source-volume", &name, &percent(v)]);
        let s = self.state.borrow().clone();
        self.show(s);
    }

    fn set_stream_volume(self: &Rc<Self>, index: u32, v: f64) {
        self.touch();
        if let Some(st) = self
            .state
            .borrow_mut()
            .streams
            .iter_mut()
            .find(|s| s.index == index)
        {
            st.volume = v;
        }
        spawn_pactl(&["set-sink-input-volume", &index.to_string(), &percent(v)]);
        self.update_streams();
    }

    fn toggle_output_mute(self: &Rc<Self>) {
        let muted = self.state.borrow().sink().is_some_and(|d| d.muted);
        self.mute_output(!muted);
    }

    fn mute_output(self: &Rc<Self>, mute: bool) {
        self.touch();
        let name = self.state.borrow().sink.clone();
        if let Some(d) = self
            .state
            .borrow_mut()
            .sinks
            .iter_mut()
            .find(|d| d.name == name)
        {
            d.muted = mute;
        }
        spawn_pactl(&["set-sink-mute", &name, if mute { "1" } else { "0" }]);
        let s = self.state.borrow().clone();
        self.show(s);
        nameplate::watch::refresh(&["sound"]);
    }

    fn toggle_input_mute(self: &Rc<Self>) {
        let muted = self.state.borrow().source().is_some_and(|d| d.muted);
        self.mute_input(!muted);
    }

    fn mute_input(self: &Rc<Self>, mute: bool) {
        self.touch();
        let name = self.state.borrow().source.clone();
        if let Some(d) = self
            .state
            .borrow_mut()
            .sources
            .iter_mut()
            .find(|d| d.name == name)
        {
            d.muted = mute;
        }
        spawn_pactl(&["set-source-mute", &name, if mute { "1" } else { "0" }]);
        let s = self.state.borrow().clone();
        self.show(s);
    }

    fn toggle_stream_mute(self: &Rc<Self>, index: u32) {
        self.touch();
        let mut mute = false;
        if let Some(st) = self
            .state
            .borrow_mut()
            .streams
            .iter_mut()
            .find(|s| s.index == index)
        {
            st.muted = !st.muted;
            mute = st.muted;
        }
        spawn_pactl(&[
            "set-sink-input-mute",
            &index.to_string(),
            if mute { "1" } else { "0" },
        ]);
        self.update_streams();
    }

    /// The switch: mute both when anything is audible, else unmute both.
    fn toggle_all(self: &Rc<Self>) {
        let (mute, has_out, has_in) = {
            let s = self.state.borrow();
            (s.any_audible(), s.sink().is_some(), s.source().is_some())
        };
        if has_out {
            self.mute_output(mute);
        }
        if has_in {
            self.mute_input(mute);
        }
    }

    fn set_default_sink(self: &Rc<Self>, name: &str) {
        self.touch();
        let name = name.to_string();
        self.state.borrow_mut().sink = name.clone();
        let s = self.state.borrow().clone();
        self.show(s);
        let weak = Rc::downgrade(self);
        background(
            move || {
                pactl(&["set-default-sink", &name]);
                // Move what's playing along, as omarchy-audio-output-set-default does.
                let inputs = pactl(&["-f", "json", "list", "sink-inputs"]);
                for n in json::parse(&inputs)
                    .map(|v| v.as_array().to_vec())
                    .unwrap_or_default()
                {
                    if prop(&n, "application.name") == "EasyEffects" {
                        continue;
                    }
                    if let Some(i) = n.get("index").and_then(Value::as_f64) {
                        pactl(&["move-sink-input", &(i as u32).to_string(), &name]);
                    }
                }
                read_state()
            },
            move |s| {
                if let Some(me) = weak.upgrade() {
                    me.show(s);
                    nameplate::watch::refresh(&["sound"]);
                }
            },
        );
    }

    fn set_default_source(self: &Rc<Self>, name: &str) {
        self.touch();
        let name = name.to_string();
        self.state.borrow_mut().source = name.clone();
        let s = self.state.borrow().clone();
        self.show(s);
        let weak = Rc::downgrade(self);
        background(
            move || {
                pactl(&["set-default-source", &name]);
                read_state()
            },
            move |s| {
                if let Some(me) = weak.upgrade() {
                    let restart = me.level.borrow().is_some();
                    if restart {
                        *me.level.borrow_mut() = Meter::start(&s.source);
                    }
                    me.show(s);
                }
            },
        );
    }

    /// Every cursor stop in order: the switch, then each section top to bottom.
    fn spots(&self) -> Vec<Spot> {
        let s = self.state.borrow();
        let mut v = vec![Spot::Header, Spot::OutputSlider];
        v.extend((0..s.sinks.len()).map(Spot::Sink));
        if s.source().is_some() {
            v.push(Spot::InputSlider);
        }
        v.extend((0..s.sources.len()).map(Spot::Source));
        v.extend((0..s.streams.len()).map(Spot::Stream));
        v
    }
}

fn labels_in(w: &gtk::Widget) -> Vec<gtk::Label> {
    let mut out = Vec::new();
    if let Ok(l) = w.clone().downcast::<gtk::Label>() {
        out.push(l);
    } else if let Ok(c) = w.clone().downcast::<gtk::Container>() {
        for child in c.children() {
            out.extend(labels_in(&child));
        }
    }
    out
}

impl Panel for Sound {
    fn root(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }
    fn width(&self) -> i32 {
        380
    }
    fn padding(&self) -> u32 {
        OM_PADDING
    }
    /// Up and down move the cursor; left and right turn its volume; Return
    /// picks a device (or flips the switch, or mutes); m mutes.
    fn on_key(self: Rc<Self>, event: &gdk::EventKey) -> bool {
        use gdk::keys::constants as k;
        let key = event.keyval();
        let spots = self.spots();
        let at = self
            .cursor
            .get()
            .and_then(|c| spots.iter().position(|s| *s == c));
        if key == k::Up || key == k::Down {
            let next = match at {
                None => 1, // the output slider first
                Some(i) if key == k::Up => i.saturating_sub(1),
                Some(i) => (i + 1).min(spots.len() - 1),
            };
            self.set_cursor(spots.get(next).copied());
            return true;
        }
        let Some(spot) = self.cursor.get() else {
            return false;
        };
        if key == k::Left || key == k::Right {
            let d = if key == k::Right { 0.05 } else { -0.05 };
            let s = self.state.borrow().clone();
            match spot {
                Spot::InputSlider | Spot::Source(_) => {
                    let v = s.source().map_or(0.0, |x| x.volume);
                    self.set_input_volume((v + d).clamp(0.0, 1.0));
                }
                Spot::Stream(i) => {
                    if let Some(st) = s.streams.get(i) {
                        self.set_stream_volume(st.index, (st.volume + d).clamp(0.0, 1.5));
                    }
                }
                _ => {
                    let v = s.sink().map_or(0.0, |x| x.volume);
                    self.set_output_volume((v + d).clamp(0.0, 1.0));
                }
            }
            return true;
        }
        let mute_key = key == k::m || key == k::M;
        if key == k::Return || key == k::KP_Enter || key == k::space || mute_key {
            let s = self.state.borrow().clone();
            match spot {
                Spot::Header if !mute_key => self.toggle_all(),
                Spot::Sink(i) if !mute_key => {
                    if let Some(d) = s.sinks.get(i) {
                        self.set_default_sink(&d.name);
                    }
                }
                Spot::Source(i) if !mute_key => {
                    if let Some(d) = s.sources.get(i) {
                        self.set_default_source(&d.name);
                    }
                }
                Spot::Stream(i) => {
                    if let Some(st) = s.streams.get(i) {
                        self.toggle_stream_mute(st.index);
                    }
                }
                Spot::InputSlider | Spot::Source(_) => self.toggle_input_mute(),
                _ => self.toggle_output_mute(),
            }
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SINKS: &str = r#"[{"index":41,"name":"alsa_output.pci.analog-stereo","description":"Built-in Audio Analog Stereo","mute":false,"volume":{"front-left":{"value":40632,"value_percent":"62%"},"front-right":{"value":40632,"value_percent":"62%"}},"properties":{},"ports":[{"name":"analog-output-speaker","availability":"availability unknown"}]},
      {"index":42,"name":"alsa_output.pci.hdmi-stereo","description":"HDMI / DisplayPort","mute":false,"volume":{"front-left":{"value_percent":"100%"}},"properties":{},"ports":[{"name":"hdmi-output-0","availability":"not available"}]},
      {"index":43,"name":"bluez_output.AA","description":"WH-1000XM4","mute":false,"volume":{"mono":{"value_percent":"50%"}},"properties":{"device.icon_name":"audio-headphones-bluetooth"},"ports":[]}]"#;
    const SOURCES: &str = r#"[{"index":50,"name":"alsa_output.pci.analog-stereo.monitor","description":"Monitor of Built-in Audio","mute":false,"volume":{},"properties":{"device.class":"monitor"},"ports":[]},
      {"index":51,"name":"alsa_input.pci.analog-stereo","description":"Built-in Audio Analog Stereo","mute":false,"volume":{"front-left":{"value_percent":"80%"}},"properties":{},"ports":[]}]"#;
    const INPUTS: &str = r#"[{"index":7,"sink":41,"mute":false,"volume":{"front-left":{"value_percent":"100%"}},"properties":{"application.name":"Firefox","media.name":"YouTube"}}]"#;

    #[test]
    fn reads_pactl_like_omarchy_reads_pipewire() {
        let s = parse_state(
            SINKS,
            SOURCES,
            INPUTS,
            "alsa_output.pci.analog-stereo\n",
            "alsa_input.pci.analog-stereo",
        );
        // The unplugged HDMI output is left out; the headphones get their glyph.
        let names: Vec<_> = s.sinks.iter().map(|d| d.label.as_str()).collect();
        assert_eq!(names, ["Analog Stereo", "WH-1000XM4"]);
        assert_eq!(s.sinks[1].glyph, "\u{f02cb}");
        assert!((s.sinks[0].volume - 0.62).abs() < 1e-9);
        // No monitors among the inputs.
        assert_eq!(s.sources.len(), 1);
        assert_eq!(s.streams[0].label, "Firefox");
        assert!(s.any_audible());
        assert_eq!(volume_name(0.62, false), "Steady groove");
        assert_eq!(output_icon(s.sink()), "\u{f027}");
    }
}
