//! XDG desktop portal for one shortcut the user picked. No other key is ever
//! visible, and nothing here can send keys. Every request is asynchronous.
use super::dbus::{self, Bus, Message, Value, dict, path};
use std::{io, time::Duration};

pub const SERVICE: &str = "org.freedesktop.portal.Desktop";
const OBJECT: &str = "/org/freedesktop/portal/desktop";
const SHORTCUTS: &str = "org.freedesktop.portal.GlobalShortcuts";
const DICTATE: &str = "dictate";
const DEFAULT_TRIGGER: &str = "CTRL+SHIFT+space";

#[derive(Debug, PartialEq)]
pub enum Event {
    Shortcut(bool),
    Lost,
}

#[derive(Clone, Copy)]
enum Step {
    ShortcutSession,
    Bind,
}

pub struct Portal {
    app: &'static str,
    /// Unique bus name of the portal. Signals from anyone else are ignored.
    owner: String,
    version: u32,
    requests: u32,
    pending: Vec<(String, Step)>,
    shortcuts: String,
    /// The keys as the desktop describes them, once approved.
    pub trigger: Option<String>,
    pub problem: Option<&'static str>,
}

impl Portal {
    pub fn new(app: &'static str) -> Self {
        Self {
            app,
            owner: String::new(),
            version: 0,
            requests: 0,
            pending: Vec::new(),
            shortcuts: String::new(),
            trigger: None,
            problem: None,
        }
    }

    /// Identify this app, then ask for the shortcut.
    pub fn start(&mut self, bus: &mut Bus) -> io::Result<()> {
        *self = Self::new(self.app);
        if let Err(error) = self.identify(bus).and_then(|()| self.ask_shortcut(bus)) {
            if !dbus::refused(&error) {
                return Err(error);
            }
            eprintln!("Shortcut portal: {error}");
            self.problem = Some("This desktop has no global shortcut portal");
        }
        Ok(())
    }

    fn identify(&mut self, bus: &mut Bus) -> io::Result<()> {
        let owner = |bus: &mut Bus| bus.bus_call("GetNameOwner", vec![SERVICE.into()]);
        let owner = match owner(bus) {
            // Only start a portal that is not running. Asking for a running one
            // still fails when no service file describes it.
            Err(e) if dbus::refused(&e) => {
                bus.bus_call("StartServiceByName", vec![SERVICE.into(), 0u32.into()])?;
                owner(bus)?
            }
            other => other?,
        };
        self.owner = owner
            .first()
            .and_then(Value::str)
            .unwrap_or_default()
            .into();
        let mut attempts = 0;
        loop {
            let body = vec![self.app.into(), dict([])];
            match bus.call(
                SERVICE,
                OBJECT,
                "org.freedesktop.host.portal.Registry",
                "Register",
                body,
            ) {
                // The portal notices a newly written launcher after a moment.
                Err(e) if attempts < 10 && e.to_string().contains("App info not found") => {
                    attempts += 1;
                    std::thread::sleep(Duration::from_millis(300));
                }
                Err(e) if dbus::refused(&e) => {
                    // Older portals derive the identity without a registry.
                    eprintln!("App registration: {e}");
                    break;
                }
                other => {
                    other?;
                    break;
                }
            }
        }
        Ok(())
    }

    fn ask_shortcut(&mut self, bus: &mut Bus) -> io::Result<()> {
        let get = vec![SHORTCUTS.into(), "version".into()];
        let version = bus.call(
            SERVICE,
            OBJECT,
            "org.freedesktop.DBus.Properties",
            "Get",
            get,
        )?;
        self.version = version.body.first().and_then(Value::u32).unwrap_or(1);
        let options = vec![("session_handle_token", "shortcut".into())];
        self.request(
            bus,
            SHORTCUTS,
            "CreateSession",
            vec![],
            options,
            Step::ShortcutSession,
        )
    }

    fn request(
        &mut self,
        bus: &mut Bus,
        interface: &str,
        method: &str,
        mut body: Vec<Value>,
        options: Vec<(&str, Value)>,
        step: Step,
    ) -> io::Result<()> {
        self.requests += 1;
        let token = format!("utterleaf{}", self.requests);
        let sender = bus.name.trim_start_matches(':').replace('.', "_");
        let entry =
            |(k, v): (&str, Value)| Value::Entry(Box::new((k.into(), Value::Variant(Box::new(v)))));
        let mut entries: Vec<_> = options.into_iter().map(entry).collect();
        entries.push(entry(("handle_token", token.as_str().into())));
        body.push(Value::Array("{sv}".into(), entries));
        // Recorded first: the response may arrive before the method returns.
        self.pending
            .push((format!("{OBJECT}/request/{sender}/{token}"), step));
        bus.call(SERVICE, OBJECT, interface, method, body).map(drop)
    }

    pub fn is_owner(&self, name: &str) -> bool {
        self.owner == name
    }

    /// Open the desktop's own editor for this shortcut.
    pub fn configure(&mut self, bus: &mut Bus) -> io::Result<()> {
        if self.shortcuts.is_empty() || self.trigger.is_none() {
            // Declined or never answered: ask again.
            return self.start(bus);
        }
        let changed = if self.version >= 2 {
            let body = vec![path(&self.shortcuts), "".into(), dict([])];
            bus.call(SERVICE, OBJECT, SHORTCUTS, "ConfigureShortcuts", body)
                .map(drop)
        } else {
            self.problem = Some("Change the shortcut in your desktop settings");
            Ok(())
        };
        match changed {
            Err(e) if dbus::refused(&e) => {
                eprintln!("Change shortcut: {e}");
                self.problem = Some("Change the shortcut in your desktop settings");
                Ok(())
            }
            other => other,
        }
    }

    pub fn handle(&mut self, bus: &mut Bus, message: &Message) -> io::Result<Option<Event>> {
        if message.sender != self.owner || self.owner.is_empty() {
            return Ok(None);
        }
        let first = message
            .body
            .first()
            .and_then(Value::str)
            .unwrap_or_default();
        if message.is("org.freedesktop.portal.Request", "Response") {
            if let Some(at) = self
                .pending
                .iter()
                .position(|(path, _)| *path == message.path)
            {
                let (_, step) = self.pending.remove(at);
                if let [code, results] = message.body.as_slice() {
                    self.advance(bus, step, code.u32() == Some(0), results)?;
                }
            }
        } else if message.is("org.freedesktop.portal.Session", "Closed") {
            if message.path == self.shortcuts {
                self.shortcuts.clear();
                self.trigger = None;
                self.problem = Some("The desktop ended the shortcut. Choose Change shortcut");
                return Ok(Some(Event::Lost));
            }
        } else if message.interface == SHORTCUTS && !first.is_empty() && first == self.shortcuts {
            let ours = message.body.get(1).and_then(Value::str) == Some(DICTATE);
            match message.member.as_str() {
                "Activated" if ours => return Ok(Some(Event::Shortcut(true))),
                "Deactivated" if ours => return Ok(Some(Event::Shortcut(false))),
                "ShortcutsChanged" => {
                    if let Some(list) = message.body.get(1) {
                        self.bound(list);
                    }
                }
                _ => (),
            }
        }
        Ok(None)
    }

    fn bound(&mut self, list: &Value) {
        let keys = list.items().iter().find_map(|item| match item.items() {
            [id, details] if id.str() == Some(DICTATE) => Some(
                details
                    .get("trigger_description")
                    .and_then(Value::str)
                    .unwrap_or_default(),
            ),
            _ => None,
        });
        self.trigger = keys.filter(|keys| !keys.is_empty()).map(Into::into);
        self.problem = match (keys, &self.trigger) {
            (_, Some(_)) => None,
            _ => Some("No shortcut keys set. Choose Change shortcut"),
        };
    }

    fn advance(&mut self, bus: &mut Bus, step: Step, ok: bool, results: &Value) -> io::Result<()> {
        let session = || {
            results
                .get("session_handle")
                .and_then(Value::str)
                .unwrap_or_default()
                .to_string()
        };
        match step {
            Step::ShortcutSession if ok => {
                self.shortcuts = session();
                let shortcut = Value::Struct(vec![
                    DICTATE.into(),
                    dict([
                        ("description", "Hold to dictate".into()),
                        ("preferred_trigger", DEFAULT_TRIGGER.into()),
                    ]),
                ]);
                let body = vec![
                    path(&self.shortcuts),
                    Value::Array("(sa{sv})".into(), vec![shortcut]),
                    "".into(),
                ];
                self.problem = Some("Approve the shortcut in the desktop prompt");
                self.request(bus, SHORTCUTS, "BindShortcuts", body, vec![], Step::Bind)
            }
            Step::ShortcutSession => {
                self.problem = Some("The desktop refused a global shortcut");
                Ok(())
            }
            Step::Bind => {
                if ok {
                    self.bound(results.get("shortcuts").unwrap_or(&Value::Bool(false)));
                } else {
                    self.problem = Some("Shortcut not approved. Choose Change shortcut");
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::dbus::{Kind, tests::daemon};
    use std::{
        sync::mpsc::{Receiver, Sender, channel},
        time::Instant,
    };

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    /// Answers like a desktop whose user approves the shortcut.
    fn fake(
        address: String,
        ready: Sender<()>,
        orders: Receiver<&'static str>,
        seen: Sender<String>,
    ) {
        let mut bus = Bus::connect(&address).unwrap();
        bus.bus_call("RequestName", vec![SERVICE.into(), 4u32.into()])
            .unwrap();
        ready.send(()).unwrap();
        let mut session = String::new();
        loop {
            match orders.try_recv() {
                Ok("stop") => return,
                Ok(member) => {
                    for id in ["someone-else", DICTATE] {
                        let body = vec![path(&session), id.into(), Value::U64(0), dict([])];
                        bus.emit(OBJECT, SHORTCUTS, member, body).unwrap();
                    }
                }
                Err(_) => (),
            }
            let wait = Instant::now() + Duration::from_millis(20);
            let Some(call) = bus.next(wait).unwrap().filter(|m| m.kind == Kind::Call) else {
                continue;
            };
            seen.send(format!(
                "{}.{}",
                call.interface.rsplit('.').next().unwrap(),
                call.member
            ))
            .unwrap();
            let options = call.body.last().cloned().unwrap();
            if call.member == "Get" {
                bus.answer(&call, Some(vec![Value::Variant(Box::new(2u32.into()))]))
                    .unwrap();
                continue;
            }
            let Some(token) = options.get("handle_token").and_then(Value::str) else {
                bus.answer(&call, Some(vec![])).unwrap();
                continue;
            };
            let sender = call.sender[1..].replace('.', "_");
            let request = format!("{OBJECT}/request/{sender}/{token}");
            let (code, results) = match (call.interface.as_str(), call.member.as_str()) {
                (SHORTCUTS, "CreateSession") => {
                    session = format!("{OBJECT}/session/{sender}/shortcut");
                    (0u32, dict([("session_handle", session.as_str().into())]))
                }
                (SHORTCUTS, "BindShortcuts") => {
                    let keys = dict([("trigger_description", "Ctrl+Shift+Space".into())]);
                    let bound = Value::Struct(vec![DICTATE.into(), keys]);
                    (
                        0,
                        dict([("shortcuts", Value::Array("(sa{sv})".into(), vec![bound]))]),
                    )
                }
                _ => (1, dict([])),
            };
            // The response precedes the method reply, which the protocol allows.
            bus.emit(
                &request,
                "org.freedesktop.portal.Request",
                "Response",
                vec![code.into(), results],
            )
            .unwrap();
            bus.answer(&call, Some(vec![path(&request)])).unwrap();
        }
    }

    #[test]
    fn only_the_approved_shortcut_from_the_real_portal_is_reported() {
        let Some(daemon) = daemon() else {
            return eprintln!("skipped: dbus-daemon is not installed");
        };
        let (order, orders) = channel();
        let (ready, started) = channel();
        let (seen, calls) = channel();
        let address = daemon.1.clone();
        let service = std::thread::spawn(move || fake(address, ready, orders, seen));
        started.recv().unwrap();

        let mut bus = Bus::connect(&daemon.1).unwrap();
        for interface in [SHORTCUTS, "org.freedesktop.portal.Request"] {
            bus.watch(&format!("interface='{interface}'")).unwrap();
        }
        let mut portal = Portal::new("org.example.Test");
        portal.start(&mut bus).unwrap();
        while portal.trigger.is_none() {
            let message = bus.next(soon()).unwrap().expect("portal response");
            assert_eq!(portal.handle(&mut bus, &message).unwrap(), None);
        }
        assert_eq!(portal.trigger.as_deref(), Some("Ctrl+Shift+Space"));
        assert_eq!(portal.problem, None);

        // Another program on the bus cannot start a recording.
        let mut intruder = Bus::connect(&daemon.1).unwrap();
        let body = vec![
            path(&portal.shortcuts),
            DICTATE.into(),
            Value::U64(0),
            dict([]),
        ];
        intruder.emit(OBJECT, SHORTCUTS, "Activated", body).unwrap();
        let forged = bus
            .wait(soon(), |m| m.sender == intruder.name)
            .unwrap()
            .unwrap();
        assert_eq!(portal.handle(&mut bus, &forged).unwrap(), None);

        for (member, down) in [("Activated", true), ("Deactivated", false)] {
            order.send(member).unwrap();
            let mut events = Vec::new();
            for _ in 0..2 {
                let signal = bus.wait(soon(), |m| m.member == member).unwrap().unwrap();
                events.extend(portal.handle(&mut bus, &signal).unwrap());
            }
            assert_eq!(events, [Event::Shortcut(down)]);
        }
        order.send("stop").unwrap();
        service.join().unwrap();
        let calls: Vec<_> = calls.try_iter().collect();
        assert_eq!(
            calls,
            [
                "Registry.Register",
                "Properties.Get",
                "GlobalShortcuts.CreateSession",
                "GlobalShortcuts.BindShortcuts",
            ]
        );
    }
}
