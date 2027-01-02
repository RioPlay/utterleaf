//! The parts of a Wayland client that the clipboard and the indicator share.
use super::dbus::{self, READABLE};
use std::{
    collections::VecDeque,
    ffi::c_void,
    io::{self, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    path::PathBuf,
    time::{Duration, Instant},
};

/// The Wayland library never sends more at once.
const MAX_FDS: usize = 28;
pub const DISPLAY: u32 = 1;
pub const REGISTRY: u32 = 2;
pub const LISTED: u32 = 3;
/// The first object id a caller may allocate.
pub const FIRST: u32 = 4;

pub fn bad(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

pub fn connect() -> io::Result<UnixStream> {
    let name = std::env::var_os("WAYLAND_DISPLAY").ok_or_else(|| bad("not a Wayland session"))?;
    // Joining an absolute name replaces the folder, as the protocol specifies.
    let folder = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default());
    UnixStream::connect(folder.join(name))
}

pub struct Event {
    pub object: u32,
    pub opcode: u16,
    body: Vec<u8>,
}

impl Event {
    pub fn u32(&self, at: usize) -> io::Result<u32> {
        let bytes = self
            .body
            .get(at..at + 4)
            .ok_or_else(|| bad("short event"))?;
        Ok(u32::from_ne_bytes(
            bytes.try_into().map_err(|_| bad("short event"))?,
        ))
    }

    /// A string is its length including the final NUL, then padded bytes.
    pub fn str(&self, at: usize) -> io::Result<&str> {
        let length = self.u32(at)? as usize;
        let bytes = length
            .checked_sub(1)
            .and_then(|end| self.body.get(at + 4..)?.get(..end))
            .ok_or_else(|| bad("short event"))?;
        std::str::from_utf8(bytes).map_err(|_| bad("unreadable text"))
    }
}

pub fn string(out: &mut Vec<u8>, value: &str) {
    out.extend((value.len() as u32 + 1).to_ne_bytes());
    out.extend(value.as_bytes());
    out.push(0);
    out.resize(out.len().next_multiple_of(4), 0);
}

#[repr(C)]
struct IoVec {
    base: *mut c_void,
    len: usize,
}
#[repr(C)]
struct MsgHdr {
    name: *mut c_void,
    name_len: u32,
    iov: *mut IoVec,
    iov_len: usize,
    control: *mut c_void,
    control_len: usize,
    flags: i32,
}
unsafe extern "C" {
    fn recvmsg(fd: i32, message: *mut MsgHdr, flags: i32) -> isize;
    fn sendmsg(fd: i32, message: *const MsgHdr, flags: i32) -> isize;
}

/// Wait for data, and take any descriptors that came with it.
fn receive(
    stream: &UnixStream,
    input: &mut Vec<u8>,
    fds: &mut VecDeque<OwnedFd>,
) -> io::Result<()> {
    let mut data = [0u8; 16384];
    // cmsghdr (16 bytes) plus descriptors, in u64s for alignment.
    let mut control = [0u64; 2 + MAX_FDS / 2];
    let mut iov = IoVec {
        base: data.as_mut_ptr().cast(),
        len: data.len(),
    };
    let mut header = MsgHdr {
        name: std::ptr::null_mut(),
        name_len: 0,
        iov: &mut iov,
        iov_len: 1,
        control: control.as_mut_ptr().cast(),
        control_len: size_of_val(&control),
        flags: 0,
    };
    const MSG_CMSG_CLOEXEC: i32 = 0x4000_0000;
    // Every pointer refers to a live local of the stated length.
    let count = unsafe { recvmsg(stream.as_raw_fd(), &mut header, MSG_CMSG_CLOEXEC) };
    if count < 0 {
        return Err(io::Error::last_os_error());
    }
    // SOL_SOCKET = 1 and SCM_RIGHTS = 1: length, then level and type.
    let length = control[0] as usize;
    if header.control_len >= 16 && control[1] == (1 | 1 << 32) && length >= 16 {
        let count = (length.min(header.control_len) - 16) / 4;
        for at in 0..count {
            let word = control[2 + at / 2];
            let fd = (word >> (32 * (at % 2))) as u32 as i32;
            // The kernel installed this descriptor for us to own.
            fds.push_back(unsafe { OwnedFd::from_raw_fd(fd) });
        }
    }
    // MSG_CTRUNC: descriptors were dropped and indexes no longer line up.
    if count == 0 || header.flags & 8 != 0 {
        return Err(io::Error::from(io::ErrorKind::ConnectionAborted));
    }
    input.extend_from_slice(&data[..count as usize]);
    Ok(())
}

/// Send `data` with one descriptor attached.
pub fn send_fd(stream: &UnixStream, data: &[u8], fd: i32) -> io::Result<()> {
    let mut control = [20u64, 1 | 1 << 32, fd as u32 as u64];
    let mut iov = IoVec {
        base: data.as_ptr().cast_mut().cast(),
        len: data.len(),
    };
    let header = MsgHdr {
        name: std::ptr::null_mut(),
        name_len: 0,
        iov: &mut iov,
        iov_len: 1,
        control: control.as_mut_ptr().cast(),
        control_len: size_of_val(&control),
        flags: 0,
    };
    const MSG_NOSIGNAL: i32 = 0x4000;
    // Every pointer refers to a live local of the stated length.
    match unsafe { sendmsg(stream.as_raw_fd(), &header, MSG_NOSIGNAL) } {
        sent if sent == data.len() as isize => Ok(()),
        sent if sent < 0 => Err(io::Error::last_os_error()),
        _ => Err(bad("the desktop stopped reading")),
    }
}

fn request(object: u32, opcode: u32, body: &[u8]) -> Vec<u8> {
    let size = (8 + body.len()) as u32;
    let mut message = object.to_ne_bytes().to_vec();
    message.extend((size << 16 | opcode).to_ne_bytes());
    message.extend(body);
    message
}

/// Pack integer and object arguments.
pub fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_ne_bytes()).collect()
}

pub struct Client {
    pub stream: UnixStream,
    input: Vec<u8>,
    pub fds: VecDeque<OwnedFd>,
}

impl Client {
    pub fn new(stream: UnixStream) -> Self {
        Self {
            stream,
            input: Vec::new(),
            fds: VecDeque::new(),
        }
    }

    pub fn send(&mut self, object: u32, opcode: u32, body: &[u8]) -> io::Result<()> {
        self.stream.write_all(&request(object, opcode, body))
    }

    pub fn send_fd(&mut self, object: u32, opcode: u32, body: &[u8], fd: i32) -> io::Result<()> {
        send_fd(&self.stream, &request(object, opcode, body), fd)
    }

    pub fn bind(&mut self, name: u32, interface: &str, id: u32) -> io::Result<()> {
        let mut body = name.to_ne_bytes().to_vec();
        string(&mut body, interface);
        body.extend(1u32.to_ne_bytes());
        body.extend(id.to_ne_bytes());
        self.send(REGISTRY, 0, &body)
    }

    /// List what the desktop offers, as global names and interfaces.
    pub fn globals(&mut self) -> io::Result<Vec<(u32, String)>> {
        self.send(DISPLAY, 1, &words(&[REGISTRY]))?;
        self.send(DISPLAY, 0, &words(&[LISTED]))?;
        let mut found = Vec::new();
        loop {
            let event = self.event()?;
            match (event.object, event.opcode) {
                (LISTED, _) => return Ok(found),
                (REGISTRY, 0) => found.push((event.u32(0)?, event.str(4)?.into())),
                (DISPLAY, 0) => return Err(bad("the desktop refused the connection")),
                _ => (),
            }
        }
    }

    pub fn event(&mut self) -> io::Result<Event> {
        loop {
            let hour = Instant::now() + Duration::from_secs(3600);
            if let Some(event) = self.event_before(hour)? {
                return Ok(event);
            }
        }
    }

    /// The next event, or None at the deadline.
    pub fn event_before(&mut self, deadline: Instant) -> io::Result<Option<Event>> {
        loop {
            if let Some(&[a, b, c, d, e, f, g, h]) = self.input.first_chunk() {
                let word = u32::from_ne_bytes([e, f, g, h]);
                let size = (word >> 16) as usize;
                if size < 8 {
                    return Err(bad("damaged event"));
                }
                if self.input.len() >= size {
                    let body = self.input[8..size].to_vec();
                    self.input.drain(..size);
                    return Ok(Some(Event {
                        object: u32::from_ne_bytes([a, b, c, d]),
                        opcode: word as u16,
                        body,
                    }));
                }
            }
            if !dbus::ready(&self.stream, READABLE, deadline)? {
                return Ok(None);
            }
            receive(&self.stream, &mut self.input, &mut self.fds)?;
        }
    }
}
