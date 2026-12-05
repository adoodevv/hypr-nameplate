//! The world clock, ported from Omarchy 4.5's Elsewhen (MIT, by Jason Fried,
//! in Omarchy's shell/plugins/panels/elsewhen): the cities and their times,
//! the daylight in each, the greetings, the search, the first-run cities,
//! and the small globe. The panel (nameplate-shell's worldclock.rs) draws it.
//!
//! The cities live in ~/.config/nameplate/worldclock.json:
//! {"cities": [{"name", "zone", "lat"?, "lon"?, "region"?}], "here"?,
//!  "hour24"?, "offsetMode"?: "home"|"utc", "units"?: "C"|"F"}

use crate::json::{self, Value};
use crate::sys;
use std::collections::HashMap;
use std::f64::consts::PI;
use std::path::PathBuf;
use std::sync::OnceLock;

pub const DAY_MINUTES: f64 = 1440.0;
const DEG: f64 = PI / 180.0;
pub const AXIAL_TILT: f64 = 23.44;

// ------------------------------------------------------------------ cities --

#[derive(Clone, Debug, Default, PartialEq)]
pub struct City {
    pub label: String,
    /// The IANA zone, "Europe/Paris".
    pub id: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    /// "Ashanti, GH", for a place found by the geocoder.
    pub region: String,
}

impl City {
    pub fn new(label: &str, id: &str) -> City {
        City {
            label: label.into(),
            id: id.into(),
            ..City::default()
        }
    }
    /// How the weather is kept for it: "Paris|Europe/Paris".
    pub fn key(&self) -> String {
        format!("{}|{}", self.label, self.id)
    }
    pub fn coords(&self) -> Option<(f64, f64)> {
        Some((self.lat?, self.lon?))
    }
    fn with_place(mut self, lat: Option<f64>, lon: Option<f64>, region: &str) -> City {
        if let (Some(a), Some(o)) = (lat, lon) {
            if a.is_finite() && o.is_finite() && a.abs() <= 90.0 && o.abs() <= 180.0 {
                self.lat = Some(a);
                self.lon = Some(o);
            }
        }
        let region = region.split_whitespace().collect::<Vec<_>>().join(" ");
        if !region.is_empty() {
            self.region = region;
        }
        self
    }
}

/// Settings, as the widget's shell.json entry holds them in Omarchy.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub cities: Vec<City>,
    /// Where you are, when named ("It's 3:16 PM here in Kumasi").
    pub here: Option<City>,
    pub hour24: Option<bool>,
    pub utc_offsets: bool,
    pub units: Option<char>,
}

fn settings_file() -> PathBuf {
    sys::app_dir().join("worldclock.json")
}

fn valid_zone(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_+-/".contains(c))
}

pub fn label_for_zone(id: &str) -> String {
    id.rsplit('/').next().unwrap_or(id).replace('_', " ")
}

fn clean_label(s: &str) -> String {
    s.replace([',', '|'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn city_from(v: &Value) -> Option<City> {
    let id = v.str_of("zone").trim().to_string();
    if !valid_zone(&id) {
        return None;
    }
    let label = clean_label(v.str_of("name"));
    let label = if label.is_empty() {
        label_for_zone(&id)
    } else {
        label
    };
    Some(City::new(&label, &id).with_place(
        v.get("lat").and_then(Value::as_f64),
        v.get("lon").and_then(Value::as_f64),
        v.str_of("region"),
    ))
}

pub fn load() -> Settings {
    let Some(v) = sys::read(settings_file()).and_then(|t| json::parse(&t)) else {
        // The plain list the bar's first world clock used: "Name  Zone" per line.
        let cities = sys::read(sys::app_dir().join("clocks"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let words: Vec<&str> = l.split_whitespace().collect();
                let id = *words.last()?;
                (valid_zone(id) && !l.trim_start().starts_with('#')).then(|| {
                    let name = words[..words.len() - 1].join(" ");
                    let label = if name.is_empty() {
                        label_for_zone(id)
                    } else {
                        name
                    };
                    City::new(&label, id)
                })
            })
            .collect();
        return Settings {
            cities,
            ..Settings::default()
        };
    };
    Settings {
        cities: v
            .get("cities")
            .map(Value::as_array)
            .unwrap_or_default()
            .iter()
            .filter_map(city_from)
            .collect(),
        here: v.get("here").and_then(city_from),
        hour24: v.get("hour24").and_then(Value::as_bool),
        utc_offsets: v.str_of("offsetMode") == "utc",
        units: match v.str_of("units").trim().to_uppercase().as_str() {
            "C" => Some('C'),
            "F" => Some('F'),
            _ => None,
        },
    }
}

fn city_json(c: &City) -> String {
    let mut s = format!(
        "{{\"name\": {}, \"zone\": {}",
        json::quote(&c.label),
        json::quote(&c.id)
    );
    if let (Some(a), Some(o)) = (c.lat, c.lon) {
        s.push_str(&format!(", \"lat\": {a}, \"lon\": {o}"));
    }
    if !c.region.is_empty() {
        s.push_str(&format!(", \"region\": {}", json::quote(&c.region)));
    }
    s.push('}');
    s
}

pub fn save(s: &Settings) -> std::io::Result<()> {
    let cities: Vec<String> = s
        .cities
        .iter()
        .map(|c| format!("    {}", city_json(c)))
        .collect();
    let mut text = format!("{{\n  \"cities\": [\n{}\n  ]", cities.join(",\n"));
    if let Some(h) = &s.here {
        text.push_str(&format!(",\n  \"here\": {}", city_json(h)));
    }
    if let Some(h) = s.hour24 {
        text.push_str(&format!(",\n  \"hour24\": {h}"));
    }
    if s.utc_offsets {
        text.push_str(",\n  \"offsetMode\": \"utc\"");
    }
    if let Some(u) = s.units {
        text.push_str(&format!(",\n  \"units\": \"{u}\""));
    }
    text.push_str("\n}\n");
    sys::write_atomic(settings_file(), &text)
}

/// Add a city (a second Springfield becomes "Springfield (Missouri)").
pub fn add_city(cities: &[City], c: City) -> Vec<City> {
    if !valid_zone(&c.id) {
        return cities.to_vec();
    }
    let mut c = c;
    c.label = clean_label(&c.label);
    if c.label.is_empty() {
        c.label = label_for_zone(&c.id);
    }
    if let Some(at) = cities
        .iter()
        .position(|x| x.label == c.label && x.id == c.id)
    {
        let same = match (cities[at].coords(), c.coords()) {
            (Some(a), Some(b)) => near(a, b),
            _ => true,
        };
        if same {
            return cities.to_vec();
        }
        let first = clean_label(c.region.split(',').next().unwrap_or(""));
        let named = if first.is_empty() {
            c.label.clone()
        } else {
            format!("{} ({first})", c.label)
        };
        if named == c.label || cities.iter().any(|x| x.id == c.id && x.label == named) {
            return cities.to_vec();
        }
        c.label = named;
    }
    let mut out = cities.to_vec();
    out.push(c);
    out
}

fn near(a: (f64, f64), b: (f64, f64)) -> bool {
    (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01
}

// ------------------------------------------------------------ time zones --

/// A zone's abbreviation and offset now.
#[derive(Clone, Debug, PartialEq)]
pub struct Probe {
    pub abbr: String,
    pub offset_minutes: i64,
}

/// "+0530" -> 330
pub fn parse_offset(s: &str) -> Option<i64> {
    let s = s.trim();
    let (sign, rest) = match s.as_bytes().first()? {
        b'+' => (1, &s[1..]),
        b'-' => (-1, &s[1..]),
        _ => return None,
    };
    if rest.len() != 4 || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(sign * (rest[..2].parse::<i64>().ok()? * 60 + rest[2..].parse::<i64>().ok()?))
}

/// One `date` per zone, as Elsewhen's probe does (the C library knows every
/// zone's rules; this process keeps its own TZ).
pub fn probe(ids: &[String]) -> HashMap<String, Probe> {
    let mut args = vec!["-c", "for z; do TZ=\"$z\" date \"+$z|%Z|%z\"; done", "bash"];
    let ids: Vec<&str> = ids
        .iter()
        .map(String::as_str)
        .filter(|i| valid_zone(i))
        .collect();
    if ids.is_empty() {
        return HashMap::new();
    }
    args.extend(ids);
    parse_probe(&sys::output("bash", &args).unwrap_or_default())
}

pub fn parse_probe(text: &str) -> HashMap<String, Probe> {
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('|').collect();
            let (id, abbr, off) = (
                f.first()?.trim(),
                f.get(1)?.trim(),
                parse_offset(f.get(2)?)?,
            );
            (!id.is_empty()).then(|| {
                (
                    id.to_string(),
                    Probe {
                        abbr: abbr.into(),
                        offset_minutes: off,
                    },
                )
            })
        })
        .collect()
}

/// This machine's zone: timedatectl's, else /etc/timezone, else the localtime link.
pub fn local_zone() -> String {
    let z = sys::output("timedatectl", &["show", "-p", "Timezone", "--value"]).unwrap_or_default();
    if valid_zone(z.trim()) {
        return z.trim().to_string();
    }
    let z = sys::read("/etc/timezone").unwrap_or_default();
    if valid_zone(z.trim()) {
        return z.trim().to_string();
    }
    std::fs::read_link("/etc/localtime")
        .ok()
        .and_then(|p| {
            p.to_str()
                .and_then(|s| s.split("zoneinfo/").nth(1))
                .map(str::to_string)
        })
        .unwrap_or_default()
}

/// Every zone the system knows: timedatectl's list, or without systemd
/// the tz database's own tables.
pub fn zone_catalog() -> Vec<String> {
    let listed = sys::output("timedatectl", &["list-timezones"]).unwrap_or_default();
    let mut zones: Vec<String> = listed.lines().map(|l| l.trim().to_string()).collect();
    if zones.iter().all(|z| z.is_empty()) {
        zones = ["zone1970.tab", "zone.tab"]
            .iter()
            .filter_map(|f| sys::read(format!("/usr/share/zoneinfo/{f}")))
            .flat_map(|t| {
                t.lines()
                    .filter(|l| !l.starts_with('#'))
                    .filter_map(|l| l.split('\t').nth(2).map(str::to_string))
                    .collect::<Vec<_>>()
            })
            .collect();
        zones.sort();
        zones.dedup();
    }
    zones.retain(|l| l.contains('/') && valid_zone(l));
    zones
}

// -------------------------------------------------------------- the clock --

/// A moment's date and time in one zone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parts {
    pub year: i64,
    /// 0-11
    pub month: u32,
    pub day: u32,
    /// 0 is Sunday
    pub weekday: u32,
    pub hour: u32,
    pub minute: u32,
}

/// Days since 1970-01-01 to (y, m 1-12, d), Howard Hinnant's civil_from_days.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

pub fn parts(now_ms: f64, offset_minutes: i64) -> Parts {
    let ms = now_ms as i64 + offset_minutes * 60_000;
    let days = ms.div_euclid(86_400_000);
    let mins = ms.rem_euclid(86_400_000) / 60_000;
    let (y, m, d) = civil(days);
    Parts {
        year: y,
        month: m - 1,
        day: d,
        weekday: (days + 4).rem_euclid(7) as u32,
        hour: (mins / 60) as u32,
        minute: (mins % 60) as u32,
    }
}

fn day_number(p: &Parts) -> i64 {
    // inverse of civil(), days_from_civil
    let (y, m, d) = (
        p.year - i64::from(p.month < 2),
        p.month as i64 + 1,
        p.day as i64,
    );
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub fn format_time(p: &Parts, hour24: bool) -> String {
    if hour24 {
        return format!("{:02}:{:02}", p.hour, p.minute);
    }
    let h = if p.hour % 12 == 0 { 12 } else { p.hour % 12 };
    format!("{h}:{:02}", p.minute)
}

pub fn meridiem(p: &Parts) -> &'static str {
    if p.hour < 12 {
        "AM"
    } else {
        "PM"
    }
}

/// "Fri Nov 27"
pub fn format_date(p: &Parts) -> String {
    format!(
        "{} {} {}",
        WEEKDAYS[p.weekday as usize], MONTHS[p.month as usize], p.day
    )
}

pub fn day_label(delta: i64) -> String {
    match delta {
        0 => String::new(),
        1 => "Tomorrow".into(),
        -1 => "Yesterday".into(),
        d if d > 0 => format!("+{d} days"),
        d => format!("-{} days", -d),
    }
}

/// "dawn" before 8, "day", "dusk" from 17, "night" from 20 to 6.
pub fn phase(p: &Parts) -> &'static str {
    match p.hour {
        h if !(6..20).contains(&h) => "night",
        h if h < 8 => "dawn",
        h if h < 17 => "day",
        _ => "dusk",
    }
}

/// "+1h", "-8h", "+5.5h"; empty for the same offset as here.
pub fn relative_offset(zone: i64, local: i64) -> String {
    let diff = zone - local;
    if diff == 0 {
        return String::new();
    }
    let hours = (diff as f64 / 60.0 * 10.0).round() / 10.0;
    format!("{}{}h", if diff > 0 { "+" } else { "" }, trim_number(hours))
}

fn trim_number(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// "UTC+5:45", "UTC-8", "UTC"
pub fn utc_label(minutes: i64) -> String {
    if minutes == 0 {
        return "UTC".into();
    }
    let a = minutes.abs();
    let mins = if a % 60 == 0 {
        String::new()
    } else {
        format!(":{:02}", a % 60)
    };
    format!("UTC{}{}{mins}", if minutes < 0 { "-" } else { "+" }, a / 60)
}

/// One city's line, as Elsewhen's rowFor builds it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub ready: bool,
    pub abbr: String,
    pub offset_minutes: i64,
    pub time: String,
    pub hour: u32,
    pub meridiem: String,
    pub date: String,
    pub day_label: String,
    pub phase: &'static str,
    /// How far through its day, 0..1.
    pub progress: f64,
    /// Its clock's daylight hours (6 to 18), for a city without coordinates.
    pub lit: bool,
    pub relative: String,
}

pub fn row(info: Option<&Probe>, now_ms: f64, local_offset: i64, hour24: bool) -> Row {
    let Some(info) = info else {
        return Row::default();
    };
    let p = parts(now_ms, info.offset_minutes);
    let here = parts(now_ms, local_offset);
    let progress = (p.hour * 60 + p.minute) as f64 / DAY_MINUTES;
    Row {
        ready: true,
        abbr: info.abbr.clone(),
        offset_minutes: info.offset_minutes,
        time: format_time(&p, hour24),
        hour: p.hour,
        meridiem: if hour24 {
            String::new()
        } else {
            meridiem(&p).into()
        },
        date: format_date(&p),
        day_label: day_label(day_number(&p) - day_number(&here)),
        phase: phase(&p),
        progress,
        lit: (0.25..0.75).contains(&progress),
        relative: relative_offset(info.offset_minutes, local_offset),
    }
}

/// Dragging a city's daylight strip to `fraction` of its day: the minutes to
/// move every clock by (the shorter way round).
pub fn scrub_delta(fraction: f64, city_minutes: f64) -> f64 {
    let mut d = fraction.clamp(0.0, 1.0) * DAY_MINUTES - city_minutes;
    while d > DAY_MINUTES / 2.0 {
        d -= DAY_MINUTES;
    }
    while d <= -DAY_MINUTES / 2.0 {
        d += DAY_MINUTES;
    }
    d
}

/// "+3h 20m", "-1d 2h"; empty for none.
pub fn scrub_label(minutes: f64) -> String {
    let m = minutes.round() as i64;
    if m == 0 {
        return String::new();
    }
    let a = m.abs();
    let (d, h, r) = (a / 1440, a % 1440 / 60, a % 60);
    let mut parts = Vec::new();
    if d > 0 {
        parts.push(format!("{d}d"));
    }
    if h > 0 {
        parts.push(format!("{h}h"));
    }
    if r > 0 {
        parts.push(format!("{r}m"));
    }
    format!("{}{}", if m > 0 { "+" } else { "-" }, parts.join(" "))
}

/// "6:42 AM" (or "06:42") for minutes into a day.
pub fn minute_of_day(minute: f64, hour24: bool) -> String {
    let m = (minute.round() as i64).rem_euclid(1440);
    let p = Parts {
        year: 0,
        month: 0,
        day: 1,
        weekday: 0,
        hour: (m / 60) as u32,
        minute: (m % 60) as u32,
    };
    let t = format_time(&p, hour24);
    if hour24 {
        t
    } else {
        format!("{t} {}", meridiem(&p))
    }
}

// --------------------------------------------------------------- greetings --

struct Greetings {
    langs: HashMap<String, Vec<(u32, String, String)>>,
    zones: HashMap<String, String>,
}

fn greetings() -> &'static Greetings {
    static G: OnceLock<Greetings> = OnceLock::new();
    G.get_or_init(|| {
        let v = json::parse(include_str!("elsewhen/greetings.json")).unwrap_or(Value::Null);
        let mut langs = HashMap::new();
        if let Some(Value::Object(m)) = v.get("langs") {
            for (k, bands) in m.iter() {
                let b = bands
                    .as_array()
                    .iter()
                    .filter_map(|b| {
                        let a = b.as_array();
                        Some((
                            a.first()?.as_f64()? as u32,
                            a.get(1)?.as_str()?.to_string(),
                            a.get(2)?.as_str()?.to_string(),
                        ))
                    })
                    .collect();
                langs.insert(k.clone(), b);
            }
        }
        let mut zones = HashMap::new();
        if let Some(Value::Object(m)) = v.get("zones") {
            for (k, lang) in m.iter() {
                zones.insert(k.clone(), lang.as_str().unwrap_or("en").to_string());
            }
        }
        Greetings { langs, zones }
    })
}

/// What you'd hear said at this hour where the clock is: ("Bonsoir", roman).
pub fn greeting(zone: &str, hour: u32) -> (String, String) {
    let g = greetings();
    let key = g.zones.get(zone).map(String::as_str).unwrap_or("en");
    let Some(bands) = g.langs.get(key).or_else(|| g.langs.get("en")) else {
        return Default::default();
    };
    let mut band = bands.first();
    for b in bands.iter().skip(1) {
        if b.0 > hour.min(23) {
            break;
        }
        band = Some(b);
    }
    band.map(|b| (b.1.clone(), b.2.clone())).unwrap_or_default()
}

// ------------------------------------------------------------ the search --

/// A city the search can offer.
#[derive(Clone, Debug, PartialEq)]
pub struct Option_ {
    pub label: String,
    /// The zone.
    pub value: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub region: String,
}

/// Well-known cities that keep another city's zone (Elsewhen's CITY_ALIASES).
const CITY_ALIASES: &[(&str, &str)] = &[
    ("Miami", "America/New_York"),
    ("Boca Raton", "America/New_York"),
    ("Boston", "America/New_York"),
    ("Philadelphia", "America/New_York"),
    ("Washington DC", "America/New_York"),
    ("Atlanta", "America/New_York"),
    ("Orlando", "America/New_York"),
    ("Tampa", "America/New_York"),
    ("Charlotte", "America/New_York"),
    ("Pittsburgh", "America/New_York"),
    ("Cleveland", "America/New_York"),
    ("Chicago", "America/Chicago"),
    ("Austin", "America/Chicago"),
    ("Dallas", "America/Chicago"),
    ("Houston", "America/Chicago"),
    ("San Antonio", "America/Chicago"),
    ("Nashville", "America/Chicago"),
    ("New Orleans", "America/Chicago"),
    ("Minneapolis", "America/Chicago"),
    ("Kansas City", "America/Chicago"),
    ("St. Louis", "America/Chicago"),
    ("Memphis", "America/Chicago"),
    ("Salt Lake City", "America/Denver"),
    ("Albuquerque", "America/Denver"),
    ("Colorado Springs", "America/Denver"),
    ("Boulder", "America/Denver"),
    ("Tucson", "America/Phoenix"),
    ("Scottsdale", "America/Phoenix"),
    ("San Francisco", "America/Los_Angeles"),
    ("San Diego", "America/Los_Angeles"),
    ("San Jose", "America/Los_Angeles"),
    ("Oakland", "America/Los_Angeles"),
    ("Sacramento", "America/Los_Angeles"),
    ("Seattle", "America/Los_Angeles"),
    ("Portland", "America/Los_Angeles"),
    ("Las Vegas", "America/Los_Angeles"),
    ("Montreal", "America/Toronto"),
    ("Ottawa", "America/Toronto"),
    ("Calgary", "America/Edmonton"),
    ("Victoria", "America/Vancouver"),
    ("Rio de Janeiro", "America/Sao_Paulo"),
    ("Brasilia", "America/Sao_Paulo"),
    ("Guadalajara", "America/Mexico_City"),
    ("Manchester", "Europe/London"),
    ("Edinburgh", "Europe/London"),
    ("Glasgow", "Europe/London"),
    ("Birmingham", "Europe/London"),
    ("Cambridge", "Europe/London"),
    ("Oxford", "Europe/London"),
    ("Munich", "Europe/Berlin"),
    ("Frankfurt", "Europe/Berlin"),
    ("Hamburg", "Europe/Berlin"),
    ("Cologne", "Europe/Berlin"),
    ("Lyon", "Europe/Paris"),
    ("Marseille", "Europe/Paris"),
    ("Nice", "Europe/Paris"),
    ("Barcelona", "Europe/Madrid"),
    ("Valencia", "Europe/Madrid"),
    ("Seville", "Europe/Madrid"),
    ("Milan", "Europe/Rome"),
    ("Naples", "Europe/Rome"),
    ("Florence", "Europe/Rome"),
    ("Venice", "Europe/Rome"),
    ("Turin", "Europe/Rome"),
    ("Rotterdam", "Europe/Amsterdam"),
    ("Geneva", "Europe/Zurich"),
    ("Basel", "Europe/Zurich"),
    ("Gothenburg", "Europe/Stockholm"),
    ("Porto", "Europe/Lisbon"),
    ("Krakow", "Europe/Warsaw"),
    ("St Petersburg", "Europe/Moscow"),
    ("Beijing", "Asia/Shanghai"),
    ("Shenzhen", "Asia/Shanghai"),
    ("Guangzhou", "Asia/Shanghai"),
    ("Osaka", "Asia/Tokyo"),
    ("Kyoto", "Asia/Tokyo"),
    ("Yokohama", "Asia/Tokyo"),
    ("Nagoya", "Asia/Tokyo"),
    ("Busan", "Asia/Seoul"),
    ("Mumbai", "Asia/Kolkata"),
    ("Delhi", "Asia/Kolkata"),
    ("New Delhi", "Asia/Kolkata"),
    ("Bangalore", "Asia/Kolkata"),
    ("Bengaluru", "Asia/Kolkata"),
    ("Chennai", "Asia/Kolkata"),
    ("Hyderabad", "Asia/Kolkata"),
    ("Pune", "Asia/Kolkata"),
    ("Abu Dhabi", "Asia/Dubai"),
    ("Tel Aviv", "Asia/Jerusalem"),
    ("Canberra", "Australia/Sydney"),
    ("Cape Town", "Africa/Johannesburg"),
    ("Durban", "Africa/Johannesburg"),
    ("Alexandria", "Africa/Cairo"),
];

/// Every zone as a city (its own name), the aliases too, sorted; the ones
/// already on the list left out.
pub fn zone_options(catalog: &[String], existing: &[City]) -> Vec<Option_> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut offer = |id: &str, label: String| {
        if existing.iter().any(|c| c.id == id && c.label == label)
            || !seen.insert((label.clone(), id.to_string()))
        {
            return;
        }
        out.push(Option_ {
            label,
            value: id.into(),
            lat: None,
            lon: None,
            region: String::new(),
        });
    };
    for id in catalog {
        offer(id, label_for_zone(id));
    }
    for (label, id) in CITY_ALIASES {
        offer(id, label.to_string());
    }
    out.sort_by(|a, b| a.label.cmp(&b.label));
    out
}

/// Names that start with the query first, then any containing it (in the
/// name or the zone); six at most.
pub fn search_zones(options: &[Option_], query: &str, limit: usize) -> Vec<Option_> {
    let q = query.trim().to_lowercase();
    let (mut starts, mut contains) = (Vec::new(), Vec::new());
    for o in options {
        let label = o.label.to_lowercase();
        if q.is_empty() || label.starts_with(&q) {
            starts.push(o.clone());
            if q.is_empty() && starts.len() >= limit {
                break;
            }
        } else if label.contains(&q) || o.value.to_lowercase().contains(&q) {
            contains.push(o.clone());
        }
    }
    starts.extend(contains);
    starts.truncate(limit);
    starts
}

/// Places from Open-Meteo's geocoder, with the zone each keeps.
pub fn place_options(text: &str) -> Vec<Option_> {
    let Some(v) = json::parse(text) else {
        return Vec::new();
    };
    let mut seen = std::collections::HashSet::new();
    v.get("results")
        .map(Value::as_array)
        .unwrap_or_default()
        .iter()
        .take(10)
        .filter_map(|r| {
            let zone = r.str_of("timezone").to_string();
            let name = clean_label(r.str_of("name"));
            if name.is_empty() || !valid_zone(&zone) || !zone.contains('/') {
                return None;
            }
            let (lat, lon) = (r.get("latitude")?.as_f64()?, r.get("longitude")?.as_f64()?);
            let mut region = Vec::new();
            let admin = clean_label(r.str_of("admin1"));
            if !admin.is_empty() && admin != name {
                region.push(admin);
            }
            let country = clean_label(if r.str_of("country_code").is_empty() {
                r.str_of("country")
            } else {
                r.str_of("country_code")
            });
            if !country.is_empty() {
                region.push(if country.len() == 2 {
                    country.to_uppercase()
                } else {
                    country
                });
            }
            let region = region.join(", ");
            seen.insert(format!("{name}\0{region}\0{zone}"))
                .then_some(Option_ {
                    label: name,
                    value: zone,
                    lat: Some(lat),
                    lon: Some(lon),
                    region,
                })
        })
        .collect()
}

/// The zone matches, then the places not already on the list (a city both
/// know is shown once, taking the place's region and coordinates).
pub fn merge_places(
    offline: &[Option_],
    places: &[Option_],
    existing: &[City],
    limit: usize,
) -> Vec<Option_> {
    let mut out = offline.to_vec();
    let n = out.len();
    for p in places {
        let tracked = existing.iter().any(|row| {
            row.id == p.value
                && match (row.coords(), p.lat.zip(p.lon)) {
                    (Some(a), Some(b)) => near(a, b),
                    (None, _) => row.label.to_lowercase() == p.label.to_lowercase(),
                    _ => false,
                }
        });
        if tracked {
            continue;
        }
        let twin = out[..n]
            .iter()
            .position(|o| o.value == p.value && o.label.to_lowercase() == p.label.to_lowercase());
        match twin {
            Some(t) if out[t].lat.is_none() => {
                out[t].lat = p.lat;
                out[t].lon = p.lon;
                out[t].region = p.region.clone();
            }
            Some(t)
                if out[t]
                    .lat
                    .zip(out[t].lon)
                    .zip(p.lat.zip(p.lon))
                    .is_some_and(|(a, b)| near(a, b)) => {}
            _ => out.push(p.clone()),
        }
    }
    out.truncate(limit);
    out
}

// --------------------------------------------------------------- first run --

const SEED: &[(&str, &str, u8)] = &[
    ("Honolulu", "Pacific/Honolulu", 3),
    ("Anchorage", "America/Anchorage", 3),
    ("Los Angeles", "America/Los_Angeles", 2),
    ("Vancouver", "America/Vancouver", 3),
    ("Mexico City", "America/Mexico_City", 3),
    ("Chicago", "America/Chicago", 3),
    ("New York", "America/New_York", 1),
    ("Sao Paulo", "America/Sao_Paulo", 2),
    ("Buenos Aires", "America/Argentina/Buenos_Aires", 3),
    ("Reykjavik", "Atlantic/Reykjavik", 3),
    ("London", "Europe/London", 1),
    ("Lisbon", "Europe/Lisbon", 3),
    ("Paris", "Europe/Paris", 1),
    ("Berlin", "Europe/Berlin", 3),
    ("Madrid", "Europe/Madrid", 3),
    ("Rome", "Europe/Rome", 3),
    ("Cairo", "Africa/Cairo", 3),
    ("Johannesburg", "Africa/Johannesburg", 3),
    ("Istanbul", "Europe/Istanbul", 3),
    ("Moscow", "Europe/Moscow", 3),
    ("Nairobi", "Africa/Nairobi", 3),
    ("Dubai", "Asia/Dubai", 2),
    ("Karachi", "Asia/Karachi", 3),
    ("Delhi", "Asia/Kolkata", 2),
    ("Bangkok", "Asia/Bangkok", 3),
    ("Jakarta", "Asia/Jakarta", 3),
    ("Singapore", "Asia/Singapore", 2),
    ("Hong Kong", "Asia/Hong_Kong", 2),
    ("Shanghai", "Asia/Shanghai", 2),
    ("Perth", "Australia/Perth", 3),
    ("Seoul", "Asia/Seoul", 3),
    ("Tokyo", "Asia/Tokyo", 1),
    ("Sydney", "Australia/Sydney", 2),
    ("Auckland", "Pacific/Auckland", 3),
];

pub fn seed_zone_ids() -> Vec<String> {
    SEED.iter().map(|s| s.1.to_string()).collect()
}

/// The first list: where you are, then four well-known cities spread round
/// the clock from it, at least 3 hours from home and from each other (the gap
/// relaxing to 2, then 1, where the world is too empty), eastward.
pub fn seed(home: &City, offsets: &HashMap<String, i64>) -> Vec<City> {
    let Some(&home_off) = offsets.get(&home.id) else {
        return vec![
            City::new("Los Angeles", "America/Los_Angeles"),
            City::new("Paris", "Europe/Paris"),
            City::new("Tokyo", "Asia/Tokyo"),
        ];
    };
    let east = |off: i64| (off - home_off).rem_euclid(1440);
    let dial = |a: i64, b: i64| {
        let d = (a - b).abs() % 1440;
        d.min(1440 - d)
    };
    let mut picked: Vec<(String, String, i64)> = Vec::new();
    for gap in [180, 120, 60] {
        picked.clear();
        for rank in 1..=3 {
            for (label, id, r) in SEED {
                if *r != rank
                    || picked.len() >= 4
                    || *id == home.id
                    || label.to_lowercase() == home.label.to_lowercase()
                {
                    continue;
                }
                let Some(&off) = offsets.get(*id) else {
                    continue;
                };
                let e = east(off);
                if e.min(1440 - e) < gap || picked.iter().any(|p| dial(p.2, e) < gap) {
                    continue;
                }
                picked.push((label.to_string(), id.to_string(), e));
            }
        }
        if picked.len() >= 4 {
            break;
        }
    }
    picked.sort_by_key(|p| p.2);
    let mut out = vec![home.clone()];
    out.extend(picked.into_iter().map(|p| City::new(&p.0, &p.1)));
    out
}

// --------------------------------------------------------- the sun, moon --

/// Where the sun is overhead at `ms` (lat, lon), Elsewhen's low-precision solar model.
pub fn subsolar(ms: f64) -> (f64, f64) {
    let jd = ms / 86_400_000.0 + 2_440_587.5;
    let n = jd - 2_451_545.0;
    let l = (280.460 + 0.985_647_4 * n) % 360.0;
    let g = ((357.528 + 0.985_600_3 * n) % 360.0) * DEG;
    let lambda = (l + 1.915 * g.sin() + 0.020 * (2.0 * g).sin()) * DEG;
    let eps = (AXIAL_TILT - 0.000_000_4 * n) * DEG;
    let decl = (eps.sin() * lambda.sin()).asin() / DEG;
    let alpha = (eps.cos() * lambda.sin()).atan2(lambda.cos()) / DEG;
    let eot = (l - alpha + 540.0) % 360.0 - 180.0;
    let secs = (ms / 1000.0).rem_euclid(86_400.0);
    let utc_hours = secs / 3600.0;
    let lon = -15.0 * (utc_hours - 12.0) - eot;
    (decl, ((lon + 540.0) % 360.0) - 180.0)
}

fn wrap180(d: f64) -> f64 {
    ((d + 540.0) % 360.0) - 180.0
}

pub fn local_midnight_ms(ms: f64, offset_minutes: i64) -> f64 {
    let local = ms + offset_minutes as f64 * 60_000.0;
    (local / 86_400_000.0).floor() * 86_400_000.0 - offset_minutes as f64 * 60_000.0
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sun {
    MidnightSun,
    PolarNight,
    /// Sunrise and sunset, minutes after local midnight.
    Normal(f64, f64),
}

pub fn sun_times(lat: f64, lon: f64, ms: f64, offset_minutes: i64) -> Sun {
    let midnight = local_midnight_ms(ms, offset_minutes);
    let mut noon = midnight + 43_200_000.0;
    for _ in 0..3 {
        noon += wrap180(subsolar(noon).1 - lon) / 15.0 * 3_600_000.0;
    }
    let dec = subsolar(noon).0;
    let cos_h = ((-0.833 * DEG).sin() - (lat * DEG).sin() * (dec * DEG).sin())
        / ((lat * DEG).cos() * (dec * DEG).cos());
    if cos_h <= -1.0 {
        return Sun::MidnightSun;
    }
    if cos_h >= 1.0 {
        return Sun::PolarNight;
    }
    let half = cos_h.acos() / DEG / 15.0 * 3_600_000.0;
    Sun::Normal(
        (noon - half - midnight) / 60_000.0,
        (noon + half - midnight) / 60_000.0,
    )
}

/// The lit stretches of a day, as fractions (0..1).
pub fn lit_spans(s: Sun) -> Vec<(f64, f64)> {
    match s {
        Sun::PolarNight => Vec::new(),
        Sun::MidnightSun => vec![(0.0, 1.0)],
        Sun::Normal(rise, set) => [-1440.0, 0.0, 1440.0]
            .iter()
            .filter_map(|shift| {
                let a = (rise + shift).clamp(0.0, 1440.0);
                let b = (set + shift).clamp(0.0, 1440.0);
                (b > a).then_some((a / 1440.0, b / 1440.0))
            })
            .collect(),
    }
}

pub fn lit_at(s: Sun, minutes: f64) -> bool {
    match s {
        Sun::MidnightSun => true,
        Sun::PolarNight => false,
        Sun::Normal(rise, set) => [-1440.0, 0.0, 1440.0]
            .iter()
            .any(|sh| minutes >= rise + sh && minutes < set + sh),
    }
}

/// 0 new, 0.25 first quarter, 0.5 full.
pub fn moon_phase(ms: f64) -> f64 {
    let jd = ms / 86_400_000.0 + 2_440_587.5;
    ((jd - 2_451_550.1) / 29.530_588_853).rem_euclid(1.0)
}

/// The moon's lit part as an outline around (0, 0), radius r.
pub fn moon_outline(phase: f64, r: f64, steps: usize) -> Vec<(f64, f64)> {
    let squash = (2.0 * PI * phase).cos();
    let side = if phase > 0.5 { -1.0 } else { 1.0 };
    let mut out = Vec::new();
    for i in 0..=steps {
        let t = PI * i as f64 / steps as f64;
        out.push((side * r * t.sin(), -r * t.cos()));
    }
    for i in (0..=steps).rev() {
        let t = PI * i as f64 / steps as f64;
        out.push((side * r * squash * t.sin(), -r * t.cos()));
    }
    out
}

// ---------------------------------------------------------------- globe --

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
    pub visible: bool,
}

/// Orthographic projection with `spin` the longitude facing you.
pub fn project(lat: f64, lon: f64, spin: f64, view_lat: f64, r: f64) -> Point {
    let (phi, lam, p0) = (lat * DEG, (lon - spin) * DEG, view_lat * DEG);
    let cosc = p0.sin() * phi.sin() + p0.cos() * phi.cos() * lam.cos();
    Point {
        x: r * phi.cos() * lam.sin(),
        y: -r * (p0.cos() * phi.sin() - p0.sin() * phi.cos() * lam.cos()),
        visible: cosc > 0.0,
    }
}

fn limb_crossing(a: (f64, f64), b: (f64, f64), spin: f64, view_lat: f64, r: f64) -> Option<Point> {
    if (b.1 - a.1).abs() > 180.0 {
        return None;
    }
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..8 {
        let m = (lo + hi) / 2.0;
        if project(
            a.0 + (b.0 - a.0) * m,
            a.1 + (b.1 - a.1) * m,
            spin,
            view_lat,
            r,
        )
        .visible
        {
            lo = m;
        } else {
            hi = m;
        }
    }
    Some(project(
        a.0 + (b.0 - a.0) * lo,
        a.1 + (b.1 - a.1) * lo,
        spin,
        view_lat,
        r,
    ))
}

/// A line of (lat, lon) points cut to the side facing you.
pub fn visible_segments(pts: &[(f64, f64)], spin: f64, view_lat: f64, r: f64) -> Vec<Vec<Point>> {
    let (mut out, mut run) = (Vec::new(), Vec::new());
    let mut prev: Option<((f64, f64), bool)> = None;
    for &pt in pts {
        let p = project(pt.0, pt.1, spin, view_lat, r);
        if p.visible {
            if let (true, Some((pv, false))) = (run.is_empty(), prev) {
                if let Some(e) = limb_crossing(pt, pv, spin, view_lat, r) {
                    run.push(e);
                }
            }
            run.push(p);
        } else {
            if let (false, Some((pv, _))) = (run.is_empty(), prev) {
                if let Some(e) = limb_crossing(pv, pt, spin, view_lat, r) {
                    run.push(e);
                }
            }
            if run.len() > 1 {
                out.push(std::mem::take(&mut run));
            }
            run.clear();
        }
        prev = Some((pt, p.visible));
    }
    if run.len() > 1 {
        out.push(run);
    }
    out
}

/// A land ring ([lon, lat, lon, lat, ...]) cut to the disc, following the rim where it leaves it.
pub fn clip_ring(ring: &[f64], spin: f64, view_lat: f64, r: f64) -> Vec<(f64, f64)> {
    let pts: Vec<(f64, f64)> = ring
        .chunks(2)
        .filter(|c| c.len() == 2)
        .map(|c| (c[1], c[0]))
        .collect();
    let mut out: Vec<(Point, bool)> = Vec::new();
    for i in 0..pts.len() {
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        let (pa, pb) = (
            project(a.0, a.1, spin, view_lat, r),
            project(b.0, b.1, spin, view_lat, r),
        );
        if pa.visible && pb.visible {
            out.push((pb, false));
        } else if pa.visible {
            if let Some(e) = limb_crossing(a, b, spin, view_lat, r) {
                out.push((e, true));
            }
        } else if pb.visible {
            if let Some(e) = limb_crossing(b, a, spin, view_lat, r) {
                out.push((e, true));
            }
            out.push((pb, false));
        }
    }
    if out.len() < 3 {
        return Vec::new();
    }
    let mut res = Vec::new();
    for j in 0..out.len() {
        res.push((out[j].0.x, out[j].0.y));
        let nx = out[(j + 1) % out.len()];
        if !out[j].1 || !nx.1 {
            continue;
        }
        let a0 = out[j].0.y.atan2(out[j].0.x);
        let mut d = nx.0.y.atan2(nx.0.x) - a0;
        while d > PI {
            d -= 2.0 * PI;
        }
        while d < -PI {
            d += 2.0 * PI;
        }
        let steps = ((d.abs() / 0.15).round() as usize).max(1);
        for t in 1..steps {
            let a = a0 + d * t as f64 / steps as f64;
            res.push((r * a.cos(), r * a.sin()));
        }
    }
    res
}

/// Natural Earth's 110m land (public domain), as Elsewhen ships it.
pub fn land() -> &'static [Vec<f64>] {
    static LAND: OnceLock<Vec<Vec<f64>>> = OnceLock::new();
    LAND.get_or_init(|| {
        json::parse(include_str!("elsewhen/world.json"))
            .map(|v| {
                v.as_array()
                    .iter()
                    .map(|r| r.as_array().iter().filter_map(Value::as_f64).collect())
                    .collect()
            })
            .unwrap_or_default()
    })
}

/// One of the globe's own cities: (name, zone, lat, lon, rank).
pub type GlobeCity = (String, String, f64, f64, u8);

pub fn globe_cities() -> &'static [GlobeCity] {
    static C: OnceLock<Vec<GlobeCity>> = OnceLock::new();
    C.get_or_init(|| {
        json::parse(include_str!("elsewhen/cities.json"))
            .map(|v| {
                v.as_array()
                    .iter()
                    .filter_map(|c| {
                        let a = c.as_array();
                        Some((
                            a.first()?.as_str()?.to_string(),
                            a.get(1)?.as_str()?.to_string(),
                            a.get(2)?.as_f64()?,
                            a.get(3)?.as_f64()?,
                            a.get(4)?.as_f64()? as u8,
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    })
}

/// The sun's height over (lat, lon) in degrees, below the horizon negative.
pub fn solar_elevation(lat: f64, lon: f64, sub: (f64, f64)) -> f64 {
    let cosz = (lat * DEG).sin() * (sub.0 * DEG).sin()
        + (lat * DEG).cos() * (sub.0 * DEG).cos() * ((lon - sub.1) * DEG).cos();
    cosz.clamp(-1.0, 1.0).asin() / DEG
}

/// -0.833 allows for refraction and the sun's disc, as sunrise tables do.
pub fn is_daylight(lat: f64, lon: f64, sub: (f64, f64)) -> bool {
    solar_elevation(lat, lon, sub) > -0.833
}

/// The great circle 90 degrees from the subsolar point: the day/night line,
/// as (lat, lon) points.
pub fn terminator(sub: (f64, f64), steps: usize) -> Vec<(f64, f64)> {
    let cross = |u: [f64; 3], v: [f64; 3]| {
        [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ]
    };
    let norm = |v: [f64; 3]| {
        let m = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        let m = if m == 0.0 { 1.0 } else { m };
        [v[0] / m, v[1] / m, v[2] / m]
    };
    let (slat, slon) = (sub.0 * DEG, sub.1 * DEG);
    let s = [slat.cos() * slon.cos(), slat.cos() * slon.sin(), slat.sin()];
    let up = if s[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
    let a = norm(cross(up, s));
    let b = norm(cross(s, a));
    (0..=steps)
        .map(|i| {
            let t = i as f64 / steps as f64 * 2.0 * PI;
            let v = [
                a[0] * t.cos() + b[0] * t.sin(),
                a[1] * t.cos() + b[1] * t.sin(),
                a[2] * t.cos() + b[2] * t.sin(),
            ];
            (v[2].asin() / DEG, v[1].atan2(v[0]) / DEG)
        })
        .collect()
}

/// A city on the drawn globe: its place in the cities list and on the disc.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plot {
    pub index: usize,
    pub x: f64,
    pub y: f64,
    pub cosc: f64,
    pub rank: u8,
    pub keep: bool,
}

/// Keep points, in priority order, that clear every kept point by `min`;
/// those marked `keep` always survive.
pub fn declutter(points: &[Plot], min: f64) -> Vec<Plot> {
    let mut kept: Vec<Plot> = Vec::new();
    for p in points {
        if p.keep || !kept.iter().any(|k| (p.x - k.x).hypot(p.y - k.y) < min) {
            kept.push(*p);
        }
    }
    kept
}

/// A placed name: which city, and its box.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub index: usize,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Names beside their dots, the most important first, none overlapping;
/// one that would run past `max_x` goes on the left of its dot.
/// (index, name length, x, y, rank, cosc)
pub fn layout_labels(
    candidates: &[(usize, usize, f64, f64, u8, f64)],
    char_w: f64,
    line_h: f64,
    limit: usize,
    max_x: f64,
    gap: f64,
) -> Vec<Placed> {
    let mut sorted = candidates.to_vec();
    sorted.sort_by(|p, q| p.4.cmp(&q.4).then(q.5.total_cmp(&p.5)));
    let mut placed: Vec<Placed> = Vec::new();
    for (index, len, cx, cy, _, _) in sorted {
        let w = len as f64 * char_w;
        let mut x = cx + gap;
        if x + w > max_x {
            x = cx - gap - w;
        }
        let b = Placed { index, x, y: cy - line_h / 2.0, w, h: line_h };
        if placed
            .iter()
            .any(|o| b.x < o.x + o.w && b.x + b.w > o.x && b.y < o.y + o.h && b.y + b.h > o.y)
        {
            continue;
        }
        placed.push(b);
        if limit > 0 && placed.len() >= limit {
            break;
        }
    }
    placed
}

/// Signed degrees in (-180, 180] to turn from one longitude to another.
pub fn shortest_turn(from: f64, to: f64) -> f64 {
    let d = ((to - from) % 360.0 + 360.0) % 360.0;
    if d > 180.0 {
        d - 360.0
    } else {
        d
    }
}

/// Home first, then the globe's own cities, then tracked and session ones
/// with coordinates; one per name.
pub fn merge_cities(
    home: Option<&GlobeCity>,
    built_in: &[GlobeCity],
    tracked: &[GlobeCity],
    session: &[GlobeCity],
) -> Vec<GlobeCity> {
    let mut out: Vec<GlobeCity> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut add = |c: &GlobeCity| {
        if seen.insert(c.0.to_lowercase()) {
            out.push(c.clone());
        }
    };
    if let Some(h) = home {
        add(h);
    }
    for c in built_in.iter().chain(tracked).chain(session) {
        add(c);
    }
    out
}

/// A city tapped on the globe in this machine's zone becomes here: Some(name)
/// to store, Some("") to go back to the zone's own city, None for no change.
pub fn home_city_after_tap(label: &str, zone: &str, chosen: &str, local: &str) -> Option<String> {
    let name = label.trim();
    if name.is_empty() || local.is_empty() || zone != local {
        return None;
    }
    let zone_city = label_for_zone(local);
    let current = if chosen.trim().is_empty() { zone_city.as_str() } else { chosen.trim() };
    if name == current {
        return None;
    }
    Some(if name == zone_city { String::new() } else { name.to_string() })
}

// The list's rows knocked aside one after another as the globe comes in,
// alternating sides (Elsewhen's knock).
const KNOCK_STAGGER: f64 = 0.09;
const KNOCK_MAX_LEAD: f64 = 0.5;
pub const KNOCK_TILT: f64 = 14.0;
pub const KNOCK_SHRINK: f64 = 0.18;

pub fn knock_at(index: usize, zoom: f64) -> f64 {
    let lead = KNOCK_MAX_LEAD.min(index as f64 * KNOCK_STAGGER);
    ((zoom - lead) / (1.0 - lead)).clamp(0.0, 1.0)
}

pub fn knock_side(index: usize) -> f64 {
    if index % 2 == 0 {
        -1.0
    } else {
        1.0
    }
}

// --------------------------------------------------------------- weather --

/// Each city's temperature (°C) and WMO weather code, kept 20 minutes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fact {
    pub lat: f64,
    pub lon: f64,
    pub celsius: Option<f64>,
    pub code: Option<i64>,
    /// When read (unix seconds).
    pub at: u64,
}

fn facts_file() -> PathBuf {
    sys::home().join(".cache/nameplate/worldclock-weather.json")
}

pub fn cached_facts() -> HashMap<String, Fact> {
    let mut out = HashMap::new();
    if let Some(Value::Object(m)) = sys::read(facts_file()).and_then(|t| json::parse(&t)) {
        for (k, v) in m.iter() {
            let (Some(lat), Some(lon)) = (
                v.get("lat").and_then(Value::as_f64),
                v.get("lon").and_then(Value::as_f64),
            ) else {
                continue;
            };
            out.insert(
                k.clone(),
                Fact {
                    lat,
                    lon,
                    celsius: v.get("c").and_then(Value::as_f64),
                    code: v.get("w").and_then(Value::as_f64).map(|w| w as i64),
                    at: v.get("at").and_then(Value::as_f64).unwrap_or(0.0) as u64,
                },
            );
        }
    }
    out
}

fn save_facts(facts: &HashMap<String, Fact>) {
    let mut keys: Vec<&String> = facts.keys().collect();
    keys.sort();
    let body: Vec<String> = keys
        .iter()
        .map(|k| {
            let f = &facts[*k];
            let mut s = format!(
                "{}: {{\"lat\": {}, \"lon\": {}, \"at\": {}",
                json::quote(k),
                f.lat,
                f.lon,
                f.at
            );
            if let Some(c) = f.celsius {
                s.push_str(&format!(", \"c\": {c}"));
            }
            if let Some(w) = f.code {
                s.push_str(&format!(", \"w\": {w}"));
            }
            s + "}"
        })
        .collect();
    if let Some(dir) = facts_file().parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = sys::write_atomic(facts_file(), &format!("{{{}}}\n", body.join(", ")));
}

fn curl(url: &str) -> Option<String> {
    sys::output(
        "curl",
        &[
            "-fsS",
            "--max-time",
            "8",
            "-A",
            crate::weather::USER_AGENT,
            url,
        ],
    )
    .filter(|t| !t.trim().is_empty())
}

pub fn geocode_url(name: &str) -> String {
    format!(
        "https://geocoding-api.open-meteo.com/v1/search?count=10&language=en&format=json&name={}",
        crate::weather::percent_encode(name)
    )
}

/// Search places (three letters or more), as the add-a-city field does.
pub fn search_places(query: &str) -> Vec<Option_> {
    let q = query.split_whitespace().collect::<Vec<_>>().join(" ");
    if q.chars().count() < 3 {
        return Vec::new();
    }
    curl(&geocode_url(&q))
        .map(|t| place_options(&t))
        .unwrap_or_default()
}

/// Where a zone's own city is, from the tz database's zone1970.tab.
pub fn zone_tab_coords(tab: &str, zone: &str) -> Option<(f64, f64)> {
    let line = tab
        .lines()
        .find(|l| !l.starts_with('#') && l.split('\t').nth(2) == Some(zone))?;
    let c = line.split('\t').nth(1)?;
    let split = c[1..].find(['+', '-'])? + 1;
    let dms = |s: &str, deg: usize| -> Option<f64> {
        let sign = if s.starts_with('-') { -1.0 } else { 1.0 };
        let d = &s[1..];
        let whole: f64 = d.get(..deg)?.parse().ok()?;
        let min: f64 = d.get(deg..deg + 2)?.parse().ok()?;
        let sec: f64 = d
            .get(deg + 2..deg + 4)
            .and_then(|x| x.parse().ok())
            .unwrap_or(0.0);
        Some(sign * (whole + min / 60.0 + sec / 3600.0))
    };
    let r = |v: f64| (v * 1e4).round() / 1e4;
    Some((r(dms(&c[..split], 2)?), r(dms(&c[split..], 3)?)))
}

/// Coordinates for every city (stored, else the geocoder's place in its
/// zone, else its zone's city), then the weather where it's older than 20
/// minutes or the spot moved. Runs the network; call off the main thread.
pub fn refresh_facts(cities: &[City], now_secs: u64) -> HashMap<String, Fact> {
    let mut facts = cached_facts();
    let tab = sys::read("/usr/share/zoneinfo/zone1970.tab").unwrap_or_default();
    let mut want: Vec<(String, f64, f64)> = Vec::new();
    for c in cities {
        let key = c.key();
        let known = facts.get(&key).map(|f| (f.lat, f.lon));
        let coords = c.coords().or(known).or_else(|| {
            let text = curl(&geocode_url(&c.label))?;
            let v = json::parse(&text)?;
            let results = v
                .get("results")
                .map(Value::as_array)
                .unwrap_or_default()
                .to_vec();
            let best = results
                .iter()
                .find(|r| r.str_of("timezone") == c.id)
                .or(results.first())?;
            Some((
                best.get("latitude")?.as_f64()?,
                best.get("longitude")?.as_f64()?,
            ))
        });
        let Some((lat, lon)) = coords.or_else(|| zone_tab_coords(&tab, &c.id)) else {
            continue;
        };
        let stale = facts.get(&key).map_or(true, |f| {
            now_secs.saturating_sub(f.at) >= 20 * 60
                || f.celsius.is_none()
                || !near((f.lat, f.lon), (lat, lon))
        });
        if stale {
            want.push((key, lat, lon));
        } else if let Some(f) = facts.get_mut(&key) {
            f.lat = lat;
            f.lon = lon;
        }
    }
    if !want.is_empty() {
        let lats: Vec<String> = want.iter().map(|w| w.1.to_string()).collect();
        let lons: Vec<String> = want.iter().map(|w| w.2.to_string()).collect();
        let url = format!(
            "https://api.open-meteo.com/v1/forecast?current=temperature_2m,weather_code&temperature_unit=celsius&latitude={}&longitude={}",
            lats.join(","),
            lons.join(",")
        );
        let answers = curl(&url).and_then(|t| json::parse(&t)).map(|v| match v {
            Value::Array(a) => a,
            other => vec![other],
        });
        for (i, (key, lat, lon)) in want.iter().enumerate() {
            let cur = answers
                .as_ref()
                .and_then(|a| a.get(i))
                .and_then(|v| v.get("current"));
            let celsius = cur
                .and_then(|c| c.get("temperature_2m"))
                .and_then(Value::as_f64);
            let entry = facts.entry(key.clone()).or_default();
            entry.lat = *lat;
            entry.lon = *lon;
            if celsius.is_some() {
                entry.celsius = celsius.map(|c| (c * 10.0).round() / 10.0);
                entry.code = cur
                    .and_then(|c| c.get("weather_code"))
                    .and_then(Value::as_f64)
                    .map(|w| w as i64);
                entry.at = now_secs;
            }
        }
    }
    save_facts(&facts);
    facts
}

/// Elsewhen's weather glyphs (Material Design icons).
pub fn weather_glyph(code: Option<i64>) -> &'static str {
    match code {
        Some(0 | 1) => "\u{f05a8}",
        Some(2) => "\u{f0595}",
        Some(3 | 45 | 48) => "\u{f0590}",
        Some(71..=77 | 85 | 86) => "\u{f0598}",
        Some(51..=67 | 80..=82 | 95..=99) => "\u{f0597}",
        _ => "",
    }
}

pub fn format_temp(celsius: Option<f64>, units: char) -> String {
    match celsius {
        None => String::new(),
        Some(c) if units == 'F' => format!("{}°F", (c * 9.0 / 5.0 + 32.0).round()),
        Some(c) => format!("{}°C", c.round()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_parts_and_labels() {
        // 2026-11-27 15:16 UTC
        let ms = 1_795_792_560_000.0;
        let p = parts(ms, 0);
        assert_eq!(
            (p.year, p.month, p.day, p.weekday, p.hour, p.minute),
            (2026, 10, 27, 5, 15, 16)
        );
        assert_eq!(format_date(&p), "Fri Nov 27");
        assert_eq!(
            (format_time(&p, false), meridiem(&p)),
            ("3:16".into(), "PM")
        );
        let tokyo = row(
            Some(&Probe {
                abbr: "JST".into(),
                offset_minutes: 540,
            }),
            ms,
            0,
            false,
        );
        assert_eq!(
            (
                tokyo.time.as_str(),
                tokyo.meridiem.as_str(),
                tokyo.day_label.as_str(),
                tokyo.relative.as_str()
            ),
            ("12:16", "AM", "Tomorrow", "+9h")
        );
        assert_eq!(tokyo.phase, "night");
        let la = row(
            Some(&Probe {
                abbr: "PST".into(),
                offset_minutes: -480,
            }),
            ms,
            0,
            true,
        );
        assert_eq!(
            (
                la.time.as_str(),
                la.relative.as_str(),
                la.day_label.as_str()
            ),
            ("07:16", "-8h", "")
        );
        assert_eq!(utc_label(345), "UTC+5:45");
        assert_eq!(utc_label(-480), "UTC-8");
        assert_eq!(relative_offset(330, 0), "+5.5h");
        assert_eq!(parse_offset("-0330"), Some(-210));
        assert_eq!(scrub_label(200.0), "+3h 20m");
        assert_eq!(scrub_delta(0.0, 1380.0), 60.0);
    }

    #[test]
    fn globe_model() {
        // Noon at Greenwich on an equinox: lit there, dark on the far side.
        let sub = (0.0, 0.0);
        assert!(is_daylight(51.5, 0.0, sub) && !is_daylight(0.0, 180.0, sub));
        let line = terminator(sub, 4);
        assert_eq!(line.len(), 5);
        assert!(line.iter().all(|(la, lo)| (solar_elevation(*la, *lo, sub)).abs() < 1e-6));
        assert_eq!(shortest_turn(170.0, -170.0), 20.0);
        assert_eq!(shortest_turn(-170.0, 170.0), -20.0);
        assert_eq!(knock_at(0, 0.5), 0.5);
        assert_eq!(knock_at(10, 0.5), 0.0);
        let p = |i, x, keep| Plot { index: i, x, y: 0.0, cosc: 1.0, rank: 1, keep };
        let kept = declutter(&[p(0, 0.0, false), p(1, 5.0, false), p(2, 5.0, true), p(3, 30.0, false)], 19.0);
        assert_eq!(kept.iter().map(|k| k.index).collect::<Vec<_>>(), [0, 2, 3]);
        let placed = layout_labels(&[(0, 5, 100.0, 0.0, 0, 1.0), (1, 5, 100.0, 2.0, 1, 1.0)], 6.0, 13.0, 14, 120.0, 6.0);
        assert_eq!(placed.len(), 1);
        assert!(placed[0].x < 100.0, "runs past the edge: placed left");
        let home = ("Kumasi".to_string(), "Africa/Accra".to_string(), 6.7, -1.6, 0u8);
        let merged = merge_cities(Some(&home), globe_cities(), &[], &[]);
        assert_eq!(merged[0].0, "Kumasi");
        assert!(merged.len() > 50);
        assert_eq!(home_city_after_tap("Kumasi", "Africa/Accra", "", "Africa/Accra").as_deref(), Some("Kumasi"));
        assert_eq!(home_city_after_tap("Accra", "Africa/Accra", "Kumasi", "Africa/Accra").as_deref(), Some(""));
        assert_eq!(home_city_after_tap("Lagos", "Africa/Lagos", "", "Africa/Accra"), None);
    }

    #[test]
    fn probe_and_seed() {
        let p = parse_probe("Europe/Paris|CET|+0100\nbad line\nAsia/Kathmandu|+0545|+0545\n");
        assert_eq!(p["Asia/Kathmandu"].offset_minutes, 345);
        let mut offs: HashMap<String, i64> = SEED.iter().map(|s| (s.1.to_string(), 0)).collect();
        for (id, o) in [
            ("America/Los_Angeles", -480),
            ("America/New_York", -300),
            ("Europe/London", 0),
            ("Asia/Dubai", 240),
            ("Asia/Tokyo", 540),
            ("Asia/Kolkata", 330),
            ("Australia/Sydney", 660),
            ("Asia/Shanghai", 480),
            ("Asia/Singapore", 480),
            ("Asia/Hong_Kong", 480),
            ("America/Sao_Paulo", -180),
            ("Europe/Paris", 60),
        ] {
            offs.insert(id.into(), o);
        }
        let s = seed(&City::new("Los Angeles", "America/Los_Angeles"), &offs);
        let names: Vec<&str> = s.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            names,
            ["Los Angeles", "New York", "London", "Dubai", "Tokyo"]
        ); // as Elsewhen's docs say
    }

    #[test]
    fn search_and_places() {
        let opts = zone_options(
            &[
                "Europe/Paris".into(),
                "America/Los_Angeles".into(),
                "Africa/Accra".into(),
            ],
            &[],
        );
        let found = search_zones(&opts, "par", 6);
        assert_eq!(found[0].label, "Paris");
        assert!(search_zones(&opts, "oakl", 6)
            .iter()
            .any(|o| o.value == "America/Los_Angeles"));
        let places = place_options(
            r#"{"results":[{"name":"Kumasi","admin1":"Ashanti","country_code":"gh","timezone":"Africa/Accra","latitude":6.688,"longitude":-1.624}]}"#,
        );
        assert_eq!(places[0].region, "Ashanti, GH");
        let merged = merge_places(&search_zones(&opts, "kum", 6), &places, &[], 10);
        assert_eq!(merged.len(), 1);
        let two = add_city(
            &[City::new("Springfield", "America/Chicago").with_place(
                Some(39.8),
                Some(-89.6),
                "Illinois, US",
            )],
            City::new("Springfield", "America/Chicago").with_place(
                Some(37.2),
                Some(-93.3),
                "Missouri, US",
            ),
        );
        assert_eq!(two[1].label, "Springfield (Missouri)");
    }

    #[test]
    fn greetings_sun_and_globe() {
        assert_eq!(greeting("Europe/Paris", 20).0, "Bonsoir");
        assert_eq!(greeting("Africa/Accra", 9).0, "Maakye");
        assert_eq!(greeting("Etc/GMT+5", 9).0, "Good morning");
        // Accra, late November: about 05:55 to 17:45 local (UTC)
        let Sun::Normal(rise, set) = sun_times(5.6, -0.19, 1_795_792_560_000.0, 0) else {
            panic!()
        };
        assert!(
            (340.0..370.0).contains(&rise) && (1050.0..1080.0).contains(&set),
            "{rise} {set}"
        );
        assert!(lit_at(Sun::Normal(rise, set), 720.0) && !lit_at(Sun::Normal(rise, set), 60.0));
        assert!(!land().is_empty() && globe_cities().len() > 50);
        let p = project(0.0, 0.0, 0.0, 0.0, 10.0);
        assert!(p.visible && p.x.abs() < 1e-9);
        assert!(!project(0.0, 180.0, 0.0, 0.0, 10.0).visible);
        assert_eq!(
            zone_tab_coords("GB\t+513030-0000731\tEurope/London\n", "Europe/London"),
            Some((51.5083, -0.1253))
        );
        assert!((0.0..1.0).contains(&moon_phase(1_795_792_560_000.0)));
    }
}
