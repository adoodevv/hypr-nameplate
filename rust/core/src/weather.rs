//! The weather, the way Omarchy 4.5's weather widget gets it: the place from
//! ~/.config/nameplate/weather.json ({"name", "latitude", "longitude"}, set
//! by picking a city in the panel), or with none set, wherever wttr.in places
//! this network. Current conditions and the next three days come from
//! Open-Meteo, wttr.in's own reading standing in when Open-Meteo can't answer.
//!
//! One fetch serves the bar and the panel: it is kept in
//! ~/.cache/nameplate/weather-report.json and reused for 15 minutes.

use crate::json::{self, Value};
use crate::sys;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// Open-Meteo answers curl's own User-Agent with 403 (fixed in Omarchy after 4.5).
pub const USER_AGENT: &str = "nameplate-shell (+https://github.com/adoodevv/hypr-nameplate)";
const FRESH: u64 = 15 * 60;

/// Where the weather is for, as weather.json holds it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Place {
    pub name: String,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    /// Its ISO 3166 code ("GH"), when picked from the search: it decides °F
    /// or °C before (and without) wttr.in naming the country (Omarchy 4.6).
    pub country: String,
}

/// An ISO 3166-1 alpha-2 code, upper-cased; anything else is unknown.
pub fn country_code(value: &str) -> String {
    let code = value.trim().to_uppercase();
    if code.len() == 2 && code.chars().all(|c| c.is_ascii_uppercase()) {
        code
    } else {
        String::new()
    }
}

impl Place {
    pub fn is_auto(&self) -> bool {
        self.name.is_empty() && self.latitude.is_none()
    }
    fn coordinates(&self) -> Option<(f64, f64)> {
        Some((self.latitude?, self.longitude?))
            .filter(|(la, lo)| la.abs() <= 90.0 && lo.abs() <= 180.0)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Current {
    pub temp_c: f64,
    pub feels_c: Option<f64>,
    pub wind_kmh: Option<f64>,
    pub humidity: Option<f64>,
    /// The icon for it, by day or night.
    pub icon: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Day {
    /// "2026-11-28"
    pub date: String,
    pub max_c: Option<f64>,
    pub min_c: Option<f64>,
    pub icon: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    /// The place's name as shown ("Accra").
    pub name: String,
    /// The country, for choosing °F (the US, Liberia, Myanmar) or °C.
    pub country: String,
    pub current: Option<Current>,
    pub days: Vec<Day>,
}

impl Report {
    /// °F or °C: the picked place's country first, then the one wttr.in
    /// named, then the measurement locale.
    pub fn imperial(&self) -> bool {
        let picked = place().country;
        uses_imperial(if picked.is_empty() { &self.country } else { &picked })
    }
    /// The bar's text: the icon alone, like Omarchy's.
    pub fn icon(&self) -> &str {
        self.current.as_ref().map_or("", |c| c.icon.as_str())
    }
}

fn place_file() -> PathBuf {
    sys::app_dir().join("weather.json")
}

fn cache_file() -> PathBuf {
    sys::home().join(".cache/nameplate/weather-report.json")
}

/// The stored place. An older plain-text weather-location (a city name) still counts.
pub fn place() -> Place {
    if let Some(v) = sys::read(place_file()).and_then(|t| json::parse(&t)) {
        // Coordinates off the globe count as none.
        let la = v.get("latitude").and_then(Value::as_f64);
        let lo = v.get("longitude").and_then(Value::as_f64);
        let ok = matches!((la, lo), (Some(a), Some(o)) if a.abs() <= 90.0 && o.abs() <= 180.0);
        return Place {
            name: v.str_of("name").trim().to_string(),
            latitude: la.filter(|_| ok),
            longitude: lo.filter(|_| ok),
            country: country_code(v.str_of("country")),
        };
    }
    Place {
        name: sys::read(sys::app_dir().join("weather-location"))
            .unwrap_or_default()
            .trim()
            .to_string(),
        ..Place::default()
    }
}

/// Store a place (empty name: back to automatic) and drop the old reading.
pub fn set_place(p: &Place) -> std::io::Result<()> {
    let _ = std::fs::remove_file(cache_file());
    let _ = std::fs::remove_file(sys::app_dir().join("weather-location"));
    if p.name.is_empty() {
        return match std::fs::remove_file(place_file()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let mut text = format!("{{\"name\": {}", json::quote(&p.name));
    if let Some((la, lo)) = p.coordinates() {
        text.push_str(&format!(", \"latitude\": {la}, \"longitude\": {lo}"));
    }
    let country = country_code(&p.country);
    if !country.is_empty() {
        text.push_str(&format!(", \"country\": {}", json::quote(&country)));
    }
    text.push_str("}\n");
    sys::write_atomic(place_file(), &text)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The last reading and when it was taken, whatever its age.
pub fn cached() -> Option<(Report, u64)> {
    let v = json::parse(&sys::read(cache_file())?)?;
    let at = v.get("time").and_then(Value::as_f64)? as u64;
    if v.get("place").and_then(Value::as_str) != Some(place_key(&place()).as_str()) {
        return None; // read for somewhere else
    }
    Some((report_from(&v), at))
}

/// The reading, fetched again when older than 15 minutes (or `force`).
/// A failed fetch keeps showing the last good one.
pub fn report(force: bool) -> Option<Report> {
    let old = cached();
    if let Some((r, at)) = &old {
        if !force && now().saturating_sub(*at) < FRESH {
            return Some(r.clone());
        }
    }
    fetch().or(old.map(|(r, _)| r))
}

fn place_key(p: &Place) -> String {
    match p.coordinates() {
        Some((la, lo)) => format!("{}@{la},{lo}", p.name),
        None => p.name.clone(),
    }
}

fn curl(url: &str, user_agent: bool, secs: u32) -> Option<String> {
    let max = secs.to_string();
    let mut args = vec!["-fsS", "--max-time", &max];
    if user_agent {
        args.extend(["-A", USER_AGENT]);
    }
    args.push(url);
    sys::output("curl", &args).filter(|t| !t.trim().is_empty())
}

/// Fetch now and keep it. None when neither service answers.
pub fn fetch() -> Option<Report> {
    let place = place();
    // wttr.in: where this network is (with nothing stored), and a reading
    // to fall back on. Skipped when the place has coordinates and Open-Meteo answers.
    let mut wttr: Option<Value> = None;
    let mut wttr_raw = String::new();
    let coords = place.coordinates().or_else(|| {
        wttr_raw = curl(
            &format!("https://wttr.in/{}?format=j1", wttr_query(&place)),
            false,
            10,
        )?;
        wttr = json::parse(&wttr_raw);
        let area = wttr
            .as_ref()?
            .get("nearest_area")?
            .as_array()
            .first()?
            .clone();
        Some((
            area.str_of("latitude").parse().ok()?,
            area.str_of("longitude").parse().ok()?,
        ))
    });
    let om_raw = coords.and_then(|(la, lo)| curl(&open_meteo_url(la, lo), true, 8));
    let om = om_raw.as_deref().and_then(json::parse);
    if om.as_ref().and_then(|v| v.get("current")).is_none() && wttr.is_none() {
        wttr_raw = curl(
            &format!("https://wttr.in/{}?format=j1", wttr_query(&place)),
            false,
            10,
        )?;
        wttr = json::parse(&wttr_raw);
    }
    if om.is_none() && wttr.is_none() {
        return None;
    }
    let area = wttr
        .as_ref()
        .and_then(|w| w.get("nearest_area"))
        .and_then(|a| a.as_array().first().cloned());
    let first = |v: Option<&Value>, key: &str| -> String {
        v.and_then(|a| a.get(key))
            .and_then(|x| x.as_array().first().map(|y| y.str_of("value").to_string()))
            .unwrap_or_default()
    };
    let name = if place.name.is_empty() {
        first(area.as_ref(), "areaName")
    } else {
        place.name.clone()
    };
    let country = first(area.as_ref(), "country");
    let mut text = format!(
        "{{\"time\": {}, \"place\": {}, \"name\": {}, \"country\": {}",
        now(),
        json::quote(&place_key(&place)),
        json::quote(&name),
        json::quote(&country)
    );
    if om.is_some() {
        text.push_str(&format!(
            ", \"openmeteo\": {}",
            om_raw.unwrap_or_default().trim()
        ));
    }
    if wttr.is_some() {
        text.push_str(&format!(", \"wttr\": {}", wttr_raw.trim()));
    }
    text.push('}');
    let v = json::parse(&text)?;
    let _ = std::fs::create_dir_all(cache_file().parent()?);
    let _ = sys::write_atomic(cache_file(), &text);
    Some(report_from(&v))
}

fn wttr_query(p: &Place) -> String {
    match p.coordinates() {
        Some((la, lo)) => format!("{la},{lo}"),
        None => percent_encode(&p.name),
    }
}

fn open_meteo_url(la: f64, lo: f64) -> String {
    format!(
        "https://api.open-meteo.com/v1/forecast?latitude={la}&longitude={lo}\
         &daily=weather_code,temperature_2m_max,temperature_2m_min\
         &current=temperature_2m,apparent_temperature,relative_humidity_2m,wind_speed_10m,weather_code,is_day\
         &forecast_days=4&timezone=auto"
    )
}

pub fn percent_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Read the kept JSON (Open-Meteo first, wttr.in where it is missing).
fn report_from(v: &Value) -> Report {
    let om = v.get("openmeteo");
    let wttr = v.get("wttr");
    let num =
        |x: Option<&Value>| x.and_then(|y| y.as_f64().or_else(|| y.as_str()?.trim().parse().ok()));
    let current = om
        .and_then(|o| o.get("current"))
        .filter(|c| num(c.get("temperature_2m")).is_some())
        .map(|c| Current {
            temp_c: num(c.get("temperature_2m")).unwrap_or_default(),
            feels_c: num(c.get("apparent_temperature")),
            wind_kmh: num(c.get("wind_speed_10m")),
            humidity: num(c.get("relative_humidity_2m")),
            icon: open_meteo_icon(
                num(c.get("weather_code")).unwrap_or(0.0) as i64,
                num(c.get("is_day")) == Some(0.0),
            ),
        })
        .or_else(|| {
            let c = wttr?.get("current_condition")?.as_array().first()?.clone();
            Some(Current {
                temp_c: num(c.get("temp_C"))?,
                feels_c: num(c.get("FeelsLikeC")),
                wind_kmh: num(c.get("windspeedKmph")),
                humidity: num(c.get("humidity")),
                // wttr.in says nothing of day or night.
                icon: wwo_icon(num(c.get("weatherCode")).unwrap_or(0.0) as i64, false),
            })
        });
    let today = om
        .and_then(|o| o.get("daily"))
        .and_then(|d| d.get("time"))
        .and_then(|t| {
            t.as_array()
                .first()
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(local_date);
    let mut days = Vec::new();
    if let Some(d) = om.and_then(|o| o.get("daily")) {
        let col = |k: &str| d.get(k).map(|x| x.as_array().to_vec()).unwrap_or_default();
        let (dates, codes, maxs, mins) = (
            col("time"),
            col("weather_code"),
            col("temperature_2m_max"),
            col("temperature_2m_min"),
        );
        for (i, date) in dates.iter().enumerate() {
            let date = date.as_str().unwrap_or("");
            if date <= today.as_str() || days.len() == 3 {
                continue;
            }
            days.push(Day {
                date: date.to_string(),
                max_c: num(maxs.get(i)),
                min_c: num(mins.get(i)),
                icon: open_meteo_icon(num(codes.get(i)).unwrap_or(0.0) as i64, false),
            });
        }
    }
    if days.is_empty() {
        for d in wttr
            .and_then(|w| w.get("weather"))
            .map(Value::as_array)
            .unwrap_or_default()
        {
            let date = d.str_of("date");
            if date <= today.as_str() || days.len() == 3 {
                continue;
            }
            // The hour nearest noon stands for the day.
            let noon = d
                .get("hourly")
                .map(Value::as_array)
                .unwrap_or_default()
                .iter()
                .min_by_key(|h| (h.str_of("time").parse::<i64>().unwrap_or(0) - 1200).abs())
                .map(|h| h.str_of("weatherCode").parse().unwrap_or(0))
                .unwrap_or(0);
            days.push(Day {
                date: date.to_string(),
                max_c: num(d.get("maxtempC")),
                min_c: num(d.get("mintempC")),
                icon: wwo_icon(noon, false),
            });
        }
    }
    Report {
        name: v.str_of("name").to_string(),
        country: v.str_of("country").to_string(),
        current,
        days,
    }
}

fn local_date() -> String {
    sys::output("date", &["+%Y-%m-%d"])
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Fahrenheit for the US, Liberia and Myanmar; with no country known, the locale decides.
pub fn uses_imperial(country: &str) -> bool {
    let c = country.trim().to_lowercase().replace(['.', '_', '-'], " ");
    if !c.is_empty() {
        return matches!(
            c.as_str(),
            "us" | "usa"
                | "united states"
                | "united states of america"
                | "liberia"
                | "lr"
                | "myanmar"
                | "mm"
                | "burma"
        );
    }
    let locale = ["LC_ALL", "LC_MEASUREMENT", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty())
        .unwrap_or_default();
    locale_imperial(&locale)
}

/// Any language in the US, Liberia or Myanmar ("es_US.UTF-8"), or Burmese.
fn locale_imperial(locale: &str) -> bool {
    let l = locale.replace('.', "_");
    let lang_len = l.chars().take_while(|c| c.is_ascii_alphabetic()).count();
    let rest = &l[lang_len..];
    if (2..=3).contains(&lang_len) && (rest.starts_with('_') || rest.starts_with('-')) {
        let region: String = rest[1..].chars().take(2).collect::<String>().to_uppercase();
        let after = rest[1..].chars().nth(2);
        if ["US", "LR", "MM"].contains(&region.as_str())
            && after.map_or(true, |c| matches!(c, '_' | '.' | '-' | '@'))
        {
            return true;
        }
    }
    let lower = l.to_lowercase();
    lower == "my" || lower.starts_with("my_") || lower.starts_with("my-")
}

pub fn to_unit(c: f64, imperial: bool) -> i64 {
    (if imperial { c * 9.0 / 5.0 + 32.0 } else { c }).round() as i64
}

/// Open-Meteo's WMO codes, through Omarchy's mapping onto wttr.in's.
pub fn open_meteo_icon(code: i64, night: bool) -> String {
    let wwo = match code {
        0 => 113,
        1 | 2 => 116,
        3 => 119,
        45 | 48 => 143,
        51 | 53 | 55 | 56 | 57 | 61 => 266,
        63 | 65 | 66 | 67 | 80 | 81 | 82 => 308,
        71 | 73 | 75 | 77 | 85 | 86 => 338,
        95 | 96 | 99 => 389,
        _ => 119,
    };
    wwo_icon(wwo, night)
}

/// wttr.in's (WorldWeatherOnline) codes to Nerd Font weather glyphs, Omarchy's set.
pub fn wwo_icon(code: i64, night: bool) -> String {
    let pick = |day: char, n: char| if night { n } else { day };
    match code {
        113 => pick('\u{e30d}', '\u{e32b}'),
        116 => pick('\u{e302}', '\u{e32e}'),
        119 | 122 => '\u{e33d}',
        143 | 248 | 260 => pick('\u{e313}', '\u{e346}'),
        176 | 263 | 353 => pick('\u{e308}', '\u{e333}'),
        179 | 227 | 230 | 323 | 326 | 368 => pick('\u{e30a}', '\u{e327}'),
        182 | 185 | 281 | 284 | 311 | 314 | 317 | 320 | 350 | 362 | 365 | 374 | 377 => '\u{e3ad}',
        200 | 386 | 389 | 392 | 395 => '\u{e31d}',
        266 | 293 | 296 | 299 | 302 | 305 | 308 | 356 | 359 => '\u{e318}',
        329 | 332 | 335 | 338 | 371 => '\u{e31a}',
        _ => '\u{e33d}',
    }
    .to_string()
}

/// A city the place search found: name, "Region, Country", coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub name: String,
    pub region: String,
    pub latitude: f64,
    pub longitude: f64,
    pub country: String,
}

/// Open-Meteo's geocoder, five matches (what Omarchy's location field shows).
pub fn search(query: &str) -> Vec<Found> {
    let url = format!(
        "https://geocoding-api.open-meteo.com/v1/search?name={}&count=5&language=en&format=json",
        percent_encode(query.trim())
    );
    curl(&url, true, 5)
        .map(|t| parse_found(&t))
        .unwrap_or_default()
}

pub fn parse_found(text: &str) -> Vec<Found> {
    let Some(v) = json::parse(text) else {
        return Vec::new();
    };
    v.get("results")
        .map(Value::as_array)
        .unwrap_or_default()
        .iter()
        .take(10)
        .filter_map(|r| {
            let name = r.str_of("name");
            let region: Vec<&str> = ["admin1", "country"]
                .iter()
                .map(|k| r.str_of(k))
                .filter(|s| !s.is_empty())
                .collect();
            Some(Found {
                name: (!name.is_empty()).then(|| name.to_string())?,
                region: region.join(", "),
                latitude: r.get("latitude")?.as_f64()?,
                longitude: r.get("longitude")?.as_f64()?,
                country: country_code(r.str_of("country_code")),
            })
        })
        .collect()
}

/// `nameplate weather [refresh | status | where [NAME [LAT,LON]] | where --clear]`
pub fn cli(args: &[String]) -> Result<(), String> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] | ["refresh"] => match report(!args.is_empty()) {
            Some(r) => {
                println!("{} {}", r.icon(), r.name);
                Ok(())
            }
            None => Err("weather unavailable".into()),
        },
        // Omarchy's right-click notification: "Accra  ·  Temp 29°C  ·  Wind 14 km/h"
        ["status"] => {
            let r = report(false).ok_or("Weather unavailable")?;
            let c = r.current.clone().ok_or("Weather unavailable")?;
            let imp = r.imperial();
            let unit = if imp { "°F" } else { "°C" };
            let wind = c.wind_kmh.map_or(String::new(), |w| {
                if imp {
                    format!("{} mph", (w * 0.621371).round())
                } else {
                    format!("{} km/h", w.round())
                }
            });
            let mut name = r.name.clone();
            if let Some(f) = name.get(..1) {
                name = f.to_uppercase() + &name[1..];
            }
            println!(
                "{name}  ·  Temp {}{unit}  ·  Wind {wind}",
                to_unit(c.temp_c, imp)
            );
            Ok(())
        }
        ["where"] => {
            let p = place();
            println!(
                "{}",
                if p.is_auto() {
                    "(automatic)".to_string()
                } else {
                    p.name
                }
            );
            Ok(())
        }
        ["where", "--clear"] => set_place(&Place::default()).map_err(|e| e.to_string()),
        ["where", name, rest @ ..] => {
            let (latitude, longitude) = match rest.first().and_then(|c| c.split_once(',')) {
                Some((a, b)) => (a.trim().parse().ok(), b.trim().parse().ok()),
                None => (None, None),
            };
            let country = rest
                .iter()
                .position(|a| *a == "--country")
                .and_then(|i| rest.get(i + 1))
                .map(|c| country_code(c))
                .unwrap_or_default();
            set_place(&Place {
                name: name.to_string(),
                latitude,
                longitude,
                country,
            })
            .map_err(|e| e.to_string())
        }
        _ => Err(
            "usage: nameplate weather [refresh | status | where [NAME [LAT,LON] [--country CC] | --clear]]".into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OM: &str = r#"{"current":{"temperature_2m":29.4,"apparent_temperature":33.1,"relative_humidity_2m":74,"wind_speed_10m":14.2,"weather_code":2,"is_day":0},"daily":{"time":["2026-11-27","2026-11-28","2026-11-29","2026-11-30"],"weather_code":[2,61,3,0],"temperature_2m_max":[31.2,30.4,30.9,31.8],"temperature_2m_min":[24.1,23.8,24.4,24.9]}}"#;

    #[test]
    fn reads_open_meteo_like_omarchy() {
        let v = json::parse(&format!(
            "{{\"name\":\"Accra\",\"country\":\"Ghana\",\"openmeteo\":{OM}}}"
        ))
        .unwrap();
        let r = report_from(&v);
        let c = r.current.clone().unwrap();
        assert_eq!((c.temp_c, c.humidity), (29.4, Some(74.0)));
        assert_eq!(c.icon, "\u{e32e}"); // partly cloudy, at night
        let dates: Vec<&str> = r.days.iter().map(|d| d.date.as_str()).collect();
        assert_eq!(dates, ["2026-11-28", "2026-11-29", "2026-11-30"]);
        assert_eq!(r.days[0].icon, "\u{e318}");
        assert!(!r.imperial());
    }

    #[test]
    fn falls_back_to_wttr() {
        let wttr = r#"{"current_condition":[{"temp_C":"18","FeelsLikeC":"17","windspeedKmph":"9","humidity":"60","weatherCode":"113"}],
          "weather":[{"date":"2000-01-01","maxtempC":"1","mintempC":"0","hourly":[]},{"date":"2999-01-02","maxtempC":"20","mintempC":"12","hourly":[{"time":"0","weatherCode":"296"},{"time":"1200","weatherCode":"116"}]}]}"#;
        let v = json::parse(&format!("{{\"name\":\"X\",\"wttr\":{wttr}}}")).unwrap();
        let r = report_from(&v);
        assert_eq!(r.current.unwrap().temp_c, 18.0);
        assert_eq!(r.days.len(), 1);
        assert_eq!(r.days[0].icon, "\u{e302}");
    }

    #[test]
    fn units_and_search() {
        assert!(uses_imperial("United States of America") && !uses_imperial("Ghana"));
        assert!(uses_imperial("LR") && uses_imperial("mm") && !uses_imperial("GH"));
        assert!(locale_imperial("es_US.UTF-8") && locale_imperial("en_US") && locale_imperial("my_MM"));
        assert!(!locale_imperial("en_GB.UTF-8") && !locale_imperial("en_USA") && !locale_imperial("C"));
        assert_eq!(country_code(" gh "), "GH");
        assert_eq!(country_code("Ghana"), "");
        assert_eq!(to_unit(29.4, false), 29);
        assert_eq!(to_unit(0.0, true), 32);
        let found = parse_found(
            r#"{"results":[{"name":"Accra","admin1":"Greater Accra","country":"Ghana","country_code":"GH","latitude":5.556,"longitude":-0.1969},{"name":"no coords"}]}"#,
        );
        assert_eq!(
            found,
            vec![Found {
                name: "Accra".into(),
                region: "Greater Accra, Ghana".into(),
                latitude: 5.556,
                longitude: -0.1969,
                country: "GH".into(),
            }]
        );
        assert_eq!(percent_encode("São Paulo"), "S%C3%A3o%20Paulo");
    }
}
