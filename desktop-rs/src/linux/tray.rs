//! Tray icon: StatusNotifierItem and its com.canonical.dbusmenu menu.
use super::dbus::{self, Bus, Kind, Message, Value, dict, path, strings};
use std::io;

const ITEM: &str = "org.kde.StatusNotifierItem";
const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";
const MENU_PATH: &str = "/MenuBar";
pub const WATCHER: &str = "org.kde.StatusNotifierWatcher";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Icon {
    #[default]
    Processing,
    Ready,
    Listening,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    // Menu ids. Fixed, so a click on a menu drawn before an update cannot
    // reach a different action. Informational lines use the ids below these.
    Settings = 16,
    Copy,
    Retry,
    Cancel,
    Shortcut,
    Model,
    Quit,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub label: String,
    /// None is an informational line.
    pub action: Option<Action>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub icon: Icon,
    pub title: String,
    pub entries: Vec<Entry>,
}

pub struct Tray {
    view: View,
    revision: u32,
    /// Permission to focus the window that the next click opens.
    pub token: String,
}

/// 32x32 premultiplied BGRA artwork to the ARGB byte order the tray expects.
fn pixmap(icon: Icon) -> Value {
    let art: &[u8] = match icon {
        Icon::Ready => include_bytes!("../../artwork/ready.bgra"),
        Icon::Listening => include_bytes!("../../artwork/listening.bgra"),
        Icon::Processing => include_bytes!("../../artwork/processing.bgra"),
        Icon::Error => include_bytes!("../../artwork/error.bgra"),
    };
    let straight = |v: u8, a: u8| match a {
        0 => 0,
        a => (u32::from(v) * 255 / u32::from(a)).min(255) as u8,
    };
    let bytes = art.as_chunks::<4>().0.iter().flat_map(|&[b, g, r, a]| {
        [a, straight(r, a), straight(g, a), straight(b, a)].map(Value::Byte)
    });
    let image = vec![
        32.into(),
        32.into(),
        Value::Array("y".into(), bytes.collect()),
    ];
    Value::Array("(iiay)".into(), vec![Value::Struct(image)])
}

impl Tray {
    pub fn new() -> Self {
        Self {
            view: View::default(),
            revision: 1,
            token: String::new(),
        }
    }

    /// Announce the icon. Repeated whenever a panel (re)starts.
    pub fn register(&self, bus: &mut Bus) -> io::Result<bool> {
        let name = bus.name.clone();
        let body = vec![name.as_str().into()];
        match bus.call(
            WATCHER,
            "/StatusNotifierWatcher",
            WATCHER,
            "RegisterStatusNotifierItem",
            body,
        ) {
            Ok(_) => Ok(true),
            Err(e) if dbus::refused(&e) => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub fn show(&mut self, bus: &mut Bus, view: View) -> io::Result<()> {
        if self.view == view {
            return Ok(());
        }
        let menu = self.view.entries != view.entries;
        self.view = view;
        for signal in ["NewIcon", "NewTitle", "NewToolTip"] {
            bus.emit(ITEM_PATH, ITEM, signal, vec![])?;
        }
        if menu {
            self.revision += 1;
            bus.emit(
                MENU_PATH,
                MENU,
                "LayoutUpdated",
                vec![self.revision.into(), 0.into()],
            )?;
        }
        Ok(())
    }

    fn ids(&self) -> impl Iterator<Item = (i32, &Entry)> {
        let id = |(at, entry): (usize, &Entry)| entry.action.map_or(at as i32 + 1, |a| a as i32);
        self.view
            .entries
            .iter()
            .enumerate()
            .map(move |item| (id(item), item.1))
    }

    fn find(&self, id: i32) -> Option<&Entry> {
        self.ids()
            .find(|(known, _)| *known == id)
            .map(|(_, entry)| entry)
    }

    fn entry(&self, id: i32) -> Value {
        match self.find(id) {
            Some(entry) => dict([
                // A single underscore would mark a keyboard mnemonic.
                ("label", entry.label.replace('_', "__").as_str().into()),
                ("enabled", entry.action.is_some().into()),
            ]),
            None => dict([("children-display", "submenu".into())]),
        }
    }

    fn property(&self, interface: &str, name: &str) -> Option<Value> {
        let title = self.view.title.as_str();
        Some(match (interface, name) {
            (ITEM, "Category") => "ApplicationStatus".into(),
            (ITEM, "Id") => "utterleaf".into(),
            (ITEM, "Title") => title.into(),
            (ITEM, "Status") => "Active".into(),
            (ITEM, "IconName") => "".into(),
            (ITEM, "IconPixmap") => pixmap(self.view.icon),
            (ITEM, "ToolTip") => Value::Struct(vec![
                "".into(),
                Value::Array("(iiay)".into(), vec![]),
                "Utterleaf".into(),
                title.into(),
            ]),
            (ITEM, "ItemIsMenu") => false.into(),
            (ITEM, "Menu") => path(MENU_PATH),
            (MENU, "Version") => 3u32.into(),
            (MENU, "Status") => "normal".into(),
            (MENU, "TextDirection") => "ltr".into(),
            (MENU, "IconThemePath") => strings(&[]),
            _ => return None,
        })
    }

    /// Answer one incoming call. Returns the menu action it triggered.
    pub fn handle(&mut self, bus: &mut Bus, call: &Message) -> io::Result<Option<Action>> {
        if call.kind != Kind::Call {
            return Ok(None);
        }
        let mut action = None;
        let arg = |at: usize| call.body.get(at);
        let text = |at: usize| arg(at).and_then(Value::str).unwrap_or_default();
        let id = |value: Option<&Value>| value.and_then(Value::i32).unwrap_or(-1);
        let mut event = |id: i32, kind: &str| {
            if kind == "clicked"
                && let Some(entry) = self.find(id)
            {
                action = action.or(entry.action);
            }
        };
        let ids = |list: &Value| {
            list.items()
                .iter()
                .filter_map(Value::i32)
                .collect::<Vec<_>>()
        };
        let reply = match (call.interface.as_str(), call.member.as_str()) {
            ("org.freedesktop.DBus.Properties", "Get") => self
                .property(text(0), text(1))
                .map(|value| vec![Value::Variant(Box::new(value))]),
            ("org.freedesktop.DBus.Properties", "GetAll") => {
                const NAMES: [&str; 13] = [
                    "Category",
                    "Id",
                    "Title",
                    "Status",
                    "IconName",
                    "IconPixmap",
                    "ToolTip",
                    "ItemIsMenu",
                    "Menu",
                    "Version",
                    "TextDirection",
                    "IconThemePath",
                    "WindowId",
                ];
                let all = NAMES.iter().filter_map(|name| {
                    let value = Value::Variant(Box::new(self.property(text(0), name)?));
                    Some(Value::Entry(Box::new(((*name).into(), value))))
                });
                Some(vec![Value::Array("{sv}".into(), all.collect())])
            }
            ("org.freedesktop.DBus.Introspectable", "Introspect") => {
                Some(vec![introspection(&call.path).into()])
            }
            ("org.freedesktop.DBus.Peer", "Ping") => Some(vec![]),
            (MENU, "GetLayout") => {
                let parent = id(arg(0));
                let depth = id(arg(1));
                let shown = parent == 0 && depth != 0;
                let node = |id: i32, children: Vec<Value>| {
                    Value::Struct(vec![
                        id.into(),
                        self.entry(id),
                        Value::Array("v".into(), children),
                    ])
                };
                let children = self.ids().filter(|_| shown);
                let children = children.map(|(id, _)| Value::Variant(Box::new(node(id, vec![]))));
                Some(vec![self.revision.into(), node(parent, children.collect())])
            }
            (MENU, "GetGroupProperties") => {
                let mut wanted = arg(0).map(ids).unwrap_or_default();
                if wanted.is_empty() {
                    wanted = std::iter::once(0)
                        .chain(self.ids().map(|(id, _)| id))
                        .collect();
                }
                let known = wanted
                    .into_iter()
                    .filter(|id| *id == 0 || self.find(*id).is_some());
                let items = known.map(|id| Value::Struct(vec![id.into(), self.entry(id)]));
                Some(vec![Value::Array("(ia{sv})".into(), items.collect())])
            }
            (MENU, "GetProperty") => self
                .entry(id(arg(0)))
                .get(text(1))
                .map(|value| vec![Value::Variant(Box::new(value.clone()))]),
            (MENU, "Event") => {
                event(id(arg(0)), text(1));
                Some(vec![])
            }
            (MENU, "EventGroup") => {
                for item in arg(0).map(Value::items).unwrap_or_default() {
                    event(
                        id(item.items().first()),
                        item.items().get(1).and_then(Value::str).unwrap_or_default(),
                    );
                }
                Some(vec![Value::Array("i".into(), vec![])])
            }
            (MENU, "AboutToShow") => Some(vec![false.into()]),
            (MENU, "AboutToShowGroup") => Some(vec![
                Value::Array("i".into(), vec![]),
                Value::Array("i".into(), vec![]),
            ]),
            (ITEM, "ProvideXdgActivationToken") => {
                self.token = text(0).into();
                Some(vec![])
            }
            (ITEM, "Activate") => {
                action = Some(Action::Settings);
                Some(vec![])
            }
            // The panel opens the menu itself.
            (ITEM, "SecondaryActivate" | "ContextMenu" | "Scroll") => Some(vec![]),
            _ => None,
        };
        bus.answer(call, reply)?;
        Ok(action)
    }
}

fn introspection(object: &str) -> &'static str {
    match object {
        ITEM_PATH => {
            r#"<node><interface name="org.kde.StatusNotifierItem"><property name="Category" type="s" access="read"/><property name="Id" type="s" access="read"/><property name="Title" type="s" access="read"/><property name="Status" type="s" access="read"/><property name="IconName" type="s" access="read"/><property name="IconPixmap" type="a(iiay)" access="read"/><property name="ToolTip" type="(sa(iiay)ss)" access="read"/><property name="ItemIsMenu" type="b" access="read"/><property name="Menu" type="o" access="read"/><method name="Activate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method><method name="ProvideXdgActivationToken"><arg type="s" direction="in"/></method><signal name="NewIcon"/><signal name="NewTitle"/><signal name="NewToolTip"/></interface></node>"#
        }
        MENU_PATH => {
            r#"<node><interface name="com.canonical.dbusmenu"><property name="Version" type="u" access="read"/><property name="Status" type="s" access="read"/><method name="GetLayout"><arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="as" direction="in"/><arg type="u" direction="out"/><arg type="(ia{sv}av)" direction="out"/></method><method name="GetGroupProperties"><arg type="ai" direction="in"/><arg type="as" direction="in"/><arg type="a(ia{sv})" direction="out"/></method><method name="Event"><arg type="i" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="in"/><arg type="u" direction="in"/></method><method name="AboutToShow"><arg type="i" direction="in"/><arg type="b" direction="out"/></method><signal name="LayoutUpdated"><arg type="u"/><arg type="i"/></signal></interface></node>"#
        }
        _ => r#"<node><node name="StatusNotifierItem"/><node name="MenuBar"/></node>"#,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::dbus::tests::daemon;
    use std::time::{Duration, Instant};

    fn view(actions: &[Action]) -> View {
        let info = Entry {
            label: "Ready".into(),
            action: None,
        };
        let entries = actions.iter().map(|a| Entry {
            label: format!("{a:?}"),
            action: Some(*a),
        });
        View {
            entries: std::iter::once(info).chain(entries).collect(),
            ..View::default()
        }
    }

    #[test]
    fn a_click_on_an_outdated_menu_never_reaches_another_action() {
        let Some(daemon) = daemon() else {
            return eprintln!("skipped: dbus-daemon is not installed");
        };
        let mut app = Bus::connect(&daemon.1).unwrap();
        let mut tray = Tray::new();
        tray.show(
            &mut app,
            view(&[Action::Copy, Action::Shortcut, Action::Quit]),
        )
        .unwrap();
        // The copy entry expires while the menu is still open.
        let drawn: Vec<_> = tray
            .ids()
            .filter_map(|(id, e)| Some((id, e.action?)))
            .collect();
        tray.show(&mut app, view(&[Action::Shortcut, Action::Quit]))
            .unwrap();

        let (name, address) = (app.name.clone(), daemon.1.clone());
        let clicks = drawn.clone();
        let panel = std::thread::spawn(move || {
            let mut bus = Bus::connect(&address).unwrap();
            for (id, _) in clicks {
                let none = Value::Variant(Box::new("".into()));
                bus.call(
                    &name,
                    MENU_PATH,
                    MENU,
                    "Event",
                    vec![id.into(), "clicked".into(), none, 0u32.into()],
                )
                .unwrap();
            }
        });
        for (_, action) in drawn {
            let deadline = Instant::now() + Duration::from_secs(5);
            let call = app
                .wait(deadline, |m| m.member == "Event")
                .unwrap()
                .unwrap();
            let expected = (action != Action::Copy).then_some(action);
            assert_eq!(tray.handle(&mut app, &call).unwrap(), expected);
        }
        panel.join().unwrap();
    }
}
