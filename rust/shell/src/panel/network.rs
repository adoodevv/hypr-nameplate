//! The network (the bar's Wi-Fi icon), as Omarchy 4.5's network panel lays
//! it out: the connection's icon and name over a rotating line, the Wi-Fi
//! switch; the connection's numbers (ping, rates, totals, addresses); the
//! Wi-Fi band; the DNS provider; then KNOWN and OTHER networks. Click a
//! network to connect (a password line opens under one that needs it) or
//! disconnect; a known one shows a forget button. All through NetworkManager.
//!
//! Connecting tries a saved profile first. A new network gets a profile from
//! `nmcli dev wifi connect`; when that fails (a wrong password) the half-made
//! profile is removed again, but only one that is both new and for that network.

use super::{background, clear, hbox, label, out, run_text, vbox, Anchor, Panel, OM_PADDING};
use gtk::prelude::*;
use gtk::{cairo, gdk, glib, pango};
use nameplate::json;
use nameplate::sys;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

const QUICK: Duration = Duration::from_secs(25);
const CONNECT: Duration = Duration::from_secs(45);
const PHRASES: [&str; 7] = [
    "Wiring bits",
    "Handling packets",
    "Sorting frames",
    "Hauling bytes",
    "Routing crumbs",
    "Counting collisions",
    "Bending light",
];
const WIFI: [&str; 5] = [
    "\u{f092f}",
    "\u{f091f}",
    "\u{f0922}",
    "\u{f0925}",
    "\u{f0928}",
];
const WIFI_LIMITED: &str = "\u{f0929}";
const ETHERNET: &str = "\u{f0200}";
const ETHERNET_LIMITED: &str = "\u{f0202}";
const OFFLINE: &str = "\u{f092e}";
const LOCK: &str = "\u{f033e}";
const FORGET: &str = "\u{f0159}";
const CHECK: &str = "\u{f012c}";
const QR: &str = "\u{f0432}";
const PORTAL: &str = "\u{f03cc}";

/// Omarchy's strength icon: none to full in fifths.
/// Omarchy 4.6's cut-offs: NetworkManager rates a scanned network and the
/// connected one with two formulas that only meet at -70 dBm; these keep the
/// bands where they disagree to about 4 dB.
fn wifi_icon(signal: i64) -> &'static str {
    WIFI[match signal {
        60.. => 4,
        50..=59 => 3,
        40..=49 => 2,
        15..=39 => 1,
        _ => 0,
    }]
}

/// Connected first, then known, then by signal. While a passphrase is being
/// typed, `held` (the list on screen) keeps its rows' places and last signal
/// readings, so a scan doesn't reshuffle the list under the prompt; new
/// networks slot in after them (Model.sortWifiRows).
fn sort_nets(nets: &mut [Net], held: Option<&[Net]>) {
    let place = |ssid: &str| held.and_then(|h| h.iter().position(|n| n.ssid == ssid));
    if let Some(h) = held {
        for n in nets.iter_mut() {
            if let Some(old) = h.iter().find(|o| o.ssid == n.ssid) {
                n.signal = old.signal;
            }
        }
    }
    nets.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then(b.known.cmp(&a.known))
            .then_with(|| match (place(&a.ssid), place(&b.ssid)) {
                (Some(x), Some(y)) => x.cmp(&y),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => b.signal.cmp(&a.signal),
            })
    });
}

/// How a saved profile went.
enum Saved {
    Ok,
    /// No saved profile for this network.
    New,
    /// It needs a (new) password.
    Secret(String),
    Fail(String),
}

/// One Wi-Fi network around.
#[derive(Clone, Debug, PartialEq)]
struct Net {
    ssid: String,
    signal: i64,
    /// Needs a password (anything but open or OWE).
    secure: bool,
    /// WPA Enterprise: a user name too.
    enterprise: bool,
    known: bool,
    connected: bool,
}

/// What `omarchy-network-status --verbose` reports, read directly.
#[derive(Clone, Debug, Default, PartialEq)]
struct Info {
    iface: String,
    wifi: bool,
    ssid: String,
    ip: String,
    gateway: String,
    speed: String,
    freq: f64,
    rx: Option<f64>,
    tx: Option<f64>,
    router_ms: Option<f64>,
    internet_ms: Option<f64>,
}

fn ping_ms(host: &str) -> Option<f64> {
    if host.is_empty() {
        return None;
    }
    let out = std::process::Command::new("ping")
        .args(["-n", "-c", "1", "-W", "1", host])
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let after = text
        .split("time=")
        .nth(1)
        .or_else(|| text.split("time<").nth(1))?;
    after.split_whitespace().next()?.parse().ok()
}

fn info() -> Info {
    let route = sys::output("ip", &["-j", "route", "get", "1.1.1.1"]).and_then(|t| json::parse(&t));
    let Some(r) = route.as_ref().and_then(|v| v.as_array().first().cloned()) else {
        return Info::default();
    };
    let iface = r.str_of("dev").to_string();
    if iface.is_empty() {
        return Info::default();
    }
    let base = format!("/sys/class/net/{iface}");
    let num = |f: &str| sys::read(format!("{base}/{f}")).and_then(|t| t.trim().parse::<f64>().ok());
    let wifi = std::path::Path::new(&format!("{base}/wireless")).exists() || wifi_device() == iface;
    let mut i = Info {
        ip: r.str_of("prefsrc").to_string(),
        gateway: r.str_of("gateway").to_string(),
        rx: num("statistics/rx_bytes"),
        tx: num("statistics/tx_bytes"),
        wifi,
        iface,
        ..Info::default()
    };
    if wifi {
        // The connected network, its frequency (nmcli, as iw may be missing).
        let list = sys::output(
            "nmcli",
            &[
                "-t",
                "-e",
                "no",
                "-f",
                "IN-USE,FREQ,SSID",
                "dev",
                "wifi",
                "list",
                "ifname",
                &i.iface,
                "--rescan",
                "no",
            ],
        )
        .unwrap_or_default();
        if let Some(l) = list.lines().find(|l| l.starts_with('*')) {
            let mut p = l.splitn(3, ':');
            p.next();
            i.freq = p
                .next()
                .unwrap_or("")
                .split_whitespace()
                .next()
                .unwrap_or("")
                .parse()
                .unwrap_or(0.0);
            i.ssid = p.next().unwrap_or("").to_string();
        }
    } else {
        i.speed = sys::read(format!("{base}/speed"))
            .unwrap_or_default()
            .trim()
            .to_string();
    }
    let gw = i.gateway.clone();
    let router = std::thread::spawn(move || ping_ms(&gw));
    i.internet_ms = ping_ms("1.1.1.1");
    i.router_ms = router.join().ok().flatten();
    i
}

/// The Wi-Fi card's name ("wlp2s0"), if there is one.
fn wifi_device() -> String {
    sys::output("nmcli", &["-t", "-f", "DEVICE,TYPE", "dev"])
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_suffix(":wifi").map(str::to_string))
        .unwrap_or_default()
}

fn radio_on() -> bool {
    sys::output("nmcli", &["radio", "wifi"])
        .unwrap_or_default()
        .trim()
        == "enabled"
}

/// The SSIDs of saved Wi-Fi profiles (not hotspots this laptop makes).
fn known_ssids() -> HashSet<String> {
    let mut out = HashSet::new();
    for l in sys::output("nmcli", &["-t", "-f", "UUID,TYPE", "con", "show"])
        .unwrap_or_default()
        .lines()
    {
        let Some((uuid, kind)) = l.split_once(':') else {
            continue;
        };
        if kind != "802-11-wireless" {
            continue;
        }
        let f = sys::output(
            "nmcli",
            &[
                "-g",
                "802-11-wireless.ssid,802-11-wireless.mode",
                "con",
                "show",
                "uuid",
                uuid,
            ],
        )
        .unwrap_or_default();
        let mut lines = f.lines();
        let (ssid, mode) = (lines.next().unwrap_or(""), lines.next().unwrap_or(""));
        if !ssid.is_empty() && mode != "ap" {
            out.insert(ssid.to_string());
        }
    }
    out
}

/// The networks around: connected first, then known, then by strength;
/// each SSID once, at its strongest.
fn networks(dev: &str, known: &HashSet<String>, rescan: &str) -> Vec<Net> {
    let mut args = vec![
        "-t",
        "-e",
        "no",
        "-f",
        "IN-USE,SIGNAL,SECURITY,SSID",
        "dev",
        "wifi",
        "list",
    ];
    args.extend(ifname(dev));
    args.extend(["--rescan", rescan]);
    let text = match super::run("nmcli", &args, None, Duration::from_secs(30)) {
        super::Ran::Ok(o) => String::from_utf8_lossy(&o).into_owned(),
        _ => String::new(),
    };
    parse_networks(&text, known)
}

fn parse_networks(text: &str, known: &HashSet<String>) -> Vec<Net> {
    let mut nets: Vec<Net> = Vec::new();
    for l in text.lines() {
        let mut p = l.splitn(4, ':');
        let (inuse, sig, sec, ssid) = (
            p.next().unwrap_or(""),
            p.next().unwrap_or(""),
            p.next().unwrap_or(""),
            p.next().unwrap_or(""),
        );
        if ssid.is_empty() {
            continue;
        }
        let signal = sig.parse().unwrap_or(0);
        let sec = sec.trim();
        let net = Net {
            ssid: ssid.to_string(),
            signal,
            secure: !(sec.is_empty() || sec == "--" || sec == "OWE"),
            enterprise: sec.contains("802.1X"),
            known: known.contains(ssid),
            connected: inuse == "*",
        };
        match nets.iter_mut().find(|n| n.ssid == net.ssid) {
            Some(n) => {
                n.connected |= net.connected;
                if net.signal > n.signal {
                    n.signal = net.signal;
                }
            }
            None => nets.push(net),
        }
    }
    nets.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then(b.known.cmp(&a.known))
            .then(b.signal.cmp(&a.signal))
    });
    nets
}

/// "1.7 GB", "209.8 MB", "0 B"
fn format_bytes(n: f64) -> String {
    let n = if n.is_finite() && n > 0.0 { n } else { 0.0 };
    const K: f64 = 1024.0;
    if n < K {
        format!("{} B", n.round())
    } else if n < K * K {
        format!("{:.1} KB", n / K)
    } else if n < K * K * K {
        format!("{:.1} MB", n / (K * K))
    } else {
        format!("{:.2} GB", n / (K * K * K))
    }
}

fn format_ping(ms: Option<f64>, have: bool) -> String {
    match (have, ms) {
        (false, _) => "--".into(),
        (true, None) => "Timeout".into(),
        (true, Some(v)) if v > 0.0 && v < 10.0 => format!("{v:.1} ms"),
        (true, Some(v)) => format!("{} ms", v.round()),
    }
}

/// The band a frequency is on: "2.4", "5", "6".
fn band_of(mhz: f64) -> &'static str {
    match mhz as i64 {
        2400..=2499 => "2.4",
        4900..=5924 => "5",
        5925..=7124 => "6",
        _ => "",
    }
}

/// The active profile's pinned band ("auto" when not pinned) and the bands
/// its SSID shows up on.
fn bands(dev: &str, ssid: &str) -> (String, Vec<String>) {
    let profile = sys::output(
        "nmcli",
        &["-e", "no", "-g", "GENERAL.CONNECTION", "dev", "show", dev],
    )
    .unwrap_or_default();
    let pinned = match sys::output(
        "nmcli",
        &[
            "-e",
            "no",
            "-g",
            "802-11-wireless.band",
            "con",
            "show",
            profile.trim(),
        ],
    )
    .unwrap_or_default()
    .trim()
    {
        "bg" => "2.4",
        "a" => "5",
        "6GHz" => "6",
        _ => "auto",
    };
    let list = sys::output(
        "nmcli",
        &[
            "-t",
            "-e",
            "no",
            "-f",
            "FREQ,SSID",
            "dev",
            "wifi",
            "list",
            "ifname",
            dev,
            "--rescan",
            "no",
        ],
    )
    .unwrap_or_default();
    let mut found: Vec<String> = Vec::new();
    for l in list.lines() {
        let Some((freq, s)) = l.split_once(':') else {
            continue;
        };
        if s != ssid {
            continue;
        }
        let b = band_of(
            freq.split_whitespace()
                .next()
                .unwrap_or("")
                .parse()
                .unwrap_or(0.0),
        );
        if !b.is_empty() && !found.iter().any(|x| x == b) {
            found.push(b.to_string());
        }
    }
    found.sort_by(|a, b| {
        a.parse::<f64>()
            .unwrap_or(0.0)
            .total_cmp(&b.parse::<f64>().unwrap_or(0.0))
    });
    (pinned.to_string(), found)
}

fn pin_band(dev: &str, band: &str) -> bool {
    let profile = sys::output(
        "nmcli",
        &["-e", "no", "-g", "GENERAL.CONNECTION", "dev", "show", dev],
    )
    .unwrap_or_default();
    let nm = match band {
        "2.4" => "bg",
        "5" => "a",
        "6" => "6GHz",
        _ => "",
    };
    let p = profile.trim();
    !p.is_empty()
        && run_text(
            "nmcli",
            &["con", "modify", p, "802-11-wireless.band", nm],
            QUICK,
        )
        .0
        && run_text("nmcli", &["con", "up", p, "ifname", dev], CONNECT).0
}

/// The DNS in use on the active connection, as Omarchy names it.
fn dns_provider(iface: &str) -> String {
    let profile = sys::output(
        "nmcli",
        &["-e", "no", "-g", "GENERAL.CONNECTION", "dev", "show", iface],
    )
    .unwrap_or_default();
    let dns = sys::output(
        "nmcli",
        &[
            "-e",
            "no",
            "-g",
            "ipv4.dns,ipv4.ignore-auto-dns",
            "con",
            "show",
            profile.trim(),
        ],
    )
    .unwrap_or_default();
    let mut lines = dns.lines();
    let (servers, ignore) = (
        lines.next().unwrap_or("").trim(),
        lines.next().unwrap_or("").trim(),
    );
    if servers.is_empty() || ignore != "yes" {
        "DHCP"
    } else if servers.contains("1.1.1.1") {
        "Cloudflare"
    } else if servers.contains("8.8.8.8") {
        "Google"
    } else {
        "Custom"
    }
    .into()
}

/// Point the active connection's DNS at a provider (or custom servers), then
/// reapply it. Per connection, so no root is needed.
fn set_dns(iface: &str, provider: &str, custom: &str) -> bool {
    let (v4, v6): (String, String) = match provider {
        "Cloudflare" => (
            "1.1.1.1 1.0.0.1".into(),
            "2606:4700:4700::1111 2606:4700:4700::1001".into(),
        ),
        "Google" => (
            "8.8.8.8 8.8.4.4".into(),
            "2001:4860:4860::8888 2001:4860:4860::8844".into(),
        ),
        "Custom" => {
            let all: Vec<&str> = custom
                .split([',', ' '])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            (
                all.iter()
                    .filter(|s| !s.contains(':'))
                    .copied()
                    .collect::<Vec<_>>()
                    .join(" "),
                all.iter()
                    .filter(|s| s.contains(':'))
                    .copied()
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        }
        _ => (String::new(), String::new()),
    };
    let profile = sys::output(
        "nmcli",
        &["-e", "no", "-g", "GENERAL.CONNECTION", "dev", "show", iface],
    )
    .unwrap_or_default();
    let p = profile.trim();
    if p.is_empty() {
        return false;
    }
    let ignore = if provider == "DHCP" { "no" } else { "yes" };
    run_text(
        "nmcli",
        &[
            "con",
            "modify",
            p,
            "ipv4.ignore-auto-dns",
            ignore,
            "ipv4.dns",
            &v4,
            "ipv6.ignore-auto-dns",
            ignore,
            "ipv6.dns",
            &v6,
        ],
        QUICK,
    )
    .0 && run_text("nmcli", &["dev", "reapply", iface], QUICK).0
}

/// NetworkManager's own check: "full", "limited", "portal", "none".
fn connectivity() -> String {
    sys::output("nmcli", &["networking", "connectivity"])
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// The connected network's password, for its QR code (NetworkManager asks
/// for nothing more from the user who connected it).
fn wifi_password(ssid: &str) -> Option<String> {
    let uuid = saved_for("", ssid)?;
    sys::output(
        "nmcli",
        &[
            "-s",
            "-g",
            "802-11-wireless-security.psk",
            "con",
            "show",
            "uuid",
            &uuid,
        ],
    )
    .map(|p| p.trim().to_string())
    .filter(|p| !p.is_empty())
}

/// "WIFI:T:WPA;S:My\;Net;P:pass;;" with the specials escaped.
fn qr_payload(ssid: &str, password: Option<&str>) -> String {
    let esc = |s: &str| {
        s.chars()
            .flat_map(|c| {
                if "\\;,:\"".contains(c) {
                    vec!['\\', c]
                } else {
                    vec![c]
                }
            })
            .collect::<String>()
    };
    match password {
        Some(p) => format!("WIFI:T:WPA;S:{};P:{};;", esc(ssid), esc(p)),
        None => format!("WIFI:T:nopass;S:{};;", esc(ssid)),
    }
}

fn ifname(dev: &str) -> Vec<&str> {
    if dev.is_empty() {
        Vec::new()
    } else {
        vec!["ifname", dev]
    }
}

fn rescan_now(dev: &str) {
    let mut args = vec!["dev", "wifi", "rescan"];
    args.extend(ifname(dev));
    run_text("nmcli", &args, Duration::from_secs(10));
}

/// A usable saved profile for this network, skipping copies tied to another
/// network card and hotspot profiles this laptop broadcasts itself.
fn saved_for(dev: &str, ssid: &str) -> Option<String> {
    for l in out("nmcli", &["-t", "-f", "UUID,TYPE", "con", "show"]).lines() {
        let Some((uuid, kind)) = l.split_once(':') else {
            continue;
        };
        if kind != "802-11-wireless" {
            continue;
        }
        let fields = out(
            "nmcli",
            &[
                "-g",
                "802-11-wireless.ssid,connection.interface-name,802-11-wireless.mode",
                "con",
                "show",
                "uuid",
                uuid,
            ],
        );
        let mut f = fields.lines();
        let (ssid_, iface, mode) = (
            f.next().unwrap_or(""),
            f.next().unwrap_or(""),
            f.next().unwrap_or(""),
        );
        if ssid_ != ssid || mode == "ap" || (!iface.is_empty() && !dev.is_empty() && iface != dev) {
            continue;
        }
        return Some(uuid.to_string());
    }
    None
}

/// `nmcli con up`, with a password given through a private file rather than
/// on the command line (where other users could see it in the process list).
fn up(dev: &str, uuid: &str, password: Option<&str>) -> (bool, String) {
    let mut args = vec!["con", "up", "uuid", uuid];
    args.extend(ifname(dev));
    let Some(password) = password else {
        return run_text("nmcli", &args, CONNECT);
    };
    let file = sys::runtime_dir().join(format!("nameplate-wifi-{}.psk", std::process::id()));
    let written = {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let _ = std::fs::remove_file(&file);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&file)
            .and_then(|mut f| writeln!(f, "802-11-wireless-security.psk:{password}"))
    };
    if let Err(e) = written {
        return (false, e.to_string());
    }
    let path = file.to_string_lossy().into_owned();
    args.extend(["passwd-file", path.as_str()]);
    let result = run_text("nmcli", &args, CONNECT);
    let _ = std::fs::remove_file(&file);
    result
}

fn connect_saved(dev: &str, ssid: &str) -> (Saved, Option<String>) {
    if !dev.is_empty() {
        run_text("nmcli", &["dev", "set", dev, "autoconnect", "yes"], QUICK);
    }
    let Some(uuid) = saved_for(dev, ssid) else {
        return (Saved::New, None);
    };
    let (ok, mut text) = up(dev, &uuid, None);
    if ok {
        return (Saved::Ok, Some(uuid));
    }
    if !text.contains("ecret") {
        // The network may have dropped out of the last scan (phone hotspots
        // sleep while nobody's connected): scan again and retry once.
        rescan_now(dev);
        std::thread::sleep(Duration::from_secs(4));
        let (ok, again) = up(dev, &uuid, None);
        if ok {
            return (Saved::Ok, Some(uuid));
        }
        text = again;
    }
    let state = if text.contains("ecret") {
        Saved::Secret(text)
    } else {
        Saved::Fail(text)
    };
    (state, Some(uuid))
}

fn connection_uuids() -> Option<HashSet<String>> {
    let (ok, text) = run_text("nmcli", &["-t", "-f", "UUID", "con", "show"], QUICK);
    ok.then(|| text.lines().map(String::from).collect())
}

fn connect_new_now(dev: &str, ssid: &str, password: Option<&str>) -> (bool, String) {
    let before = connection_uuids();
    let mut args = vec!["dev", "wifi", "connect", ssid];
    if let Some(pw) = password {
        args.extend(["password", pw]);
    }
    args.extend(ifname(dev));
    let (ok, text) = run_text("nmcli", &args, CONNECT);
    if !ok {
        if let (Some(before), Some(after)) = (before, connection_uuids()) {
            // Remove the half-made profile from a wrong password: only ones new
            // since a moment ago AND for this network, never anything else.
            for uuid in after.difference(&before) {
                if out(
                    "nmcli",
                    &["-g", "802-11-wireless.ssid", "con", "show", "uuid", uuid],
                ) == ssid
                {
                    run_text("nmcli", &["con", "delete", "uuid", uuid], QUICK);
                }
            }
        }
    }
    (ok, text)
}

/// nmcli's error in words for people.
fn explain(ssid: &str, text: &str) -> String {
    let text = text.rsplit("Error: ").next().unwrap_or(text).trim();
    if text.contains("not found") || text.contains("No suitable device") {
        format!("{ssid} isn't in range right now. If it's a phone hotspot, open the hotspot screen on the phone and try again.")
    } else if text.contains("ecret") || text.contains("802-1X") {
        "Wrong password, or the network needs a sign-in this panel can't do (use Network settings)."
            .into()
    } else {
        text.to_string()
    }
}

/// Where the keyboard is.
#[derive(Clone, Copy, PartialEq)]
enum Cursor {
    None,
    Dns(usize),
    Row(usize, bool),
}

pub struct Network {
    root: gtk::Box,
    main: gtk::Box,
    qr_view: gtk::Box,
    dev: String,
    hero_icon: gtk::Label,
    title: gtk::Label,
    meta: gtk::Label,
    qr_button: gtk::Button,
    switch: gtk::DrawingArea,
    portal: gtk::Button,
    stats: gtk::Grid,
    values: Vec<gtk::Label>,
    band_section: gtk::Box,
    band_title: gtk::Label,
    band_switch: gtk::DrawingArea,
    band_pills: gtk::Box,
    dns_pills: Vec<gtk::Button>,
    custom_dns: gtk::Box,
    custom_entry: gtk::Entry,
    wifi_rule: gtk::Box,
    scanning: gtk::Label,
    scroller: gtk::ScrolledWindow,
    list: gtk::Box,
    info: RefCell<Info>,
    last: RefCell<Option<(Instant, String, f64, f64)>>,
    rates: Cell<(f64, f64)>,
    pings: RefCell<Vec<Option<f64>>>,
    nets: RefCell<Vec<Net>>,
    known: RefCell<HashSet<String>>,
    known_at: Cell<Option<Instant>>,
    radio: Cell<bool>,
    connectivity: RefCell<String>,
    band: RefCell<(String, Vec<String>)>,
    band_busy: Cell<bool>,
    dns: RefCell<String>,
    dns_busy: RefCell<String>,
    /// (ssid, "connect" | "disconnect" | "forget")
    action: RefCell<Option<(String, &'static str)>>,
    failure: RefCell<Option<(String, String)>>,
    password_for: RefCell<String>,
    /// What's typed in the prompt, kept across rebuilds of the list.
    pw_text: RefCell<String>,
    id_text: RefCell<String>,
    /// The identity field (not the passphrase) had the focus.
    id_focused: Cell<bool>,
    /// The eye: the passphrase shown in plain text.
    pw_revealed: Cell<bool>,
    /// The network whose prompt has slid open (it slides once, not per rebuild).
    prompt_open: RefCell<String>,
    /// Connecting to one network while on another: the header names where
    /// it's going and the sections hold their place through the gap.
    switching: Cell<bool>,
    held_qr: Cell<bool>,
    /// NetworkManager says Limited for every fresh link until its first probe
    /// answers; it's an outage only once it has held 3 s.
    limited_since: Cell<Option<Instant>>,
    phrase: Cell<usize>,
    cursor: Cell<Cursor>,
    switch_hot: Cell<bool>,
    polling: Cell<bool>,
    listing: Cell<bool>,
    has_qrencode: bool,
}

fn separator() -> gtk::Box {
    let s = vbox(0);
    s.style_context().add_class("om-hairline");
    s.set_size_request(-1, 1);
    s
}

/// Omarchy's PanelSectionHeader: 2px of padding over the text, which GTK
/// already sets a pixel lower in its line, so 1 over and 1 under.
fn section_header(text: &str) -> gtk::Label {
    let l = label(text, &["om-caption", "om-bold", "om-dim14"]);
    l.set_margin_top(1);
    l.set_margin_bottom(1);
    l
}

fn reveal(w: &impl IsA<gtk::Widget>, on: bool) {
    w.set_no_show_all(!on);
    if on {
        w.show_all();
    } else {
        w.hide();
    }
}

fn pointer(w: &impl IsA<gtk::Widget>) {
    w.connect_realize(|w| {
        if let Some(win) = w.window() {
            win.set_cursor(gdk::Cursor::from_name(&w.display(), "pointer").as_ref());
        }
    });
}

/// Omarchy's ToggleSwitch at a given track height (22 in a header, 12 for the band).
pub(super) fn draw_toggle(
    w: &gtk::DrawingArea,
    cr: &cairo::Context,
    on: bool,
    hot: bool,
    track_h: f64,
) {
    let colors = super::theme_colors();
    let fg = sys::rgb(
        &colors
            .iter()
            .find(|(n, _)| n == "foreground")
            .map(|(_, v)| v.clone())
            .unwrap_or_default(),
    );
    let (ww, hh) = (w.allocated_width() as f64, w.allocated_height() as f64);
    let rgba = |a: f64| cr.set_source_rgba(fg.0, fg.1, fg.2, a);
    if hot {
        rgba(0.25);
        cr.set_line_width(1.0);
        cr.rectangle(0.5, 0.5, ww - 1.0, hh - 1.0);
        let _ = cr.stroke();
    }
    let tw = (track_h * 1.9).round();
    let (x, y) = (((ww - tw) / 2.0).round(), ((hh - track_h) / 2.0).round());
    rgba(if on { 0.18 } else { 0.04 });
    cr.rectangle(x, y, tw, track_h);
    let _ = cr.fill();
    if !on {
        rgba(0.4);
        cr.set_line_width(1.0);
        cr.rectangle(x + 0.5, y + 0.5, tw - 1.0, track_h - 1.0);
        let _ = cr.stroke();
    }
    let knob = (track_h * 0.72).round().max(6.0);
    let inset = ((track_h - knob) / 2.0).round().max(1.0);
    let kx = if on { x + tw - knob - inset } else { x + inset };
    if on {
        rgba(1.0);
    } else {
        cr.set_source_rgba(fg.0 / 1.25, fg.1 / 1.25, fg.2 / 1.25, 1.0);
    }
    cr.rectangle(kx, y + inset, knob, knob);
    let _ = cr.fill();
}

impl Network {
    pub fn new() -> Rc<Self> {
        let root = vbox(0);
        root.style_context().add_class("om");
        let main = vbox(12);
        root.pack_start(&main, false, false, 0);
        let qr_view = vbox(12);
        qr_view.set_no_show_all(true);
        root.pack_start(&qr_view, false, false, 0);

        // The header: icon, name over a line, then the QR code and the switch.
        let head = gtk::Overlay::new();
        let left = hbox(14);
        let hero_icon = super::hero_icon(OFFLINE);
        // Qt centres the glyph and the switch a little lower in the header.
        hero_icon.set_margin_top(2);
        left.pack_start(&hero_icon, false, false, 0);
        // Qt sets the status line a pixel higher in the same height.
        let labels = vbox(1);
        labels.set_valign(gtk::Align::Center);
        let title = label("", &["om-title", "om-bold"]);
        title.set_ellipsize(pango::EllipsizeMode::End);
        labels.pack_start(&title, false, false, 0);
        let meta = label("", &["om-caption", "om-bold", "om-dim14", "om-wide"]);
        meta.set_ellipsize(pango::EllipsizeMode::End);
        labels.pack_start(&meta, false, false, 0);
        left.pack_start(&labels, true, true, 0);
        head.add(&left);
        let actions = hbox(8);
        actions.set_halign(gtk::Align::End);
        actions.set_valign(gtk::Align::Center);
        actions.set_margin_top(4);
        let qr_button = gtk::Button::with_label(QR);
        qr_button.style_context().add_class("om-action");
        qr_button.style_context().add_class("om-action-big");
        qr_button.set_tooltip_text(Some("Show QR code"));
        qr_button.set_no_show_all(true);
        actions.pack_start(&qr_button, false, false, 0);
        let switch = gtk::DrawingArea::new();
        switch.set_size_request(54, 34);
        switch.add_events(
            gdk::EventMask::BUTTON_PRESS_MASK
                | gdk::EventMask::ENTER_NOTIFY_MASK
                | gdk::EventMask::LEAVE_NOTIFY_MASK,
        );
        switch.set_has_tooltip(true);
        pointer(&switch);
        actions.pack_start(&switch, false, false, 0);
        head.add_overlay(&actions);
        // Keep the name clear of the buttons.
        let a2 = actions.clone();
        labels.connect_size_allocate(move |l, _| {
            let want = a2.allocated_width() + 12;
            if l.margin_end() != want {
                l.set_margin_end(want);
            }
        });
        main.pack_start(&head, false, false, 0);

        let portal = gtk::Button::new();
        portal.style_context().add_class("om-portal");
        let pb = hbox(8);
        pb.set_halign(gtk::Align::Center);
        pb.pack_start(&label(PORTAL, &["om-body"]), false, false, 0);
        pb.pack_start(&label("Sign into network", &["om-body"]), false, false, 0);
        portal.add(&pb);
        portal.set_no_show_all(true);
        main.pack_start(&portal, false, false, 0);

        // The numbers: four columns, labels faint, values right-aligned.
        let stats = gtk::Grid::new();
        stats.set_column_spacing(20);
        stats.set_row_spacing(4);
        stats.set_margin_bottom(1);
        let mut values = Vec::new();
        let names = [
            "Ping",
            "Packet Loss",
            "Receiving",
            "Sending",
            "Downloaded",
            "Uploaded",
            "IP Address",
            "Gateway",
        ];
        for (n, name) in names.iter().enumerate() {
            let (row, col) = ((n / 2) as i32, ((n % 2) * 2) as i32);
            // GTK's lines are a pixel taller than Qt's: rows 19px apart.
            stats.attach(&label(name, &["om-body-small", "om-faint", "om-gtk-trim"]), col, row, 1, 1);
            let v = label("--", &["om-body-small", "om-gtk-trim"]);
            v.set_xalign(1.0);
            v.set_hexpand(true);
            if n < 6 {
                stats.attach(&v, col + 1, row, 1, 1);
            } else {
                // The addresses copy on a click.
                let ev = gtk::EventBox::new();
                ev.add(&v);
                ev.set_tooltip_text(Some(if n == 6 { "Copy IP" } else { "Copy gateway" }));
                pointer(&ev);
                let v2 = v.clone();
                ev.connect_button_press_event(move |_, _| {
                    let text = v2.text().to_string();
                    if text != "--" {
                        super::run("wl-copy", &[&text], None, Duration::from_secs(3));
                        super::notify("Network", &format!("Copied {text}"));
                    }
                    glib::Propagation::Stop
                });
                stats.attach(&ev, col + 1, row, 1, 1);
            }
            values.push(v);
        }
        main.pack_start(&stats, false, false, 0);

        // The Wi-Fi band.
        // Its rule is the column's (12px around it), the section inside 10.
        let band_section = vbox(12);
        band_section.pack_start(&separator(), false, false, 0);
        let band_inner = vbox(10);
        band_section.pack_start(&band_inner, false, false, 0);
        let band_head = gtk::Overlay::new();
        // As tall as the switch, which an overlay doesn't count.
        band_head.set_size_request(-1, 18);
        let band_title = section_header("WI-FI BAND");
        band_title.set_valign(gtk::Align::Center);
        band_head.add(&band_title);
        let auto_row = hbox(6);
        auto_row.set_halign(gtk::Align::End);
        auto_row.set_valign(gtk::Align::Center);
        auto_row.pack_start(&section_header("AUTOMATIC"), false, false, 0);
        let band_switch = gtk::DrawingArea::new();
        band_switch.set_size_request(29, 18);
        // Omarchy drops it by half the header's top padding.
        band_switch.set_margin_top(2);
        band_switch.add_events(gdk::EventMask::BUTTON_PRESS_MASK);
        pointer(&band_switch);
        auto_row.pack_start(&band_switch, false, false, 0);
        band_head.add_overlay(&auto_row);
        band_inner.pack_start(&band_head, false, false, 0);
        let band_pills = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        band_pills.set_homogeneous(true);
        band_inner.pack_start(&band_pills, false, false, 0);
        band_section.set_no_show_all(true);
        main.pack_start(&band_section, false, false, 0);

        // DNS.
        main.pack_start(&separator(), false, false, 0);
        let dns_section = vbox(10);
        dns_section.pack_start(&section_header("DNS PROVIDER"), false, false, 0);
        let pills = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        pills.set_homogeneous(true);
        let mut dns_pills = Vec::new();
        for (p, tip) in [
            ("DHCP", "Use DNS from DHCP"),
            ("Cloudflare", "Set DNS to Cloudflare"),
            ("Google", "Set DNS to Google"),
            ("Custom", "Set custom DNS servers"),
        ] {
            let b = gtk::Button::with_label(p);
            b.style_context().add_class("om-pill");
            b.style_context().add_class("om-dns");
            b.set_tooltip_text(Some(tip));
            pills.pack_start(&b, true, true, 0);
            dns_pills.push(b);
        }
        dns_section.pack_start(&pills, false, false, 0);
        let custom_dns = hbox(6);
        let custom_entry = gtk::Entry::new();
        custom_entry.style_context().add_class("om-field");
        custom_entry.set_placeholder_text(Some("DNS servers, comma separated"));
        custom_dns.pack_start(&custom_entry, true, true, 0);
        custom_dns.set_no_show_all(true);
        dns_section.pack_start(&custom_dns, false, false, 0);
        main.pack_start(&dns_section, false, false, 0);

        // The networks.
        let wifi_rule = separator();
        wifi_rule.set_no_show_all(true);
        main.pack_start(&wifi_rule, false, false, 0);
        let scanning = section_header("SCANNING WI-FI…");
        scanning.set_no_show_all(true);
        main.pack_start(&scanning, false, false, 0);
        let scroller = gtk::ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
        scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroller.set_propagate_natural_height(true);
        scroller.set_max_content_height(252);
        let list = vbox(4);
        scroller.add(&list);
        scroller.set_no_show_all(true);
        main.pack_start(&scroller, false, false, 0);

        let dev = wifi_device();
        let me = Rc::new(Network {
            root,
            main,
            qr_view,
            dev,
            hero_icon,
            title,
            meta,
            qr_button,
            switch,
            portal,
            stats,
            values,
            band_section,
            band_title,
            band_switch,
            band_pills,
            dns_pills,
            custom_dns,
            custom_entry,
            wifi_rule,
            scanning,
            scroller,
            list,
            info: RefCell::new(Info::default()),
            last: RefCell::new(None),
            rates: Cell::new((0.0, 0.0)),
            pings: RefCell::new(Vec::new()),
            nets: RefCell::new(Vec::new()),
            known: RefCell::new(HashSet::new()),
            known_at: Cell::new(None),
            radio: Cell::new(radio_on()),
            connectivity: RefCell::new(String::new()),
            band: RefCell::new(("auto".into(), Vec::new())),
            band_busy: Cell::new(false),
            dns: RefCell::new(String::new()),
            dns_busy: RefCell::new(String::new()),
            action: RefCell::new(None),
            failure: RefCell::new(None),
            password_for: RefCell::new(String::new()),
            pw_text: RefCell::new(String::new()),
            id_text: RefCell::new(String::new()),
            id_focused: Cell::new(false),
            pw_revealed: Cell::new(false),
            prompt_open: RefCell::new(String::new()),
            switching: Cell::new(false),
            held_qr: Cell::new(false),
            limited_since: Cell::new(None),
            phrase: Cell::new(0),
            cursor: Cell::new(Cursor::None),
            switch_hot: Cell::new(false),
            polling: Cell::new(false),
            listing: Cell::new(false),
            has_qrencode: sys::which("qrencode").is_some(),
        });
        me.wire();
        me.poll_details();
        me.poll_networks("yes");
        me.poll_slow();
        super::every(1500, &me, |me| me.poll_details());
        super::every(3000, &me, |me| me.poll_networks("no"));
        super::every(5000, &me, |me| me.poll_slow());
        super::every(2800, &me, |me| {
            me.phrase.set((me.phrase.get() + 1) % PHRASES.len());
            me.show_header();
        });
        me
    }

    fn wire(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.switch.connect_draw(move |w, cr| {
            if let Some(me) = weak.upgrade() {
                draw_toggle(w, cr, me.radio.get(), me.switch_hot.get(), 22.0);
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        self.switch.connect_button_press_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                me.toggle_radio();
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        self.switch.connect_query_tooltip(move |_, _, _, _, tip| {
            let on = weak.upgrade().is_some_and(|me| me.radio.get());
            tip.set_text(Some(if on {
                "Turn Wi-Fi off"
            } else {
                "Turn Wi-Fi on"
            }));
            true
        });
        for hot in [true, false] {
            let weak = Rc::downgrade(self);
            let f = move |w: &gtk::DrawingArea, _: &gdk::EventCrossing| {
                if let Some(me) = weak.upgrade() {
                    me.switch_hot.set(hot);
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
        let weak = Rc::downgrade(self);
        self.band_switch.connect_draw(move |w, cr| {
            if let Some(me) = weak.upgrade() {
                let auto = me.band.borrow().0 == "auto";
                draw_toggle(w, cr, auto, false, 12.0);
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        self.band_switch.connect_button_press_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                // Off automatic: stay on the band in use; on: let Wi-Fi pick.
                let (pinned, _) = me.band.borrow().clone();
                let to = if pinned == "auto" {
                    band_of(me.info.borrow().freq).to_string()
                } else {
                    "auto".into()
                };
                if !to.is_empty() {
                    me.set_band(&to);
                }
            }
            glib::Propagation::Stop
        });
        for (k, b) in self.dns_pills.iter().enumerate() {
            let weak = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(me) = weak.upgrade() {
                    me.choose_dns(k);
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.custom_entry.connect_activate(move |e| {
            if let Some(me) = weak.upgrade() {
                let servers = e.text().to_string();
                reveal(&me.custom_dns, false);
                me.apply_dns("Custom", servers);
            }
        });
        let weak = Rc::downgrade(self);
        self.custom_entry.connect_key_press_event(move |_, ev| {
            if ev.keyval() == gdk::keys::constants::Escape {
                if let Some(me) = weak.upgrade() {
                    reveal(&me.custom_dns, false);
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(self);
        self.portal.connect_clicked(move |_| {
            if weak.upgrade().is_some() {
                sys::spawn("xdg-open", &["http://neverssl.com"]);
                super::close();
            }
        });
        let weak = Rc::downgrade(self);
        self.qr_button.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                me.show_qr();
            }
        });
    }

    // ------------------------------------------------------------- data --

    fn poll_details(self: &Rc<Self>) {
        if self.polling.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        background(info, move |i| {
            let Some(me) = weak.upgrade() else { return };
            me.polling.set(false);
            // Rates from the change since the last sample, on the same card.
            if let (Some(rx), Some(tx)) = (i.rx, i.tx) {
                if let Some((t, iface, prx, ptx)) = me.last.borrow().clone() {
                    let dt = t.elapsed().as_secs_f64();
                    if iface == i.iface && dt > 0.2 {
                        me.rates
                            .set((((rx - prx) / dt).max(0.0), ((tx - ptx) / dt).max(0.0)));
                    }
                }
                *me.last.borrow_mut() = Some((Instant::now(), i.iface.clone(), rx, tx));
            }
            {
                let mut p = me.pings.borrow_mut();
                if me.info.borrow().iface != i.iface {
                    p.clear();
                }
                if !i.iface.is_empty() {
                    p.push(i.internet_ms);
                    let n = p.len();
                    if n > 24 {
                        p.drain(..n - 24);
                    }
                }
            }
            // The band and the DNS depend on the connection: read them once it's known.
            let changed = me.info.borrow().iface != i.iface || me.info.borrow().ssid != i.ssid;
            *me.info.borrow_mut() = i;
            me.show_header();
            me.show_stats();
            if changed {
                me.poll_slow();
            }
        });
    }

    fn poll_networks(self: &Rc<Self>, rescan: &'static str) {
        if self.dev.is_empty() || self.listing.replace(true) {
            return;
        }
        let dev = self.dev.clone();
        let stale = self
            .known_at
            .get()
            .map_or(true, |t| t.elapsed() > Duration::from_secs(10));
        let known = self.known.borrow().clone();
        if rescan == "yes" {
            reveal(&self.scanning, self.radio.get());
        }
        let weak = Rc::downgrade(self);
        background(
            move || {
                let fresh = if stale { Some(known_ssids()) } else { None };
                let k = fresh.clone().unwrap_or(known);
                (fresh, networks(&dev, &k, rescan), radio_on())
            },
            move |(fresh, nets, radio)| {
                let Some(me) = weak.upgrade() else { return };
                me.listing.set(false);
                if let Some(k) = fresh {
                    *me.known.borrow_mut() = k;
                    me.known_at.set(Some(Instant::now()));
                }
                // networks() marked "known" with what it was given; use the current set.
                let known = me.known.borrow().clone();
                let mut nets = nets;
                for n in &mut nets {
                    n.known = known.contains(&n.ssid);
                }
                {
                    let prompt = !me.password_for.borrow().is_empty();
                    let held = me.nets.borrow().clone();
                    sort_nets(&mut nets, prompt.then_some(held.as_slice()));
                }
                if rescan == "yes" {
                    reveal(&me.scanning, false);
                }
                me.radio.set(radio);
                me.switch.queue_draw();
                // An action is done once NetworkManager shows its result.
                let done = me.action.borrow().as_ref().is_some_and(|(ssid, kind)| {
                    let n = nets.iter().find(|n| n.ssid == *ssid);
                    match *kind {
                        "connect" => n.is_some_and(|n| n.connected),
                        "disconnect" => n.map_or(true, |n| !n.connected),
                        _ => n.map_or(true, |n| !n.known),
                    }
                });
                if done {
                    me.action.borrow_mut().take();
                }
                if *me.nets.borrow() != nets || done {
                    // The cursor stays on its network when the list re-sorts.
                    if let Cursor::Row(i, f) = me.cursor.get() {
                        let ssid = me.nets.borrow().get(i).map(|n| n.ssid.clone());
                        if let Some(j) = ssid.and_then(|s| nets.iter().position(|n| n.ssid == s)) {
                            me.cursor.set(Cursor::Row(j, f));
                        } else if i >= nets.len() {
                            me.cursor.set(if nets.is_empty() {
                                Cursor::None
                            } else {
                                Cursor::Row(nets.len() - 1, false)
                            });
                        }
                    }
                    *me.nets.borrow_mut() = nets;
                    me.show_networks();
                }
            },
        );
    }

    /// The band, the DNS, NetworkManager's connectivity check.
    fn poll_slow(self: &Rc<Self>) {
        let (dev, iface, ssid) = {
            let i = self.info.borrow();
            (self.dev.clone(), i.iface.clone(), i.ssid.clone())
        };
        let weak = Rc::downgrade(self);
        background(
            move || {
                let band = if !dev.is_empty() && !ssid.is_empty() {
                    Some(bands(&dev, &ssid))
                } else {
                    None
                };
                let dns = if iface.is_empty() {
                    String::new()
                } else {
                    dns_provider(&iface)
                };
                (band, dns, connectivity())
            },
            move |(band, dns, conn)| {
                let Some(me) = weak.upgrade() else { return };
                // Mid-switch there's no station to ask: keep what's shown.
                let empty = band.as_ref().map_or(true, |b| b.1.is_empty());
                if !me.band_busy.get() && !(me.is_switching() && empty) {
                    *me.band.borrow_mut() = band.unwrap_or_else(|| ("auto".into(), Vec::new()));
                }
                if me.dns_busy.borrow().is_empty() {
                    *me.dns.borrow_mut() = dns;
                }
                let conn = if conn == "limited" {
                    let since = me.limited_since.get().unwrap_or_else(Instant::now);
                    me.limited_since.set(Some(since));
                    if since.elapsed() < Duration::from_secs(3) {
                        let weak = Rc::downgrade(&me);
                        glib::timeout_add_local_once(Duration::from_millis(3100), move || {
                            if let Some(me) = weak.upgrade() {
                                me.poll_slow();
                            }
                        });
                        "unknown".to_string()
                    } else {
                        conn
                    }
                } else {
                    me.limited_since.set(None);
                    conn
                };
                *me.connectivity.borrow_mut() = conn;
                me.show_header();
                me.show_band();
                me.show_dns();
            },
        );
    }

    // ------------------------------------------------------------ drawing --

    fn kind(&self) -> &'static str {
        let i = self.info.borrow();
        if i.iface.is_empty() {
            "disconnected"
        } else if i.wifi {
            "wifi"
        } else {
            "ethernet"
        }
    }

    /// A connect from another network still in flight.
    fn is_switching(&self) -> bool {
        self.switching.get()
            && self
                .action
                .borrow()
                .as_ref()
                .is_some_and(|a| a.1 == "connect")
    }

    fn restricted(&self) -> bool {
        matches!(self.connectivity.borrow().as_str(), "portal" | "limited")
    }

    fn show_header(&self) {
        let kind = self.kind();
        let i = self.info.borrow().clone();
        let restricted = self.restricted();
        let signal = self
            .nets
            .borrow()
            .iter()
            .find(|n| n.connected)
            .map_or(0, |n| n.signal);
        self.hero_icon.set_text(match (kind, restricted) {
            ("wifi", true) => WIFI_LIMITED,
            ("wifi", false) => wifi_icon(signal),
            ("ethernet", true) => ETHERNET_LIMITED,
            ("ethernet", false) => ETHERNET,
            _ => OFFLINE,
        });
        let ctx = self.hero_icon.style_context();
        if restricted {
            ctx.add_class("om-urgent")
        } else {
            ctx.remove_class("om-urgent")
        }
        let title = match kind {
            "wifi" => {
                if i.ssid.is_empty() {
                    "Wi-Fi".to_string()
                } else {
                    i.ssid.clone()
                }
            }
            "ethernet" => {
                let speed: i64 = i.speed.parse().unwrap_or(0);
                let detail = if speed >= 1000 {
                    format!(
                        " ({}gbit)",
                        if speed % 1000 == 0 {
                            (speed / 1000).to_string()
                        } else {
                            format!("{:.1}", speed as f64 / 1000.0)
                        }
                    )
                } else if speed > 0 {
                    format!(" ({speed}mbit)")
                } else {
                    String::new()
                };
                format!("Ethernet{detail}")
            }
            _ => "Disconnected".into(),
        };
        let switching = self.is_switching();
        let title = if switching {
            self.action
                .borrow()
                .as_ref()
                .map(|a| if a.0.is_empty() { "Hidden network".to_string() } else { a.0.clone() })
                .unwrap_or(title)
        } else {
            title
        };
        self.title.set_text(&title);
        let portal = self.connectivity.borrow().as_str() == "portal";
        let meta = if switching {
            "CONNECTING".into()
        } else if portal {
            String::new()
        } else if restricted {
            "LIMITED INTERNET ACCESS".into()
        } else if kind == "disconnected" {
            "NOT CONNECTED".into()
        } else {
            PHRASES[self.phrase.get() % PHRASES.len()].to_uppercase()
        };
        self.meta.set_text(&meta);
        let mctx = self.meta.style_context();
        if restricted {
            mctx.add_class("om-urgent")
        } else {
            mctx.remove_class("om-urgent")
        }
        self.meta.set_visible(!meta.is_empty());
        reveal(&self.portal, portal);
        let share = kind == "wifi"
            && self.has_qrencode
            && self
                .nets
                .borrow()
                .iter()
                .any(|n| n.connected && !n.enterprise);
        // Through a switch the button keeps its place, greyed, so the name
        // beside it doesn't reflow twice.
        self.qr_button
            .set_visible(share || (switching && self.held_qr.get()));
        self.qr_button.set_sensitive(share);
        self.switch.set_visible(!self.dev.is_empty());
    }

    fn show_stats(&self) {
        let i = self.info.borrow().clone();
        reveal(&self.stats, !i.iface.is_empty() || self.is_switching());
        let pings = self.pings.borrow();
        let have = !pings.is_empty();
        let ok: Vec<f64> = pings.iter().rev().filter_map(|p| *p).take(5).collect();
        let latency = if ok.is_empty() {
            None
        } else {
            Some(ok.iter().sum::<f64>() / ok.len() as f64)
        };
        let loss = if have {
            (pings.iter().filter(|p| p.is_none()).count() * 100 / pings.len()) as i64
        } else {
            0
        };
        let (down, up) = self.rates.get();
        let values = [
            format_ping(latency, have),
            if have {
                format!("{loss}%")
            } else {
                "--".into()
            },
            i.rx.map_or("--".into(), |_| format!("{}/s", format_bytes(down))),
            i.tx.map_or("--".into(), |_| format!("{}/s", format_bytes(up))),
            i.rx.map_or("--".into(), format_bytes),
            i.tx.map_or("--".into(), format_bytes),
            if i.ip.is_empty() {
                "--".into()
            } else {
                i.ip.clone()
            },
            if i.gateway.is_empty() {
                "--".into()
            } else {
                i.gateway.clone()
            },
        ];
        for (k, v) in values.iter().enumerate() {
            self.values[k].set_text(v);
            let ctx = self.values[k].style_context();
            if k < 2 && have && loss > 0 {
                ctx.add_class("om-urgent")
            } else {
                ctx.remove_class("om-urgent")
            }
        }
    }

    fn show_band(self: &Rc<Self>) {
        let (pinned, available) = self.band.borrow().clone();
        let current = band_of(self.info.borrow().freq).to_string();
        let can = (self.kind() == "wifi" || self.is_switching())
            && (available.len() > 1 || pinned != "auto");
        reveal(&self.band_section, can);
        if !can {
            return;
        }
        self.band_title
            .set_text(&if pinned == "auto" && !current.is_empty() {
                format!("WI-FI BAND: {current}GHZ")
            } else {
                "WI-FI BAND".into()
            });
        self.band_switch.queue_draw();
        clear(&self.band_pills);
        if pinned != "auto" {
            for b in &available {
                let pill = gtk::Button::with_label(&format!("{b}ghz"));
                pill.style_context().add_class("om-pill");
                if *b == pinned {
                    pill.style_context().add_class("om-active");
                }
                pill.set_tooltip_text(Some(&format!("Stay on {b}ghz")));
                let weak = Rc::downgrade(self);
                let band = b.clone();
                pill.connect_clicked(move |_| {
                    if let Some(me) = weak.upgrade() {
                        me.set_band(&band);
                    }
                });
                self.band_pills.pack_start(&pill, true, true, 0);
            }
        }
        reveal(&self.band_pills, pinned != "auto");
    }

    fn show_dns(&self) {
        let current = {
            let busy = self.dns_busy.borrow();
            if busy.is_empty() {
                self.dns.borrow().clone()
            } else {
                busy.clone()
            }
        };
        for (k, b) in self.dns_pills.iter().enumerate() {
            let name = ["DHCP", "Cloudflare", "Google", "Custom"][k];
            let ctx = b.style_context();
            if name == current {
                ctx.add_class("om-active")
            } else {
                ctx.remove_class("om-active")
            }
            if self.cursor.get() == Cursor::Dns(k) {
                ctx.add_class("om-cursor")
            } else {
                ctx.remove_class("om-cursor")
            }
        }
    }

    fn show_networks(self: &Rc<Self>) {
        let show = !self.dev.is_empty() && self.radio.get();
        reveal(&self.wifi_rule, !self.dev.is_empty());
        clear(&self.list);
        if show {
            let nets = self.nets.borrow().clone();
            for (k, n) in nets.iter().enumerate() {
                let title = if n.known && k == 0 {
                    "KNOWN NETWORKS"
                } else if !n.known && (k == 0 || nets[k - 1].known) {
                    "OTHER NETWORKS"
                } else {
                    ""
                };
                if !title.is_empty() {
                    let h = section_header(title);
                    // A header after rows gets 8px of air above it, or it reads
                    // as a caption for the row it sits under (Omarchy 4.6).
                    // (Its text sits a pixel lower than GTK puts it after a
                    // trimmed row: 9 over, nothing under, same height.)
                    if k > 0 {
                        h.set_margin_top(h.margin_top() + 9);
                        h.set_margin_bottom(0);
                    }
                    self.list.pack_start(&h, false, false, 0);
                }
                self.list.pack_start(&self.row(n, k), false, false, 0);
            }
        }
        reveal(&self.scroller, show && !self.nets.borrow().is_empty());
        self.list.set_margin_bottom(1);
        self.list.show_all();
        // As tall as the list, up to 252px, then it scrolls (a scrolled
        // window alone asks for almost nothing, and the panel would not grow).
        let (_, natural) = self.list.preferred_height();
        self.scroller.set_min_content_height(natural.min(252));
        self.show_header();
        self.paint_cursor();
    }

    fn row(self: &Rc<Self>, n: &Net, index: usize) -> gtk::Box {
        let outer = vbox(6);
        let ev = gtk::EventBox::new();
        ev.set_visible_window(false);
        ev.set_events(
            gdk::EventMask::BUTTON_RELEASE_MASK
                | gdk::EventMask::ENTER_NOTIFY_MASK
                | gdk::EventMask::LEAVE_NOTIFY_MASK,
        );
        // The row with its prompt open is no button (an arrow, no click).
        if *self.password_for.borrow() != n.ssid {
            pointer(&ev);
        }
        let body = hbox(10);
        body.style_context().add_class("om-device");
        if n.connected {
            body.style_context().add_class("om-current");
        }
        let action = self
            .action
            .borrow()
            .clone()
            .filter(|a| a.0 == n.ssid)
            .map(|a| a.1);
        let failed = self
            .failure
            .borrow()
            .clone()
            .filter(|f| f.0 == n.ssid)
            .map(|f| f.1);
        let password_open = *self.password_for.borrow() == n.ssid;
        let portal = self.connectivity.borrow().as_str() == "portal";
        let status = if password_open {
            String::new()
        } else if let Some(a) = action {
            match a {
                "connect" => "Connecting…",
                "disconnect" => "Disconnecting…",
                _ => "Forgetting…",
            }
            .into()
        } else if let Some(f) = &failed {
            f.clone()
        } else if n.connected && portal {
            "Sign-in required".into()
        } else if n.connected {
            "Connected".into()
        } else {
            String::new()
        };
        let tone = if failed.is_some() || (n.connected && portal) {
            "om-urgent"
        } else if n.connected || action.is_some() {
            "om-fg"
        } else {
            "om-dim15"
        };
        let icon = label(
            if n.connected && self.restricted() {
                WIFI_LIMITED
            } else {
                wifi_icon(n.signal)
            },
            &["om-title", "om-gtk-trim", tone],
        );
        icon.set_valign(gtk::Align::Center);
        body.pack_start(&icon, false, false, 0);
        let info = vbox(1);
        info.set_valign(gtk::Align::Center);
        // Alone on its line the name sits a pixel lower in the same height.
        let name = label(
            &n.ssid,
            &["om-body", if status.is_empty() { "om-gtk-drop" } else { "om-gtk-trim" }],
        );
        name.set_ellipsize(pango::EllipsizeMode::End);
        info.pack_start(&name, false, false, 0);
        if !status.is_empty() {
            info.pack_start(&label(&status, &["om-caption", "om-gtk-trim", tone]), false, false, 0);
        }
        body.pack_start(&info, true, true, 0);
        // The lock, or for a known network not in use the forget mark.
        let forgettable = n.known && !n.connected;
        let right = gtk::Button::with_label(if forgettable && !n.secure {
            FORGET
        } else {
            LOCK
        });
        right.style_context().add_class("om-lock");
        right.style_context().add_class("om-net-lock");
        if forgettable && !n.secure {
            right.style_context().add_class("om-forget-mark");
        }
        right.set_size_request(22, -1);
        if forgettable {
            right.set_tooltip_text(Some("Forget network"));
            let weak = Rc::downgrade(self);
            let ssid = n.ssid.clone();
            right.connect_clicked(move |_| {
                if let Some(me) = weak.upgrade() {
                    me.forget(&ssid);
                }
            });
            let r = right.clone();
            let secure = n.secure;
            right.connect_enter_notify_event(move |_, _| {
                r.set_label(FORGET);
                r.style_context().add_class("om-forget-mark");
                glib::Propagation::Proceed
            });
            let r = right.clone();
            right.connect_leave_notify_event(move |_, _| {
                if secure {
                    r.set_label(LOCK);
                    r.style_context().remove_class("om-forget-mark");
                }
                glib::Propagation::Proceed
            });
        } else {
            right.set_sensitive(false);
        }
        if n.secure || forgettable {
            body.pack_end(&right, false, false, 0);
        }
        ev.add(&body);
        let weak = Rc::downgrade(self);
        let net = n.clone();
        ev.connect_button_release_event(move |_, e| {
            if e.button() == 1 {
                if let Some(me) = weak.upgrade() {
                    me.choose(&net);
                }
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        ev.connect_enter_notify_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                me.set_cursor(Cursor::Row(index, false));
            }
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(self);
        ev.connect_leave_notify_event(move |w, e| {
            if e.detail() != gdk::NotifyType::Inferior && !super::still_inside(w, e) {
                if let Some(me) = weak.upgrade() {
                    if matches!(me.cursor.get(), Cursor::Row(i, _) if i == index) {
                        me.set_cursor(Cursor::None);
                    }
                }
            }
            glib::Propagation::Proceed
        });
        outer.pack_start(&ev, false, false, 0);

        // The password line under a network that needs one: it slides open
        // the first time, and what's typed survives the list being rebuilt.
        if password_open {
            outer.pack_start(&self.prompt(n), false, false, 0);
        }
        outer
    }

    fn prompt(self: &Rc<Self>, n: &Net) -> gtk::Revealer {
        let prompt = hbox(6);
        prompt.set_margin_start(10);
        prompt.set_margin_end(10);
        prompt.set_margin_bottom(4);
        let fields = vbox(4);
        let id_field = gtk::Entry::new();
        id_field.style_context().add_class("om-field");
        id_field.set_placeholder_text(Some("Identity (user@domain)"));
        id_field.set_text(&self.id_text.borrow());
        if n.enterprise {
            fields.pack_start(&id_field, false, false, 0);
        }
        let pw = gtk::Entry::new();
        pw.style_context().add_class("om-field");
        pw.set_invisible_char(Some('\u{25cf}'));
        pw.set_placeholder_text(Some("Passphrase"));
        pw.set_text(&self.pw_text.borrow());
        fields.pack_start(&pw, false, false, 0);
        prompt.pack_start(&fields, true, true, 0);

        // The masked dots are wider than a monospace cell and run together,
        // so they're spaced while there are any (Omarchy's TextField).
        let mask = {
            let weak = Rc::downgrade(self);
            let pw = pw.clone();
            move || {
                let Some(me) = weak.upgrade() else { return };
                let shown = me.pw_revealed.get();
                pw.set_visibility(shown);
                let ctx = pw.style_context();
                if !shown && pw.text_length() > 0 {
                    ctx.add_class("om-masked")
                } else {
                    ctx.remove_class("om-masked")
                }
            }
        };
        mask();

        // Eye, connect, cancel: not focus targets, so typing carries on.
        let actions = hbox(2);
        actions.set_valign(gtk::Align::Center);
        let button = |text: &str, tip: &str, small: bool| {
            let b = gtk::Button::with_label(text);
            b.style_context().add_class("om-action");
            if small {
                b.style_context().add_class("om-action-small");
            }
            b.set_tooltip_text(Some(tip));
            b.set_can_focus(false);
            pointer(&b);
            b
        };
        let shown = self.pw_revealed.get();
        let eye = button(
            if shown { "\u{f0209}" } else { "\u{f0208}" },
            if shown { "Hide password" } else { "Show password" },
            false,
        );
        let go = button(CHECK, "Connect", false);
        let cancel = button("\u{2715}", "Cancel", true);
        for b in [&eye, &go, &cancel] {
            actions.pack_start(b, false, false, 0);
        }
        prompt.pack_end(&actions, false, false, 0);

        let ready = {
            let (pw, id_field, go) = (pw.clone(), id_field.clone(), go.clone());
            let enterprise = n.enterprise;
            move || {
                go.set_sensitive(
                    pw.text_length() > 0 && (!enterprise || id_field.text_length() > 0),
                );
            }
        };
        ready();
        {
            let weak = Rc::downgrade(self);
            let (mask2, ready2) = (mask.clone(), ready.clone());
            pw.connect_changed(move |e| {
                if let Some(me) = weak.upgrade() {
                    *me.pw_text.borrow_mut() = e.text().to_string();
                }
                mask2();
                ready2();
            });
            let weak = Rc::downgrade(self);
            let ready = ready.clone();
            id_field.connect_changed(move |e| {
                if let Some(me) = weak.upgrade() {
                    *me.id_text.borrow_mut() = e.text().to_string();
                }
                ready();
            });
            let weak = Rc::downgrade(self);
            id_field.connect_focus_in_event(move |_, _| {
                if let Some(me) = weak.upgrade() {
                    me.id_focused.set(true);
                }
                glib::Propagation::Proceed
            });
            let weak = Rc::downgrade(self);
            pw.connect_focus_in_event(move |_, _| {
                if let Some(me) = weak.upgrade() {
                    me.id_focused.set(false);
                }
                glib::Propagation::Proceed
            });
        }
        {
            let weak = Rc::downgrade(self);
            let pw2 = pw.clone();
            eye.connect_clicked(move |b| {
                let Some(me) = weak.upgrade() else { return };
                let shown = !me.pw_revealed.get();
                me.pw_revealed.set(shown);
                b.set_label(if shown { "\u{f0209}" } else { "\u{f0208}" });
                b.set_tooltip_text(Some(if shown { "Hide password" } else { "Show password" }));
                mask();
                pw2.grab_focus_without_selecting();
            });
        }
        let submit = {
            let weak = Rc::downgrade(self);
            let ssid = n.ssid.clone();
            let enterprise = n.enterprise;
            move || {
                let Some(me) = weak.upgrade() else { return };
                let pass = me.pw_text.borrow().clone();
                if pass.is_empty() || (enterprise && me.id_text.borrow().is_empty()) {
                    return;
                }
                // WPA Enterprise goes through NetworkManager's own agent.
                me.connect_with(&ssid, Some(pass));
            }
        };
        let s2 = submit.clone();
        pw.connect_activate(move |_| s2());
        go.connect_clicked(move |_| submit());
        {
            let weak = Rc::downgrade(self);
            cancel.connect_clicked(move |_| {
                if let Some(me) = weak.upgrade() {
                    me.close_prompt();
                }
            });
        }
        for e in [&pw, &id_field] {
            let weak = Rc::downgrade(self);
            e.connect_key_press_event(move |_, ev| {
                if ev.keyval() == gdk::keys::constants::Escape {
                    if let Some(me) = weak.upgrade() {
                        me.close_prompt();
                    }
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }

        let revealer = gtk::Revealer::new();
        revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
        revealer.set_transition_duration(180);
        revealer.add(&prompt);
        // Growing can push the field past the list's bottom edge: scroll it in.
        {
            let scroller = self.scroller.clone();
            revealer.connect_size_allocate(move |r, a| {
                if !r.is_child_revealed() && !r.reveals_child() {
                    return;
                }
                let Some((_, y)) = r.translate_coordinates(&scroller, 0, 0) else {
                    return;
                };
                let adj = scroller.vadjustment();
                let over = y + a.height() - scroller.allocated_height();
                if over > 0 {
                    adj.set_value(adj.value() + over as f64);
                }
            });
        }
        let fresh = *self.prompt_open.borrow() != n.ssid;
        *self.prompt_open.borrow_mut() = n.ssid.clone();
        revealer.set_reveal_child(!fresh);
        if fresh {
            let r = revealer.clone();
            glib::idle_add_local_once(move || r.set_reveal_child(true));
        }
        let focus = if n.enterprise && (self.id_focused.get() || fresh) {
            id_field
        } else {
            pw
        };
        glib::idle_add_local_once(move || {
            focus.grab_focus_without_selecting();
            focus.set_position(-1);
        });
        revealer
    }

    /// Forget what the prompt held (on connect, or once it's closed).
    fn forget_prompt(&self) {
        self.password_for.borrow_mut().clear();
        self.pw_text.borrow_mut().clear();
        self.id_text.borrow_mut().clear();
        self.id_focused.set(false);
        self.pw_revealed.set(false);
        self.prompt_open.borrow_mut().clear();
    }

    /// Esc or ✕: the prompt slides shut, then the row is as it was.
    fn close_prompt(self: &Rc<Self>) {
        let ssid = self.password_for.borrow().clone();
        if ssid.is_empty() {
            return;
        }
        let revealer = self
            .list
            .children()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Box>().ok())
            .flat_map(|b| b.children())
            .find_map(|w| w.downcast::<gtk::Revealer>().ok());
        if let Some(r) = &revealer {
            r.set_reveal_child(false);
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(
            Duration::from_millis(if revealer.is_some() { 190 } else { 0 }),
            move || {
                if let Some(me) = weak.upgrade() {
                    if *me.password_for.borrow() == ssid {
                        me.forget_prompt();
                        me.show_networks();
                    }
                }
            },
        );
    }

    fn set_cursor(&self, c: Cursor) {
        if self.cursor.replace(c) != c {
            self.paint_cursor();
        }
    }

    fn paint_cursor(&self) {
        let c = self.cursor.get();
        let mut k = 0;
        for child in self.list.children() {
            let Some(outer) = child.downcast_ref::<gtk::Box>() else {
                continue;
            };
            let Some(body) = outer
                .children()
                .first()
                .and_then(|e| e.downcast_ref::<gtk::EventBox>().and_then(|e| e.child()))
                .and_then(|b| b.downcast::<gtk::Box>().ok())
            else {
                continue;
            };
            let ctx = body.style_context();
            if c == Cursor::Row(k, false) {
                ctx.add_class("om-cursor")
            } else {
                ctx.remove_class("om-cursor")
            }
            k += 1;
        }
        self.show_dns();
    }

    // ----------------------------------------------------------- actions --

    fn toggle_radio(self: &Rc<Self>) {
        let on = !self.radio.get();
        self.radio.set(on);
        self.switch.queue_draw();
        let weak = Rc::downgrade(self);
        background(
            move || {
                run_text(
                    "nmcli",
                    &["radio", "wifi", if on { "on" } else { "off" }],
                    QUICK,
                )
            },
            move |_| {
                if let Some(me) = weak.upgrade() {
                    me.show_networks();
                    me.poll_networks("yes");
                    nameplate::watch::refresh(&["network"]);
                }
            },
        );
    }

    fn choose(self: &Rc<Self>, n: &Net) {
        if self.action.borrow().is_some() || *self.password_for.borrow() == n.ssid {
            return;
        }
        self.failure.borrow_mut().take();
        if n.connected {
            self.run_action(&n.ssid, "disconnect");
        } else if n.secure && !n.known {
            self.forget_prompt();
            *self.password_for.borrow_mut() = n.ssid.clone();
            self.show_networks();
        } else {
            self.connect_with(&n.ssid, None);
        }
    }

    fn forget(self: &Rc<Self>, ssid: &str) {
        self.run_action(ssid, "forget");
    }

    fn run_action(self: &Rc<Self>, ssid: &str, kind: &'static str) {
        *self.action.borrow_mut() = Some((ssid.to_string(), kind));
        self.show_networks();
        let (dev, s) = (self.dev.clone(), ssid.to_string());
        let weak = Rc::downgrade(self);
        background(
            move || match kind {
                "disconnect" => run_text("nmcli", &["dev", "disconnect", &dev], QUICK),
                _ => match saved_for(&dev, &s) {
                    Some(uuid) => run_text("nmcli", &["con", "delete", "uuid", &uuid], QUICK),
                    None => (true, String::new()),
                },
            },
            {
                let ssid = ssid.to_string();
                move |(ok, text): (bool, String)| {
                    if let Some(me) = weak.upgrade() {
                        if !ok {
                            me.action.borrow_mut().take();
                            *me.failure.borrow_mut() = Some((ssid.clone(), explain(&ssid, &text)));
                        }
                        me.known_at.set(None);
                        me.poll_networks("no");
                        nameplate::watch::refresh(&["network"]);
                    }
                }
            },
        );
        self.expire_action();
    }

    /// Connect: a saved profile first, else a new one (with the password given).
    fn connect_with(self: &Rc<Self>, ssid: &str, password: Option<String>) {
        let switching = self.kind() != "disconnected";
        self.switching.set(switching);
        self.held_qr
            .set(switching && self.qr_button.is_visible() && self.qr_button.is_sensitive());
        *self.action.borrow_mut() = Some((ssid.to_string(), "connect"));
        self.forget_prompt();
        self.show_networks();
        let (dev, s) = (self.dev.clone(), ssid.to_string());
        let weak = Rc::downgrade(self);
        background(
            move || -> (bool, String, bool) {
                if password.is_none() {
                    match connect_saved(&dev, &s) {
                        (Saved::Ok, _) => return (true, String::new(), false),
                        (Saved::Secret(t), _) => return (false, t, true),
                        (Saved::Fail(t), _) => return (false, t, false),
                        (Saved::New, _) => {}
                    }
                }
                let (ok, text) = connect_new_now(&dev, &s, password.as_deref());
                let secret = text.contains("ecret");
                (ok, text, secret)
            },
            {
                let ssid = ssid.to_string();
                move |(ok, text, secret): (bool, String, bool)| {
                    let Some(me) = weak.upgrade() else { return };
                    me.action.borrow_mut().take();
                    if !ok {
                        // A wrong or missing password: ask (again), as Omarchy does.
                        if secret {
                            *me.password_for.borrow_mut() = ssid.clone();
                            *me.failure.borrow_mut() =
                                Some((ssid.clone(), "Wrong password".into()));
                        } else {
                            *me.failure.borrow_mut() = Some((ssid.clone(), explain(&ssid, &text)));
                        }
                    }
                    me.known_at.set(None);
                    me.show_networks();
                    me.poll_networks("no");
                    nameplate::watch::refresh(&["network"]);
                }
            },
        );
        self.expire_action();
    }

    /// Whatever happens, the "…" line gives up after 45 seconds.
    fn expire_action(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(CONNECT, move || {
            if let Some(me) = weak.upgrade() {
                if me.action.borrow_mut().take().is_some() {
                    me.show_networks();
                }
            }
        });
    }

    fn set_band(self: &Rc<Self>, band: &str) {
        self.band_busy.set(true);
        self.band.borrow_mut().0 = band.to_string();
        self.show_band();
        let (dev, b) = (self.dev.clone(), band.to_string());
        let weak = Rc::downgrade(self);
        background(
            move || pin_band(&dev, &b),
            move |_| {
                if let Some(me) = weak.upgrade() {
                    me.band_busy.set(false);
                    me.poll_slow();
                }
            },
        );
    }

    fn choose_dns(self: &Rc<Self>, k: usize) {
        let provider = ["DHCP", "Cloudflare", "Google", "Custom"][k];
        if provider == "Custom" {
            reveal(&self.custom_dns, true);
            self.custom_entry.grab_focus();
            return;
        }
        reveal(&self.custom_dns, false);
        self.apply_dns(provider, String::new());
    }

    fn apply_dns(self: &Rc<Self>, provider: &str, custom: String) {
        let iface = self.info.borrow().iface.clone();
        if iface.is_empty() {
            return;
        }
        *self.dns_busy.borrow_mut() = provider.to_string();
        self.show_dns();
        let p = provider.to_string();
        let weak = Rc::downgrade(self);
        background(
            move || set_dns(&iface, &p, &custom),
            move |ok| {
                if let Some(me) = weak.upgrade() {
                    me.dns_busy.borrow_mut().clear();
                    if !ok {
                        super::notify("Network", "Couldn't change the DNS");
                    }
                    me.poll_slow();
                }
            },
        );
    }

    /// The connected network as a QR code to join it from a phone.
    fn show_qr(self: &Rc<Self>) {
        let ssid = self.info.borrow().ssid.clone();
        if ssid.is_empty() {
            return;
        }
        clear(&self.qr_view);
        let title = label(&ssid, &["om-title", "om-bold"]);
        title.set_xalign(0.5);
        self.qr_view.pack_start(&title, false, false, 0);
        let picture = gtk::Image::new();
        self.qr_view.pack_start(&picture, false, false, 0);
        let caption = label(
            "Generating…",
            &["om-caption", "om-bold", "om-dim14", "om-wide"],
        );
        caption.set_xalign(0.5);
        self.qr_view.pack_start(&caption, false, false, 0);
        let back = gtk::Button::with_label("Back");
        back.style_context().add_class("om-pill");
        self.qr_view.pack_start(&back, false, false, 0);
        let weak = Rc::downgrade(self);
        back.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                me.hide_qr();
            }
        });
        reveal(&self.main, false);
        reveal(&self.qr_view, true);
        let s = ssid.clone();
        background(
            move || {
                let payload = qr_payload(&s, wifi_password(&s).as_deref());
                match super::run(
                    "qrencode",
                    &["-t", "PNG", "-s", "6", "-m", "2", "-o", "-", &payload],
                    None,
                    Duration::from_secs(5),
                ) {
                    super::Ran::Ok(png) => Some(png),
                    _ => None,
                }
            },
            move |png| {
                let pix = png.and_then(|bytes| {
                    let loader = gtk::gdk_pixbuf::PixbufLoader::new();
                    loader.write(&bytes).ok()?;
                    loader.close().ok()?;
                    loader.pixbuf()
                });
                match pix {
                    Some(p) => {
                        picture.set_from_pixbuf(Some(&p));
                        caption.set_text("SCAN TO JOIN");
                    }
                    None => caption.set_text("COULDN'T MAKE THE CODE"),
                }
            },
        );
    }

    fn hide_qr(&self) {
        reveal(&self.qr_view, false);
        reveal(&self.main, true);
        self.show_header();
        let i = self.info.borrow().clone();
        reveal(&self.stats, !i.iface.is_empty());
    }
}

impl Panel for Network {
    fn root(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }
    fn width(&self) -> i32 {
        380
    }
    fn padding(&self) -> u32 {
        OM_PADDING
    }
    fn anchor(&self) -> Anchor {
        Anchor::Under
    }
    fn shown(self: Rc<Self>) {
        reveal(&self.qr_view, false);
        self.show_header();
        self.show_stats();
        self.show_band();
        self.show_dns();
        self.show_networks();
    }
    fn on_key(self: Rc<Self>, event: &gdk::EventKey) -> bool {
        use gdk::keys::constants as k;
        if self.custom_entry.has_focus() || !self.password_for.borrow().is_empty() {
            return false;
        }
        let key = event.keyval();
        let ch = key.to_unicode();
        if self.qr_view.is_visible() {
            if key == k::Escape {
                self.hide_qr();
                return true;
            }
            return false;
        }
        let n = self.nets.borrow().len();
        match (key, ch) {
            (k::Down, _) | (_, Some('j')) => {
                let next = match self.cursor.get() {
                    Cursor::None => Cursor::Dns(0),
                    Cursor::Dns(_) if n > 0 => Cursor::Row(0, false),
                    Cursor::Row(i, _) if i + 1 < n => Cursor::Row(i + 1, false),
                    c => c,
                };
                self.set_cursor(next);
            }
            (k::Up, _) | (_, Some('k')) => {
                let next = match self.cursor.get() {
                    Cursor::Row(0, _) => Cursor::Dns(0),
                    Cursor::Row(i, _) => Cursor::Row(i - 1, false),
                    c => c,
                };
                self.set_cursor(next);
            }
            (k::Left, _) | (k::Right, _) | (_, Some('h')) | (_, Some('l')) => {
                if let Cursor::Dns(i) = self.cursor.get() {
                    let right = key == k::Right || ch == Some('l');
                    self.set_cursor(Cursor::Dns(if right {
                        (i + 1).min(3)
                    } else {
                        i.saturating_sub(1)
                    }));
                }
            }
            (k::Return, _) | (k::KP_Enter, _) | (k::space, _) => match self.cursor.get() {
                Cursor::Dns(i) => self.choose_dns(i),
                Cursor::Row(i, _) => {
                    let net = self.nets.borrow().get(i).cloned();
                    if let Some(net) = net {
                        self.choose(&net);
                    }
                }
                Cursor::None => {}
            },
            (k::Delete, _) | (k::BackSpace, _) => {
                if let Cursor::Row(i, _) = self.cursor.get() {
                    let net = self.nets.borrow().get(i).cloned();
                    if let Some(net) = net.filter(|n| n.known && !n.connected) {
                        self.forget(&net.ssid);
                    }
                }
            }
            (_, Some('r')) | (_, Some('R')) => self.poll_networks("yes"),
            (_, Some('w')) | (_, Some('W')) => self.toggle_radio(),
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_list() {
        let known: HashSet<String> = ["Home".to_string()].into_iter().collect();
        let text = " :54:WPA2:Home\n*:82:WPA2:Home\n :70::Cafe Free\n :30:WPA1 WPA2:alpha\n :90:WPA2 802.1X:Work\n : :--:\n";
        let nets = parse_networks(text, &known);
        let names: Vec<&str> = nets.iter().map(|n| n.ssid.as_str()).collect();
        assert_eq!(names, ["Home", "Work", "Cafe Free", "alpha"]);
        assert!(nets[0].connected && nets[0].known && nets[0].signal == 82);
        assert!(nets[1].enterprise && nets[1].secure && !nets[2].secure);
    }

    #[test]
    fn bars_and_steady_rows() {
        assert_eq!(wifi_icon(82), WIFI[4]);
        assert_eq!(wifi_icon(60), WIFI[4]);
        assert_eq!(wifi_icon(55), WIFI[3]);
        assert_eq!(wifi_icon(40), WIFI[2]);
        assert_eq!(wifi_icon(15), WIFI[1]);
        assert_eq!(wifi_icon(14), WIFI[0]);
        let net = |ssid: &str, known: bool, signal: i64| Net {
            ssid: ssid.into(),
            signal,
            secure: true,
            enterprise: false,
            known,
            connected: false,
        };
        // Omarchy's own case: held rows keep their order and readings.
        let held = vec![net("Weak", false, 90), net("Strong", false, 10)];
        let mut now = vec![
            net("Fresh", false, 99),
            net("Weak", false, 5),
            net("Strong", false, 80),
            net("Known", true, 5),
        ];
        sort_nets(&mut now, Some(&held));
        let order: Vec<&str> = now.iter().map(|n| n.ssid.as_str()).collect();
        assert_eq!(order, ["Known", "Weak", "Strong", "Fresh"]);
        assert_eq!(now[1].signal, 90);
        sort_nets(&mut now, None);
        let order: Vec<&str> = now.iter().map(|n| n.ssid.as_str()).collect();
        assert_eq!(order, ["Known", "Fresh", "Weak", "Strong"]);
    }

    #[test]
    fn formats_like_omarchy() {
        assert_eq!(format_bytes(1_843_200_000.0), "1.72 GB");
        assert_eq!(format_bytes(220_000_000.0), "209.8 MB");
        assert_eq!(format_bytes(0.0), "0 B");
        assert_eq!(format_ping(Some(28.4), true), "28 ms");
        assert_eq!(format_ping(Some(3.12), true), "3.1 ms");
        assert_eq!(format_ping(None, true), "Timeout");
        assert_eq!(format_ping(None, false), "--");
        assert_eq!(
            (wifi_icon(82), wifi_icon(0), wifi_icon(100)),
            (WIFI[4], WIFI[0], WIFI[4])
        );
        assert_eq!(
            (band_of(2412.0), band_of(5180.0), band_of(6115.0)),
            ("2.4", "5", "6")
        );
        assert_eq!(
            qr_payload("My;Net", Some("p:w")),
            "WIFI:T:WPA;S:My\\;Net;P:p\\:w;;"
        );
    }

    #[test]
    fn errors_in_words() {
        assert!(explain(
            "Phone",
            "Error: No suitable device found (access point not found)"
        )
        .contains("isn't in range"));
        assert!(explain(
            "Home",
            "Error: Connection activation failed: Secrets were required"
        )
        .starts_with("Wrong password"));
        assert_eq!(explain("Home", "Error: Something else."), "Something else.");
    }
}
