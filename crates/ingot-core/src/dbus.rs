use std::collections::VecDeque;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::time::Duration;

const SYSTEM_BUS: [&str; 2] = ["/run/dbus/system_bus_socket", "/var/run/dbus/system_bus_socket"];
const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";
const UDISKS: &str = "org.freedesktop.UDisks2";
const UDISKS_BLOCKS: &str = "/org/freedesktop/UDisks2/block_devices/";
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_MESSAGE: usize = 16 << 20;
const METHOD_CALL: u8 = 1;
const METHOD_RETURN: u8 = 2;
const ERROR: u8 = 3;
const ALLOW_INTERACTIVE_AUTHORIZATION: u8 = 4;

#[derive(Debug)]
pub(crate) enum CallError {
    Unavailable,
    Remote { name: String, message: String },
    Broken(String),
}

fn broken(what: impl ToString) -> CallError {
    CallError::Broken(what.to_string())
}

#[derive(Default)]
struct Writer(Vec<u8>);

impl Writer {
    fn align(&mut self, n: usize) {
        while !self.0.len().is_multiple_of(n) {
            self.0.push(0);
        }
    }

    fn u32(&mut self, v: u32) {
        self.align(4);
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn string(&mut self, v: &str) {
        self.u32(v.len() as u32);
        self.0.extend_from_slice(v.as_bytes());
        self.0.push(0);
    }

    fn signature(&mut self, v: &str) {
        self.0.push(v.len() as u8);
        self.0.extend_from_slice(v.as_bytes());
        self.0.push(0);
    }

    fn field(&mut self, code: u8, kind: &str, value: &str) {
        self.align(8);
        self.0.push(code);
        self.signature(kind);
        if kind == "g" {
            self.signature(value);
        } else {
            self.string(value);
        }
    }
}

struct Call<'a> {
    destination: &'a str,
    path: &'a str,
    interface: &'a str,
    member: &'a str,
    signature: &'a str,
    body: Vec<u8>,
}

fn encode(call: &Call<'_>, serial: u32) -> Vec<u8> {
    let mut w = Writer(vec![b'l', METHOD_CALL, ALLOW_INTERACTIVE_AUTHORIZATION, 1]);
    w.u32(call.body.len() as u32);
    w.u32(serial);
    w.u32(0);
    let start = w.0.len();
    w.field(1, "o", call.path);
    w.field(2, "s", call.interface);
    w.field(3, "s", call.member);
    w.field(6, "s", call.destination);
    if !call.signature.is_empty() {
        w.field(8, "g", call.signature);
    }
    let len = (w.0.len() - start) as u32;
    w.0[start - 4..start].copy_from_slice(&len.to_le_bytes());
    w.align(8);
    w.0.extend_from_slice(&call.body);
    w.0
}

fn open_device_body(mode: &str, flags: i32) -> Vec<u8> {
    let mut w = Writer::default();
    w.string(mode);
    w.u32(0);
    let at = w.0.len() - 4;
    w.align(8);
    let start = w.0.len();
    w.string("flags");
    w.signature("i");
    w.u32(flags as u32);
    let len = (w.0.len() - start) as u32;
    w.0[at..at + 4].copy_from_slice(&len.to_le_bytes());
    w.0
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    big: bool,
}

impl<'a> Reader<'a> {
    fn align(&mut self, n: usize) {
        self.pos = self.pos.next_multiple_of(n);
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], CallError> {
        let end = self.pos.checked_add(n).ok_or_else(|| broken("bad length"))?;
        let out = self.buf.get(self.pos..end).ok_or_else(|| broken("short message"))?;
        self.pos = end;
        Ok(out)
    }

    fn u8(&mut self) -> Result<u8, CallError> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, CallError> {
        self.align(4);
        let mut b = [0u8; 4];
        b.copy_from_slice(self.take(4)?);
        Ok(if self.big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) })
    }

    fn text(&mut self, len: usize) -> Result<String, CallError> {
        let out = String::from_utf8_lossy(self.take(len)?).into_owned();
        self.take(1)?;
        Ok(out)
    }

    fn string(&mut self) -> Result<String, CallError> {
        let len = self.u32()? as usize;
        self.text(len)
    }

    fn signature(&mut self) -> Result<String, CallError> {
        let len = self.u8()? as usize;
        self.text(len)
    }
}

#[derive(Debug)]
struct Message {
    kind: u8,
    big: bool,
    reply_serial: u32,
    error_name: String,
    signature: String,
    fd_count: usize,
    body: Vec<u8>,
    fds: Vec<OwnedFd>,
}

impl Message {
    fn reader(&self) -> Reader<'_> {
        Reader { buf: &self.body, pos: 0, big: self.big }
    }

    fn first_string(&self) -> Result<String, CallError> {
        if self.signature.starts_with('s') { self.reader().string() } else { Ok(String::new()) }
    }
}

fn decode(data: &[u8]) -> Result<Option<(Message, usize)>, CallError> {
    if data.len() < 16 {
        return Ok(None);
    }
    let big = match data[0] {
        b'l' => false,
        b'B' => true,
        _ => return Err(broken("not a D-Bus message")),
    };
    let mut r = Reader { buf: data, pos: 4, big };
    let body_len = r.u32()? as usize;
    r.u32()?;
    let fields_len = r.u32()? as usize;
    if body_len > MAX_MESSAGE || fields_len > MAX_MESSAGE {
        return Err(broken("message too large"));
    }
    let body_at = (16 + fields_len).next_multiple_of(8);
    let total = body_at + body_len;
    if data.len() < total {
        return Ok(None);
    }
    let mut msg = Message {
        kind: data[1],
        big,
        reply_serial: 0,
        error_name: String::new(),
        signature: String::new(),
        fd_count: 0,
        body: data[body_at..total].to_vec(),
        fds: Vec::new(),
    };
    let mut r = Reader { buf: &data[..16 + fields_len], pos: 16, big };
    while r.pos < r.buf.len() {
        r.align(8);
        let code = r.u8()?;
        match r.signature()?.as_str() {
            "s" | "o" => {
                let v = r.string()?;
                if code == 4 {
                    msg.error_name = v;
                }
            }
            "g" => {
                let v = r.signature()?;
                if code == 8 {
                    msg.signature = v;
                }
            }
            "u" => {
                let v = r.u32()?;
                match code {
                    5 => msg.reply_serial = v,
                    9 => msg.fd_count = v as usize,
                    _ => {}
                }
            }
            _ => return Err(broken("unknown header field type")),
        }
    }
    Ok(Some((msg, total)))
}

struct Bus {
    sock: UnixStream,
    serial: u32,
    data: Vec<u8>,
    fds: VecDeque<OwnedFd>,
}

impl Bus {
    fn new(sock: UnixStream) -> Bus {
        Bus { sock, serial: 0, data: Vec::new(), fds: VecDeque::new() }
    }

    fn system() -> Result<Bus, CallError> {
        let from_env = std::env::var("DBUS_SYSTEM_BUS_ADDRESS")
            .ok()
            .and_then(|a| Some(a.strip_prefix("unix:path=")?.split([',', ';']).next()?.to_string()));
        let sock = match from_env {
            Some(p) => UnixStream::connect(p),
            None => UnixStream::connect(SYSTEM_BUS[0]).or_else(|_| UnixStream::connect(SYSTEM_BUS[1])),
        }
        .map_err(|_| CallError::Unavailable)?;
        sock.set_read_timeout(Some(PROBE_TIMEOUT)).map_err(broken)?;
        sock.set_write_timeout(Some(PROBE_TIMEOUT)).map_err(broken)?;
        let mut bus = Bus::new(sock);
        bus.authenticate()?;
        bus.call(&Call { destination: BUS, path: BUS_PATH, interface: BUS, member: "Hello", signature: "", body: Vec::new() })?;
        Ok(bus)
    }

    fn send(&mut self, bytes: &[u8]) -> Result<(), CallError> {
        self.sock.write_all(bytes).map_err(broken)
    }

    fn fill(&mut self) -> Result<(), CallError> {
        let mut chunk = [0u8; 4096];
        let mut control = [0u64; 32];
        let mut iov = libc::iovec { iov_base: chunk.as_mut_ptr().cast(), iov_len: chunk.len() };
        let mut hdr: libc::msghdr = unsafe { std::mem::zeroed() };
        hdr.msg_iov = &mut iov;
        hdr.msg_iovlen = 1;
        hdr.msg_control = control.as_mut_ptr().cast();
        hdr.msg_controllen = std::mem::size_of_val(&control) as _;
        let n = loop {
            let n = unsafe { libc::recvmsg(self.sock.as_raw_fd(), &mut hdr, libc::MSG_CMSG_CLOEXEC) };
            if n >= 0 {
                break n as usize;
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(broken(e));
            }
        };
        let mut cmsg = unsafe { libc::CMSG_FIRSTHDR(&hdr) };
        while !cmsg.is_null() {
            let c = unsafe { &*cmsg };
            if c.cmsg_level == libc::SOL_SOCKET && c.cmsg_type == libc::SCM_RIGHTS {
                let bytes = c.cmsg_len as usize - unsafe { libc::CMSG_LEN(0) } as usize;
                for i in 0..bytes / size_of::<libc::c_int>() {
                    let fd = unsafe { std::ptr::read_unaligned(libc::CMSG_DATA(cmsg).cast::<libc::c_int>().add(i)) };
                    self.fds.push_back(unsafe { OwnedFd::from_raw_fd(fd) });
                }
            }
            cmsg = unsafe { libc::CMSG_NXTHDR(&hdr, cmsg) };
        }
        if hdr.msg_flags & libc::MSG_CTRUNC != 0 {
            return Err(broken("file descriptors were cut off"));
        }
        if n == 0 {
            return Err(broken("the system bus closed the connection"));
        }
        self.data.extend_from_slice(&chunk[..n]);
        Ok(())
    }

    fn line(&mut self) -> Result<String, CallError> {
        loop {
            if let Some(at) = self.data.windows(2).position(|w| w == b"\r\n") {
                let line: Vec<u8> = self.data.drain(..at + 2).collect();
                return Ok(String::from_utf8_lossy(&line[..at]).into_owned());
            }
            if self.data.len() > 4096 {
                return Err(broken("bad reply while signing in to the system bus"));
            }
            self.fill()?;
        }
    }

    fn authenticate(&mut self) -> Result<(), CallError> {
        let uid = unsafe { libc::geteuid() }.to_string();
        let hex: String = uid.bytes().map(|b| format!("{b:02x}")).collect();
        self.send(format!("\0AUTH EXTERNAL {hex}\r\n").as_bytes())?;
        if !self.line()?.starts_with("OK ") {
            return Err(CallError::Unavailable);
        }
        self.send(b"NEGOTIATE_UNIX_FD\r\n")?;
        if !self.line()?.starts_with("AGREE_UNIX_FD") {
            return Err(CallError::Unavailable);
        }
        self.send(b"BEGIN\r\n")
    }

    fn receive(&mut self) -> Result<Message, CallError> {
        loop {
            if let Some((mut msg, used)) = decode(&self.data)? {
                self.data.drain(..used);
                if msg.fd_count > self.fds.len() {
                    return Err(broken("a file descriptor is missing from the reply"));
                }
                msg.fds = self.fds.drain(..msg.fd_count).collect();
                return Ok(msg);
            }
            self.fill()?;
        }
    }

    fn call(&mut self, call: &Call<'_>) -> Result<Message, CallError> {
        self.serial += 1;
        let serial = self.serial;
        self.send(&encode(call, serial))?;
        loop {
            let msg = self.receive()?;
            if msg.reply_serial != serial {
                continue;
            }
            match msg.kind {
                METHOD_RETURN => return Ok(msg),
                ERROR => {
                    let message = msg.first_string()?;
                    return Err(CallError::Remote { name: msg.error_name, message });
                }
                _ => {}
            }
        }
    }

    fn open_device(&mut self, object: &str, flags: i32) -> Result<OwnedFd, CallError> {
        self.sock.set_read_timeout(None).map_err(broken)?;
        let mut reply = self.call(&Call {
            destination: UDISKS,
            path: object,
            interface: "org.freedesktop.UDisks2.Block",
            member: "OpenDevice",
            signature: "sa{sv}",
            body: open_device_body("rw", flags),
        })?;
        if reply.signature != "h" {
            return Err(broken("udisks returned no open file"));
        }
        let index = reply.reader().u32()? as usize;
        if index >= reply.fds.len() {
            return Err(broken("udisks returned no open file"));
        }
        Ok(reply.fds.swap_remove(index))
    }
}

pub(crate) fn block_object(kernel_name: &str) -> String {
    let mut out = String::from(UDISKS_BLOCKS);
    for b in kernel_name.bytes() {
        if b.is_ascii_alphanumeric() {
            out.push(b as char);
        } else {
            out.push_str(&format!("_{b:02x}"));
        }
    }
    out
}

pub(crate) fn open_device(object: &str, flags: i32) -> Result<OwnedFd, CallError> {
    Bus::system()?.open_device(object, flags)
}

pub(crate) fn has_udisks() -> bool {
    let Ok(mut bus) = Bus::system() else { return false };
    let mut name = Writer::default();
    name.string(UDISKS);
    let owned = bus.call(&Call {
        destination: BUS,
        path: BUS_PATH,
        interface: BUS,
        member: "NameHasOwner",
        signature: "s",
        body: name.0,
    });
    if owned.and_then(|m| m.reader().u32()).is_ok_and(|v| v != 0) {
        return true;
    }
    let activatable = bus.call(&Call {
        destination: BUS,
        path: BUS_PATH,
        interface: BUS,
        member: "ListActivatableNames",
        signature: "",
        body: Vec::new(),
    });
    activatable.is_ok_and(|m| names(&m).is_ok_and(|n| n.iter().any(|x| x == UDISKS)))
}

fn names(msg: &Message) -> Result<Vec<String>, CallError> {
    let mut r = msg.reader();
    let len = r.u32()? as usize;
    let end = r.pos + len;
    let mut out = Vec::new();
    while r.pos < end {
        out.push(r.string()?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::{Read, Seek};

    fn reply(kind: u8, serial: u32, error: Option<&str>, signature: &str, fds: u32, body: &[u8]) -> Vec<u8> {
        let mut w = Writer(vec![b'l', kind, 1, 1]);
        w.u32(body.len() as u32);
        w.u32(77);
        w.u32(0);
        let start = w.0.len();
        w.align(8);
        w.0.push(5);
        w.signature("u");
        w.u32(serial);
        if let Some(e) = error {
            w.field(4, "s", e);
        }
        w.field(8, "g", signature);
        if fds > 0 {
            w.align(8);
            w.0.push(9);
            w.signature("u");
            w.u32(fds);
        }
        let len = (w.0.len() - start) as u32;
        w.0[start - 4..start].copy_from_slice(&len.to_le_bytes());
        w.align(8);
        w.0.extend_from_slice(body);
        w.0
    }

    fn send_with_fd(sock: &UnixStream, bytes: &[u8], fd: libc::c_int) {
        let mut control = [0u64; 8];
        let mut iov = libc::iovec { iov_base: bytes.as_ptr() as *mut libc::c_void, iov_len: bytes.len() };
        let mut hdr: libc::msghdr = unsafe { std::mem::zeroed() };
        hdr.msg_iov = &mut iov;
        hdr.msg_iovlen = 1;
        hdr.msg_control = control.as_mut_ptr().cast();
        hdr.msg_controllen = unsafe { libc::CMSG_SPACE(4) } as _;
        unsafe {
            let c = libc::CMSG_FIRSTHDR(&hdr);
            (*c).cmsg_level = libc::SOL_SOCKET;
            (*c).cmsg_type = libc::SCM_RIGHTS;
            (*c).cmsg_len = libc::CMSG_LEN(4) as _;
            std::ptr::write_unaligned(libc::CMSG_DATA(c).cast::<libc::c_int>(), fd);
            assert_eq!(libc::sendmsg(sock.as_raw_fd(), &hdr, 0), bytes.len() as isize);
        }
    }

    #[test]
    fn open_device_call_is_encoded_as_the_specification_says() {
        let body = open_device_body("rw", 0o200);
        assert_eq!(body, b"\x02\0\0\0rw\0\0\x14\0\0\0\0\0\0\0\x05\0\0\0flags\0\x01i\0\0\0\0\x80\0\0\0");
        let call = Call {
            destination: UDISKS,
            path: "/org/freedesktop/UDisks2/block_devices/sdb",
            interface: "org.freedesktop.UDisks2.Block",
            member: "OpenDevice",
            signature: "sa{sv}",
            body: body.clone(),
        };
        let bytes = encode(&call, 9);
        assert_eq!(&bytes[..4], &[b'l', METHOD_CALL, ALLOW_INTERACTIVE_AUTHORIZATION, 1]);
        let (msg, used) = decode(&bytes).unwrap().unwrap();
        assert_eq!(used, bytes.len());
        assert_eq!(msg.signature, "sa{sv}");
        assert_eq!(msg.body, body);
        assert_eq!(msg.reader().string().unwrap(), "rw");
        assert!(decode(&bytes[..bytes.len() - 1]).unwrap().is_none());
    }

    #[test]
    fn reply_carrying_a_unix_fd_is_parsed() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let path = std::env::temp_dir().join(format!("ingot-dbus-{}", std::process::id()));
        std::fs::write(&path, b"through the bus").unwrap();
        let file = File::open(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let signal = reply(4, 0, None, "s", 0, b"\x01\0\0\0x\0");
        (&theirs).write_all(&signal).unwrap();
        send_with_fd(&theirs, &reply(METHOD_RETURN, 1, None, "h", 1, &0u32.to_le_bytes()), file.as_raw_fd());
        let mut bus = Bus::new(ours);
        let fd = bus.open_device("/org/freedesktop/UDisks2/block_devices/sdb", 0).unwrap();
        let mut got = String::new();
        let mut received = File::from(fd);
        received.rewind().unwrap();
        received.read_to_string(&mut got).unwrap();
        assert_eq!(got, "through the bus");
    }

    #[test]
    fn error_reply_yields_its_name_and_message() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let mut body = Writer::default();
        body.string("Not authorized to perform operation");
        let name = "org.freedesktop.UDisks2.Error.NotAuthorizedDismissed";
        (&theirs).write_all(&reply(ERROR, 1, Some(name), "s", 0, &body.0)).unwrap();
        let mut bus = Bus::new(ours);
        match bus.open_device("/org/freedesktop/UDisks2/block_devices/sdb", 0) {
            Err(CallError::Remote { name: n, message }) => {
                assert_eq!(n, name);
                assert_eq!(message, "Not authorized to perform operation");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn object_paths_escape_what_the_bus_does_not_allow() {
        assert_eq!(block_object("mmcblk0"), "/org/freedesktop/UDisks2/block_devices/mmcblk0");
        assert_eq!(block_object("dm-0"), "/org/freedesktop/UDisks2/block_devices/dm_2d0");
    }
}
