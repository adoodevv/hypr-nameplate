//! Where each bar panel's widget sits, so a panel opened from the menu or a
//! shortcut still appears under its icon, as Omarchy's do.
//!
//! Every click on the bar records the icon's place on that screen in
//! ~/.cache/nameplate/panel-spots ("kind edge offset", the edge being the
//! screen's left, centre or right, whichever the icon is nearest, so it holds
//! on a screen of another width). Before the first click, the right-hand
//! icons are counted in from the screen's edge: each is a 27px slot and the
//! last ends 6px in (config/waybar/style.css).

use gtk::gdk;
use gtk::prelude::*;
use nameplate::{json, sys};
use std::path::PathBuf;

fn file() -> PathBuf {
    sys::home().join(".cache/nameplate/panel-spots")
}

/// The screen under global x, as (left, width).
fn screen_at(x: i32) -> Option<(i32, i32)> {
    let display = gdk::Display::default()?;
    (0..display.n_monitors())
        .filter_map(|i| display.monitor(i))
        .map(|m| m.geometry())
        .find(|g| g.x() <= x && x < g.x() + g.width())
        .map(|g| (g.x(), g.width()))
}

/// The focused screen, as (left, width): Hyprland's, else the first one.
fn focused_screen() -> Option<(i32, i32)> {
    let from_hypr = sys::hypr("j/monitors")
        .and_then(|reply| json::parse(&reply))
        .and_then(|v| {
            v.as_array()
                .iter()
                .find(|m| m.get("focused").and_then(|f| f.as_bool()) == Some(true))
                .and_then(|m| {
                    let x = m.get("x")?.as_f64()? as i32;
                    let w = m.get("width")?.as_f64()?;
                    let scale = m.get("scale").and_then(|s| s.as_f64()).unwrap_or(1.0);
                    Some((x, (w / scale).round() as i32))
                })
        });
    from_hypr.or_else(|| {
        let g = gdk::Display::default()?.monitor(0)?.geometry();
        Some((g.x(), g.width()))
    })
}

fn read() -> Vec<(String, String, i32)> {
    std::fs::read_to_string(file())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            Some((
                w.next()?.to_string(),
                w.next()?.to_string(),
                w.next()?.parse().ok()?,
            ))
        })
        .collect()
}

/// Note where `kind`'s icon is (global x of the click).
pub fn remember(kind: &str, x: i32) {
    let Some((left, width)) = screen_at(x) else {
        return;
    };
    let (edge, offset) = edge_offset(x - left, width);
    let mut spots: Vec<_> = read().into_iter().filter(|(k, _, _)| k != kind).collect();
    spots.push((kind.to_string(), edge.to_string(), offset));
    let text: String = spots
        .iter()
        .map(|(k, e, o)| format!("{k} {e} {o}\n"))
        .collect();
    let _ = std::fs::create_dir_all(sys::home().join(".cache/nameplate"));
    let _ = sys::write_atomic(file(), &text);
}

/// The nearest screen edge to x (within a screen `width` wide), and x from it.
fn edge_offset(x: i32, width: i32) -> (&'static str, i32) {
    if x < width / 3 {
        ("left", x)
    } else if x > width * 2 / 3 {
        ("right", width - x)
    } else {
        ("centre", x - width / 2)
    }
}

fn place(edge: &str, offset: i32, width: i32) -> i32 {
    match edge {
        "left" => offset,
        "right" => width - offset,
        _ => width / 2 + offset,
    }
}

/// A global x under `kind`'s icon on the focused screen, if there is a bar widget for it.
pub fn recall(kind: &str) -> Option<i32> {
    let (left, width) = focused_screen()?;
    if let Some((_, edge, offset)) = read().into_iter().find(|(k, _, _)| k == kind) {
        return Some(left + place(&edge, offset, width));
    }
    estimate(kind).map(|(edge, offset)| left + place(edge, offset, width))
}

/// The bar's right side, right to left (config.jsonc): the panel each opens,
/// and whether it is showing (an item with nothing to show is hidden).
const RIGHT: [(&str, &str); 6] = [
    ("battery", "power"),
    ("monitor", "display"),
    ("sound", "sound"),
    ("network", "wifi"),
    ("bluetooth", "bluetooth"),
    ("agents", "agents"),
];

fn showing(item: &str) -> bool {
    if item == "agents" {
        // Its own program: shown when any agent is installed (prints nothing otherwise).
        let me = sys::home().join(".config/nameplate/bin/nameplate-agents");
        return sys::output(&me.to_string_lossy(), &[]).is_some_and(|out| !out.trim().is_empty());
    }
    nameplate::bar::item(item).is_some_and(|i| !i.hidden)
}

/// Where the layout puts `kind`'s icon, before it has ever been clicked.
fn estimate(kind: &str) -> Option<(&'static str, i32)> {
    let mut slots = 0;
    for (item, panel) in RIGHT {
        if panel == kind {
            return Some(("right", 6 + 27 * slots + 13));
        }
        if showing(item) {
            slots += 1;
        }
    }
    // The centre group: indicators, clock, media, world clock, weather. The
    // clock sits a little left of the middle; the others just right of it.
    match kind {
        "calendar" => Some(("centre", -20)),
        "media" | "worldclock" | "weather" => Some(("centre", 60)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spots_survive_a_screen_of_another_width() {
        // An icon 46px from the right on a 1536px screen is 46px from the right on 1920.
        let (e, o) = edge_offset(1490, 1536);
        assert_eq!((e, o), ("right", 46));
        assert_eq!(place(e, o, 1920), 1874);
        let (e, o) = edge_offset(760, 1536);
        assert_eq!((e, o), ("centre", -8));
        assert_eq!(place(e, o, 1920), 952);
        let (e, o) = edge_offset(20, 1536);
        assert_eq!(place(e, o, 1920), 20);
    }
}
