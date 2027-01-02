use anyhow::{anyhow, Context, Result};
use hidapi::{HidApi, HidDevice};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::{CStr, CString};
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};
use uncoil_core::config::UnknownDevice;
use uncoil_core::device::{DeviceDef, UsbEndpoint};
use uncoil_core::proto::{self, DeviceMode, QueryOnceError, Reply, Report, Status, Transport, WIRE_LEN};

use crate::guard;

/// Razer's USB vendor id.
pub use uncoil_core::device::RAZER_VID;

/// An opened device. Devices with lighting receive frames; feature-only devices (no `lighting`, e.g. a
/// mouse without RGB) are opened for control commands only and never get a frame.
pub struct LiveDevice {
    pub def: Arc<DeviceDef>,
    pub endpoint: UsbEndpoint,
    pub path: CString,
    dev: HidDevice,
    /// Busy replies we retried, and reports that ended in an error status.
    pub busy_retries: u64,
    pub errors: u64,
}

/// A matching endpoint found on the bus.
pub struct Candidate {
    pub def: Arc<DeviceDef>,
    pub endpoint: UsbEndpoint,
    pub path: CString,
}

/// The USB interface a HID collection path belongs to. Windows gives each top-level collection of one
/// interface its own path: `\\?\hid#vid_1532&pid_00aa&mi_00&col01#8&11111111&0&0000#{guid}` and
/// `…&col02#8&11111111&0&0001#{guid}`. Dropping `&colNN` and the last part of the instance id leaves
/// what they share. Paths in another shape are their own key.
fn interface_key(path: &CStr) -> String {
    let p = path.to_string_lossy().to_ascii_lowercase();
    let parts: Vec<&str> = p.split('#').collect();
    if parts.len() < 3 {
        return p;
    }
    let ids = match parts[1].find("&col") {
        Some(i) => &parts[1][..i],
        None => parts[1],
    };
    let instance = parts[2].rsplit_once('&').map_or(parts[2], |(head, _)| head);
    format!("{ids}#{instance}")
}

/// Find every known device endpoint in `api`'s device list, skipping paths already open. The caller refreshes
/// that list (`HidApi::refresh_devices`) when devices may have changed. A device matches on its interface plus any accepted (usage page, usage); when several collections of one interface match,
/// only the best-ranked one is used, and none when one of them is already open.
pub fn candidates(api: &HidApi, defs: &[Arc<DeviceDef>], skip: &HashSet<CString>) -> Vec<Candidate> {
    // (device id, interface key) -> (rank, candidate)
    let mut best: BTreeMap<String, (usize, Candidate)> = BTreeMap::new();
    let mut busy: HashSet<String> = HashSet::new();
    for info in api.device_list() {
        for def in defs {
            if info.vendor_id() != def.vendor_id {
                continue;
            }
            let Some(ep) = def.endpoint_for(info.product_id()) else { continue };
            let Some(rank) = ep.accepts(info.interface_number(), info.usage_page(), info.usage()) else { continue };
            let key = format!("{}|{}", def.id, interface_key(info.path()));
            if skip.contains(info.path()) {
                busy.insert(key);
                continue;
            }
            if best.get(&key).is_none_or(|(r, _)| rank < *r) {
                let c = Candidate { def: def.clone(), endpoint: ep.clone(), path: info.path().to_owned() };
                best.insert(key, (rank, c));
            }
        }
    }
    best.into_iter().filter(|(k, _)| !busy.contains(k)).map(|(_, (_, c))| c).collect()
}

/// Annotate macOS `IOUSBHostFamily` error codes that `mach_error_string()` reports as `"unknown error code"`.
pub fn annotate_hid_message(msg: &str) -> String {
    let lower = msg.to_ascii_lowercase();
    let replacement = if lower.contains("0xe0005000") {
        Some("(iokit/usbhost) pipe stalled (kUSBHostReturnPipeStalled)")
    } else if lower.contains("0xe0005001") {
        Some("(iokit/usbhost) no power (kUSBHostReturnNoPower)")
    } else if lower.contains("0xe0005002") {
        Some("(iokit/usbhost) redundant (kUSBHostReturnRedundant)")
    } else {
        None
    };
    if let (Some(label), Some(idx)) = (replacement, lower.find("unknown error code")) {
        let mut out = String::with_capacity(msg.len() + label.len());
        out.push_str(&msg[..idx]);
        out.push_str(label);
        out.push_str(&msg[idx + "unknown error code".len()..]);
        return out;
    }
    msg.to_string()
}

/// Whether `e` looks like a transient USB control-transfer timeout or pipe stall (rather than a device removal).
pub fn is_transient_io_error(e: &anyhow::Error) -> bool {
    let Some(error) = e.downcast_ref::<hidapi::HidError>() else { return false };
    let s = error.to_string().to_ascii_lowercase();
    if [
        "0xe00002ed",
        "device not responding",
        "0xe00002c0",
        "no such device",
        "device is disconnected",
        "not connected",
    ]
    .iter()
    .any(|p| s.contains(p))
    {
        return false;
    }
    if let hidapi::HidError::IoError { error: io } = error {
        // 121 = ERROR_SEM_TIMEOUT on Windows.
        if io.kind() == std::io::ErrorKind::TimedOut || io.raw_os_error() == Some(121) {
            return true;
        }
    }
    [
        "0xe00002d6",
        "i/o timeout",
        "0xe0005000",
        "kusbhostreturnpipestalled",
        "pipe stalled",
        "0xe000404f",
        "pipe has stalled",
        "0xe0004051",
        "transaction timed out",
        "semaphore timeout",
        "waittimedout",
    ]
    .iter()
    .any(|p| s.contains(p))
}

/// Razer devices (vendor 0x1532) on the bus that no definition knows, with their interface numbers
/// (from `api`'s device list, like [`candidates`]).
pub fn unknown_devices(api: &HidApi, defs: &[Arc<DeviceDef>]) -> Vec<UnknownDevice> {
    let mut found: BTreeMap<u16, BTreeSet<u8>> = BTreeMap::new();
    for info in api.device_list() {
        if info.vendor_id() != RAZER_VID {
            continue;
        }
        let pid = info.product_id();
        // The Barracuda V2 Pro exposes consumer controls with no known lighting interface.
        if pid == 0x0592 {
            continue;
        }
        if defs.iter().any(|d| d.vendor_id == RAZER_VID && d.endpoint_for(pid).is_some()) {
            continue;
        }
        let set = found.entry(pid).or_default();
        if let Ok(i) = u8::try_from(info.interface_number()) {
            set.insert(i);
        }
    }
    found.into_iter().map(|(product_id, i)| UnknownDevice { product_id, interfaces: i.into_iter().collect() }).collect()
}

impl LiveDevice {
    /// Open the HID handle. The renderer prepares it before publishing the connection.
    pub fn open_handle(api: &HidApi, c: Candidate) -> Result<LiveDevice> {
        let dev = api.open_path(&c.path).with_context(|| format!("open {}", c.def.name))?;
        Ok(LiveDevice { def: c.def, endpoint: c.endpoint, path: c.path, dev, busy_retries: 0, errors: 0 })
    }

    /// Give a wireless receiver time to consume each unacknowledged frame.
    pub fn min_frame_interval(&self) -> Duration {
        if self.def.quirks.ack_every_report {
            return Duration::ZERO;
        }
        self.reply_wait(Duration::ZERO)
    }

    /// Devices that stream frames: normal (firmware) mode, then the custom-frame effect once. Safe to
    /// repeat, e.g. after the PC wakes and the device may have reset to its onboard lighting.
    ///
    /// Feature-only devices: read the device mode (`00/84`) and only set normal mode when it is not normal
    /// already, so an untried device gets no write it does not need.
    pub fn prepare(&mut self) -> Result<Status> {
        let tid = self.tid();
        if !self.def.streams_frames() {
            let reply = self.query(&proto::get_device_mode(tid))?;
            if reply.status == Status::Ok && reply.raw[0] != DeviceMode::Normal as u8 {
                return self.ask(&proto::set_device_mode(tid, DeviceMode::Normal));
            }
            return Ok(reply.status);
        }
        let st = self.ask(&proto::set_device_mode(tid, DeviceMode::Normal))?;
        if st != Status::Ok {
            return Ok(st);
        }
        // every device sends the custom-frame effect once (`custom_mode_once`), so one that was not processed
        // would leave the device on its onboard lighting while frames stream: report that so the caller
        // prepares again. A refusal (fail, unsupported) was never checked before; it still is not, so a device
        // that refuses the effect but takes frames keeps working.
        match self.ask(&proto::effect_custom_frame(tid))? {
            st @ (Status::New | Status::Busy | Status::Timeout) => Ok(st),
            _ => Ok(Status::Ok),
        }
    }

    /// The endpoint's default transaction id. Every report goes out with the id its command group needs
    /// (`[usb.transaction_ids]`), whatever id it was built with.
    pub fn tid(&self) -> u8 {
        self.endpoint.transaction_id
    }

    /// Pause before reading a reply: the endpoint's `reply_wait_us`, else `default`.
    fn reply_wait(&self, default: Duration) -> Duration {
        self.endpoint.reply_wait_us.map_or(default, |us| Duration::from_micros(us as u64))
    }

    /// Send a report once and return the status of the device's answer to it (under the Razer device lock).
    /// See [`settle`]: `New` when nothing answered in time, so the caller tries again later.
    pub fn ask(&mut self, r: &Report) -> Result<Status> {
        let def = self.def.clone();
        guard::razer().for_command(&def.name, || self.ask_unlocked(r))
    }

    fn ask_unlocked(&mut self, r: &Report) -> Result<Status> {
        self.dev.send_feature_report(&self.endpoint.wire(r))?;
        let first = self.reply_wait(Duration::from_millis(2));
        let (dev, report_id) = (&self.dev, self.endpoint.report_id);
        settle(r, ASK_READS, &mut self.busy_retries, |read| {
            // the reply wait counts from the request; after it, poll briefly
            sleep(if read == 0 { first } else { ASK_POLL });
            let mut buf = [0u8; WIRE_LEN];
            buf[0] = report_id;
            let n = dev.get_feature_report(&mut buf)?;
            Ok((n == WIRE_LEN).then_some(buf))
        })
    }

    /// Send a report the way this device needs it: fire-and-forget, or acknowledged with busy-retry. The
    /// caller holds the Razer device lock.
    fn send(&mut self, r: &Report) -> Result<()> {
        let wire = self.endpoint.wire(r);
        if !self.def.quirks.ack_every_report {
            self.dev.send_feature_report(&wire)?;
            return Ok(());
        }
        let first = self.reply_wait(Duration::from_millis(1));
        let (dev, report_id) = (&self.dev, self.endpoint.report_id);
        send_acked(
            r,
            &mut self.busy_retries,
            &mut self.errors,
            || {
                dev.send_feature_report(&wire)?;
                Ok(())
            },
            |poll| {
                sleep(if poll == 0 { first } else { Duration::from_millis(1) });
                let mut buf = [0u8; WIRE_LEN];
                buf[0] = report_id;
                let n = dev.get_feature_report(&mut buf)?;
                Ok((n == WIRE_LEN).then_some(buf))
            },
            || sleep(Duration::from_millis(2)),
        )
    }

    /// Upload one full frame, joining the process's turn on the Razer device lock for each report (see
    /// [`guard`]): uncoil's device threads share a turn and send in parallel, and between 20 ms turns the
    /// lock thread lets go of the mutex so OpenRGB gets in, even partway through a keyboard frame.
    /// `color(row, col)` returns the colour for that matrix slot. `Ok(false)`: the frame was not sent in
    /// full, because the device does not stream frames or no turn came in time (the rest of the frame is
    /// skipped; the next one comes soon).
    pub fn send_frame(&mut self, mut color: impl FnMut(usize, usize) -> [u8; 3]) -> Result<bool> {
        let (rows, cols) = match &self.def.matrix {
            Some(m) if self.def.streams_frames() => (m.rows, m.cols),
            _ => return Ok(false),
        };
        let tid = self.tid();
        let mut row_buf = Vec::with_capacity(cols);
        for r in 0..rows {
            row_buf.clear();
            row_buf.extend((0..cols).map(|c| color(r, c)));
            let rep = proto::custom_frame_row(tid, r as u8, 0, &row_buf)?;
            if guard::razer().for_frame(|| self.send(&rep))?.is_none() {
                return Ok(false);
            }
        }
        Ok(self.def.quirks.custom_mode_once
            || guard::razer().for_frame(|| self.send(&proto::effect_custom_frame(tid)))?.is_some())
    }

    /// Send a command and return the device's matching reply (feature commands: key maps, OLED, …).
    ///
    /// Busy / not-yet-processed replies and replies to a different command are re-read with growing pauses;
    /// after six reads the request is sent again (all commands uncoil sends are idempotent). Within uncoild
    /// only the device's own thread calls this, between frames. The whole exchange runs under the Razer
    /// device lock, so another program's reports cannot land between the request and its reply.
    pub fn query(&mut self, r: &Report) -> Result<Reply> {
        let def = self.def.clone();
        guard::razer().for_command(&def.name, || self.query_unlocked(r))
    }

    fn query_unlocked(&mut self, r: &Report) -> Result<Reply> {
        let wire = self.endpoint.wire(r);
        let mut buf = [0u8; WIRE_LEN];
        let mut last_matching = None;
        let first = self.reply_wait(Duration::from_millis(2));
        for attempt in 0..4u64 {
            self.dev.send_feature_report(&wire)?;
            for read in 0..6u64 {
                sleep(if read == 0 { first } else { Duration::from_millis(2 * read + 4 * attempt) });
                buf.fill(0);
                buf[0] = self.endpoint.report_id;
                let n = self.dev.get_feature_report(&mut buf)?;
                if n != WIRE_LEN {
                    // short read: treat as retryable rather than parsing stale bytes left in buf
                    continue;
                }
                let Some(reply) = Reply::parse(&buf[..n]) else {
                    continue;
                };
                if !reply_matches_request(r, &reply) {
                    // still the previous command's reply (or another program's): read again, then resend
                    continue;
                }
                // busy, or not processed yet (status still "new"): read again
                if matches!(reply.status, Status::Busy | Status::New) {
                    self.busy_retries += 1;
                    last_matching = Some(reply);
                    continue;
                }
                return Ok(reply);
            }
        }
        match last_matching {
            Some(reply) => Ok(reply),
            None => anyhow::bail!("no reply to {:02X}/{:02X} from {}", r.class, r.id, self.def.name),
        }
    }

    /// Send a command **at most once** (under the Razer device lock), then poll for its reply up to 500 ms.
    /// Lock contention returns [`QueryOnceError::BeforeSend`]; any error during or after sending returns
    /// [`QueryOnceError::AfterSend`].
    pub fn query_once(&mut self, r: &Report) -> Result<Reply, QueryOnceError> {
        let def = self.def.clone();
        match guard::razer().for_command(&def.name, || Ok(self.query_once_unlocked(r))) {
            Ok(inner) => inner,
            Err(lock_err) => Err(QueryOnceError::BeforeSend(lock_err)),
        }
    }

    fn query_once_unlocked(&mut self, r: &Report) -> Result<Reply, QueryOnceError> {
        let wire = self.endpoint.wire(r);
        let mut buf = [0u8; WIRE_LEN];
        let first = self.reply_wait(Duration::from_millis(5));
        let start = Instant::now();
        let deadline = start + Duration::from_millis(500);
        self.dev.send_feature_report(&wire).map_err(|e| QueryOnceError::AfterSend(e.into()))?;
        let mut wait = first;
        loop {
            sleep(wait);
            wait = Duration::from_millis(5);
            buf.fill(0);
            buf[0] = self.endpoint.report_id;
            let n = self.dev.get_feature_report(&mut buf).map_err(|e| QueryOnceError::AfterSend(e.into()))?;
            if n == WIRE_LEN {
                if let Some(reply) = Reply::parse(&buf[..n]) {
                    if reply_matches_request(r, &reply) {
                        if matches!(reply.status, Status::Busy | Status::New) {
                            self.busy_retries += 1;
                        } else {
                            return Ok(reply);
                        }
                    }
                }
            }
            if Instant::now() >= deadline {
                return Err(QueryOnceError::AfterSend(anyhow!(
                    "timed out waiting for {:02X}/{:02X} reply from {}",
                    r.class,
                    r.id,
                    self.def.name
                )));
            }
        }
    }
}

/// Check that `reply` answers `request`, and for `Status::Ok` on commands that echo request identifiers
/// (verified against `docs/PROTOCOL.md`, `uncoil-core::features`, and `fake.rs`), verify those echoed bytes
/// so a stale reply to an earlier call of the same command cannot pass for this one.
fn reply_matches_request(request: &Report, reply: &Reply) -> bool {
    if !reply.answers(request) {
        return false;
    }
    if reply.status != Status::Ok {
        return true;
    }
    match (request.class, request.id) {
        (0x02, 0x99) if request.args.len() >= 7 && (request.args.len() - 2) % 5 == 0 => {
            if reply.args().len() < request.args.len()
                || reply.raw[0] != request.args[0]
                || reply.raw[1] != request.args[1]
            {
                return false;
            }
            let count = (request.args.len() - 2) / 5;
            (0..count).all(|i| reply.raw[2 + 5 * i] == request.args[2 + 5 * i])
        }
        (0x02, 0x19) if !request.args.is_empty() => {
            reply.args().len() >= request.args.len() && reply.raw[..request.args.len()] == request.args[..]
        }
        // Mice always echo layer 0 even for Hypershift requests, so match profile and key id only.
        (0x02, 0x8D | 0x8C) if request.args.len() >= 2 => {
            reply.raw[0] == request.args[0] && reply.raw[1] == request.args[1]
        }
        (0x06, 0x8B | 0x88) if request.args.len() >= 2 => reply.raw[..2] == request.args[..2],
        (0x06, 0x89) if request.args.len() >= 7 => reply.raw[..7] == request.args[..7],
        (0x06, 0x8C) if request.args.len() >= 4 => reply.raw[..4] == request.args[..4],
        (0x02, 0x94 | 0xB0 | 0x96 | 0x97) if !request.args.is_empty() => reply.raw[0] == request.args[0],
        (0x17, 0x80) if !request.args.is_empty() => reply.raw[0] == request.args[0],
        _ => true,
    }
}

/// Reads [`LiveDevice::ask`] makes before giving up, without resending: the reply wait, then [`ASK_POLL`]
/// between reads. The whole exchange holds the shared device lock, which OpenRGB waits about 25 ms for: about
/// 10 ms wired, the reply wait plus 6 ms on a wireless receiver.
const ASK_READS: u64 = 4;
const ASK_POLL: Duration = Duration::from_millis(2);
const SEND_ACK_ATTEMPTS: u64 = 4;
const SEND_ACK_POLLS: u64 = 2;

/// Send an acknowledged report, retrying on `Busy`, `New`, short reads, or mismatched replies.
fn send_acked(
    r: &Report,
    busy_retries: &mut u64,
    errors: &mut u64,
    mut send: impl FnMut() -> Result<()>,
    mut read: impl FnMut(u64) -> Result<Option<[u8; WIRE_LEN]>>,
    mut backoff: impl FnMut(),
) -> Result<()> {
    for attempt in 0..SEND_ACK_ATTEMPTS {
        send()?;
        for poll in 0..SEND_ACK_POLLS {
            let Some(buf) = read(poll)? else { continue };
            let Some(reply) = Reply::parse(&buf) else { continue };
            if !reply.answers(r) {
                continue;
            }
            match reply.status {
                Status::Ok => return Ok(()),
                Status::New => *busy_retries += 1,
                Status::Busy => {
                    *busy_retries += 1;
                    break;
                }
                _ => {
                    *errors += 1;
                    return Ok(());
                }
            }
        }
        if attempt + 1 < SEND_ACK_ATTEMPTS {
            backoff();
        }
    }
    *errors += 1;
    Ok(())
}

/// Read up to `reads` replies (`read(n)` waits and returns the n-th) and return the status of the first one
/// that answers `r` and is no longer `new`. Right after a request the device may still show the previous
/// command's reply (docs/PROTOCOL.md), so a reply to another command is never taken for this one's answer.
/// `Busy` comes back at once: re-reading may only see it again, and the caller's next try sends the request
/// again. `New` if nothing answered `r` in time.
fn settle(
    r: &Report,
    reads: u64,
    busy_retries: &mut u64,
    mut read: impl FnMut(u64) -> Result<Option<[u8; WIRE_LEN]>>,
) -> Result<Status> {
    for n in 0..reads {
        let Some(buf) = read(n)? else { continue };
        let Some(reply) = Reply::parse(&buf) else { continue };
        if !reply_matches_request(r, &reply) {
            continue;
        }
        match reply.status {
            Status::New => *busy_retries += 1,
            Status::Busy => {
                *busy_retries += 1;
                return Ok(Status::Busy);
            }
            st => return Ok(st),
        }
    }
    Ok(Status::New)
}

impl Transport for LiveDevice {
    fn query(&mut self, request: &Report) -> anyhow::Result<Reply> {
        LiveDevice::query(self, request)
    }

    fn query_once(&mut self, request: &Report) -> Result<Reply, QueryOnceError> {
        LiveDevice::query_once(self, request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collections_of_one_interface_share_a_key() {
        let col1 = CString::new(r"\\?\HID#VID_1532&PID_00AA&MI_00&Col01#8&11111111&0&0000#{4d1e55b2-f16f}").unwrap();
        let col2 = CString::new(r"\\?\hid#vid_1532&pid_00aa&mi_00&col02#8&11111111&0&0001#{4d1e55b2-f16f}").unwrap();
        let other = CString::new(r"\\?\hid#vid_1532&pid_00aa&mi_01#8&22222222&0&0000#{4d1e55b2-f16f}").unwrap();
        assert_eq!(interface_key(&col1), interface_key(&col2));
        assert_eq!(interface_key(&col1), "vid_1532&pid_00aa&mi_00#8&11111111&0");
        assert_ne!(interface_key(&col1), interface_key(&other));
        let odd = CString::new("some-other-path").unwrap();
        assert_eq!(interface_key(&odd), "some-other-path");
    }

    /// A reply buffer answering `r` with `status`.
    fn reply(r: &Report, status: Status) -> [u8; WIRE_LEN] {
        let raw = [0u8; proto::MAX_ARGS];
        Reply { status, transaction_id: r.transaction_id, size: 0, class: r.class, id: r.id, raw }.to_wire()
    }

    /// Feed `settle` these buffers in order; returns (status, busy retries, reads made).
    fn settle_with(r: &Report, replies: &[Option<[u8; WIRE_LEN]>]) -> (Status, u64, u64) {
        let (mut busy, mut reads) = (0, 0);
        let st = settle(r, ASK_READS, &mut busy, |n| {
            reads += 1;
            Ok(replies[(n as usize).min(replies.len() - 1)])
        })
        .unwrap();
        (st, busy, reads)
    }

    fn reply_args(class: u8, id: u8, status: Status, args: &[u8]) -> Reply {
        let mut raw = [0u8; proto::MAX_ARGS];
        raw[..args.len()].copy_from_slice(args);
        Reply { status, transaction_id: 0x1F, size: args.len() as u8, class, id, raw }
    }

    #[test]
    fn ask_waits_past_the_previous_commands_reply_and_new() {
        let mode = proto::set_device_mode(0x1F, DeviceMode::Normal);
        let effect = proto::effect_custom_frame(0x1F);
        let seen =
            [Some(reply(&mode, Status::Ok)), Some(reply(&effect, Status::New)), Some(reply(&effect, Status::Ok))];
        assert_eq!(settle_with(&effect, &seen), (Status::Ok, 1, 3));
    }

    #[test]
    fn ask_skips_short_reads() {
        let effect = proto::effect_custom_frame(0x1F);
        assert_eq!(settle_with(&effect, &[None, Some(reply(&effect, Status::Ok))]), (Status::Ok, 0, 2));
        assert_eq!(settle_with(&effect, &[None]), (Status::New, 0, ASK_READS));
    }

    #[test]
    fn ask_never_takes_another_commands_ok_for_its_answer() {
        let mode = proto::set_device_mode(0x1F, DeviceMode::Normal);
        let effect = proto::effect_custom_frame(0x1F);
        assert_eq!(settle_with(&effect, &[Some(reply(&mode, Status::Ok))]), (Status::New, 0, ASK_READS));
        // never processed in time: new, so prepare() is tried again
        assert_eq!(settle_with(&effect, &[Some(reply(&effect, Status::New))]), (Status::New, ASK_READS, ASK_READS));
    }

    #[test]
    fn ask_returns_busy_at_once_for_a_resend() {
        let effect = proto::effect_custom_frame(0x1F);
        assert_eq!(settle_with(&effect, &[Some(reply(&effect, Status::Busy))]), (Status::Busy, 1, 1));
    }

    #[test]
    fn ask_returns_a_final_status_at_once() {
        // the HyperSpeed dongle with its mouse on the cable: "not here yet", after one read
        let mode = proto::set_device_mode(0x1F, DeviceMode::Normal);
        assert_eq!(settle_with(&mode, &[Some(reply(&mode, Status::Timeout))]), (Status::Timeout, 0, 1));
    }

    #[test]
    fn send_acked_retries_new_busy_short_and_mismatched_replies() {
        let row = proto::custom_frame_row(0x1F, 0, 0, &[[1, 2, 3]]).unwrap();
        let other = proto::effect_custom_frame(0x1F);

        let run = |seq: &[Option<[u8; WIRE_LEN]>]| {
            let (mut busy, mut errors, mut sends, mut reads, mut backoffs) = (0, 0, 0, 0, 0);
            send_acked(
                &row,
                &mut busy,
                &mut errors,
                || {
                    sends += 1;
                    Ok(())
                },
                |_| {
                    let out = seq[reads.min(seq.len() - 1)];
                    reads += 1;
                    Ok(out)
                },
                || backoffs += 1,
            )
            .unwrap();
            (busy, errors, sends, reads, backoffs)
        };

        // Status::New retries within the poll loop and succeeds on the second read.
        assert_eq!(run(&[Some(reply(&row, Status::New)), Some(reply(&row, Status::Ok))]), (1, 0, 1, 2, 0));
        // Short read and another command's Ok are skipped before the matching Ok arrives.
        assert_eq!(run(&[None, Some(reply(&other, Status::Ok)), Some(reply(&row, Status::Ok))]), (0, 0, 2, 3, 1));
        // Busy breaks out to backoff and resend.
        assert_eq!(run(&[Some(reply(&row, Status::Busy)), Some(reply(&row, Status::Ok))]), (1, 0, 2, 2, 1));
        // Fail stops immediately and records one error.
        assert_eq!(run(&[Some(reply(&row, Status::Fail))]), (0, 1, 1, 1, 0));
        // Exhausting all attempts on New records one error without trailing backoff.
        assert_eq!(
            run(&[Some(reply(&row, Status::New))]),
            (
                SEND_ACK_ATTEMPTS * SEND_ACK_POLLS,
                1,
                SEND_ACK_ATTEMPTS,
                (SEND_ACK_ATTEMPTS * SEND_ACK_POLLS) as usize,
                SEND_ACK_ATTEMPTS - 1
            )
        );
    }

    #[test]
    fn reply_matches_request_verifies_echoed_identifiers() {
        // Wrong class/id always rejected.
        let r = Report::sized(0x1F, 2, 0x17, 0x80, &[1]);
        assert!(!reply_matches_request(&r, &reply_args(0x17, 0x81, Status::Ok, &[1])));

        // Non-Ok statuses match with empty/zeroed args.
        for st in [Status::Fail, Status::Timeout, Status::Unsupported, Status::Busy, Status::New] {
            let get = Report::sized(0x1F, 7, 0x02, 0x99, &[0, 3, 75, 0, 0, 0, 0]);
            assert!(reply_matches_request(&get, &reply_args(0x02, 0x99, st, &[])));
        }

        // Actuation get (02/99): mode, profile, key order, and declared size.
        let act_get = Report::sized(0x1F, 12, 0x02, 0x99, &[0, 3, 75, 0, 0, 0, 0, 31, 0, 0, 0, 0]);
        assert!(reply_matches_request(
            &act_get,
            &reply_args(0x02, 0x99, Status::Ok, &[0, 3, 75, 0x46, 0x62, 0x4C, 0xC8, 31, 0x46, 0x62, 0x4C, 0xC8])
        ));
        assert!(!reply_matches_request(
            &act_get,
            &reply_args(0x02, 0x99, Status::Ok, &[1, 3, 75, 0, 0, 0, 0, 31, 0, 0, 0, 0])
        ));
        assert!(!reply_matches_request(
            &act_get,
            &reply_args(0x02, 0x99, Status::Ok, &[0, 2, 75, 0, 0, 0, 0, 31, 0, 0, 0, 0])
        ));
        assert!(!reply_matches_request(
            &act_get,
            &reply_args(0x02, 0x99, Status::Ok, &[0, 3, 31, 0, 0, 0, 0, 75, 0, 0, 0, 0])
        ));
        assert!(!reply_matches_request(&act_get, &reply_args(0x02, 0x99, Status::Ok, &[0, 3, 75, 0, 0, 0, 0])));

        // Actuation set (02/19): exact payload echo.
        let act_set = Report::sized(0x1F, 7, 0x02, 0x19, &[0, 3, 75, 0x4C, 0xC8, 0x53, 0x2E]);
        assert!(reply_matches_request(
            &act_set,
            &reply_args(0x02, 0x19, Status::Ok, &[0, 3, 75, 0x4C, 0xC8, 0x53, 0x2E])
        ));
        assert!(!reply_matches_request(
            &act_set,
            &reply_args(0x02, 0x19, Status::Ok, &[0, 3, 75, 0x4C, 0xC8, 0x53, 0x2F])
        ));
        assert!(!reply_matches_request(&act_set, &reply_args(0x02, 0x19, Status::Ok, &[0, 3, 75, 0x4C, 0xC8, 0x53])));

        // Keymap get (02/8D, 02/8C): profile + key id only (layer ignored for mice).
        for id in [0x8D, 0x8C] {
            let km = Report::sized(0x1F, 0x50, 0x02, id, &[1, 26, 1]);
            assert!(reply_matches_request(&km, &reply_args(0x02, id, Status::Ok, &[1, 26, 0, 2, 2, 0, 0x46])));
            assert!(!reply_matches_request(&km, &reply_args(0x02, id, Status::Ok, &[2, 26, 1, 2, 2, 0, 0x46])));
            assert!(!reply_matches_request(&km, &reply_args(0x02, id, Status::Ok, &[1, 27, 1, 2, 2, 0, 0x46])));
        }

        // Macros: 06/8B (start), 06/88 (id), 06/89 (id + offset + len), 06/8C (id + offset).
        let ids = Report::sized(0x1F, 8, 0x06, 0x8B, &[0, 32]);
        assert!(reply_matches_request(&ids, &reply_args(0x06, 0x8B, Status::Ok, &[0, 32, 0, 1, 0, 5])));
        assert!(!reply_matches_request(&ids, &reply_args(0x06, 0x8B, Status::Ok, &[0, 0, 0, 1, 0, 5])));

        let size = Report::sized(0x1F, 6, 0x06, 0x88, &[0, 7]);
        assert!(reply_matches_request(&size, &reply_args(0x06, 0x88, Status::Ok, &[0, 7, 0, 0, 0, 12])));
        assert!(!reply_matches_request(&size, &reply_args(0x06, 0x88, Status::Ok, &[0, 8, 0, 0, 0, 12])));

        let data = Report::sized(0x1F, 11, 0x06, 0x89, &[0, 7, 0, 0, 0, 64, 4]);
        assert!(reply_matches_request(&data, &reply_args(0x06, 0x89, Status::Ok, &[0, 7, 0, 0, 0, 64, 4, 1, 2, 3, 4])));
        assert!(!reply_matches_request(&data, &reply_args(0x06, 0x89, Status::Ok, &[0, 7, 0, 0, 0, 0, 4, 1, 2, 3, 4])));
        assert!(!reply_matches_request(&data, &reply_args(0x06, 0x89, Status::Ok, &[0, 7, 0, 0, 0, 64, 2, 1, 2])));

        let hdr = Report::sized(0x1F, 10, 0x06, 0x8C, &[0, 7, 0, 64]);
        assert!(reply_matches_request(&hdr, &reply_args(0x06, 0x8C, Status::Ok, &[0, 7, 0, 64, 0, 250, 1, 2, 3, 4])));
        assert!(!reply_matches_request(&hdr, &reply_args(0x06, 0x8C, Status::Ok, &[0, 7, 0, 0, 0, 250, 1, 2, 3, 4])));

        // Scroll getters (02/94, 02/B0, 02/96, 02/97): VARSTORE byte.
        for id in [0x94, 0xB0, 0x96, 0x97] {
            let sc = Report::sized(0x1F, 2, 0x02, id, &[1]);
            assert!(reply_matches_request(&sc, &reply_args(0x02, id, Status::Ok, &[1, 0])));
            assert!(!reply_matches_request(&sc, &reply_args(0x02, id, Status::Ok, &[0, 0])));
        }

        // Dial get (17/80): profile byte.
        let dial = Report::sized(0x1F, 4, 0x17, 0x80, &[2]);
        assert!(reply_matches_request(&dial, &reply_args(0x17, 0x80, Status::Ok, &[2, 0, 0, 0])));
        assert!(!reply_matches_request(&dial, &reply_args(0x17, 0x80, Status::Ok, &[1, 0, 0, 0])));
    }

    #[test]
    fn distinguishes_transient_hid_errors_from_disconnects() {
        let hid = |message: &str| anyhow::anyhow!(hidapi::HidError::HidApiError { message: message.into() });
        let io_err = |e: std::io::Error| anyhow::anyhow!(hidapi::HidError::IoError { error: e });
        assert!(is_transient_io_error(&hid("IOHIDDeviceSetReport failed: (0xE00002D6) (iokit/common) I/O Timeout")));
        assert!(is_transient_io_error(&hid("IOHIDDeviceSetReport failed: (0xE0005000) unknown error code")));
        assert!(is_transient_io_error(&hid("WinError: WaitTimedOut")));
        assert!(is_transient_io_error(&io_err(std::io::Error::from_raw_os_error(121))));
        assert!(is_transient_io_error(&io_err(std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out"))));
        assert!(!is_transient_io_error(&hid("IOHIDDeviceSetReport failed: (0xE00002ED) device not responding")));
        assert!(!is_transient_io_error(&io_err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "device is disconnected"
        ))));
        assert!(!is_transient_io_error(&io_err(std::io::Error::new(
            std::io::ErrorKind::NotConnected,
            "not connected"
        ))));
        assert!(!is_transient_io_error(&anyhow::anyhow!("semaphore timeout")));
        let msg = "IOHIDDeviceSetReport failed: (0xE0005000) unknown error code";
        assert!(annotate_hid_message(msg).ends_with("pipe stalled (kUSBHostReturnPipeStalled)"));
    }
}
