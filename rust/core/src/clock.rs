//! The bar clock's text, in Omarchy 4.5's formats: "Wednesday 22:00" to
//! begin with; a right-click on the clock moves to the next format.

use crate::sys;

/// Omarchy's clock formats (its Qt patterns), as strftime patterns, in its order.
const FORMATS: [(&str, &str); 10] = [
    ("dddd HH:mm", "%A %H:%M"),
    ("dddd h:mm AP", "%A %-I:%M %p"),
    ("dddd HH:mm:ss", "%A %H:%M:%S"),
    ("dddd h:mm:ss AP", "%A %-I:%M:%S %p"),
    ("HH:mm", "%H:%M"),
    ("h:mm AP", "%-I:%M %p"),
    ("ddd d MMM HH:mm", "%a %-d %b %H:%M"),
    ("ddd d MMM h:mm AP", "%a %-d %b %-I:%M %p"),
    ("d MMMM 'W'ww yyyy", "%-d %B W%V %Y"),
    ("yyyy-MM-dd HH:mm", "%Y-%m-%d %H:%M"),
];

fn format_file() -> std::path::PathBuf {
    sys::app_dir().join("clock-format")
}

/// The chosen format's place in the list (the file holds Omarchy's pattern).
fn chosen() -> usize {
    let saved = sys::read(format_file()).unwrap_or_default();
    FORMATS
        .iter()
        .position(|f| f.0 == saved.trim())
        .unwrap_or(0)
}

/// Whether the clock shows seconds (and so must tick every second).
pub fn needs_seconds() -> bool {
    FORMATS[chosen()].1.contains("%S")
}

/// The clock's text now.
pub fn now_text() -> String {
    crate::ffi::format_now(FORMATS[chosen()].1).unwrap_or_default()
}

/// Move to the next format (the bar clock's right-click).
pub fn next_format() -> std::io::Result<()> {
    sys::write_atomic(
        format_file(),
        &format!("{}\n", FORMATS[(chosen() + 1) % FORMATS.len()].0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_real_clock() {
        // The default, "dddd HH:mm": a weekday then the time.
        let text = crate::ffi::format_now(FORMATS[0].1).unwrap();
        let (day, hm) = text.split_once(' ').unwrap();
        assert!(day.ends_with("day"), "{text}");
        assert_eq!(hm.len(), 5);
        assert_eq!(hm.as_bytes()[2], b':');
        assert_eq!(FORMATS.iter().filter(|f| f.1.contains("%S")).count(), 2);
    }
}
