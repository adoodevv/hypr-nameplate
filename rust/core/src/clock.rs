//! The bar clock's text.

const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// "Wednesday 22:00", Omarchy's bar clock.
pub fn now_text() -> String {
    match crate::ffi::local_time() {
        Some((wday, hour, min)) => format_clock(wday, hour, min),
        None => String::new(),
    }
}

/// The world clock: for each place in ~/.config/nameplate/clocks (one per
/// line, "Europe/London" or a name then the zone, "Mum  America/Toronto"),
/// its name, its time ("14:05") and whether it's already tomorrow there (1)
/// or still yesterday (-1). Zones that don't exist are left out.
pub fn world(text: &str) -> Vec<(String, String, i32)> {
    let zonedir = std::env::var("TZDIR").unwrap_or_else(|_| "/usr/share/zoneinfo".into());
    let here = date_in(None);
    let mut places = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let zone = words[words.len() - 1];
        // A real zone file, not a path out of the folder.
        if zone.contains("..")
            || zone.starts_with('/')
            || !std::path::Path::new(&zonedir).join(zone).is_file()
        {
            continue;
        }
        let Some((day, time)) = date_in(Some(zone)) else {
            continue;
        };
        let name = if words.len() > 1 {
            words[..words.len() - 1].join(" ")
        } else {
            zone.rsplit('/').next().unwrap_or(zone).replace('_', " ")
        };
        let offset = here
            .as_ref()
            .map_or(0, |(today, _)| (day.cmp(today)) as i32);
        places.push((name, time, offset));
    }
    places
}

/// ("20261127", "14:05") now in a zone (or here), from `date`: the C library
/// does the zone arithmetic, without this process changing its own TZ.
fn date_in(zone: Option<&str>) -> Option<(String, String)> {
    let mut cmd = std::process::Command::new("date");
    cmd.arg("+%Y%m%d %H:%M");
    if let Some(z) = zone {
        cmd.env("TZ", z);
    }
    let out = cmd.output().ok().filter(|o| o.status.success())?;
    let text = String::from_utf8(out.stdout).ok()?;
    let (day, time) = text.trim().split_once(' ')?;
    Some((day.to_string(), time.to_string()))
}

fn format_clock(wday: u32, hour: u32, min: u32) -> String {
    let day = DAYS.get(wday as usize).copied().unwrap_or("");
    format!("{day} {hour:02}:{min:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_like_omarchy() {
        assert_eq!(format_clock(3, 9, 5), "Wednesday 09:05");
        assert_eq!(format_clock(0, 23, 59), "Sunday 23:59");
    }

    #[test]
    fn world_clock_places() {
        let places = world(
            "# mine\n\nEurope/London\nMum  America/New_York\nNowhere/Atlantis\n../../etc/passwd\n",
        );
        let names: Vec<&str> = places.iter().map(|p| p.0.as_str()).collect();
        assert_eq!(names, ["London", "Mum"]);
        for (_, time, offset) in &places {
            assert!(time.len() == 5 && time.as_bytes()[2] == b':', "{time}");
            assert!((-1..=1).contains(offset));
        }
    }

    #[test]
    fn reads_the_real_clock() {
        let text = now_text();
        let (day, hm) = text.split_once(' ').unwrap();
        assert!(DAYS.contains(&day));
        assert_eq!(hm.len(), 5);
    }
}
