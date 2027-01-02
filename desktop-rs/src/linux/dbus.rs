//! Minimal D-Bus client for the session bus (D-Bus specification 0.43):
//! EXTERNAL authentication, little-endian messages. Descriptor passing is
//! never negotiated.
//! Incoming data is bounds-checked; a malformed message ends the connection.
use std::{
    collections::VecDeque,
    fmt, io,
    io::{Read, Write},
    os::{
        fd::AsRawFd,
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixStream},
    },
    path::PathBuf,
    time::{Duration, Instant},
};

const MAX_MESSAGE: usize = 32 * 1024 * 1024;
const MAX_DEPTH: usize = 32;
pub const CALL: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Byte(u8),
    Bool(bool),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F64(f64),
    Str(String),
    Path(String),
    Sig(String),
    Fd(u32),
    /// Element signature, so an empty array still has a type.
    Array(String, Vec<Value>),
    Struct(Vec<Value>),
    Entry(Box<(Value, Value)>),
    Variant(Box<Value>),
}

impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Value::Str(v.into())
    }
}
impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Value::Bool(v)
    }
}
impl From<u32> for Value {
    fn from(v: u32) -> Self {
        Value::U32(v)
    }
}
impl From<i32> for Value {
    fn from(v: i32) -> Self {
        Value::I32(v)
    }
}

pub fn path(v: &str) -> Value {
    Value::Path(v.into())
}

pub fn strings(items: &[&str]) -> Value {
    Value::Array("s".into(), items.iter().map(|s| Value::from(*s)).collect())
}

/// An `a{sv}` dictionary.
pub fn dict<const N: usize>(items: [(&str, Value); N]) -> Value {
    let entry = |(k, v): (&str, Value)| {
        Value::Entry(Box::new((Value::from(k), Value::Variant(Box::new(v)))))
    };
    Value::Array("{sv}".into(), items.into_iter().map(entry).collect())
}

impl Value {
    pub fn signature(&self) -> String {
        match self {
            Value::Byte(_) => "y".into(),
            Value::Bool(_) => "b".into(),
            Value::I16(_) => "n".into(),
            Value::U16(_) => "q".into(),
            Value::I32(_) => "i".into(),
            Value::U32(_) => "u".into(),
            Value::I64(_) => "x".into(),
            Value::U64(_) => "t".into(),
            Value::F64(_) => "d".into(),
            Value::Str(_) => "s".into(),
            Value::Path(_) => "o".into(),
            Value::Sig(_) => "g".into(),
            Value::Fd(_) => "h".into(),
            Value::Array(of, _) => format!("a{of}"),
            Value::Struct(items) => format!("({})", signature(items)),
            Value::Entry(kv) => format!("{{{}{}}}", kv.0.signature(), kv.1.signature()),
            Value::Variant(_) => "v".into(),
        }
    }

    /// The contained value, looking through variants.
    pub fn inner(&self) -> &Value {
        match self {
            Value::Variant(v) => v.inner(),
            v => v,
        }
    }

    pub fn str(&self) -> Option<&str> {
        match self.inner() {
            Value::Str(s) | Value::Path(s) => Some(s),
            _ => None,
        }
    }

    pub fn u32(&self) -> Option<u32> {
        match self.inner() {
            Value::U32(v) => Some(*v),
            _ => None,
        }
    }

    pub fn i32(&self) -> Option<i32> {
        match self.inner() {
            Value::I32(v) => Some(*v),
            _ => None,
        }
    }

    pub fn items(&self) -> &[Value] {
        match self.inner() {
            Value::Array(_, items) | Value::Struct(items) => items,
            _ => &[],
        }
    }

    /// Look up a string key in a dictionary.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.items().iter().find_map(|item| match item {
            Value::Entry(kv) if kv.0.str() == Some(key) => Some(kv.1.inner()),
            _ => None,
        })
    }
}

fn signature(values: &[Value]) -> String {
    values.iter().map(Value::signature).collect()
}

fn alignment(code: u8) -> usize {
    match code {
        b'y' | b'g' | b'v' => 1,
        b'n' | b'q' => 2,
        b'x' | b't' | b'd' | b'(' | b'{' => 8,
        _ => 4,
    }
}

fn pad(out: &mut Vec<u8>, to: usize) {
    out.resize(out.len().next_multiple_of(to), 0);
}

fn encode(out: &mut Vec<u8>, value: &Value) {
    let sig = value.signature();
    pad(out, alignment(sig.as_bytes()[0]));
    match value {
        Value::Byte(v) => out.push(*v),
        Value::Bool(v) => out.extend(u32::from(*v).to_le_bytes()),
        Value::I16(v) => out.extend(v.to_le_bytes()),
        Value::U16(v) => out.extend(v.to_le_bytes()),
        Value::I32(v) => out.extend(v.to_le_bytes()),
        Value::U32(v) | Value::Fd(v) => out.extend(v.to_le_bytes()),
        Value::I64(v) => out.extend(v.to_le_bytes()),
        Value::U64(v) => out.extend(v.to_le_bytes()),
        Value::F64(v) => out.extend(v.to_le_bytes()),
        Value::Str(s) | Value::Path(s) => {
            out.extend((s.len() as u32).to_le_bytes());
            out.extend(s.as_bytes());
            out.push(0);
        }
        Value::Sig(s) => {
            out.push(s.len() as u8);
            out.extend(s.as_bytes());
            out.push(0);
        }
        Value::Array(of, items) => {
            let length = out.len();
            out.extend([0; 4]);
            pad(out, alignment(of.as_bytes()[0]));
            let start = out.len();
            items.iter().for_each(|item| encode(out, item));
            let bytes = (out.len() - start) as u32;
            out[length..length + 4].copy_from_slice(&bytes.to_le_bytes());
        }
        Value::Struct(items) => items.iter().for_each(|item| encode(out, item)),
        Value::Entry(kv) => {
            encode(out, &kv.0);
            encode(out, &kv.1);
        }
        Value::Variant(v) => {
            encode(out, &Value::Sig(v.signature()));
            encode(out, v);
        }
    }
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("D-Bus: {what}"))
}

/// Length of the first complete type in a signature.
fn type_len(sig: &[u8], depth: usize) -> io::Result<usize> {
    let bad_sig = || bad("invalid signature");
    if depth > MAX_DEPTH {
        return Err(bad_sig());
    }
    match sig.first().ok_or_else(bad_sig)? {
        b'a' => Ok(1 + type_len(&sig[1..], depth + 1)?),
        open @ (b'(' | b'{') => {
            let close = if *open == b'(' { b')' } else { b'}' };
            let mut at = 1;
            while *sig.get(at).ok_or_else(bad_sig)? != close {
                at += type_len(&sig[at..], depth + 1)?;
            }
            Ok(at + 1)
        }
        b'y' | b'b' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'd' | b's' | b'o' | b'g'
        | b'h' | b'v' => Ok(1),
        _ => Err(bad_sig()),
    }
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn align(&mut self, to: usize) -> io::Result<()> {
        self.at = self.at.next_multiple_of(to);
        if self.at > self.data.len() {
            return Err(bad("truncated message"));
        }
        Ok(())
    }

    fn take(&mut self, count: usize) -> io::Result<&'a [u8]> {
        let end = self
            .at
            .checked_add(count)
            .filter(|end| *end <= self.data.len());
        let bytes = &self.data[self.at..end.ok_or_else(|| bad("truncated message"))?];
        self.at += count;
        Ok(bytes)
    }

    fn fixed<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        self.align(N)?;
        Ok(self.take(N)?.try_into().expect("length checked by take"))
    }

    fn text(&mut self, length: usize) -> io::Result<String> {
        let text = std::str::from_utf8(self.take(length)?).map_err(|_| bad("invalid text"))?;
        if self.take(1)? != [0] {
            return Err(bad("unterminated text"));
        }
        Ok(text.into())
    }

    fn values(&mut self, sig: &str, depth: usize) -> io::Result<Vec<Value>> {
        let (mut out, mut at) = (Vec::new(), 0);
        while at < sig.len() {
            let end = at + type_len(&sig.as_bytes()[at..], depth)?;
            out.push(self.value(&sig[at..end], depth)?);
            at = end;
        }
        Ok(out)
    }

    fn value(&mut self, sig: &str, depth: usize) -> io::Result<Value> {
        if depth > MAX_DEPTH {
            return Err(bad("nested too deeply"));
        }
        Ok(match sig.as_bytes()[0] {
            b'y' => Value::Byte(self.take(1)?[0]),
            b'b' => Value::Bool(u32::from_le_bytes(self.fixed()?) != 0),
            b'n' => Value::I16(i16::from_le_bytes(self.fixed()?)),
            b'q' => Value::U16(u16::from_le_bytes(self.fixed()?)),
            b'i' => Value::I32(i32::from_le_bytes(self.fixed()?)),
            b'u' => Value::U32(u32::from_le_bytes(self.fixed()?)),
            b'h' => Value::Fd(u32::from_le_bytes(self.fixed()?)),
            b'x' => Value::I64(i64::from_le_bytes(self.fixed()?)),
            b't' => Value::U64(u64::from_le_bytes(self.fixed()?)),
            b'd' => Value::F64(f64::from_le_bytes(self.fixed()?)),
            kind @ (b's' | b'o') => {
                let length = u32::from_le_bytes(self.fixed()?) as usize;
                let text = self.text(length)?;
                if kind == b's' {
                    Value::Str(text)
                } else {
                    Value::Path(text)
                }
            }
            b'g' => {
                let length = self.take(1)?[0] as usize;
                Value::Sig(self.text(length)?)
            }
            b'v' => {
                let length = self.take(1)?[0] as usize;
                let inner = self.text(length)?;
                if type_len(inner.as_bytes(), depth)? != inner.len() {
                    return Err(bad("invalid variant"));
                }
                Value::Variant(Box::new(self.value(&inner, depth + 1)?))
            }
            b'a' => {
                let of = &sig[1..];
                let length = u32::from_le_bytes(self.fixed()?) as usize;
                self.align(alignment(of.as_bytes()[0]))?;
                let end = self
                    .at
                    .checked_add(length)
                    .filter(|end| *end <= self.data.len());
                let end = end.ok_or_else(|| bad("truncated array"))?;
                let mut items = Vec::new();
                while self.at < end {
                    items.push(self.value(of, depth + 1)?);
                }
                if self.at != end {
                    return Err(bad("invalid array length"));
                }
                Value::Array(of.into(), items)
            }
            open => {
                self.align(8)?;
                let mut items = self.values(&sig[1..sig.len() - 1], depth + 1)?;
                if open == b'(' {
                    Value::Struct(items)
                } else {
                    let (Some(value), Some(key), true) =
                        (items.pop(), items.pop(), items.is_empty())
                    else {
                        return Err(bad("invalid dictionary"));
                    };
                    Value::Entry(Box::new((key, value)))
                }
            }
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Kind {
    #[default]
    Call = 1,
    Reply = 2,
    Error = 3,
    Signal = 4,
}

#[derive(Debug, Default)]
pub struct Message {
    pub kind: Kind,
    no_reply: bool,
    serial: u32,
    reply_to: u32,
    pub path: String,
    pub interface: String,
    pub member: String,
    error: String,
    destination: String,
    pub sender: String,
    pub body: Vec<Value>,
}

impl Message {
    pub fn is(&self, interface: &str, member: &str) -> bool {
        self.interface == interface && self.member == member
    }

    fn encode(&self) -> Vec<u8> {
        let mut body = Vec::new();
        self.body.iter().for_each(|value| encode(&mut body, value));
        let text = |code: u8, value: &str, make: fn(String) -> Value| {
            (!value.is_empty()).then(|| (code, make(value.into())))
        };
        let fields = [
            text(1, &self.path, Value::Path),
            text(2, &self.interface, Value::Str),
            text(3, &self.member, Value::Str),
            text(4, &self.error, Value::Str),
            (self.reply_to != 0).then_some((5, Value::U32(self.reply_to))),
            text(6, &self.destination, Value::Str),
            text(8, &signature(&self.body), Value::Sig),
        ];
        let fields = fields.into_iter().flatten().map(|(code, value)| {
            Value::Struct(vec![Value::Byte(code), Value::Variant(Box::new(value))])
        });
        let mut out = vec![b'l', self.kind as u8, u8::from(self.no_reply), 1];
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(self.serial.to_le_bytes());
        encode(&mut out, &Value::Array("(yv)".into(), fields.collect()));
        pad(&mut out, 8);
        out.extend(body);
        out
    }

    /// Total size of the message at the start of `data`, once the fixed header is in.
    fn size(data: &[u8]) -> io::Result<Option<usize>> {
        if data.len() < 16 {
            return Ok(None);
        }
        if data[0] != b'l' || data[3] != 1 {
            return Err(bad("unsupported message format"));
        }
        let word =
            |at: usize| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
        let size = (16 + word(12) as usize).next_multiple_of(8) + word(4) as usize;
        if size > MAX_MESSAGE {
            return Err(bad("message too large"));
        }
        Ok(Some(size))
    }

    fn decode(data: &[u8]) -> io::Result<Self> {
        let mut reader = Reader { data, at: 8 };
        let mut message = Message {
            kind: match data[1] {
                1 => Kind::Call,
                2 => Kind::Reply,
                3 => Kind::Error,
                4 => Kind::Signal,
                _ => return Err(bad("unknown message type")),
            },
            no_reply: data[2] & 1 != 0,
            serial: u32::from_le_bytes(reader.fixed()?),
            ..Default::default()
        };
        let mut sig = String::new();
        for field in reader.value("a(yv)", 0)?.items() {
            let [Value::Byte(code), value] = field.items() else {
                return Err(bad("invalid header"));
            };
            match (code, value.inner()) {
                (1, Value::Path(s)) => message.path = s.clone(),
                (2, Value::Str(s)) => message.interface = s.clone(),
                (3, Value::Str(s)) => message.member = s.clone(),
                (4, Value::Str(s)) => message.error = s.clone(),
                (5, Value::U32(v)) => message.reply_to = *v,
                (7, Value::Str(s)) => message.sender = s.clone(),
                (8, Value::Sig(s)) => sig = s.clone(),
                _ => (),
            }
        }
        reader.align(8)?;
        // Body alignment is relative to its own start.
        let mut body = Reader {
            data: &data[reader.at..],
            at: 0,
        };
        message.body = body.values(&sig, 0)?;
        Ok(message)
    }
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}
unsafe extern "C" {
    fn getuid() -> u32;
    fn poll(fds: *mut PollFd, count: u64, timeout_ms: i32) -> i32;
}
pub const READABLE: i16 = 1;
pub const WRITABLE: i16 = 4;

/// Wait until a descriptor is ready or closed. False means the time ran out.
pub fn ready(fd: &impl AsRawFd, events: i16, deadline: Instant) -> io::Result<bool> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        // Round up so a sub-millisecond remainder does not spin.
        let ms = left.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32;
        let mut slot = PollFd {
            fd: fd.as_raw_fd(),
            events,
            revents: 0,
        };
        // One valid pollfd for a descriptor borrowed through the call.
        match unsafe { poll(&mut slot, 1, ms) } {
            0 => return Ok(false),
            n if n > 0 => return Ok(true),
            _ => {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
        }
    }
}

pub struct Bus {
    stream: UnixStream,
    serial: u32,
    pub name: String,
    input: Vec<u8>,
    backlog: VecDeque<Message>,
}

fn address(configured: &str) -> Option<SocketAddr> {
    let parsed = configured.split(';').find_map(|entry| {
        entry
            .strip_prefix("unix:")?
            .split(',')
            .find_map(|pair| match pair.split_once('=')? {
                ("path", value) => SocketAddr::from_pathname(unescape(value)).ok(),
                ("abstract", value) => SocketAddr::from_abstract_name(unescape(value)).ok(),
                _ => None,
            })
    });
    parsed.or_else(|| {
        let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
        SocketAddr::from_pathname(runtime.join("bus")).ok()
    })
}

/// D-Bus addresses percent-encode unusual bytes.
fn unescape(value: &str) -> String {
    let (bytes, mut out, mut at) = (value.as_bytes(), Vec::new(), 0);
    while at < bytes.len() {
        let hex = (bytes[at] == b'%')
            .then(|| value.get(at + 1..at + 3))
            .flatten();
        if let Some(byte) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            out.push(byte);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One handshake line, read bytewise so no message data is consumed.
fn line(stream: &mut UnixStream) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    while !out.ends_with(b"\r\n") && out.len() < 512 {
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        out.push(byte[0]);
    }
    Ok(out)
}

impl Bus {
    pub fn session() -> io::Result<Self> {
        Self::connect(&std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default())
    }

    pub fn connect(configured: &str) -> io::Result<Self> {
        let address = address(configured).ok_or_else(|| bad("no session bus"))?;
        let mut stream = UnixStream::connect_addr(&address)?;
        stream.set_read_timeout(Some(CALL))?;
        stream.set_write_timeout(Some(CALL))?;
        // No arguments and no failure mode.
        let uid = unsafe { getuid() }.to_string();
        let id: String = uid.bytes().map(|b| format!("{b:02x}")).collect();
        stream.write_all(format!("\0AUTH EXTERNAL {id}\r\n").as_bytes())?;
        if !line(&mut stream)?.starts_with(b"OK ") {
            return Err(bad("authentication refused"));
        }
        stream.write_all(b"BEGIN\r\n")?;
        let mut bus = Self {
            stream,
            serial: 0,
            name: String::new(),
            input: Vec::new(),
            backlog: VecDeque::new(),
        };
        let hello = bus.bus_call("Hello", vec![])?;
        bus.name = hello
            .first()
            .and_then(Value::str)
            .ok_or_else(|| bad("no bus name"))?
            .into();
        Ok(bus)
    }

    fn send(&mut self, mut message: Message) -> io::Result<u32> {
        self.serial = self
            .serial
            .checked_add(1)
            .ok_or_else(|| bad("serials exhausted"))?;
        message.serial = self.serial;
        self.stream.write_all(&message.encode())?;
        Ok(self.serial)
    }

    fn fill(&mut self, deadline: Instant) -> io::Result<bool> {
        if !ready(&self.stream, READABLE, deadline)? {
            return Ok(false);
        }
        let mut data = [0; 16384];
        match self.stream.read(&mut data)? {
            0 => return Err(io::Error::from(io::ErrorKind::ConnectionAborted)),
            count => self.input.extend_from_slice(&data[..count]),
        }
        Ok(true)
    }

    fn read(&mut self, deadline: Instant) -> io::Result<Option<Message>> {
        loop {
            if let Some(size) = Message::size(&self.input)?
                && self.input.len() >= size
            {
                let message = Message::decode(&self.input[..size])?;
                self.input.drain(..size);
                return Ok(Some(message));
            }
            if !self.fill(deadline)? {
                return Ok(None);
            }
        }
    }

    /// The next signal or incoming call, or None at the deadline.
    pub fn next(&mut self, deadline: Instant) -> io::Result<Option<Message>> {
        match self.backlog.pop_front() {
            Some(message) => Ok(Some(message)),
            None => self.read(deadline),
        }
    }

    /// Wait for one particular message and leave everything else for `next`.
    pub fn wait(
        &mut self,
        deadline: Instant,
        wanted: impl Fn(&Message) -> bool,
    ) -> io::Result<Option<Message>> {
        if let Some(at) = self.backlog.iter().position(&wanted) {
            return Ok(self.backlog.remove(at));
        }
        while let Some(message) = self.read(deadline)? {
            if wanted(&message) {
                return Ok(Some(message));
            }
            self.backlog.push_back(message);
        }
        Ok(None)
    }

    pub fn call(
        &mut self,
        destination: &str,
        path: &str,
        interface: &str,
        member: &str,
        body: Vec<Value>,
    ) -> io::Result<Message> {
        let serial = self.send(Message {
            kind: Kind::Call,
            destination: destination.into(),
            path: path.into(),
            interface: interface.into(),
            member: member.into(),
            body,
            ..Default::default()
        })?;
        let answered =
            |m: &Message| matches!(m.kind, Kind::Reply | Kind::Error) && m.reply_to == serial;
        match self.wait(Instant::now() + CALL, answered)? {
            Some(reply) if reply.kind == Kind::Reply => Ok(reply),
            Some(reply) => {
                let detail = reply.body.first().and_then(Value::str).unwrap_or_default();
                Err(io::Error::other(Refused(format!(
                    "{}: {detail}",
                    reply.error
                ))))
            }
            None => Err(io::Error::from(io::ErrorKind::TimedOut)),
        }
    }

    pub fn bus_call(&mut self, member: &str, body: Vec<Value>) -> io::Result<Vec<Value>> {
        const BUS: &str = "org.freedesktop.DBus";
        Ok(self
            .call(BUS, "/org/freedesktop/DBus", BUS, member, body)?
            .body)
    }

    pub fn watch(&mut self, rule: &str) -> io::Result<()> {
        self.bus_call(
            "AddMatch",
            vec![format!("type='signal',{rule}").as_str().into()],
        )?;
        Ok(())
    }

    pub fn emit(
        &mut self,
        path: &str,
        interface: &str,
        member: &str,
        body: Vec<Value>,
    ) -> io::Result<()> {
        self.send(Message {
            kind: Kind::Signal,
            path: path.into(),
            interface: interface.into(),
            member: member.into(),
            body,
            ..Default::default()
        })?;
        Ok(())
    }

    /// Answer an incoming call. None reports an unknown method.
    pub fn answer(&mut self, call: &Message, body: Option<Vec<Value>>) -> io::Result<()> {
        if call.no_reply {
            return Ok(());
        }
        let failed = body.is_none();
        self.send(Message {
            kind: if failed { Kind::Error } else { Kind::Reply },
            error: if failed {
                "org.freedesktop.DBus.Error.UnknownMethod".into()
            } else {
                String::new()
            },
            reply_to: call.serial,
            destination: call.sender.clone(),
            body: body.unwrap_or_default(),
            ..Default::default()
        })?;
        Ok(())
    }
}

/// A D-Bus error reply, as opposed to a broken connection.
#[derive(Debug)]
struct Refused(String);
impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Refused {}

/// True when the service said no, or nothing, but the connection is usable.
pub fn refused(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::TimedOut || error.get_ref().is_some_and(|e| e.is::<Refused>())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};

    /// A private dbus-daemon, so tests never touch the desktop's own bus.
    pub struct Daemon(Child, pub String);
    impl Drop for Daemon {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    pub fn daemon() -> Option<Daemon> {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
            .ok()?;
        let mut address = String::new();
        io::BufRead::read_line(&mut io::BufReader::new(child.stdout.take()?), &mut address).ok()?;
        Some(Daemon(child, address.trim().into()))
    }

    fn sample() -> Message {
        Message {
            kind: Kind::Signal,
            serial: 7,
            path: "/a/b".into(),
            interface: "x.Y".into(),
            member: "Z".into(),
            body: vec![
                Value::Byte(3),
                dict([
                    ("text", "héllo".into()),
                    ("on", true.into()),
                    ("n", Value::F64(1.5)),
                ]),
                Value::Array("(iiay)".into(), vec![]),
                Value::Struct(vec![
                    Value::I64(-9),
                    strings(&["a", ""]),
                    Value::Sig("a{sv}".into()),
                ]),
                Value::U64(u64::MAX),
            ],
            ..Default::default()
        }
    }

    #[test]
    fn messages_round_trip() {
        let sent = sample();
        let bytes = sent.encode();
        assert_eq!(Message::size(&bytes).unwrap(), Some(bytes.len()));
        let got = Message::decode(&bytes).unwrap();
        assert_eq!(got.body, sent.body);
        assert_eq!(
            (got.path, got.interface, got.member),
            (sent.path, sent.interface, sent.member)
        );
    }

    #[test]
    fn known_encoding_matches_the_specification() {
        let mut out = vec![0];
        encode(&mut out, &Value::Array("t".into(), vec![Value::U64(1)]));
        // Padding, length excluding element padding, then an 8-aligned element.
        assert_eq!(out, [0, 0, 0, 0, 8, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn damaged_messages_are_errors_not_panics() {
        let bytes = sample().encode();
        for cut in 16..bytes.len() {
            let _ = Message::decode(&bytes[..cut]);
        }
        for at in 0..bytes.len() {
            for bit in 0..8 {
                let mut damaged = bytes.clone();
                damaged[at] ^= 1 << bit;
                let _ = Message::size(&damaged);
                let _ = Message::decode(&damaged);
            }
        }
        let nested = "a".repeat(200) + "y";
        assert!(type_len(nested.as_bytes(), 0).is_err());
        assert!(type_len(b"(ii", 0).is_err());
    }

    #[test]
    fn address_values_are_unescaped() {
        assert_eq!(unescape("/run/a%20b%"), "/run/a b%");
    }
}
