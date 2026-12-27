use anyhow::{Context, Result};
use hidapi::{HidApi, HidDevice};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::{CStr, CString};
use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;
use uncoil_core::config::UnknownDevice;
use uncoil_core::device::{DeviceDef, UsbEndpoint};
use uncoil_core::proto::{self, DeviceMode, Reply, Report, Status, Transport, WIRE_LEN};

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

/// Razer devices (vendor 0x1532) on the bus that no definition knows, with their interface numbers
/// (from `api`'s device list, like [`candidates`]).
pub fn unknown_devices(api: &HidApi, defs: &[Arc<DeviceDef>]) -> Vec<UnknownDevice> {
    let mut found: BTreeMap<u16, BTreeSet<u8>> = BTreeMap::new();
    for info in api.device_list() {
        if info.vendor_id() != RAZER_VID {
            continue;
        }
        let pid = info.product_id();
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
    /// Open and prepare (see [`LiveDevice::prepare`]).
    /// Returns Ok(None) when the endpoint exists but nothing answers (e.g. a dongle whose mouse is
    /// on its cable).
    pub fn open(api: &HidApi, c: Candidate) -> Result<Option<LiveDevice>> {
        let dev = api.open_path(&c.path).with_context(|| format!("open {}", c.def.name))?;
        let mut d = LiveDevice { def: c.def, endpoint: c.endpoint, path: c.path, dev, busy_retries: 0, errors: 0 };
        Ok(match d.prepare()? {
            Status::Ok => Some(d),
            _ => None,
        })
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
                self.ask(&proto::set_device_mode(tid, DeviceMode::Normal))?;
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
            dev.get_feature_report(&mut buf)?;
            Ok(buf)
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
        let mut buf = [0u8; WIRE_LEN];
        for _ in 0..4 {
            self.dev.send_feature_report(&wire)?;
            sleep(self.reply_wait(Duration::from_millis(1)));
            buf[0] = self.endpoint.report_id;
            self.dev.get_feature_report(&mut buf)?;
            match proto::reply_status(&buf) {
                Status::Busy => {
                    self.busy_retries += 1;
                    sleep(Duration::from_millis(2));
                }
                Status::Ok => return Ok(()),
                _ => {
                    self.errors += 1;
                    return Ok(());
                }
            }
        }
        self.errors += 1;
        Ok(())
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
        let mut last = None;
        let first = self.reply_wait(Duration::from_millis(2));
        for attempt in 0..4u64 {
            self.dev.send_feature_report(&wire)?;
            for read in 0..6u64 {
                sleep(first + Duration::from_millis(2 * read + 4 * attempt));
                buf[0] = self.endpoint.report_id;
                self.dev.get_feature_report(&mut buf)?;
                let reply = Reply::parse(&buf).context("short reply")?;
                if !reply.answers(r) {
                    // still the previous command's reply (or another program's): read again, then resend
                    last = Some(reply);
                    continue;
                }
                // busy, or not processed yet (status still "new"): read again
                if matches!(reply.status, Status::Busy | Status::New) {
                    self.busy_retries += 1;
                    last = Some(reply);
                    continue;
                }
                return Ok(reply);
            }
        }
        match last {
            Some(reply) if reply.answers(r) => Ok(reply),
            _ => anyhow::bail!("no reply to {:02X}/{:02X} from {}", r.class, r.id, self.def.name),
        }
    }
}

/// Reads [`LiveDevice::ask`] makes before giving up, without resending: the reply wait, then [`ASK_POLL`]
/// between reads. The whole exchange holds the shared device lock, which OpenRGB waits about 25 ms for: about
/// 10 ms wired, the reply wait plus 6 ms on a wireless receiver.
const ASK_READS: u64 = 4;
const ASK_POLL: Duration = Duration::from_millis(2);

/// Read up to `reads` replies (`read(n)` waits and returns the n-th) and return the status of the first one
/// that answers `r` and is no longer `new`. Right after a request the device may still show the previous
/// command's reply (docs/PROTOCOL.md), so a reply to another command is never taken for this one's answer.
/// `Busy` comes back at once: re-reading may only see it again, and the caller's next try sends the request
/// again. `New` if nothing answered `r` in time.
fn settle(
    r: &Report,
    reads: u64,
    busy_retries: &mut u64,
    mut read: impl FnMut(u64) -> Result<[u8; WIRE_LEN]>,
) -> Result<Status> {
    for n in 0..reads {
        let Some(reply) = Reply::parse(&read(n)?) else { continue };
        if !reply.answers(r) {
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
    fn settle_with(r: &Report, replies: &[[u8; WIRE_LEN]]) -> (Status, u64, u64) {
        let (mut busy, mut reads) = (0, 0);
        let st = settle(r, ASK_READS, &mut busy, |n| {
            reads += 1;
            Ok(replies[(n as usize).min(replies.len() - 1)])
        })
        .unwrap();
        (st, busy, reads)
    }

    #[test]
    fn ask_waits_past_the_previous_commands_reply_and_new() {
        let mode = proto::set_device_mode(0x1F, DeviceMode::Normal);
        let effect = proto::effect_custom_frame(0x1F);
        let seen = [reply(&mode, Status::Ok), reply(&effect, Status::New), reply(&effect, Status::Ok)];
        assert_eq!(settle_with(&effect, &seen), (Status::Ok, 1, 3));
    }

    #[test]
    fn ask_never_takes_another_commands_ok_for_its_answer() {
        let mode = proto::set_device_mode(0x1F, DeviceMode::Normal);
        let effect = proto::effect_custom_frame(0x1F);
        assert_eq!(settle_with(&effect, &[reply(&mode, Status::Ok)]), (Status::New, 0, ASK_READS));
        // never processed in time: new, so prepare() is tried again
        assert_eq!(settle_with(&effect, &[reply(&effect, Status::New)]), (Status::New, ASK_READS, ASK_READS));
    }

    #[test]
    fn ask_returns_busy_at_once_for_a_resend() {
        let effect = proto::effect_custom_frame(0x1F);
        assert_eq!(settle_with(&effect, &[reply(&effect, Status::Busy)]), (Status::Busy, 1, 1));
    }

    #[test]
    fn ask_returns_a_final_status_at_once() {
        // the HyperSpeed dongle with its mouse on the cable: "not here yet", after one read
        let mode = proto::set_device_mode(0x1F, DeviceMode::Normal);
        assert_eq!(settle_with(&mode, &[reply(&mode, Status::Timeout)]), (Status::Timeout, 0, 1));
    }
}
