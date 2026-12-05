//! Bluetooth, as Omarchy 4.5's Bluetooth panel lays it out: the icon,
//! "Bluetooth" over a rotating line, the power switch; then CONNECTED,
//! PAIRED and, while the panel is open (it searches the whole time), the
//! AVAILABLE devices nearby. Click a device to connect (pairing it first if
//! it's new) or disconnect it; point at a known one for its forget button
//! (right-click forgets too). Keys: arrows, Return, Delete, b for the radio.
//!
//! The radio is switched with rfkill, as Omarchy does, so off stays off
//! after a reboot; devices go through bluetoothctl.

use super::{background, clear, hbox, label, still_inside, vbox, Anchor, Panel, OM_PADDING};
use gtk::prelude::*;
use gtk::{cairo, gdk, glib, pango};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::Duration;

const OFF: &str = "\u{f00b2}";
const CONNECTED: &str = "\u{f00b1}";
const ON: &str = "\u{f00af}";
const FORGET: &str = "\u{f0159}";
const PHRASES: [&str; 8] = [
    "Untangling wires",
    "Streaming vikings",
    "Pairing mysteries",
    "Herding headsets",
    "Taming radios",
    "Summoning speakers",
    "Wrangling codecs",
    "Polishing packets",
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    address: String,
    name: String,
    connected: bool,
    known: bool,
    battery: Option<u8>,
}

/// What the radio and BlueZ say now.
#[derive(Clone, Debug, Default, PartialEq)]
struct State {
    adapter: bool,
    powered: bool,
    connected: Vec<Device>,
    known: Vec<Device>,
    discovered: Vec<Device>,
}

fn out(args: &[&str]) -> String {
    match super::run("bluetoothctl", args, None, Duration::from_secs(3)) {
        super::Ran::Ok(o) => String::from_utf8_lossy(&o).into_owned(),
        _ => String::new(),
    }
}

/// (address, name) from "Device AA:BB:.. Name" lines.
fn listed(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| {
            let mut p = l.trim().splitn(3, ' ');
            let (kind, mac, name) = (p.next()?, p.next()?, p.next().unwrap_or(""));
            (kind == "Device").then(|| (mac.to_string(), name.trim().to_string()))
        })
        .collect()
}

/// A name a person would recognise: not an address, not a UUID.
fn human(name: &str) -> bool {
    let n = name.trim();
    let hex = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_hexdigit());
    let address = n.len() == 17
        && n.split([':', '-']).count() == 6
        && n.split([':', '-']).all(|p| p.len() == 2 && hex(p));
    let uuid =
        (n.len() == 36 && n.split('-').map(str::len).eq([8, 4, 4, 4, 12]) && n.split('-').all(hex))
            || (n.len() == 32 && hex(n))
            || (n.starts_with("0x") && n.len() >= 6 && hex(&n[2..]));
    !n.is_empty() && !address && !uuid
}

fn state() -> State {
    let show = out(&["show"]);
    if !show.contains("Controller") {
        return State::default();
    }
    let powered = show.contains("Powered: yes");
    if !powered {
        return State {
            adapter: true,
            ..State::default()
        };
    }
    let set =
        |args: &[&str]| -> Vec<String> { listed(&out(args)).into_iter().map(|d| d.0).collect() };
    let connected = set(&["devices", "Connected"]);
    let mut known = set(&["devices", "Paired"]);
    known.extend(set(&["devices", "Trusted"]));
    let mut s = State {
        adapter: true,
        powered: true,
        ..State::default()
    };
    for (address, name) in listed(&out(&["devices"])) {
        if !human(&name) {
            continue;
        }
        let mut d = Device {
            known: known.contains(&address),
            connected: connected.contains(&address),
            name,
            address,
            battery: None,
        };
        if d.connected {
            // "Battery Percentage: 0x50 (80)"
            d.battery = out(&["info", &d.address])
                .lines()
                .find_map(|l| l.trim().strip_prefix("Battery Percentage:"))
                .and_then(|v| {
                    v.split('(')
                        .nth(1)?
                        .trim_end_matches(')')
                        .trim()
                        .parse()
                        .ok()
                });
            s.connected.push(d);
        } else if d.known {
            s.known.push(d);
        } else {
            s.discovered.push(d);
        }
    }
    for list in [&mut s.connected, &mut s.known, &mut s.discovered] {
        list.sort_by_key(|d| d.name.to_lowercase());
    }
    s
}

/// Omarchy's omarchy-bluetooth-power: rfkill is the state, BlueZ follows.
fn set_power(on: bool) {
    if !on {
        super::run(
            "rfkill",
            &["block", "bluetooth"],
            None,
            Duration::from_secs(5),
        );
        return;
    }
    super::run(
        "rfkill",
        &["unblock", "bluetooth"],
        None,
        Duration::from_secs(5),
    );
    let powered = || out(&["show"]).contains("Powered: yes");
    for round in 0..2 {
        for _ in 0..10 {
            if powered() {
                return;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        if round == 0 {
            super::run(
                "bluetoothctl",
                &["power", "on"],
                None,
                Duration::from_secs(5),
            );
        }
    }
}

/// Omarchy's omarchy-bluetooth-device: pair, connect, disconnect, forget.
fn device_action(action: &str, address: &str) {
    let ctl = |args: &[&str], secs: u64| {
        super::run("bluetoothctl", args, None, Duration::from_secs(secs));
    };
    if action != "disconnect" && !out(&["show"]).contains("Powered: yes") {
        set_power(true);
    }
    match action {
        "pair" => {
            ctl(&["--timeout", "20", "pair", address], 22);
            ctl(&["trust", address], 5);
            ctl(&["--timeout", "20", "connect", address], 22);
        }
        "connect" => {
            ctl(&["trust", address], 5);
            ctl(&["--timeout", "20", "connect", address], 22);
        }
        "disconnect" => ctl(&["disconnect", address], 10),
        "forget" => {
            ctl(&["disconnect", address], 10);
            ctl(&["remove", address], 10);
        }
        _ => {}
    }
}

/// After connecting headphones or a speaker, play through it (Omarchy
/// switches the default output to the new Bluetooth sink).
fn use_as_output(address: &str) {
    let want = address.replace(':', "_").to_lowercase();
    for _ in 0..6 {
        let sinks = match super::run(
            "pactl",
            &["list", "short", "sinks"],
            None,
            Duration::from_secs(3),
        ) {
            super::Ran::Ok(o) => String::from_utf8_lossy(&o).into_owned(),
            _ => return,
        };
        if let Some(name) = sinks
            .lines()
            .filter_map(|l| l.split('\t').nth(1))
            .find(|n| n.to_lowercase().contains(&want))
        {
            super::run(
                "pactl",
                &["set-default-sink", name],
                None,
                Duration::from_secs(3),
            );
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Where the keyboard is: the power switch, or a device (and its forget button).
#[derive(Clone, Copy, PartialEq)]
enum Cursor {
    None,
    Header,
    Row(usize, bool),
}

pub struct Bluetooth {
    root: gtk::Box,
    hero_icon: gtk::Label,
    status: gtk::Label,
    switch: gtk::DrawingArea,
    list: gtk::Box,
    empty: gtk::Label,
    shown: RefCell<Option<State>>,
    /// Address -> "connecting" / "disconnecting" / "forgetting".
    pending: RefCell<HashMap<String, &'static str>>,
    polling: Cell<bool>,
    phrase: Cell<usize>,
    cursor: Cell<Cursor>,
    switch_hot: Cell<bool>,
    /// Rows in order (connected, paired, available), for the keyboard.
    rows: RefCell<Vec<(Device, &'static str, gtk::EventBox)>>,
    scan: RefCell<Option<Child>>,
}

impl Bluetooth {
    pub fn new() -> Rc<Self> {
        let root = vbox(14);
        root.style_context().add_class("om");

        let head = gtk::Overlay::new();
        let left = hbox(14);
        let hero_icon = super::hero_icon(ON);
        left.pack_start(&hero_icon, false, false, 0);
        let labels = vbox(2);
        labels.set_valign(gtk::Align::Center);
        labels.set_margin_end(54 + 12);
        let title = label("Bluetooth", &["om-title", "om-bold"]);
        title.set_ellipsize(pango::EllipsizeMode::End);
        labels.pack_start(&title, false, false, 0);
        let status = label("", &["om-caption", "om-bold", "om-dim14", "om-wide"]);
        status.set_ellipsize(pango::EllipsizeMode::End);
        labels.pack_start(&status, false, false, 0);
        left.pack_start(&labels, true, true, 0);
        head.add(&left);
        let switch = gtk::DrawingArea::new();
        switch.set_size_request(54, 34);
        switch.set_halign(gtk::Align::End);
        switch.set_valign(gtk::Align::Center);
        switch.add_events(
            gdk::EventMask::BUTTON_PRESS_MASK
                | gdk::EventMask::ENTER_NOTIFY_MASK
                | gdk::EventMask::LEAVE_NOTIFY_MASK,
        );
        head.add_overlay(&switch);
        root.pack_start(&head, false, false, 0);
        root.pack_start(&separator(), false, false, 0);

        let list = vbox(0);
        root.pack_start(&list, false, false, 0);
        let empty = label("", &["om-body-small", "om-dim15"]);
        empty.set_line_wrap(true);
        root.pack_start(&empty, false, false, 0);

        let me = Rc::new(Bluetooth {
            root,
            hero_icon,
            status,
            switch,
            list,
            empty,
            shown: RefCell::new(None),
            pending: RefCell::new(HashMap::new()),
            polling: Cell::new(false),
            phrase: Cell::new(0),
            cursor: Cell::new(Cursor::None),
            switch_hot: Cell::new(false),
            rows: RefCell::new(Vec::new()),
            scan: RefCell::new(None),
        });
        me.wire_switch();
        me.load();
        super::every(1000, &me, |me| me.load());
        // "UNTANGLING WIRES", "STREAMING VIKINGS", ... while the radio is on.
        super::every(2800, &me, |me| {
            if me.shown.borrow().as_ref().is_some_and(|s| s.powered) {
                me.phrase.set((me.phrase.get() + 1) % PHRASES.len());
                me.show_status();
            }
        });
        me
    }

    fn wire_switch(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.switch.connect_draw(move |w, cr| {
            if let Some(me) = weak.upgrade() {
                let on = me.shown.borrow().as_ref().is_some_and(|s| s.powered);
                let hot = me.switch_hot.get() || me.cursor.get() == Cursor::Header;
                draw_switch(w, cr, on, hot);
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        self.switch.connect_button_press_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                me.toggle_power();
            }
            glib::Propagation::Stop
        });
        for hot in [true, false] {
            let weak = Rc::downgrade(self);
            let f = move |w: &gtk::DrawingArea, _: &gdk::EventCrossing| {
                if let Some(me) = weak.upgrade() {
                    me.switch_hot.set(hot);
                    if hot {
                        me.set_cursor(Cursor::Header);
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
        self.switch.set_has_tooltip(true);
        let weak = Rc::downgrade(self);
        self.switch.connect_query_tooltip(move |_, _, _, _, tip| {
            let on = weak
                .upgrade()
                .is_some_and(|me| me.shown.borrow().as_ref().is_some_and(|s| s.powered));
            tip.set_text(Some(if on {
                "Turn Bluetooth off"
            } else {
                "Turn Bluetooth on"
            }));
            true
        });
        self.switch.connect_realize(|w| {
            if let Some(win) = w.window() {
                win.set_cursor(gdk::Cursor::from_name(&w.display(), "pointer").as_ref());
            }
        });
    }

    fn toggle_power(self: &Rc<Self>) {
        let on = !self.shown.borrow().as_ref().is_some_and(|s| s.powered);
        if !on {
            self.stop_scan();
        }
        let weak = Rc::downgrade(self);
        background(
            move || set_power(on),
            move |_| {
                if let Some(me) = weak.upgrade() {
                    me.load();
                    nameplate::watch::refresh(&["bluetooth"]);
                }
            },
        );
    }

    /// Search for devices the whole time the panel is open (BlueZ keeps
    /// discovering only while the asking program runs).
    fn ensure_scan(&self, powered: bool) {
        let mut scan = self.scan.borrow_mut();
        if let Some(child) = scan.as_mut() {
            if child.try_wait().ok().flatten().is_none() {
                return; // still searching
            }
        }
        *scan = None;
        if powered {
            *scan = Command::new("bluetoothctl")
                .args(["--timeout", "3600", "scan", "on"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok();
        }
    }

    fn stop_scan(&self) {
        if let Some(mut child) = self.scan.borrow_mut().take() {
            let _ = child.kill();
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }

    fn load(self: &Rc<Self>) {
        if self.polling.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        background(state, move |s| {
            let Some(me) = weak.upgrade() else { return };
            me.polling.set(false);
            me.ensure_scan(s.powered);
            // A pending action is done once BlueZ shows its result.
            me.pending.borrow_mut().retain(|addr, action| {
                let connected = s.connected.iter().any(|d| d.address == *addr);
                let present = connected
                    || s.known
                        .iter()
                        .chain(&s.discovered)
                        .any(|d| d.address == *addr);
                match *action {
                    "connecting" => !connected,
                    "disconnecting" => connected,
                    "forgetting" => {
                        present
                            && s.known
                                .iter()
                                .chain(&s.connected)
                                .any(|d| d.address == *addr)
                    }
                    _ => false,
                }
            });
            if me.shown.borrow().as_ref() != Some(&s) {
                *me.shown.borrow_mut() = Some(s);
                me.show();
            }
        });
    }

    fn show_status(&self) {
        let s = self.shown.borrow().clone().unwrap_or_default();
        let text = if !s.adapter {
            "No adapter".to_string()
        } else if !s.powered {
            "Turned Off".into()
        } else {
            PHRASES[self.phrase.get() % PHRASES.len()].into()
        };
        self.status.set_text(&text.to_uppercase());
    }

    fn show(self: &Rc<Self>) {
        let s = self.shown.borrow().clone().unwrap_or_default();
        self.hero_icon.set_text(if !s.powered {
            OFF
        } else if s.connected.is_empty() {
            ON
        } else {
            CONNECTED
        });
        let ctx = self.hero_icon.style_context();
        if s.powered {
            ctx.remove_class("om-half")
        } else {
            ctx.add_class("om-half")
        }
        self.switch.set_visible(s.adapter);
        self.switch.queue_draw();
        self.show_status();

        clear(&self.list);
        let mut rows = Vec::new();
        let sections: [(&'static str, &str, &Vec<Device>); 3] = [
            ("connected", "CONNECTED", &s.connected),
            ("known", "PAIRED", &s.known),
            ("discovered", "AVAILABLE", &s.discovered),
        ];
        for (key, title, devices) in sections {
            if devices.is_empty() {
                continue;
            }
            // 14px round the connected list, 10px within the scrolling one (Omarchy's spacing).
            if !self.list.children().is_empty() {
                let gap = if key == "known" && !s.connected.is_empty() {
                    14
                } else {
                    10
                };
                let line = separator();
                line.set_margin_top(gap);
                line.set_margin_bottom(gap);
                self.list.pack_start(&line, false, false, 0);
            }
            // Rows sit 4px apart, the header 10px above the first (Omarchy 4.6).
            let section = vbox(4);
            let header = label(title, &["om-caption", "om-bold", "om-dim14"]);
            header.set_margin_top(2);
            header.set_margin_bottom(6);
            section.pack_start(&header, false, false, 0);
            for d in devices.iter() {
                let row = self.row(d, key, rows.len());
                section.pack_start(&row, false, false, 0);
                rows.push((d.clone(), key, row));
            }
            self.list.pack_start(&section, false, false, 0);
        }
        *self.rows.borrow_mut() = rows;
        let none = s.connected.is_empty() && s.known.is_empty() && s.discovered.is_empty();
        self.empty.set_text(if !s.adapter {
            "No Bluetooth adapter"
        } else if !s.powered {
            "Turn Bluetooth on to scan"
        } else {
            "Scanning for devices…"
        });
        self.empty.set_no_show_all(!none);
        self.empty.set_visible(none);
        self.list.show_all();
        self.paint_cursor();
    }

    /// One device: its icon, its name, and a line for its state (battery,
    /// "Connecting…"), with the forget button when pointed at.
    fn row(self: &Rc<Self>, d: &Device, section: &'static str, index: usize) -> gtk::EventBox {
        let ev = gtk::EventBox::new();
        ev.set_visible_window(false);
        ev.set_events(
            gdk::EventMask::BUTTON_RELEASE_MASK
                | gdk::EventMask::ENTER_NOTIFY_MASK
                | gdk::EventMask::LEAVE_NOTIFY_MASK,
        );
        let content = hbox(10);
        content.style_context().add_class("om-device");
        if d.connected {
            content.style_context().add_class("om-current");
        }
        let action = self.pending.borrow().get(&d.address).copied().unwrap_or("");
        let status = match action {
            "forgetting" => "Forgetting…".to_string(),
            "disconnecting" => "Disconnecting…".into(),
            "connecting" => "Connecting…".into(),
            _ if d.connected => d.battery.map(|b| format!("{b}%")).unwrap_or_else(|| {
                if section == "connected" {
                    String::new()
                } else {
                    "Connected".into()
                }
            }),
            _ => String::new(),
        };
        let bright = d.connected || !action.is_empty();
        let tone = if bright { "om-fg" } else { "om-dim15" };
        let icon = label(
            if d.connected { CONNECTED } else { ON },
            &["om-heading", tone],
        );
        icon.set_valign(gtk::Align::Center);
        content.pack_start(&icon, false, false, 0);
        let info = vbox(1);
        info.set_valign(gtk::Align::Center);
        let name = label(
            if d.name.is_empty() { "Device" } else { &d.name },
            &["om-body"],
        );
        name.set_ellipsize(pango::EllipsizeMode::End);
        info.pack_start(&name, false, false, 0);
        if !status.is_empty() {
            info.pack_start(&label(&status, &["om-caption", tone]), false, false, 0);
        }
        content.pack_start(&info, true, true, 0);
        let forget = gtk::Button::with_label(FORGET);
        forget.style_context().add_class("om-action");
        forget.set_size_request(23, 23);
        forget.set_valign(gtk::Align::Center);
        forget.set_tooltip_text(Some("Forget"));
        // Always laid out (Omarchy sizes the row to include it), only faded in on
        // hover: showing and hiding it changed the row height and, under the
        // pointer, flipped enter/leave forever.
        forget.set_opacity(0.0);
        forget.set_sensitive(false);
        if section != "discovered" {
            content.pack_end(&forget, false, false, 0);
        }
        ev.add(&content);
        ev.set_tooltip_text(Some(if d.connected {
            "Disconnect"
        } else if section == "discovered" {
            "Pair"
        } else {
            "Connect"
        }));
        ev.connect_realize(|w| {
            if let Some(win) = w.window() {
                win.set_cursor(gdk::Cursor::from_name(&w.display(), "pointer").as_ref());
            }
        });

        let weak = Rc::downgrade(self);
        let dev = d.clone();
        ev.connect_button_release_event(move |_, e| {
            if let Some(me) = weak.upgrade() {
                if e.button() == 3 {
                    if dev.connected {
                        me.act(&dev, "disconnect");
                    } else if section != "discovered" {
                        me.act(&dev, "forget");
                    }
                } else if dev.connected {
                    me.act(&dev, "disconnect");
                } else {
                    me.act(
                        &dev,
                        if section == "discovered" {
                            "pair"
                        } else {
                            "connect"
                        },
                    );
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
            if e.detail() != gdk::NotifyType::Inferior && !still_inside(w, e) {
                if let Some(me) = weak.upgrade() {
                    if matches!(me.cursor.get(), Cursor::Row(i, _) if i == index) {
                        me.set_cursor(Cursor::None);
                    }
                }
            }
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(self);
        let dev = d.clone();
        forget.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                me.act(&dev, "forget");
            }
        });
        let weak = Rc::downgrade(self);
        forget.connect_enter_notify_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                me.set_cursor(Cursor::Row(index, true));
            }
            glib::Propagation::Proceed
        });
        // Back onto the row from the button (Omarchy: actionFocused = false).
        let weak = Rc::downgrade(self);
        forget.connect_leave_notify_event(move |_, _| {
            if let Some(me) = weak.upgrade() {
                if me.cursor.get() == Cursor::Row(index, true) {
                    me.set_cursor(Cursor::Row(index, false));
                }
            }
            glib::Propagation::Proceed
        });
        ev
    }

    fn act(self: &Rc<Self>, d: &Device, action: &'static str) {
        let pending = match action {
            "disconnect" => "disconnecting",
            "forget" => "forgetting",
            _ => "connecting",
        };
        self.pending.borrow_mut().insert(d.address.clone(), pending);
        self.show();
        let weak = Rc::downgrade(self);
        let address = d.address.clone();
        background(
            move || {
                device_action(action, &address);
                if matches!(action, "connect" | "pair") {
                    use_as_output(&address);
                }
            },
            move |_| {
                if let Some(me) = weak.upgrade() {
                    me.load();
                    nameplate::watch::refresh(&["bluetooth"]);
                }
            },
        );
        // Whatever happens, the "…" lines give up after 20 seconds.
        let weak = Rc::downgrade(self);
        let address = d.address.clone();
        glib::timeout_add_local_once(Duration::from_secs(20), move || {
            if let Some(me) = weak.upgrade() {
                if me.pending.borrow_mut().remove(&address).is_some() {
                    me.show();
                }
            }
        });
    }

    fn set_cursor(&self, c: Cursor) {
        if self.cursor.replace(c) != c {
            self.paint_cursor();
        }
    }

    /// The pointed-at (or keyboard) row: lit, with its forget button showing.
    fn paint_cursor(&self) {
        let c = self.cursor.get();
        for (i, (d, section, ev)) in self.rows.borrow().iter().enumerate() {
            let here = matches!(c, Cursor::Row(k, _) if k == i);
            let on_action = matches!(c, Cursor::Row(k, true) if k == i);
            let Some(content) = ev.child().and_then(|b| b.downcast::<gtk::Box>().ok()) else {
                continue;
            };
            let ctx = content.style_context();
            if here && !on_action {
                ctx.add_class("om-cursor")
            } else {
                ctx.remove_class("om-cursor")
            }
            let forget = content
                .children()
                .into_iter()
                .find_map(|w| w.downcast::<gtk::Button>().ok());
            if let Some(f) = forget {
                let show = here && *section != "discovered" && !d.address.is_empty();
                f.set_opacity(if show { 1.0 } else { 0.0 });
                f.set_sensitive(show);
                let fctx = f.style_context();
                if on_action {
                    fctx.add_class("om-cursor")
                } else {
                    fctx.remove_class("om-cursor")
                }
            }
        }
        self.switch.queue_draw();
    }

    fn move_cursor(&self, dy: i64) {
        let n = self.rows.borrow().len() as i64;
        let at = match self.cursor.get() {
            Cursor::None => {
                self.set_cursor(if n > 0 {
                    Cursor::Row(0, false)
                } else {
                    Cursor::Header
                });
                return;
            }
            Cursor::Header => -1,
            Cursor::Row(i, _) => i as i64,
        };
        let next = (at + dy).clamp(-1, n - 1);
        self.set_cursor(if next < 0 {
            Cursor::Header
        } else {
            Cursor::Row(next as usize, false)
        });
    }

    fn activate(self: &Rc<Self>) {
        let rows = self.rows.borrow().clone();
        match self.cursor.get() {
            Cursor::Header => self.toggle_power(),
            Cursor::Row(i, on_action) => {
                if let Some((d, section, _)) = rows.get(i) {
                    if on_action {
                        self.act(d, "forget");
                    } else if d.connected {
                        self.act(d, "disconnect");
                    } else {
                        self.act(
                            d,
                            if *section == "discovered" {
                                "pair"
                            } else {
                                "connect"
                            },
                        );
                    }
                }
            }
            Cursor::None => {}
        }
    }
}

fn separator() -> gtk::Box {
    let s = vbox(0);
    s.style_context().add_class("om-hairline");
    s.set_size_request(-1, 1);
    s
}

/// Omarchy's ToggleSwitch: a 42x22 track with a 16px knob, square at
/// Omarchy's default corner radius, and a ring while pointed at.
fn draw_switch(w: &gtk::DrawingArea, cr: &cairo::Context, on: bool, hot: bool) {
    let colors = super::theme_colors();
    let get = |k: &str| {
        nameplate::sys::rgb(
            &colors
                .iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.clone())
                .unwrap_or_default(),
        )
    };
    let fg = get("foreground");
    let (ww, hh) = (w.allocated_width() as f64, w.allocated_height() as f64);
    let rgba = |c: (f64, f64, f64), a: f64| cr.set_source_rgba(c.0, c.1, c.2, a);
    if hot {
        rgba(fg, 0.25);
        cr.set_line_width(1.0);
        cr.rectangle(0.5, 0.5, ww - 1.0, hh - 1.0);
        let _ = cr.stroke();
    }
    let (tw, th) = (42.0, 22.0);
    let (x, y) = ((ww - tw) / 2.0, (hh - th) / 2.0);
    rgba(fg, if on { 0.18 } else { 0.04 });
    cr.rectangle(x, y, tw, th);
    let _ = cr.fill();
    if !on {
        rgba(fg, 0.4);
        cr.set_line_width(1.0);
        cr.rectangle(x + 0.5, y + 0.5, tw - 1.0, th - 1.0);
        let _ = cr.stroke();
    }
    let knob = 16.0;
    let inset = 3.0;
    let kx = if on { x + tw - knob - inset } else { x + inset };
    if on {
        rgba(fg, 1.0)
    } else {
        rgba((fg.0 / 1.25, fg.1 / 1.25, fg.2 / 1.25), 1.0)
    }
    cr.rectangle(kx, y + inset, knob, knob);
    let _ = cr.fill();
}

impl Drop for Bluetooth {
    fn drop(&mut self) {
        self.stop_scan();
    }
}

impl Panel for Bluetooth {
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
        self.show();
    }
    fn on_key(self: Rc<Self>, event: &gdk::EventKey) -> bool {
        use gdk::keys::constants as k;
        let key = event.keyval();
        let ch = key.to_unicode();
        if key == k::Down || ch == Some('j') {
            self.move_cursor(1);
        } else if key == k::Up || ch == Some('k') {
            self.move_cursor(-1);
        } else if key == k::Right || key == k::Left || ch == Some('l') || ch == Some('h') {
            if let Cursor::Row(i, _) = self.cursor.get() {
                let right = key == k::Right || ch == Some('l');
                let known = self
                    .rows
                    .borrow()
                    .get(i)
                    .is_some_and(|r| r.1 != "discovered");
                self.set_cursor(Cursor::Row(i, right && known));
            }
        } else if key == k::Return || key == k::KP_Enter || key == k::space {
            self.activate();
        } else if key == k::Delete || key == k::BackSpace {
            if let Cursor::Row(i, _) = self.cursor.get() {
                let row = self.rows.borrow().get(i).cloned();
                if let Some((d, section, _)) = row {
                    if section != "discovered" {
                        self.act(&d, "forget");
                    }
                }
            }
        } else if ch == Some('b') || ch == Some('B') {
            self.toggle_power();
        } else {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_people_recognise() {
        assert!(human("MX Master 3"));
        assert!(!human("77-88-99-AA-BB-CC") && !human("77:88:99:AA:BB:CC"));
        assert!(!human("0000110b-0000-1000-8000-00805f9b34fb") && !human(""));
        assert_eq!(
            listed("Device AA:BB:CC:DD:EE:01 Oraimo FreePods 4\nController 54:8D x\n"),
            vec![("AA:BB:CC:DD:EE:01".into(), "Oraimo FreePods 4".into())]
        );
    }
}
