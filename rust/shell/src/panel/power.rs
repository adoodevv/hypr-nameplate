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
use nameplate::sys;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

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
            "charging" if f < 0.99 => self.watts <= 0.2 || self.hours_to_full >= 8.0,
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
    Some(read_info(&info, &supply_dir()))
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
    let threshold_of = |key: &str, file: &str| -> Option<u32> {
        field(info, key)
            .and_then(|v| v.trim_end_matches('%').trim().parse::<f64>().ok())
            .map(|v| v as u32)
            .or_else(|| sysfs_number(&bat.join(file)).map(|v| v as u32))
    };
    let end = threshold_of("charge-end-threshold", "charge_control_end_threshold");
    let start = threshold_of("charge-start-threshold", "charge_control_start_threshold");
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
            sys::read(p.join("type")).is_some_and(|t| t.trim() == "Mains")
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
    root: gtk::Box,
    hero_icon: gtk::Label,
    status: gtk::Label,
    percent: gtk::Label,
    bar: gtk::DrawingArea,
    battery_parts: gtk::Box,
    stats: gtk::Box,
    stat_values: Vec<(gtk::Label, gtk::Label)>,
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
        let hero_icon = label("", &["om-display"]);
        hero_icon.set_valign(gtk::Align::Center);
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

        // The charge bar: 8px, round, fg at 0.12 behind the fg fill.
        let bar = gtk::DrawingArea::new();
        bar.set_size_request(-1, 8);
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
                stat_values.push((name, value));
            }
            stats.pack_start(&col, true, true, 0);
        }
        battery_parts.pack_start(&stats, false, false, 0);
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

        let me = Rc::new(Power {
            root,
            hero_icon,
            status,
            percent,
            bar,
            battery_parts,
            stats,
            stat_values,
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
        me.show_reading(reading());
        me.show_profiles(profiles());
        // Omarchy refreshes every 5s and rotates the phrase every 2.8s.
        super::every(5000, &me, |me| me.refresh());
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
            || (reading(), profiles()),
            move |(r, p)| {
                if let Some(me) = weak.upgrade() {
                    me.show_reading(r);
                    me.show_profiles(p);
                }
            },
        );
    }

    fn show_reading(&self, r: Option<Reading>) {
        // Keep the last good reading through a blank one (around plug/unplug).
        let Some(r) = r.or_else(|| self.shown.borrow().clone()) else {
            super::reveal(&self.battery_parts, false);
            return;
        };
        super::reveal(&self.battery_parts, true);
        self.hero_icon.set_text(r.icon());
        self.percent.set_text(&format!("{}%", r.percent));
        let rows = [
            ("Battery size".to_string(), r.size.clone()),
            (
                "Charge cycles".to_string(),
                if r.cycles.is_empty() {
                    "—".into()
                } else {
                    r.cycles.clone()
                },
            ),
        ];
        let [a, b] = r.flow_rows();
        for ((name, value), (n, v)) in self.stat_values.iter().zip(rows.into_iter().chain([a, b])) {
            name.set_text(&n);
            value.set_text(&v);
        }
        self.stats.set_visible(true);
        *self.shown.borrow_mut() = Some(r);
        self.show_status();
        self.bar.queue_draw();
    }

    fn show_status(&self) {
        if let Some(r) = self.shown.borrow().as_ref() {
            self.status
                .set_text(&r.status(self.phrase.get()).to_uppercase());
        }
    }

    fn draw_bar(&self, w: &gtk::DrawingArea, cr: &gtk::cairo::Context) {
        let fg = super::fg_rgb();
        let (ww, hh) = (w.allocated_width() as f64, w.allocated_height() as f64);
        let pill = |x: f64, width: f64| {
            let r = hh / 2.0;
            cr.new_sub_path();
            cr.arc(
                x + width - r,
                r,
                r,
                -std::f64::consts::FRAC_PI_2,
                std::f64::consts::FRAC_PI_2,
            );
            cr.arc(
                x + r,
                r,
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
        self.root.clone().upcast()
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
        assert_eq!(r.status(0), "Threshold");
        assert_eq!(
            r.flow_rows(),
            [
                ("Charge limit".into(), "75-80%".into()),
                ("Battery state".into(), "Holding".into())
            ]
        );
    }
}
