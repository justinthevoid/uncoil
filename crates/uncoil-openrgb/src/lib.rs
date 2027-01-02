//! A small client for the OpenRGB SDK: enough to drive motherboard, RAM and GPU lighting live from uncoil.
//!
//! Written from the protocol facts in OpenRGB's `Documentation/OpenRGBSDK.md` and `NetworkProtocol.h`
//! (GPL-2.0-or-later; facts only, no code copied). std only, blocking `TcpStream`, and it only ever connects
//! to `127.0.0.1`: the API takes a port, never a host.
//!
//! Protocol in short: every packet is a 16-byte little-endian header (`"ORGB"`, device index, packet id,
//! payload size) and a payload. The client asks for the server's protocol version, and both use the lower of
//! the two. uncoil asks for at most [`MAX_VERSION`] (5): version 6 (OpenRGB 1.0) adds acknowledgements and
//! unique controller ids, which a lighting client does not need, and every OpenRGB server still answers a
//! version 5 client in the version 5 format.
//!
//! The server is untrusted input: while OpenRGB is not running, any local program could listen on its port.
//! Sizes and counts are capped ([`MAX_PACKET`], [`MAX_CONTROLLERS`], [`MAX_ZONES`], [`MAX_LEDS`]) and names
//! lose control characters.

mod proto;

pub use proto::{parse_controller, update_leds_payload, Controller, Matrix, Zone, MAX_ZONES};

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

/// OpenRGB's default SDK port ("ORGB" on a phone keypad).
pub const DEFAULT_PORT: u16 = 6742;
/// The highest protocol version uncoil speaks.
pub const MAX_VERSION: u32 = 5;
/// OpenRGB's own packet limit (8 MiB).
pub const MAX_PACKET: u32 = 8 << 20;
/// Controllers taken from one server; more are ignored.
pub const MAX_CONTROLLERS: u32 = 64;
/// LEDs per controller; a controller with more is refused.
pub const MAX_LEDS: usize = 4096;

/// Packet ids (`NetworkProtocol.h`).
pub mod id {
    pub const REQUEST_CONTROLLER_COUNT: u32 = 0;
    pub const REQUEST_CONTROLLER_DATA: u32 = 1;
    pub const REQUEST_PROTOCOL_VERSION: u32 = 40;
    pub const SET_CLIENT_NAME: u32 = 50;
    /// Server push: the device list changed; indexes are no longer valid.
    pub const DEVICE_LIST_UPDATED: u32 = 100;
    pub const UPDATE_LEDS: u32 = 1050;
    pub const SET_CUSTOM_MODE: u32 = 1100;
}

/// OpenRGB device types (`RGBControllerInterface.h`), the ones uncoil sorts by.
pub mod device_type {
    pub const MOTHERBOARD: i32 = 0;
    pub const DRAM: i32 = 1;
    pub const GPU: i32 = 2;

    /// The type as the word `uncoil_core::owners` uses: "motherboard", "dram", "gpu" or "other".
    pub fn word(kind: i32) -> &'static str {
        match kind {
            MOTHERBOARD => "motherboard",
            DRAM => "dram",
            GPU => "gpu",
            _ => "other",
        }
    }
}

/// Controller flag (protocol 5): hidden in OpenRGB.
pub const CONTROLLER_FLAG_HIDDEN: u32 = 1 << 3;

const MAGIC: &[u8; 4] = b"ORGB";
/// How long a reply may take (OpenRGB answers from its own thread; detection can keep it busy).
const REPLY_WAIT: Duration = Duration::from_secs(3);
/// A version-0 server never answers the version request.
const VERSION_WAIT: Duration = Duration::from_secs(1);
/// Stack scratch buffer for draining discarded packets and chunked reads.
const DRAIN_BUF: usize = 4096;
/// Maximum heap reservation step when reading a packet payload.
const READ_CHUNK: usize = 64 * 1024;
/// Bounded total deadline for one non-blocking `poll()` call.
const POLL_WAIT: Duration = Duration::from_millis(50);
/// Maximum server-pushed packets drained per `poll()` call.
const MAX_POLL_PACKETS: usize = 64;
/// Maximum snapshot restarts in `controllers()` when `DEVICE_LIST_UPDATED` arrives mid-scan.
const MAX_LIST_RETRIES: usize = 3;

fn bad(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.into())
}

fn max_payload_for(packet_id: u32) -> u32 {
    match packet_id {
        id::REQUEST_CONTROLLER_COUNT | id::REQUEST_PROTOCOL_VERSION => 4,
        id::DEVICE_LIST_UPDATED => 0,
        _ => MAX_PACKET,
    }
}

/// One packet: header plus payload.
pub fn packet(dev: u32, id: u32, payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len()).expect("OpenRGB packet payload exceeds u32::MAX bytes");
    let cap = 16usize.checked_add(payload.len()).expect("OpenRGB packet exceeds usize::MAX bytes");
    let mut v = Vec::with_capacity(cap);
    v.extend_from_slice(MAGIC);
    v.extend_from_slice(&dev.to_le_bytes());
    v.extend_from_slice(&id.to_le_bytes());
    v.extend_from_slice(&len.to_le_bytes());
    v.extend_from_slice(payload);
    v
}

/// `(device index, packet id, payload size)` from a header.
pub fn header(h: &[u8; 16]) -> io::Result<(u32, u32, u32)> {
    if &h[..4] != MAGIC {
        return Err(bad("not an OpenRGB SDK packet"));
    }
    let word = |i: usize| u32::from_le_bytes([h[i], h[i + 1], h[i + 2], h[i + 3]]);
    let dev = word(4);
    let pkt_id = word(8);
    let size = word(12);
    if size > MAX_PACKET {
        return Err(bad(format!("OpenRGB sent a {size}-byte packet, more than the protocol allows")));
    }
    let max = max_payload_for(pkt_id);
    if size > max {
        return Err(bad(format!("OpenRGB sent a {size}-byte payload for packet {pkt_id}, max is {max}")));
    }
    Ok((dev, pkt_id, size))
}

fn read_exact_deadline(
    stream: &mut TcpStream,
    buf: &mut [u8],
    filled: &mut usize,
    deadline: Instant,
    bytes_read: &mut usize,
) -> io::Result<()> {
    while *filled < buf.len() {
        let Some(left) = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "OpenRGB did not answer"));
        };
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut buf[*filled..]) {
            Ok(0) => {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "OpenRGB closed the connection mid-packet"));
            }
            Ok(n) => {
                *filled += n;
                *bytes_read += n;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "OpenRGB did not answer"));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// A connection to an OpenRGB SDK server on this PC.
pub struct Client {
    stream: TcpStream,
    version: u32,
    /// The server said the device list changed since the last [`Client::controllers`].
    changed: bool,
    /// Partial header bytes already read during a non-blocking `poll()`.
    pending: [u8; 16],
    pending_len: usize,
}

impl Client {
    /// Connect to `127.0.0.1:port`, agree on a protocol version and introduce ourselves as `name`.
    pub fn connect(port: u16, name: &str, timeout: Duration) -> io::Result<Client> {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let stream = TcpStream::connect_timeout(&addr, timeout)?;
        stream.set_nodelay(true)?;
        stream.set_write_timeout(Some(Duration::from_secs(1)))?;
        let mut c = Client { stream, version: 0, changed: false, pending: [0u8; 16], pending_len: 0 };
        c.send(0, id::REQUEST_PROTOCOL_VERSION, &MAX_VERSION.to_le_bytes())?;
        let mut version_bytes_read = 0usize;
        c.version = match c.reply_within(id::REQUEST_PROTOCOL_VERSION, None, VERSION_WAIT, &mut version_bytes_read) {
            Ok(p) if p.len() == 4 => u32::from_le_bytes([p[0], p[1], p[2], p[3]]).min(MAX_VERSION),
            Ok(_) => return Err(bad("OpenRGB sent a short protocol version")),
            // only a clean zero-byte timeout means a version 0 server
            Err(e)
                if version_bytes_read == 0
                    && matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) =>
            {
                0
            }
            Err(e) => return Err(e),
        };
        let mut n = name.as_bytes().to_vec();
        n.push(0);
        c.send(0, id::SET_CLIENT_NAME, &n)?;
        Ok(c)
    }

    /// The protocol version both sides use.
    pub fn version(&self) -> u32 {
        self.version
    }

    fn send(&mut self, dev: u32, id: u32, payload: &[u8]) -> io::Result<()> {
        if payload.len() > MAX_PACKET as usize {
            return Err(bad("OpenRGB outgoing packet exceeds MAX_PACKET"));
        }
        self.stream.write_all(&packet(dev, id, payload))
    }

    fn read_header_deadline(&mut self, deadline: Instant, bytes_read: &mut usize) -> io::Result<[u8; 16]> {
        read_exact_deadline(&mut self.stream, &mut self.pending, &mut self.pending_len, deadline, bytes_read)?;
        self.pending_len = 0;
        Ok(self.pending)
    }

    fn drain_exact_deadline(
        &mut self,
        mut remaining: usize,
        deadline: Instant,
        bytes_read: &mut usize,
    ) -> io::Result<()> {
        let mut scratch = [0u8; DRAIN_BUF];
        while remaining > 0 {
            let take = remaining.min(scratch.len());
            let mut filled = 0;
            read_exact_deadline(&mut self.stream, &mut scratch[..take], &mut filled, deadline, bytes_read)?;
            remaining -= take;
        }
        Ok(())
    }

    fn read_payload_deadline(&mut self, size: usize, deadline: Instant, bytes_read: &mut usize) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut scratch = [0u8; DRAIN_BUF];
        let mut remaining = size;
        while remaining > 0 {
            let take = remaining.min(scratch.len());
            let mut filled = 0;
            read_exact_deadline(&mut self.stream, &mut scratch[..take], &mut filled, deadline, bytes_read)?;
            if out.capacity() - out.len() < take {
                out.reserve_exact(remaining.min(READ_CHUNK));
            }
            out.extend_from_slice(&scratch[..take]);
            remaining -= take;
        }
        Ok(out)
    }

    /// Wait for a packet with this id (and device index when requested); device-list notices that arrive
    /// meanwhile are remembered, anything else is drained without heap allocation.
    fn reply_within(
        &mut self,
        want: u32,
        want_dev: Option<u32>,
        wait: Duration,
        bytes_read: &mut usize,
    ) -> io::Result<Vec<u8>> {
        let deadline = Instant::now() + wait;
        loop {
            let h = self.read_header_deadline(deadline, bytes_read)?;
            let (dev, pkt_id, size) = header(&h)?;
            if pkt_id == want && want_dev.is_none_or(|d| d == dev) {
                return self.read_payload_deadline(size as usize, deadline, bytes_read);
            }
            if size > 0 {
                self.drain_exact_deadline(size as usize, deadline, bytes_read)?;
            }
            if pkt_id == id::DEVICE_LIST_UPDATED {
                self.changed = true;
            }
        }
    }

    /// Every controller the server has, in its order (index = position). Clears the "changed" notice, and
    /// restarts the snapshot up to [`MAX_LIST_RETRIES`] times if the device list changes mid-scan.
    pub fn controllers(&mut self) -> io::Result<Vec<Controller>> {
        'attempt: for _ in 0..MAX_LIST_RETRIES {
            self.changed = false;
            self.send(0, id::REQUEST_CONTROLLER_COUNT, &[])?;
            let p = self.reply_within(id::REQUEST_CONTROLLER_COUNT, None, REPLY_WAIT, &mut 0)?;
            if self.changed {
                continue 'attempt;
            }
            if p.len() != 4 {
                return Err(bad("short count"));
            }
            let count = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
            let mut out = Vec::new();
            for i in 0..count.min(MAX_CONTROLLERS) {
                let ask = if self.version == 0 { Vec::new() } else { self.version.to_le_bytes().to_vec() };
                self.send(i, id::REQUEST_CONTROLLER_DATA, &ask)?;
                let data = self.reply_within(id::REQUEST_CONTROLLER_DATA, Some(i), REPLY_WAIT, &mut 0)?;
                if self.changed {
                    continue 'attempt;
                }
                out.push(parse_controller(&data, self.version)?);
            }
            return Ok(out);
        }
        Err(io::Error::other("OpenRGB's device list kept changing while listing controllers"))
    }

    /// Put a controller in its per-LED ("direct" / custom) mode.
    pub fn set_custom_mode(&mut self, index: u32) -> io::Result<()> {
        self.send(index, id::SET_CUSTOM_MODE, &[])
    }

    /// Set every LED colour of a controller. `colors` must have the controller's colour count.
    pub fn update_leds(&mut self, index: u32, colors: &[[u8; 3]]) -> io::Result<()> {
        self.send(index, id::UPDATE_LEDS, &update_leds_payload(colors))
    }

    fn try_read_header_nonblocking(&mut self) -> io::Result<Option<[u8; 16]>> {
        self.stream.set_nonblocking(true)?;
        let res = (|| {
            while self.pending_len < 16 {
                match self.stream.read(&mut self.pending[self.pending_len..]) {
                    Ok(0) => {
                        return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "OpenRGB closed the connection"));
                    }
                    Ok(n) => self.pending_len += n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                    Err(e) => return Err(e),
                }
            }
            self.pending_len = 0;
            Ok(Some(self.pending))
        })();
        let restore = self.stream.set_nonblocking(false);
        match (res, restore) {
            (Err(e), _) => Err(e),
            (Ok(_), Err(e)) => Err(e),
            (Ok(v), Ok(())) => Ok(v),
        }
    }

    /// Read whatever the server pushed, without waiting. `Ok(true)` when the device list changed since the
    /// last [`Client::controllers`] (indexes are stale: list them again); an error when the server went away.
    pub fn poll(&mut self) -> io::Result<bool> {
        let deadline = Instant::now() + POLL_WAIT;
        for _ in 0..MAX_POLL_PACKETS {
            let Some(h) = self.try_read_header_nonblocking()? else {
                return Ok(self.changed);
            };
            let (_, pkt_id, size) = header(&h)?;
            if size > 0 {
                self.drain_exact_deadline(size as usize, deadline, &mut 0)?;
            }
            if pkt_id == id::DEVICE_LIST_UPDATED {
                self.changed = true;
            }
            if Instant::now() >= deadline {
                break;
            }
        }
        Ok(self.changed)
    }
}

/// The detector names (first argument of each `REGISTER_HID_DETECTOR*` line in OpenRGB's
/// `Controllers/RazerController`, master `df3024be`, 2026-10-03), one per line. uncoil drives Razer devices
/// itself, so the OpenRGB it starts gets every one of these turned off.
pub fn razer_detectors() -> impl Iterator<Item = &'static str> {
    include_str!("razer-detectors.txt").lines().map(str::trim).filter(|l| !l.is_empty())
}

#[cfg(test)]
mod tests;
