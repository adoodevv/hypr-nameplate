//! Bluetooth (the bar's Bluetooth icon): the power switch and the paired
//! devices; click one to connect or disconnect it, or its bin (twice) to
//! forget it. "Pair a new device" searches for a while and lists what's
//! nearby; click one to pair, trust and connect it. All through bluetoothctl,
//! since GNOME's Bluetooth page only works inside GNOME.

use super::{
    background, clear, every, hbox, icon, label, later, out, row, run_text, separator, vbox, Panel,
};
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

/// (address, name, connected)
type Device = (String, String, bool);
/// Powered, the paired devices, and the unpaired ones nearby (while searching).
type State = (bool, Vec<Device>, Vec<Device>);

/// Seconds one search runs for.
const SEARCH: u64 = 20;

pub struct Bluetooth {
    root: gtk::Box,
    switch: gtk::Switch,
    syncing: Cell<bool>,
    status: gtk::Label,
    list: gtk::Box,
    shown: RefCell<Option<State>>,
    polling: Cell<bool>,
    nearby: gtk::Box,
    search: gtk::Button,
    searching: Cell<bool>,
    /// The device whose bin was clicked once: a second click forgets it.
    forgetting: RefCell<Option<String>>,
}

impl Bluetooth {
    pub fn new() -> Rc<Self> {
        let root = vbox(6);
        let head = hbox(8);
        head.pack_start(&label("Bluetooth", &["np-title"]), true, true, 0);
        let switch = gtk::Switch::new();
        switch.set_active(powered());
        head.pack_end(&switch, false, false, 0);
        root.pack_start(&head, false, false, 0);
        let status = label("", &["np-dim"]);
        status.set_line_wrap(true);
        status.set_max_width_chars(34);
        root.pack_start(&status, false, false, 0);
        let list = vbox(0);
        root.pack_start(&list, false, false, 0);
        root.pack_start(&separator(), false, false, 0);
        let nearby = vbox(0);
        root.pack_start(&nearby, false, false, 0);
        let search = gtk::Button::new();
        root.pack_start(&search, false, false, 0);
        let me = Rc::new(Bluetooth {
            root,
            switch,
            syncing: Cell::new(false),
            status,
            list,
            shown: RefCell::new(None),
            polling: Cell::new(false),
            nearby,
            search,
            searching: Cell::new(false),
            forgetting: RefCell::new(None),
        });
        me.search_label();
        let weak = Rc::downgrade(&me);
        me.search.connect_clicked(move |_| {
            if let Some(me) = weak.upgrade() {
                me.toggle_search();
            }
        });
        let weak = Rc::downgrade(&me);
        me.switch.connect_active_notify(move |sw| {
            if let Some(me) = weak.upgrade() {
                if !me.syncing.get() {
                    me.toggle_power(sw.is_active());
                }
            }
        });
        me.load();
        every(2000, &me, |me| me.load());
        me
    }

    fn say(&self, text: &str, error: bool) {
        self.status.set_text(text);
        self.status.set_visible(!text.is_empty());
        let ctx = self.status.style_context();
        if error {
            ctx.add_class("np-error");
        } else {
            ctx.remove_class("np-error");
        }
    }

    fn toggle_power(self: &Rc<Self>, on: bool) {
        let weak = Rc::downgrade(self);
        background(
            move || {
                if on {
                    run_text("rfkill", &["unblock", "bluetooth"], Duration::from_secs(5));
                    std::thread::sleep(Duration::from_millis(500));
                }
                run_text(
                    "bluetoothctl",
                    &["power", if on { "on" } else { "off" }],
                    Duration::from_secs(10),
                )
                .0
            },
            move |ok| {
                if let Some(me) = weak.upgrade() {
                    me.say(if ok { "" } else { "Couldn't change Bluetooth." }, !ok);
                    me.load();
                }
            },
        );
    }

    /// Read the state in the background (bluetoothctl is slow), then redraw if it changed.
    fn load(self: &Rc<Self>) {
        if self.polling.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        let searching = self.searching.get();
        background(
            move || state(searching),
            move |state| {
                let Some(me) = weak.upgrade() else {
                    return;
                };
                me.polling.set(false);
                if state.0 != me.switch.is_active() {
                    me.syncing.set(true);
                    me.switch.set_active(state.0);
                    me.syncing.set(false);
                }
                if me.shown.borrow().as_ref() != Some(&state) && !me.status.text().ends_with('…')
                {
                    me.show(state);
                }
            },
        );
    }

    fn show(self: &Rc<Self>, state: State) {
        *self.shown.borrow_mut() = Some(state.clone());
        let (on, devices, found) = state;
        clear(&self.list);
        if !on {
            self.list
                .pack_start(&label("Bluetooth is off.", &["np-dim"]), false, false, 6);
        } else if devices.is_empty() {
            self.list.pack_start(
                &label("No paired devices yet.", &["np-dim"]),
                false,
                false,
                6,
            );
        }
        for (mac, name, connected) in devices {
            let line = hbox(0);
            let forget = self.forget_button(&mac, &name);
            let glyph = if connected {
                icon::BLUETOOTH_CONNECTED
            } else {
                icon::BLUETOOTH
            };
            let weak = Rc::downgrade(self);
            let who = name.clone();
            let b = row(
                glyph,
                &name,
                if connected { "connected" } else { "" },
                move || {
                    if let Some(me) = weak.upgrade() {
                        me.toggle(&mac, &who, connected);
                    }
                },
            );
            if connected {
                b.style_context().add_class("np-active");
            }
            line.pack_start(&b, true, true, 0);
            line.pack_end(&forget, false, false, 0);
            self.list.pack_start(&line, false, false, 0);
        }
        self.list.show_all();
        self.show_nearby(on, found);
    }

    /// The bin beside a paired device: the first click asks, the second forgets.
    fn forget_button(self: &Rc<Self>, mac: &str, name: &str) -> gtk::Button {
        let asking = self.forgetting.borrow().as_deref() == Some(mac);
        let b = gtk::Button::with_label(if asking { "Forget?" } else { icon::TRASH });
        b.style_context().add_class("np-forget");
        if asking {
            b.style_context().add_class("np-asking");
        }
        b.set_tooltip_text(Some(&format!("Forget {name}")));
        let weak = Rc::downgrade(self);
        let (mac, name) = (mac.to_string(), name.to_string());
        b.connect_clicked(move |_| {
            let Some(me) = weak.upgrade() else {
                return;
            };
            if me.forgetting.borrow().as_deref() == Some(mac.as_str()) {
                me.forgetting.replace(None);
                me.forget(&mac, &name);
            } else {
                me.forgetting.replace(Some(mac.clone()));
                me.redraw();
                // Changed your mind: the question goes away on its own.
                let asked = mac.clone();
                later(4000, &me, move |me| {
                    if me.forgetting.borrow().as_deref() == Some(asked.as_str()) {
                        me.forgetting.replace(None);
                        me.redraw();
                    }
                });
            }
        });
        b
    }

    /// Draw the last state again (after a local change such as the forget question).
    fn redraw(self: &Rc<Self>) {
        let state = self.shown.borrow().clone();
        if let Some(state) = state {
            self.show(state);
        }
    }

    fn forget(self: &Rc<Self>, mac: &str, name: &str) {
        self.say(&format!("Forgetting {name}…"), false);
        let (mac, who) = (mac.to_string(), name.to_string());
        let weak = Rc::downgrade(self);
        background(
            move || {
                let (_, text) =
                    run_text("bluetoothctl", &["remove", &mac], Duration::from_secs(10));
                text.contains("Device has been removed")
            },
            move |ok| {
                if let Some(me) = weak.upgrade() {
                    let why = format!("Couldn't forget {who}.");
                    me.say(if ok { "" } else { &why }, !ok);
                    me.load();
                }
            },
        );
    }

    fn search_label(&self) {
        if let Some(old) = self.search.child() {
            self.search.remove(&old);
        }
        let (glyph, text) = if self.searching.get() {
            (icon::CLOSE, "Stop searching")
        } else {
            (icon::PLUS, "Pair a new device")
        };
        let bx = hbox(10);
        bx.pack_start(&label(glyph, &["np-icon"]), false, false, 0);
        bx.pack_start(&label(text, &[]), true, true, 0);
        self.search.add(&bx);
        self.search.show_all();
    }

    /// Search for nearby devices for a while (bluetoothctl keeps discovery on
    /// only while it runs), or stop.
    fn toggle_search(self: &Rc<Self>) {
        if self.searching.get() {
            self.stop_search();
            return;
        }
        if !self.switch.is_active() {
            self.say("Turn Bluetooth on first.", true);
            return;
        }
        self.say("", false);
        self.searching.set(true);
        self.search_label();
        self.redraw();
        let weak = Rc::downgrade(self);
        let secs = SEARCH.to_string();
        background(
            move || {
                run_text(
                    "bluetoothctl",
                    &["--timeout", &secs, "scan", "on"],
                    Duration::from_secs(SEARCH + 5),
                )
            },
            move |_| {
                if let Some(me) = weak.upgrade() {
                    me.stop_search();
                }
            },
        );
        self.load();
    }

    fn stop_search(self: &Rc<Self>) {
        if !self.searching.replace(false) {
            return;
        }
        // Discovery may be held by our bluetoothctl; ending it here is harmless if it already stopped.
        background(
            || run_text("bluetoothctl", &["scan", "off"], Duration::from_secs(5)),
            |_| {},
        );
        self.search_label();
        self.redraw();
    }

    fn show_nearby(self: &Rc<Self>, on: bool, found: Vec<Device>) {
        clear(&self.nearby);
        if on && self.searching.get() {
            let head = if found.is_empty() {
                "Searching… put the device in pairing mode."
            } else {
                "Nearby, click to pair:"
            };
            self.nearby
                .pack_start(&label(head, &["np-dim"]), false, false, 4);
            for (mac, name, _) in found {
                let weak = Rc::downgrade(self);
                let who = name.clone();
                self.nearby.pack_start(
                    &row(icon::BLUETOOTH, &name, "", move || {
                        if let Some(me) = weak.upgrade() {
                            me.pair(&mac, &who);
                        }
                    }),
                    false,
                    false,
                    0,
                );
            }
        }
        self.nearby.show_all();
    }

    /// Pair, trust (so it reconnects by itself) and connect.
    fn pair(self: &Rc<Self>, mac: &str, name: &str) {
        self.stop_search();
        self.say(&format!("Pairing with {name}…"), false);
        let (mac, who) = (mac.to_string(), name.to_string());
        let weak = Rc::downgrade(self);
        background(
            move || {
                let (_, text) = run_text(
                    "bluetoothctl",
                    &["--timeout", "25", "pair", &mac],
                    Duration::from_secs(30),
                );
                if !(text.contains("Pairing successful") || text.contains("AlreadyExists")) {
                    return Err(pair_error(&text));
                }
                run_text("bluetoothctl", &["trust", &mac], Duration::from_secs(10));
                let (_, text) = run_text(
                    "bluetoothctl",
                    &["--timeout", "15", "connect", &mac],
                    Duration::from_secs(20),
                );
                Ok(text.contains("Connection successful"))
            },
            move |result| {
                if let Some(me) = weak.upgrade() {
                    match result {
                        Ok(true) => me.say("", false),
                        Ok(false) => me.say(
                            &format!(
                                "Paired with {who}, but it didn't connect. Click it to try again."
                            ),
                            true,
                        ),
                        Err(why) => me.say(&format!("Couldn't pair with {who}: {why}"), true),
                    }
                    me.load();
                }
            },
        );
    }

    fn toggle(self: &Rc<Self>, mac: &str, name: &str, connected: bool) {
        let verb = if connected {
            "Disconnecting "
        } else {
            "Connecting to "
        };
        self.say(&format!("{verb}{name}…"), false);
        let (mac, who) = (mac.to_string(), name.to_string());
        let weak = Rc::downgrade(self);
        background(
            move || {
                if connected {
                    run_text(
                        "bluetoothctl",
                        &["disconnect", &mac],
                        Duration::from_secs(15),
                    )
                    .0
                } else {
                    // bluetoothctl can exit 0 without connecting; trust its words.
                    let (_, text) = run_text(
                        "bluetoothctl",
                        &["--timeout", "15", "connect", &mac],
                        Duration::from_secs(20),
                    );
                    text.contains("Connection successful")
                }
            },
            move |ok| {
                if let Some(me) = weak.upgrade() {
                    let why = format!("Couldn't connect to {who}. Is it switched on and nearby?");
                    me.say(if ok { "" } else { &why }, !ok);
                    me.load();
                }
            },
        );
    }
}

fn powered() -> bool {
    out("bluetoothctl", &["show"]).contains("Powered: yes")
}

fn state(searching: bool) -> State {
    if !powered() {
        return (false, Vec::new(), Vec::new());
    }
    let paired: Vec<Device> = devices(&out("bluetoothctl", &["devices", "Paired"]))
        .into_iter()
        .map(|(mac, name)| {
            let connected = out("bluetoothctl", &["info", &mac]).contains("Connected: yes");
            (mac, name, connected)
        })
        .collect();
    let found = if searching {
        nearby(&out("bluetoothctl", &["devices"]), &paired)
    } else {
        Vec::new()
    };
    (true, paired, found)
}

/// (address, name) from bluetoothctl's "Device AA:BB:.. Name" lines.
fn devices(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| {
            let mut parts = l.splitn(3, ' ');
            let (kind, mac, name) = (parts.next()?, parts.next()?, parts.next()?);
            (kind == "Device").then(|| (mac.to_string(), name.trim().to_string()))
        })
        .collect()
}

/// The devices bluetoothctl knows that aren't paired, leaving out the ones that
/// never said their name (it shows their address, "AA-BB-..", instead): those
/// are other people's phones and beacons, not something to pair.
fn nearby(all: &str, paired: &[Device]) -> Vec<Device> {
    devices(all)
        .into_iter()
        .filter(|(mac, name)| {
            !paired.iter().any(|p| &p.0 == mac)
                && !name.is_empty()
                && name.replace('-', ":") != *mac
        })
        .map(|(mac, name)| (mac, name, false))
        .collect()
}

/// The useful part of a failed `pair`, for the status line.
fn pair_error(text: &str) -> String {
    if text.contains("AuthenticationFailed") || text.contains("AuthenticationCanceled") {
        "it said no. Put it in pairing mode and try again.".into()
    } else if text.contains("not available")
        || text.contains("ConnectionAttemptFailed")
        || text.contains("Timeout")
    {
        "it didn't answer. Is it in pairing mode and nearby?".into()
    } else {
        "something went wrong. Try again.".into()
    }
}

impl Drop for Bluetooth {
    fn drop(&mut self) {
        if self.searching.get() {
            let _ = std::process::Command::new("bluetoothctl")
                .args(["scan", "off"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map(|mut c| std::thread::spawn(move || c.wait()));
        }
    }
}

impl Panel for Bluetooth {
    fn root(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }
    fn shown(self: Rc<Self>) {
        self.status.set_visible(!self.status.text().is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearby_leaves_out_paired_and_nameless() {
        let paired = vec![("AA:BB:CC:DD:EE:01".to_string(), "Buds".to_string(), true)];
        let all = "Device AA:BB:CC:DD:EE:01 Buds\nDevice 11:22:33:44:55:66 MX Master 3\nDevice 77:88:99:AA:BB:CC 77-88-99-AA-BB-CC\nController 54:8D:5A:05:AD:1A laptop\n";
        let found = nearby(all, &paired);
        assert_eq!(
            found,
            vec![(
                "11:22:33:44:55:66".to_string(),
                "MX Master 3".to_string(),
                false
            )]
        );
    }

    #[test]
    fn pair_errors_read_plainly() {
        assert!(
            pair_error("Failed to pair: org.bluez.Error.AuthenticationFailed")
                .starts_with("it said no")
        );
        assert!(pair_error("Device 11:22 not available").starts_with("it didn't answer"));
        assert!(pair_error("").starts_with("something"));
    }
}
