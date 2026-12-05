//! Omarchy 4.5's power panel (plugins/panels/power): the battery's icon,
//! "Battery" over a status line that rotates through little phrases while
//! power flows, the percentage, a charge bar, the battery's numbers, and the
//! power profile buttons.
//!
//! The numbers are what omarchy-battery-status --shell works out (ported in
//! `reading`): UPower's battery, with the live draw from sysfs and the time
//! left as the energy over that draw. Omarchy keeps a profile per AC and
//! battery (omarchy-powerprofiles-set); this sets powerprofilesctl's one.
//! Without a battery Omarchy has no panel at all; here it keeps the profiles.

use super::{background, clear, hbox, label, run, vbox, Panel, Ran, OM_PADDING};
use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use nameplate::battery_usage::{self, Chart};
use nameplate::sys;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

const CHARGING_PHRASES: [&str; 9] = [
    "Pumping power",
    "Injecting electrons",
    "Pouring juice",
    "Amassing watts",
    "Hoarding joules",
    "Sucking volts",
    "Topping reserves",
    "Soaking amps",
    "Inhaling kilowatts",
];
const DISCHARGING_PHRASES: [&str; 9] = [
    "Slurping power",
    "Spending joules",
    "Draining watts",
    "Burning electrons",
    "Sipping juice",
    "Spending coulombs",
    "Bleeding amps",
    "Guzzling volts",
    "Munching reserves",
];
const CHARGING_ICONS: [&str; 10] = [
    "\u{f089c}",
    "\u{f0086}",
    "\u{f0087}",
    "\u{f0088}",
    "\u{f089d}",
    "\u{f0089}",
    "\u{f089e}",
    "\u{f008a}",
    "\u{f008b}",
    "\u{f0085}",
];
const BATTERY_ICONS: [&str; 10] = [
    "\u{f007a}",
    "\u{f007b}",
    "\u{f007c}",
    "\u{f007d}",
    "\u{f007e}",
    "\u{f007f}",
    "\u{f0080}",
    "\u{f0081}",
    "\u{f0082}",
    "\u{f0079}",
];
const FULL_ICON: &str = "\u{f0085}";

fn profile_icon(name: &str) -> &'static str {
    match name {
        "power-saver" => "\u{f032a}",
        "balanced" => "\u{f029a}",
        "performance" => "\u{f04c5}",
        _ => "\u{f0084}",
    }
}

fn profile_label(name: &str) -> String {
    match name {
        "power-saver" => "Power-saver".into(),
        "balanced" => "Balanced".into(),
        "performance" => "Performance".into(),
        other => super::capitalize(other),
    }
}

/// What omarchy-battery-status --shell reports, plus the UPower state the
/// panel reads beside it (UPower.displayDevice and onBattery).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    pub percent: u32,
    /// UPower's state: "charging", "discharging", "fully-charged", "pending-charge"...
    pub state: String,
    pub on_battery: bool,
    /// The draw in watts, unsigned.
    pub watts: f64,
    pub hours_to_full: f64,
    /// "13.1W", "53Wh", "3h 18m", "214", "75-80%".
    pub rate: String,
    pub size: String,
    pub time: String,
    pub cycles: String,
    pub threshold: String,
    /// Full against design capacity, "94%" (Omarchy 4.6's health), or empty.
    pub health: String,
    /// A charge limit the battery supports: whether it's set, and where.
    pub limit_state: Option<&'static str>,
    pub limit_end: Option<u32>,
    /// Set by the panel for 90 s after plugging in: until then the battery may
    /// still report the rate from before, "charging at 0 W", which isn't a
    /// charge limit holding it (Model.chargeThresholdActive's rateFresh).
    pub rate_stale: bool,
}

impl Reading {
    fn fraction(&self) -> f64 {
        (self.percent as f64 / 100.0).clamp(0.0, 1.0)
    }

    /// Plugged in but held below full by a charge limit (Model.chargeThresholdActive).
    fn threshold_active(&self) -> bool {
        if self.on_battery {
            return false;
        }
        let f = self.fraction();
        match self.state.as_str() {
            "discharging" => false,
            "pending-charge" => true,
            "fully-charged" if f < 0.99 => true,
            "charging" if f < 0.99 => {
                !self.rate_stale
                    && self.limit_state != Some("off")
                    && (self.watts <= 0.2 || self.hours_to_full >= 8.0)
            }
            _ => false,
        }
    }
    fn fully_charged(&self) -> bool {
        self.state == "fully-charged" && !self.threshold_active()
    }
    fn full(&self) -> bool {
        self.fully_charged() || (!self.on_battery && self.fraction() >= 1.0)
    }
    fn idle(&self) -> bool {
        self.full() || self.threshold_active()
    }
    fn charging(&self) -> bool {
        !self.on_battery && !self.idle()
    }

    /// Model.batteryIcon.
    pub fn icon(&self) -> &'static str {
        let i = ((self.fraction() * 10.0).floor() as usize).min(9);
        if self.threshold_active() {
            BATTERY_ICONS[i]
        } else if self.state == "fully-charged" {
            FULL_ICON
        } else if !self.on_battery {
            CHARGING_ICONS[i]
        } else {
            BATTERY_ICONS[i]
        }
    }

    /// The hero line under "Battery" (heroStatusText), before upper-casing.
    fn status(&self, phrase: usize) -> String {
        if self.threshold_active() && !self.threshold.is_empty() {
            return format!("Holding at {}", self.threshold);
        }
        if self.fully_charged() {
            return "Fully charged".into();
        }
        if self.charging() {
            return CHARGING_PHRASES[phrase % 9].into();
        }
        if self.on_battery {
            return DISCHARGING_PHRASES[phrase % 9].into();
        }
        // Model.modeLabel
        if self.threshold_active() {
            "Threshold".into()
        } else if self.fraction() >= 1.0 {
            "Fully charged".into()
        } else {
            "Charging".into()
        }
    }

    fn rotating(&self) -> bool {
        !self.fully_charged() && (self.charging() || self.on_battery)
    }

    /// The two right-hand rows: (label, value) twice.
    fn flow_rows(&self) -> [(String, String); 2] {
        let dash = |s: &str| {
            if s.is_empty() {
                "—".to_string()
            } else {
                s.to_string()
            }
        };
        if self.threshold_active() {
            return [
                (
                    "Charge limit".into(),
                    if self.threshold.is_empty() {
                        "-".into()
                    } else {
                        self.threshold.clone()
                    },
                ),
                ("Battery state".into(), "Holding".into()),
            ];
        }
        [
            (
                if self.on_battery {
                    "Time left"
                } else {
                    "Time to full"
                }
                .into(),
                if self.idle() {
                    "-".into()
                } else {
                    dash(&self.time)
                },
            ),
            (
                if self.on_battery {
                    "Discharging"
                } else {
                    "Charging"
                }
                .into(),
                if self.full() {
                    "-".into()
                } else {
                    self.rate.clone()
                },
            ),
        ]
    }
}

fn supply_dir() -> PathBuf {
    std::env::var("NAMEPLATE_POWER_SUPPLY")
        .unwrap_or_else(|_| "/sys/class/power_supply".into())
        .into()
}

/// A field of `upower -i`: "    energy-full:  53.0 Wh" -> "53.0 Wh".
fn field<'a>(info: &'a str, name: &str) -> Option<&'a str> {
    info.lines().find_map(|l| {
        let (k, v) = l.trim().split_once(':')?;
        (k.trim() == name).then(|| v.trim())
    })
}

fn number(text: Option<&str>) -> Option<f64> {
    let word = text?.split_whitespace().next()?.trim_end_matches('%');
    word.replace(',', ".").parse().ok()
}

fn sysfs_number(path: &Path) -> Option<f64> {
    let t = sys::read(path)?;
    let t = t.trim();
    (!t.is_empty()
        && t.trim_start_matches('-')
            .bytes()
            .all(|b| b.is_ascii_digit()))
    .then(|| t.parse().ok())
    .flatten()
}

/// "3h 18m", "45m", "2h" (Omarchy's battery.duration strings).
fn duration(minutes: i64) -> String {
    match minutes {
        m if m <= 0 => String::new(),
        m if m < 60 => format!("{m}m"),
        m if m % 60 == 0 => format!("{}h", m / 60),
        m => format!("{}h {}m", m / 60, m % 60),
    }
}

/// The first battery that powers the machine, as omarchy-battery-status reads it.
pub fn reading() -> Option<Reading> {
    let list = String::from_utf8(match run("upower", &["-e"], None, Duration::from_secs(5)) {
        Ran::Ok(o) => o,
        _ => return None,
    })
    .ok()?;
    let info = list
        .lines()
        .filter(|l| l.contains("/battery_"))
        .find_map(
            |dev| match run("upower", &["-i", dev.trim()], None, Duration::from_secs(5)) {
                Ran::Ok(o) => {
                    let text = String::from_utf8_lossy(&o).into_owned();
                    (field(&text, "power supply") == Some("yes")).then_some(text)
                }
                _ => None,
            },
        )?;
    let mut r = read_info(&info, &supply_dir());
    if let Some(on_battery) = upower_on_battery() {
        r.on_battery = on_battery;
    }
    Some(r)
}

/// UPower's own OnBattery, which Omarchy's panel reads: right for any charger,
/// USB-C ones included (their supply says "USB", not "Mains").
fn upower_on_battery() -> Option<bool> {
    let out = match run(
        "busctl",
        &[
            "--system",
            "get-property",
            "org.freedesktop.UPower",
            "/org/freedesktop/UPower",
            "org.freedesktop.UPower",
            "OnBattery",
        ],
        None,
        Duration::from_secs(3),
    ) {
        Ran::Ok(o) => String::from_utf8_lossy(&o).into_owned(),
        _ => return None,
    };
    match out.trim() {
        "b true" => Some(true),
        "b false" => Some(false),
        _ => None,
    }
}

fn read_info(info: &str, supply: &Path) -> Reading {
    let percent = number(field(info, "percentage")).unwrap_or(0.0) as u32;
    let energy = number(field(info, "energy"));
    let energy_full = number(field(info, "energy-full"));
    let state = field(info, "state").unwrap_or("").to_string();
    let upower_hours = ["time to empty", "time to full"].iter().find_map(|k| {
        let v = field(info, k)?;
        let mut w = v.split_whitespace();
        let n: f64 = w.next()?.replace(',', ".").parse().ok()?;
        Some(if w.next()?.starts_with("minute") {
            n / 60.0
        } else {
            n
        })
    });
    let native = field(info, "native-path").unwrap_or("");
    let bat = supply.join(native);
    // The instant draw from sysfs when there is one; UPower's rate lags.
    let mut watts = number(field(info, "energy-rate")).unwrap_or(0.0);
    if let Some(uw) = sysfs_number(&bat.join("power_now")) {
        watts = uw / 1e6;
    } else if let (Some(ua), Some(uv)) = (
        sysfs_number(&bat.join("current_now")),
        sysfs_number(&bat.join("voltage_now")),
    ) {
        watts = ua * uv / 1e12;
    }
    let watts = watts.abs();
    let rate = {
        let r = format!("{watts:.1}");
        format!("{}W", r.strip_suffix(".0").unwrap_or(&r))
    };
    // The kernel's charge_control files are the truth: newer UPower prints its
    // hardware database's defaults (75/80%) even with no limit set. UPower's
    // own numbers only count without them (omarchy-battery-status, 4.6).
    let upower_pct = |key: &str| -> Option<u32> {
        field(info, key)
            .and_then(|v| v.trim_end_matches('%').trim().parse::<f64>().ok())
            .map(|v| v as u32)
    };
    let sys_end = sysfs_number(&bat.join("charge_control_end_threshold")).map(|v| v as u32);
    let sys_start = sysfs_number(&bat.join("charge_control_start_threshold")).map(|v| v as u32);
    let upower_enabled = field(info, "charge-threshold-enabled").map(str::to_lowercase);
    let upower_supported = field(info, "charge-threshold-supported").map(str::to_lowercase);
    let (end, start) = if let Some(e) = sys_end {
        if e > 0 && e < 100 {
            (Some(e), sys_start.filter(|s| *s > 0 && *s < e))
        } else {
            (None, None)
        }
    } else if upower_enabled.as_deref() != Some("no") {
        match upower_pct("charge-end-threshold") {
            Some(e) if e > 0 && e < 100 => (Some(e), upower_pct("charge-start-threshold")),
            _ => (None, None),
        }
    } else {
        (None, None)
    };
    let limit_supported = upower_supported.as_deref() == Some("yes") || sys_end.is_some();
    let limit_state = limit_supported.then(|| {
        if upower_enabled.as_deref() == Some("yes") || end.is_some_and(|e| e < 100) {
            "on"
        } else {
            "off"
        }
    });
    // Full against design capacity, else UPower's capacity, clamped to 1-100%.
    let health = {
        let design = number(field(info, "energy-full-design"));
        let pct = match (energy_full, design) {
            (Some(f), Some(d)) if f > 0.0 && d > 0.0 => Some(f / d * 100.0),
            _ => number(field(info, "capacity")).filter(|c| *c > 0.0),
        };
        pct.map(|p| format!("{}%", (p.min(100.0) + 0.5) as i64))
            .unwrap_or_default()
    };
    let limit = end.unwrap_or(100) as f64;
    let hours = match (energy, energy_full) {
        (Some(e), Some(full)) if watts > 0.2 => Some(if state == "charging" {
            (full * limit / 100.0 - e) / watts
        } else {
            e / watts
        }),
        _ => upower_hours,
    };
    let time = hours
        .filter(|h| *h > 0.0)
        .map(|h| duration((h * 60.0 + 0.5) as i64))
        .unwrap_or_default();
    let ac_online = std::fs::read_dir(supply)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let p = e.path();
            // Without UPower to ask: a mains adapter or a USB-C charger that's online.
            sys::read(p.join("type"))
                .is_some_and(|t| matches!(t.trim(), "Mains" | "USB" | "USB_C" | "USB_PD"))
                && sys::read(p.join("online")).is_some_and(|o| o.trim() == "1")
        });
    let cycles = sys::read(bat.join("cycle_count"))
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty() && c != "0")
        .unwrap_or_default();
    let threshold = match (start, end) {
        (Some(s), Some(e)) if s != e => format!("{s}-{e}%"),
        (_, Some(e)) => format!("{e}%"),
        _ => String::new(),
    };
    Reading {
        percent,
        on_battery: !ac_online && state != "charging" && state != "fully-charged",
        hours_to_full: if state == "charging" {
            upower_hours.unwrap_or(0.0)
        } else {
            0.0
        },
        state,
        watts,
        rate,
        size: energy_full
            .map(|f| format!("{}Wh", f as i64))
            .unwrap_or_default(),
        time,
        cycles,
        threshold,
        health,
        limit_state,
        limit_end: end,
        rate_stale: false,
    }
}

/// `powerprofilesctl list` as omarchy-powerprofiles-list --active-state has
/// it: bottom to top (power-saver first), with the active one.
fn profiles() -> Option<(Vec<String>, String)> {
    let text = match run("powerprofilesctl", &["list"], None, Duration::from_secs(5)) {
        Ran::Ok(o) => String::from_utf8_lossy(&o).into_owned(),
        _ => return None,
    };
    Some(parse_profiles(&text))
}

fn parse_profiles(text: &str) -> (Vec<String>, String) {
    let mut list = Vec::new();
    let mut active = String::new();
    for line in text.lines() {
        let t = line.trim();
        let (on, rest) = match t.strip_prefix('*') {
            Some(r) => (true, r.trim_start()),
            None => (false, t),
        };
        let Some(name) = rest.strip_suffix(':') else {
            continue;
        };
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            continue;
        }
        if on {
            active = name.to_string();
        }
        list.push(name.to_string());
    }
    list.reverse();
    (list, active)
}

pub struct Power {
    /// The panel, with the history's hover tooltip over it.
    outer: gtk::Overlay,
    hero_icon: gtk::Label,
    status: gtk::Label,
    percent: gtk::Label,
    bar: gtk::DrawingArea,
    battery_parts: gtk::Box,
    stats: gtk::Box,
    stat_values: Vec<(gtk::Box, gtk::Label, gtk::Label)>,
    chart: gtk::DrawingArea,
    tip: gtk::Label,
    screen_value: gtk::Label,
    used_value: gtk::Label,
    history: RefCell<Chart>,
    hovered: Cell<Option<usize>>,
    plugged_at: Cell<Option<Instant>>,
    buttons: gtk::Box,
    shown: RefCell<Option<Reading>>,
    shown_profiles: RefCell<Option<(Vec<String>, String)>>,
    phrase: Cell<usize>,
    cursor: Cell<Option<usize>>,
    pulse: Cell<f64>,
}

impl Power {
    pub fn new() -> Rc<Self> {
        let root = vbox(14);
        root.style_context().add_class("om");

        // Hero: icon, "Battery" over the status line, the percentage.
        let battery_parts = vbox(14);
        let hero = hbox(0);
        let hero_icon = super::hero_icon("");
        hero.pack_start(&hero_icon, false, false, 0);
        let labels = vbox(2);
        labels.set_valign(gtk::Align::Center);
        labels.set_margin_start(14);
        labels.set_margin_end(10);
        labels.pack_start(&label("Battery", &["om-title", "om-bold"]), false, false, 0);
        let status = label("", &["om-caption", "om-bold", "om-dim14", "om-wide"]);
        status.set_ellipsize(pango::EllipsizeMode::End);
        labels.pack_start(&status, false, false, 0);
        hero.pack_start(&labels, true, true, 0);
        let percent = label("—", &["om-display-large", "om-bold", "om-power-percent"]);
        percent.set_valign(gtk::Align::Center);
        hero.pack_end(&percent, false, false, 0);
        battery_parts.pack_start(&hero, false, false, 0);

        // The charge bar: 8px, round, fg at 0.12 behind the fg fill, in a 12px
        // row so a charge limit's tick can stand 2px over it (Omarchy 4.6).
        let bar = gtk::DrawingArea::new();
        bar.set_size_request(-1, 12);
        battery_parts.pack_start(&bar, false, false, 0);

        // Two columns of label-value pairs, 20px apart.
        let stats = gtk::Box::new(gtk::Orientation::Horizontal, 20);
        stats.set_homogeneous(true);
        stats.style_context().add_class("om-power-stats");
        let mut stat_values = Vec::new();
        for _ in 0..2 {
            // Omarchy's labelGap is 4, but an 11px GTK line is a pixel taller than Qt's.
            let col = vbox(3);
            for _ in 0..2 {
                let row = hbox(8);
                let name = label("", &["om-body-small", "om-faint"]);
                let value = label("", &["om-body-small"]);
                row.pack_start(&name, false, false, 0);
                row.pack_end(&value, false, false, 0);
                col.pack_start(&row, false, false, 0);
                stat_values.push((row, name, value));
            }
            stats.pack_start(&col, true, true, 0);
        }
        battery_parts.pack_start(&stats, false, false, 0);
        battery_parts.pack_start(&separator(), false, false, 0);

        // BATTERY HISTORY: a bar per hour for the last 24 over a strip for the
        // part of it on external power, then screen-on time and battery used.
        // The chart reaches 2px past its bars above and below for the hovered
        // hour's mark, so its neighbours sit 2px closer to keep Omarchy's 10px.
        let history = vbox(0);
        let h_head = label("BATTERY HISTORY", &["om-caption", "om-bold", "om-dim14"]);
        h_head.set_margin_top(1);
        h_head.set_margin_bottom(1 + 8);
        history.pack_start(&h_head, false, false, 0);
        let chart = gtk::DrawingArea::new();
        chart.set_size_request(-1, 2 + 36 + 3 + 3 + 2);
        chart.add_events(
            gdk::EventMask::POINTER_MOTION_MASK
                | gdk::EventMask::ENTER_NOTIFY_MASK
                | gdk::EventMask::LEAVE_NOTIFY_MASK,
        );
        history.pack_start(&chart, false, false, 0);
        let pairs = gtk::Box::new(gtk::Orientation::Horizontal, 20);
        pairs.set_homogeneous(true);
        pairs.set_margin_top(7); // 10px less the chart's 2px, less GTK's taller line
        let mut pair_values = Vec::new();
        for name in ["Screen on (24h)", "Used (24h)"] {
            let row = hbox(8);
            row.pack_start(
                &label(name, &["om-body-small", "om-faint"]),
                false,
                false,
                0,
            );
            let value = label("", &["om-body-small"]);
            row.pack_end(&value, false, false, 0);
            pairs.pack_start(&row, true, true, 0);
            pair_values.push(value);
        }
        history.pack_start(&pairs, false, false, 0);
        battery_parts.pack_start(&history, false, false, 0);
        battery_parts.pack_start(&separator(), false, false, 0);
        root.pack_start(&battery_parts, false, false, 0);

        // Power profile.
        let profile_section = vbox(10);
        let header = label("POWER PROFILE", &["om-caption", "om-bold", "om-dim14"]);
        header.set_margin_top(1);
        profile_section.pack_start(&header, false, false, 0);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        buttons.set_homogeneous(true);
        buttons.set_margin_top(1);
        profile_section.pack_start(&buttons, false, false, 0);
        root.pack_start(&profile_section, false, false, 0);

        let outer = gtk::Overlay::new();
        outer.add(&root);
        let tip = label("", &["om-tip"]);
        tip.set_halign(gtk::Align::Start);
        tip.set_valign(gtk::Align::Start);
        tip.set_no_show_all(true);
        outer.add_overlay(&tip);
        outer.set_overlay_pass_through(&tip, true);
        let me = Rc::new(Power {
            outer,
            hero_icon,
            status,
            percent,
            bar,
            battery_parts,
            stats,
            stat_values,
            chart,
            tip,
            screen_value: pair_values[0].clone(),
            used_value: pair_values[1].clone(),
            history: RefCell::new(battery_usage::chart(&Default::default(), 0)),
            hovered: Cell::new(None),
            plugged_at: Cell::new(None),
            buttons,
            shown: RefCell::new(None),
            shown_profiles: RefCell::new(None),
            phrase: Cell::new(0),
            cursor: Cell::new(None),
            pulse: Cell::new(1.0),
        });
        let weak = Rc::downgrade(&me);
        me.bar.connect_draw(move |w, cr| {
            if let Some(me) = weak.upgrade() {
                me.draw_bar(w, cr);
            }
            glib::Propagation::Stop
        });
        me.wire_chart();
        me.show_reading(reading());
        me.show_history(load_history());
        me.show_profiles(profiles());
        // Omarchy rotates the phrase every 2.8s.
        // Every 2s (Omarchy's battery check), so plugging in shows at once.
        super::every(2000, &me, |me| me.refresh());
        super::every(2800, &me, |me| {
            if me.shown.borrow().as_ref().is_some_and(Reading::rotating) {
                me.phrase.set(me.phrase.get() + 1);
                me.show_status();
            }
        });
        // The charge bar breathes while charging (opacity 1 to 0.55, 950ms each way).
        let start = std::time::Instant::now();
        super::every(33, &me, move |me| {
            let charging = me.shown.borrow().as_ref().is_some_and(Reading::charging);
            let a = if charging {
                let t = start.elapsed().as_secs_f64() / 0.95;
                let phase = (t * std::f64::consts::PI).cos() * 0.5 + 0.5; // 1 -> 0 -> 1
                0.55 + 0.45 * phase
            } else {
                1.0
            };
            if (a - me.pulse.get()).abs() > 0.005 {
                me.pulse.set(a);
                me.bar.queue_draw();
            }
        });
        me
    }

    fn refresh(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        background(
            || (reading(), profiles(), load_history()),
            move |(r, p, h)| {
                if let Some(me) = weak.upgrade() {
                    me.show_reading(r);
                    me.show_history(h);
                    me.show_profiles(p);
                }
            },
        );
    }

    fn show_reading(&self, r: Option<Reading>) {
        // Keep the last good reading through a blank one (around plug/unplug).
        let Some(mut r) = r.or_else(|| self.shown.borrow().clone()) else {
            super::reveal(&self.battery_parts, false);
            return;
        };
        super::reveal(&self.battery_parts, true);
        // Just plugged in: give the battery 90 s to report a rate measured on
        // external power before reading 0 W as a charge limit holding it.
        let was_on_battery = self.shown.borrow().as_ref().map(|s| s.on_battery);
        if r.on_battery {
            self.plugged_at.set(None);
        } else if was_on_battery == Some(true) {
            self.plugged_at.set(Some(Instant::now()));
        }
        r.rate_stale = self
            .plugged_at
            .get()
            .is_some_and(|t| t.elapsed() < Duration::from_secs(90));
        self.hero_icon.set_text(r.icon());
        self.percent.set_text(&format!("{}%", r.percent));
        // Omarchy 4.6: size and health (when the battery reports it) on the left.
        let rows = [
            ("Battery size".to_string(), r.size.clone()),
            ("Battery health".to_string(), r.health.clone()),
        ];
        let [a, b] = r.flow_rows();
        for ((row, name, value), (n, v)) in
            self.stat_values.iter().zip(rows.into_iter().chain([a, b]))
        {
            name.set_text(&n);
            value.set_text(&v);
            super::reveal(row, !(n == "Battery health" && v.is_empty()));
        }
        self.stats.set_visible(true);
        *self.shown.borrow_mut() = Some(r);
        self.show_status();
        self.bar.queue_draw();
    }

    fn wire_chart(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.chart.connect_draw(move |w, cr| {
            if let Some(me) = weak.upgrade() {
                me.draw_chart(w, cr);
            }
            glib::Propagation::Stop
        });
        // The hovered hour, on entering as well as moving (a pointer can land
        // on the chart without moving over it).
        let at = |w: &gtk::DrawingArea, x: f64| {
            let slot = w.allocated_width() as f64 / 24.0;
            ((x / slot).floor() as i64).clamp(0, 23) as usize
        };
        let weak = Rc::downgrade(self);
        self.chart.connect_motion_notify_event(move |w, e| {
            if let Some(me) = weak.upgrade() {
                me.hover(Some(at(w, e.position().0)));
            }
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(self);
        self.chart.connect_enter_notify_event(move |w, e| {
            if let Some(me) = weak.upgrade() {
                me.hover(Some(at(w, e.position().0)));
            }
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(self);
        self.chart.connect_leave_notify_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                me.hover(None);
            }
            glib::Propagation::Proceed
        });
        // The tooltip follows the hovered hour, 6px over the chart, kept inside it.
        let weak = Rc::downgrade(self);
        self.outer.connect_get_child_position(move |outer, child| {
            let me = weak.upgrade()?;
            if child != me.tip.upcast_ref::<gtk::Widget>() {
                return None;
            }
            let i = me.hovered.get()?;
            let (cx, cy) = me.chart.translate_coordinates(outer, 0, 0)?;
            let cw = me.chart.allocated_width();
            let (_, nat) = me.tip.preferred_size();
            let slot = cw as f64 / 24.0;
            let x = (((i as f64 + 0.5) * slot) - nat.width as f64 / 2.0)
                .round()
                .clamp(0.0, (cw - nat.width).max(0) as f64) as i32;
            Some(gdk::Rectangle::new(
                cx + x,
                cy + 2 - nat.height - 6,
                nat.width,
                nat.height,
            ))
        });
    }

    fn hover(&self, i: Option<usize>) {
        if self.hovered.replace(i) == i {
            return;
        }
        self.chart.queue_draw();
        self.show_tip();
    }

    fn show_tip(&self) {
        let text = self.hovered.get().and_then(|i| {
            let history = self.history.borrow();
            history.columns.get(i).map(tip_text)
        });
        match text {
            Some(t) => {
                self.tip.set_text(&t);
                super::reveal(&self.tip, true);
                self.tip.queue_resize();
            }
            None => super::reveal(&self.tip, false),
        }
    }

    fn show_history(&self, chart: Chart) {
        self.screen_value
            .set_text(&battery_usage::duration(chart.screen));
        self.used_value
            .set_text(&format!("{}%", chart.used.round() as i64));
        *self.history.borrow_mut() = chart;
        self.chart.queue_draw();
        if self.hovered.get().is_some() {
            self.show_tip();
        }
    }

    /// One column per hour, oldest first: the level as a bar (dimmed where it
    /// is only the line between two readings) over a 3px strip filled for the
    /// part of the hour on external power; the hovered hour gets a soft mark.
    fn draw_chart(&self, w: &gtk::DrawingArea, cr: &gtk::cairo::Context) {
        let fg = super::fg_rgb();
        let width = w.allocated_width() as f64;
        let slot = width / 24.0;
        let (top, level_h, gap, strip) = (2.0, 36.0, 3.0, 3.0);
        let total = level_h + gap + strip;
        let history = self.history.borrow();
        for (i, c) in history.columns.iter().enumerate() {
            let x = (i as f64 * slot).round();
            let cw = ((i + 1) as f64 * slot).round() - x - 1.0;
            if self.hovered.get() == Some(i) {
                cr.set_source_rgba(fg.0, fg.1, fg.2, 0.14);
                rounded(cr, x - 1.0, top - 2.0, cw + 2.0, total + 4.0, 2.0);
                let _ = cr.fill();
            }
            if c.level >= 0.0 {
                let h = (level_h * c.level / 100.0).round().max(1.0);
                cr.set_source_rgba(fg.0, fg.1, fg.2, if c.measured { 0.9 } else { 0.3 });
                rounded(cr, x, top + level_h - h, cw, h, 1.0);
                let _ = cr.fill();
            }
            let sy = top + total - strip;
            cr.set_source_rgba(fg.0, fg.1, fg.2, 0.12);
            cr.rectangle(x, sy, cw, strip);
            let _ = cr.fill();
            let filled = (cw * c.plugged as f64 / 3600.0).round();
            if filled > 0.0 {
                cr.set_source_rgba(fg.0, fg.1, fg.2, 1.0);
                cr.rectangle(x, sy, filled, strip);
                let _ = cr.fill();
            }
        }
    }

    fn show_status(&self) {
        if let Some(r) = self.shown.borrow().as_ref() {
            self.status
                .set_text(&r.status(self.phrase.get()).to_uppercase());
        }
    }

    fn draw_bar(&self, w: &gtk::DrawingArea, cr: &gtk::cairo::Context) {
        let fg = super::fg_rgb();
        let ww = w.allocated_width() as f64;
        // An 8px track centred in the 12px row.
        let (hh, top) = (8.0, ((w.allocated_height() as f64 - 8.0) / 2.0).round());
        let pill = |x: f64, width: f64| {
            let r = hh / 2.0;
            cr.new_sub_path();
            cr.arc(
                x + width - r,
                top + r,
                r,
                -std::f64::consts::FRAC_PI_2,
                std::f64::consts::FRAC_PI_2,
            );
            cr.arc(
                x + r,
                top + r,
                r,
                std::f64::consts::FRAC_PI_2,
                3.0 * std::f64::consts::FRAC_PI_2,
            );
            cr.close_path();
        };
        cr.set_source_rgba(fg.0, fg.1, fg.2, 0.12);
        pill(0.0, ww);
        let _ = cr.fill();
        let fraction = self.shown.borrow().as_ref().map_or(0.0, Reading::fraction);
        cr.set_source_rgba(fg.0, fg.1, fg.2, self.pulse.get());
        pill(0.0, (ww * fraction).max(hh));
        let _ = cr.fill();
        // The charge limit's stop, while one is set: 2px, 4px taller than the bar.
        let limit = self.shown.borrow().as_ref().and_then(|r| {
            (r.limit_state == Some("on"))
                .then_some(r.limit_end)
                .flatten()
                .filter(|e| *e > 0 && *e < 100)
        });
        if let Some(end) = limit {
            cr.set_source_rgba(fg.0, fg.1, fg.2, 0.65);
            let x = (ww * end as f64 / 100.0).round() - 1.0;
            cr.rectangle(x, top - 2.0, 2.0, hh + 4.0);
            let _ = cr.fill();
        }
    }

    fn show_profiles(self: &Rc<Self>, p: Option<(Vec<String>, String)>) {
        if *self.shown_profiles.borrow() == p && !self.buttons.children().is_empty() {
            return;
        }
        *self.shown_profiles.borrow_mut() = p.clone();
        clear(&self.buttons);
        let Some((list, active)) = p else {
            let l = label(
                "Power profiles aren't available (power-profiles-daemon isn't running).",
                &["om-body-small", "om-faint"],
            );
            l.set_line_wrap(true);
            self.buttons.set_homogeneous(false);
            self.buttons.pack_start(&l, true, true, 0);
            self.buttons.show_all();
            return;
        };
        self.buttons.set_homogeneous(true);
        for (i, name) in list.iter().enumerate() {
            let b = gtk::Button::new();
            b.style_context().add_class("om-pill");
            b.style_context().add_class("om-profile");
            if *name == active {
                b.style_context().add_class("om-active");
            }
            let inner = hbox(8);
            inner.set_halign(gtk::Align::Center);
            inner.pack_start(
                &label(profile_icon(name), &["om-title", "om-profile-icon"]),
                false,
                false,
                0,
            );
            let text = label(&profile_label(name), &[]);
            text.set_ellipsize(pango::EllipsizeMode::End);
            inner.pack_start(&text, false, false, 0);
            b.add(&inner);
            pointer(&b);
            let weak = Rc::downgrade(self);
            let pick = name.clone();
            b.connect_clicked(move |_| {
                if let Some(me) = weak.upgrade() {
                    me.set(&pick);
                }
            });
            let weak = Rc::downgrade(self);
            b.connect_enter_notify_event(move |_, _| {
                if let Some(me) = weak.upgrade() {
                    me.set_cursor(Some(i));
                }
                glib::Propagation::Proceed
            });
            self.buttons.pack_start(&b, true, true, 0);
        }
        self.buttons.show_all();
        self.paint_cursor();
    }

    fn set_cursor(&self, c: Option<usize>) {
        self.cursor.set(c);
        self.paint_cursor();
    }

    fn paint_cursor(&self) {
        for (i, b) in self.buttons.children().iter().enumerate() {
            let ctx = b.style_context();
            if self.cursor.get() == Some(i) {
                ctx.add_class("om-cursor")
            } else {
                ctx.remove_class("om-cursor")
            }
        }
    }

    fn set(self: &Rc<Self>, name: &str) {
        let name = name.to_string();
        let weak = Rc::downgrade(self);
        background(
            move || match run(
                "powerprofilesctl",
                &["set", &name],
                None,
                Duration::from_secs(10),
            ) {
                Ran::Ok(_) => None,
                Ran::Failed(o) => Some(String::from_utf8_lossy(&o).trim().to_string()),
                Ran::Missing => Some("powerprofilesctl is not installed".into()),
                Ran::TimedOut => Some("timed out".into()),
            },
            move |why| {
                if let Some(why) = why {
                    sys::spawn(
                        "notify-send",
                        &["-a", "Power", "Couldn't change the power profile", &why],
                    );
                }
                if let Some(me) = weak.upgrade() {
                    me.show_profiles(profiles());
                }
            },
        );
    }
}

/// The history as recorded by `nameplate battery-watch`, for the last 24 hours.
fn load_history() -> Chart {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    battery_usage::chart(&battery_usage::load(&battery_usage::path()), now)
}

/// "14:00 – 15:00 used 3.5%" (power.usageHour*): a single-digit change keeps
/// a decimal unless it is zero.
fn tip_text(c: &battery_usage::Column) -> String {
    let at = |t: i64| nameplate::ffi::format_at(t, "%H:%M").unwrap_or_default();
    let (from, to) = (at(c.start), at(c.start + 3600));
    let change = if c.change.abs() < 9.95 {
        (c.change * 10.0).round() / 10.0
    } else {
        c.change.round()
    };
    if c.level < 0.0 || change == 0.0 {
        return format!("{from} – {to}");
    }
    let amount = if change.fract() == 0.0 {
        format!("{}%", change.abs() as i64)
    } else {
        format!("{:.1}%", change.abs())
    };
    let verb = if change > 0.0 { "gained" } else { "used" };
    format!("{from} – {to} {verb} {amount}")
}

fn rounded(cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0);
    use std::f64::consts::{FRAC_PI_2, PI};
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, FRAC_PI_2, PI);
    cr.arc(x + r, y + r, r, PI, 3.0 * FRAC_PI_2);
    cr.close_path();
}

fn separator() -> gtk::Box {
    let s = vbox(0);
    s.style_context().add_class("om-hairline");
    s.set_size_request(-1, 1);
    s
}

fn pointer(w: &impl IsA<gtk::Widget>) {
    w.connect_realize(|w| {
        if let Some(win) = w.window() {
            win.set_cursor(gdk::Cursor::from_name(&w.display(), "pointer").as_ref());
        }
    });
}

impl Panel for Power {
    fn root(&self) -> gtk::Widget {
        self.outer.clone().upcast()
    }
    fn width(&self) -> i32 {
        380
    }
    fn padding(&self) -> u32 {
        OM_PADDING
    }
    /// Arrows move between the profiles, Return picks one (PanelKeyCatcher).
    fn on_key(self: Rc<Self>, event: &gdk::EventKey) -> bool {
        use gdk::keys::constants as k;
        let n = self.buttons.children().len();
        if n == 0 {
            return false;
        }
        let key = event.keyval();
        let step: i64 = if key == k::Left || key == k::Up {
            -1
        } else if key == k::Right || key == k::Down {
            1
        } else {
            0
        };
        if step != 0 {
            let next = match self.cursor.get() {
                // The first press shows the cursor where the active profile is.
                None => self
                    .shown_profiles
                    .borrow()
                    .as_ref()
                    .and_then(|(l, a)| l.iter().position(|p| p == a))
                    .unwrap_or(0),
                Some(i) => (i as i64 + step).clamp(0, n as i64 - 1) as usize,
            };
            self.set_cursor(Some(next));
            return true;
        }
        if key == k::Return || key == k::KP_Enter || key == k::space {
            if let Some(i) = self.cursor.get() {
                let name = self
                    .shown_profiles
                    .borrow()
                    .as_ref()
                    .and_then(|(l, _)| l.get(i).cloned());
                if let Some(name) = name {
                    self.set(&name);
                }
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_come_bottom_up_with_the_active_one() {
        let text = "  performance:\n    CpuDriver:\tintel_pstate\n\n* balanced:\n    CpuDriver:\tintel_pstate\n\n  power-saver:\n";
        assert_eq!(
            parse_profiles(text),
            (
                vec![
                    "power-saver".into(),
                    "balanced".into(),
                    "performance".into()
                ],
                "balanced".into()
            )
        );
    }

    #[test]
    fn readings_like_omarchy_battery_status() {
        let dir = std::env::temp_dir().join(format!("np-power-{}", std::process::id()));
        let bat = dir.join("BAT0");
        std::fs::create_dir_all(&bat).unwrap();
        std::fs::write(bat.join("power_now"), "13100000\n").unwrap();
        std::fs::write(bat.join("cycle_count"), "214\n").unwrap();
        let info = "  native-path:          BAT0\n  power supply:         yes\n  state:               discharging\n  energy:              43.46 Wh\n  energy-full:         53.0 Wh\n  energy-rate:         12.0 W\n  time to empty:       3.4 hours\n  percentage:          82%\n";
        let r = read_info(info, &dir);
        assert_eq!(r.percent, 82);
        assert_eq!(r.rate, "13.1W"); // the live sysfs draw, not UPower's
        assert_eq!(r.size, "53Wh");
        assert_eq!(r.time, "3h 19m"); // 43.46 Wh over 13.1 W
        assert_eq!(r.cycles, "214");
        assert!(r.on_battery);
        assert_eq!(r.icon(), "\u{f0082}"); // floor(0.82 * 10) = 8 in Omarchy's list
        assert_eq!(r.flow_rows()[0], ("Time left".into(), "3h 19m".into()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(duration(60), "1h");
        assert_eq!(duration(45), "45m");
    }

    #[test]
    fn a_charge_limit_holds() {
        let r = Reading {
            percent: 80,
            state: "pending-charge".into(),
            threshold: "75-80%".into(),
            ..Reading::default()
        };
        assert!(r.threshold_active());
        assert_eq!(r.status(0), "Holding at 75-80%"); // Omarchy 4.6's heroStatusText
        assert_eq!(
            r.flow_rows(),
            [
                ("Charge limit".into(), "75-80%".into()),
                ("Battery state".into(), "Holding".into())
            ]
        );
    }
}
