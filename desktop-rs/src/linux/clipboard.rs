//! Puts text on the clipboard through the Wayland data-control protocol. This
//! needs no permission, sends no keys and never reads what others copied.
use super::{
    dbus::{self, WRITABLE},
    wayland::{self, Client, DISPLAY, Event, bad, string},
};
use std::{
    fs::File,
    io::{self, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
    sync::mpsc::{Sender, channel},
    time::{Duration, Instant},
};

const TEXT: [&str; 2] = ["text/plain;charset=utf-8", "text/plain"];
/// Klipper and compatible clipboard managers skip entries carrying this.
const PRIVATE: (&str, &[u8]) = ("x-kde-passwordManagerHint", b"secret");
/// The standard protocol and its identical wlroots predecessor, best first.
const MANAGERS: [&str; 2] = [
    "ext_data_control_manager_v1",
    "zwlr_data_control_manager_v1",
];

// Object ids, which Wayland requires to be allocated in order.
const SEAT: u32 = wayland::FIRST;
const MANAGER: u32 = 5;
const SOURCE: u32 = 6;
const DEVICE: u32 = 7;
const ACCEPTED: u32 = 8;

/// Copy `text`. A background thread serves it until something else is copied.
pub fn copy(text: &str) -> io::Result<()> {
    offer(wayland::connect()?, text)
}

fn offer(stream: UnixStream, text: &str) -> io::Result<()> {
    let (done, copied) = channel();
    let text = text.to_owned();
    std::thread::Builder::new()
        .name("clipboard".into())
        .spawn(move || serve(stream, &text, &done))?;
    copied
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or_else(|_| Err(bad("the clipboard did not respond")))
}

fn serve(stream: UnixStream, text: &str, done: &Sender<io::Result<()>>) {
    let mut client = Clipboard(Client::new(stream));
    let selected = client.select(text);
    let ready = selected.is_ok();
    // A caller that stopped waiting has already reported a failure.
    if done.send(selected).is_ok() && ready {
        while client
            .0
            .event()
            .and_then(|e| client.react(&e, text))
            .is_ok()
        {}
    }
}

fn write_fd(fd: OwnedFd, data: &[u8]) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut file = File::from(fd);
    // A writable pipe accepts at least PIPE_BUF bytes without blocking.
    data.chunks(4096).all(|chunk| {
        dbus::ready(&file, WRITABLE, deadline).unwrap_or(false) && file.write_all(chunk).is_ok()
    })
}

struct Clipboard(Client);

impl Clipboard {
    fn select(&mut self, text: &str) -> io::Result<()> {
        let globals = self.0.globals()?;
        let find = |wanted: &str| globals.iter().find(|(_, interface)| interface == wanted);
        let seat = find("wl_seat").map(|(name, _)| *name);
        let seat = seat.ok_or_else(|| bad("no seat"))?;
        let (name, interface) = MANAGERS
            .iter()
            .find_map(|manager| find(manager))
            .ok_or_else(|| bad("this desktop offers no clipboard access to background apps"))?;
        self.0.bind(seat, "wl_seat", SEAT)?;
        self.0.bind(*name, interface, MANAGER)?;
        self.0.send(MANAGER, 0, &SOURCE.to_ne_bytes())?;
        for kind in TEXT.into_iter().chain([PRIVATE.0]) {
            let mut body = Vec::new();
            string(&mut body, kind);
            self.0.send(SOURCE, 0, &body)?;
        }
        self.0.send(
            MANAGER,
            1,
            &[DEVICE.to_ne_bytes(), SEAT.to_ne_bytes()].concat(),
        )?;
        self.0.send(DEVICE, 0, &SOURCE.to_ne_bytes())?;
        self.0.send(DISPLAY, 0, &ACCEPTED.to_ne_bytes())?;
        loop {
            let event = self.0.event()?;
            if event.object == ACCEPTED {
                return Ok(());
            }
            self.react(&event, text)?;
        }
    }

    fn react(&mut self, event: &Event, text: &str) -> io::Result<()> {
        match (event.object, event.opcode) {
            (DISPLAY, 0) => Err(bad("the desktop rejected the clipboard request")),
            (SOURCE, 0) => {
                let fd = self.0.fds.pop_front().ok_or_else(|| bad("no descriptor"))?;
                let kind = event.str(0)?;
                if kind == PRIVATE.0 {
                    write_fd(fd, PRIVATE.1);
                } else if TEXT.contains(&kind) {
                    write_fd(fd, text.as_bytes());
                }
                Ok(())
            }
            (SOURCE, 1) | (DEVICE, 2) => Err(bad("something else was copied")),
            // Decline other programs' clipboard content without reading it.
            (DEVICE, 0) => self.0.send(event.u32(0)?, 1, &[]),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::wayland::{LISTED, REGISTRY, send_fd};
    use std::{io::Read, os::fd::AsRawFd};

    fn message(object: u32, opcode: u32, body: &[u8]) -> Vec<u8> {
        let mut out = object.to_ne_bytes().to_vec();
        out.extend(((8 + body.len() as u32) << 16 | opcode).to_ne_bytes());
        out.extend(body);
        out
    }

    fn global(name: u32, interface: &str) -> Vec<u8> {
        let mut body = name.to_ne_bytes().to_vec();
        string(&mut body, interface);
        body.extend(1u32.to_ne_bytes());
        message(REGISTRY, 0, &body)
    }

    /// Ask the client for one type, as a pasting program does.
    fn paste(server: &UnixStream, kind: &str) -> String {
        let (mut read, write) = std::io::pipe().unwrap();
        let mut body = Vec::new();
        string(&mut body, kind);
        send_fd(server, &message(SOURCE, 0, &body), write.as_raw_fd()).unwrap();
        drop(write);
        let mut text = String::new();
        read.read_to_string(&mut text).unwrap();
        text
    }

    /// Requests up to and including the next sync.
    fn until_sync(server: &mut Client) -> Vec<(u32, u16)> {
        let mut seen = Vec::new();
        while seen.last() != Some(&(DISPLAY, 0)) {
            let event = server.event().unwrap();
            seen.push((event.object, event.opcode));
        }
        seen
    }

    fn desktop(globals: &[&str]) -> (Client, UnixStream) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        for (at, interface) in globals.iter().enumerate() {
            (&ours)
                .write_all(&global(at as u32 + 1, interface))
                .unwrap();
        }
        (&ours)
            .write_all(&message(LISTED, 0, &0u32.to_ne_bytes()))
            .unwrap();
        let server = Client::new(ours);
        (server, theirs)
    }

    #[test]
    fn serves_text_until_something_else_is_copied_and_never_reads() {
        let (mut server, client) = desktop(&["wl_seat", MANAGERS[1], MANAGERS[0]]);
        let text = "Dictated café 🚀. ".repeat(8000);
        let copying = {
            let text = text.clone();
            std::thread::spawn(move || offer(client, &text))
        };
        assert_eq!(until_sync(&mut server), [(DISPLAY, 1), (DISPLAY, 0)]);
        // Somebody else's clipboard is announced before ours is accepted.
        let other = 0xff00_0000u32;
        let mut stream = server.stream.try_clone().unwrap();
        stream
            .write_all(&message(DEVICE, 0, &other.to_ne_bytes()))
            .unwrap();
        let requests = until_sync(&mut server);
        assert!(requests.contains(&(DEVICE, 0)));
        // A clipboard manager reads at once, before the copy is confirmed.
        assert_eq!(paste(&server.stream, PRIVATE.0), "secret");
        stream
            .write_all(&message(ACCEPTED, 0, &0u32.to_ne_bytes()))
            .unwrap();
        copying.join().unwrap().unwrap();
        for kind in TEXT {
            assert_eq!(paste(&server.stream, kind), text);
        }
        assert_eq!(paste(&server.stream, "image/png"), "");
        stream.write_all(&message(SOURCE, 1, &[])).unwrap();
        // The only request about the other content is to drop it.
        let mut rest = Vec::new();
        while let Ok(event) = server.event() {
            rest.push((event.object, event.opcode));
        }
        assert_eq!(rest, [(other, 1)]);
    }

    #[test]
    fn a_desktop_without_data_control_is_reported() {
        let (_server, client) = desktop(&["wl_seat", "wl_data_device_manager"]);
        let error = offer(client, "text").unwrap_err();
        assert!(error.to_string().contains("no clipboard access"), "{error}");
    }

    /// Replaces the clipboard. Run only inside a disposable session.
    #[test]
    #[ignore = "replaces the clipboard of the current session"]
    fn copies_on_a_real_desktop() {
        copy("An earlier dictation").unwrap();
        copy("Dictated café 🚀.").unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let serving = std::fs::read_dir("/proc/self/task")
            .unwrap()
            .filter(|task| {
                let name = task.as_ref().unwrap().path().join("comm");
                std::fs::read_to_string(name).is_ok_and(|name| name.trim() == "clipboard")
            })
            .count();
        assert_eq!(serving, 1, "the replaced copy is still served");
        std::thread::sleep(Duration::from_secs(6));
    }
}
