//! The battery history behind the power panel's last 24 hours (Omarchy 4.6's
//! BatteryModel.recordUsage and Model.usageChart).
//!
//! `nameplate battery-watch` records a reading every 30 s and on any change of
//! power source or screen; each hour (keyed by its start in epoch seconds)
//! keeps the seconds the screen was on, the seconds on external power, the
//! battery used (every drop between readings, so a dip charged back within the
//! hour still counts) and the last level. Stored in
//! ~/.local/state/nameplate/battery-usage.json, written a few times an hour.

use crate::json::{self, Value};
use crate::sys;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Readings further apart than this span a suspend: the screen was off for
/// it, and it was on external power only if it was at both ends.
pub const MAX_GAP: i64 = 90;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hour {
    pub screen: i64,
    pub plugged: i64,
    pub used: f64,
    pub level: Option<f64>,
}

/// One reading: when, and what was true then.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub at: i64,
    pub plugged: bool,
    pub screen_on: bool,
    pub level: f64,
}

pub type Hours = BTreeMap<i64, Hour>;

pub fn path() -> PathBuf {
    sys::state_dir().join("battery-usage.json")
}

pub fn parse(text: &str) -> Hours {
    let mut hours = Hours::new();
    let Some(Value::Object(map)) = json::parse(text) else {
        return hours;
    };
    for (key, v) in map.iter() {
        let Ok(start) = key.parse::<i64>() else {
            continue;
        };
        let num = |k: &str| v.get(k).and_then(Value::as_f64);
        hours.insert(
            start,
            Hour {
                screen: num("screen").unwrap_or(0.0) as i64,
                plugged: num("plugged").unwrap_or(0.0) as i64,
                used: num("used").unwrap_or(0.0),
                level: num("level"),
            },
        );
    }
    hours
}

pub fn to_json(hours: &Hours) -> String {
    let rows: Vec<String> = hours
        .iter()
        .map(|(start, h)| {
            let mut fields = vec![
                format!("\"screen\":{}", h.screen),
                format!("\"plugged\":{}", h.plugged),
                format!("\"used\":{}", (h.used * 10.0).round() / 10.0),
            ];
            if let Some(l) = h.level {
                fields.push(format!("\"level\":{l}"));
            }
            format!("\"{start}\":{{{}}}", fields.join(","))
        })
        .collect();
    format!("{{{}}}\n", rows.join(","))
}

pub fn load(path: &Path) -> Hours {
    sys::read(path).map(|t| parse(&t)).unwrap_or_default()
}

/// BatteryModel.recordUsage: fold the time since `held` into the hours,
/// keeping the last 24, and set the current hour's level and use.
pub fn record(hours: &Hours, held: Option<&Reading>, now: &Reading) -> Hours {
    let current = now.at - now.at.rem_euclid(3600);
    let oldest = current - 23 * 3600;
    let mut next: Hours = hours
        .iter()
        .filter(|(k, _)| **k >= oldest && **k <= current)
        .map(|(k, v)| (*k, *v))
        .collect();

    if let Some(held) = held {
        let slept = now.at - held.at > MAX_GAP;
        let plugged = held.plugged && (!slept || now.plugged);
        let screen_on = held.screen_on && !slept;
        if plugged || screen_on {
            let mut t = held.at.max(oldest);
            while t < now.at {
                let start = t - t.rem_euclid(3600);
                let end = (start + 3600).min(now.at);
                let h = next.entry(start).or_default();
                if screen_on {
                    h.screen += end - t;
                }
                if plugged {
                    h.plugged += end - t;
                }
                t = end;
            }
        }
    }

    let last = next.entry(current).or_default();
    // A drop since a reading older than the window is mostly older drain.
    if let Some(held) = held.filter(|h| h.at >= oldest) {
        last.used += (held.level - now.level).max(0.0);
    }
    last.level = Some(now.level);
    next
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Column {
    pub start: i64,
    /// -1 for no level at all.
    pub level: f64,
    /// False where the level is only the line between two readings.
    pub measured: bool,
    pub screen: i64,
    pub plugged: i64,
    /// The level against the hour before.
    pub change: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chart {
    pub columns: Vec<Column>,
    pub screen: i64,
    pub used: f64,
}

/// Model.usageChart: the last 24 hours, oldest first. An hour with no level
/// of its own (asleep or off) sits on the line between its neighbours.
pub fn chart(hours: &Hours, now: i64) -> Chart {
    let current = now - now.rem_euclid(3600);
    let mut columns: Vec<Column> = (0..24)
        .rev()
        .map(|i| {
            let start = current - i * 3600;
            let h = hours.get(&start).copied().unwrap_or_default();
            Column {
                start,
                level: h.level.unwrap_or(-1.0),
                measured: h.level.is_some(),
                screen: h.screen.min(3600),
                plugged: h.plugged.min(3600),
                change: 0.0,
            }
        })
        .collect();
    let mut before: Option<usize> = None;
    for c in 0..columns.len() {
        if !columns[c].measured {
            continue;
        }
        if let Some(b) = before {
            let (lb, lc) = (columns[b].level, columns[c].level);
            for (k, col) in columns[b + 1..c].iter_mut().enumerate() {
                col.level = lb + (lc - lb) * (k + 1) as f64 / (c - b) as f64;
            }
        }
        before = Some(c);
    }
    let mut screen = 0;
    let mut used = 0.0;
    for n in 0..columns.len() {
        screen += columns[n].screen;
        used += hours.get(&columns[n].start).map_or(0.0, |h| h.used);
        if n > 0 && columns[n - 1].level >= 0.0 && columns[n].level >= 0.0 {
            columns[n].change = columns[n].level - columns[n - 1].level;
        }
    }
    Chart {
        columns,
        screen,
        used,
    }
}

/// "12h 9m", "45m", "3h" (power.duration*).
pub fn duration(seconds: i64) -> String {
    let minutes = (seconds as f64 / 60.0).round() as i64;
    let (h, m) = (minutes / 60, minutes % 60);
    if minutes < 60 {
        format!("{m}m")
    } else if m == 0 {
        format!("{h}h")
    } else {
        format!("{h}h {m}m")
    }
}

/// The screen is on while any screen Hyprland drives is lit (hypridle turns
/// them off with DPMS); outside Hyprland, assume it is.
pub fn screen_on() -> bool {
    let Some(reply) = sys::hypr("j/monitors").and_then(|r| json::parse(&r)) else {
        return true;
    };
    let monitors = reply.as_array();
    monitors.is_empty()
        || monitors.iter().any(|m| {
            m.get("dpmsStatus").and_then(Value::as_bool) != Some(false)
                && m.get("disabled").and_then(Value::as_bool) != Some(true)
        })
}

/// The battery's level to a tenth, as UPower works it out (energy over full).
pub fn level(bat: &Path) -> Option<f64> {
    let num = |f: &str| sys::read(bat.join(f)).and_then(|s| s.trim().parse::<f64>().ok());
    let pct = match (num("energy_now"), num("energy_full")) {
        (Some(n), Some(f)) if f > 0.0 => n / f * 100.0,
        _ => match (num("charge_now"), num("charge_full")) {
            (Some(n), Some(f)) if f > 0.0 => n / f * 100.0,
            _ => num("capacity")?,
        },
    };
    Some((pct.clamp(0.0, 100.0) * 10.0).round() / 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: i64 = 3600;

    fn r(at: i64, plugged: bool, screen_on: bool, level: f64) -> Reading {
        Reading {
            at,
            plugged,
            screen_on,
            level,
        }
    }

    #[test]
    fn tallies_screen_power_and_use_by_hour() {
        let t0 = 100 * H + 3570; // 30 s before an hour turns
        let mut hours = record(&Hours::new(), None, &r(t0, false, true, 80.0));
        hours = record(
            &hours,
            Some(&r(t0, false, true, 80.0)),
            &r(t0 + 60, true, true, 79.5),
        );
        // 30 s in each hour, screen on, unplugged until now.
        assert_eq!(hours[&(100 * H)].screen, 30);
        assert_eq!(hours[&(101 * H)].screen, 30);
        assert_eq!(hours[&(101 * H)].plugged, 0);
        assert!((hours[&(101 * H)].used - 0.5).abs() < 1e-9);
        assert_eq!(hours[&(101 * H)].level, Some(79.5));
        // A gap of an hour is a suspend: no screen time, plugged only if at both ends.
        let held = r(t0 + 60, true, true, 79.5);
        hours = record(&hours, Some(&held), &r(t0 + 60 + H, true, true, 79.0));
        assert_eq!(hours[&(101 * H)].screen, 30);
        assert!(hours[&(101 * H)].plugged > 0);
    }

    #[test]
    fn chart_fills_gaps_and_sums() {
        let now = 200 * H + 10;
        let mut hours = Hours::new();
        hours.insert(
            190 * H,
            Hour {
                screen: 1800,
                plugged: 0,
                used: 4.0,
                level: Some(60.0),
            },
        );
        hours.insert(
            192 * H,
            Hour {
                screen: 600,
                plugged: 3600,
                used: 0.0,
                level: Some(70.0),
            },
        );
        let c = chart(&hours, now);
        assert_eq!(c.columns.len(), 24);
        let at = |s: i64| c.columns.iter().find(|x| x.start == s).unwrap();
        assert!(!at(191 * H).measured);
        assert!((at(191 * H).level - 65.0).abs() < 1e-9); // between its neighbours
        assert!((at(192 * H).change - 5.0).abs() < 1e-9);
        assert_eq!(at(180 * H).level, -1.0);
        assert_eq!(c.screen, 2400);
        assert!((c.used - 4.0).abs() < 1e-9);
        assert_eq!(duration(12 * H + 9 * 60), "12h 9m");
        assert_eq!(duration(45 * 60), "45m");
        // Round trip through the file format.
        assert_eq!(parse(&to_json(&hours)), hours);
    }
}
