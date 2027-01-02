//! A fake BlackWidow V4 Pro 75% / Basilisk V3 Pro that answers the feature commands the way the real ones
//! did in read-only probes (2026-10-03), plus an experimental DeathAdder V3 Pro. DPI, poll rate, power,
//! scroll wheel, firmware version and keyboard layout answers are made-up but plausible values (nobody has
//! read them on these devices yet). Used by the tests
//! and by `uncoild --fake` (cargo feature `fake`), which serves the control pipe without touching any
//! hardware.

use std::collections::{BTreeMap, HashMap};
use uncoil_core::device::{DeviceDef, Kind, UsbEndpoint};
use uncoil_core::features::actuation::{self, ActuationThreshold};
use uncoil_core::features::keymap::{Function, KeymapDef};
use uncoil_core::features::performance::{Dpi, DpiStages, PollKind};
use uncoil_core::features::{macros, Feature};
use uncoil_core::proto::{QueryOnceError, Reply, Report, Status, Transport, MAX_ARGS};

/// The experimental mouse `uncoild --fake` adds. Used only when `devices/experimental/` has no file for it;
/// the fake normally serves the real file, and its DPI, poll-rate and power answers follow that file's
/// sections (only the current values are made up).
const DEATHADDER: &str = r#"
id = "razer-deathadder-v3-pro"
name = "Razer DeathAdder V3 Pro"
kind = "mouse"
vendor_id = 0x1532
support = "experimental"
features = ["dpi", "poll_rate", "power", "keymap"]

[[usb]]
product_id = 0x00B6
connection = "wired"
interface = 0
usage_page = 0x01
usage = 0x02
transaction_id = 0x1F

[dpi]
min = 100
max = 30000
stages_max = 5

[poll_rate]
kind = "classic"
rates = [125, 500, 1000]

[power]
battery = true
idle = true
low_battery = true

[keymap]
get = 0x8C
set = 0x0C
keys = [
  { id = 1, name = "LEFT_CLICK", default = "button 1" },
  { id = 2, name = "RIGHT_CLICK", default = "button 2" },
  { id = 3, name = "WHEEL_CLICK", default = "button 3" },
  { id = 4, name = "BACK", default = "button 4" },
  { id = 5, name = "FORWARD", default = "button 5" },
  { id = 9, name = "WHEEL_UP", default = "button 9" },
  { id = 10, name = "WHEEL_DOWN", default = "button 10" },
]
"#;

pub const DEATHADDER_ID: &str = "razer-deathadder-v3-pro";
pub const HUNTSMAN_ID: &str = "razer-huntsman-v3-pro-low-profile-tkl-8khz";

/// The experimental DeathAdder V3 Pro: the compiled-in file when there is one, else the contract's.
pub fn deathadder() -> DeviceDef {
    uncoil_core::device::builtin()
        .into_iter()
        .find(|d| d.id == DEATHADDER_ID)
        .unwrap_or_else(|| DeviceDef::from_toml_named("fake DeathAdder", DEATHADDER).expect("fake definition parses"))
}

/// Every definition `uncoild --fake` knows: the compiled-in ones plus the fake DeathAdder when no file
/// provides it.
pub fn fake_defs() -> Vec<std::sync::Arc<DeviceDef>> {
    let mut defs = uncoil_core::device::builtin();
    if !defs.iter().any(|d| d.id == DEATHADDER_ID) {
        defs.push(deathadder());
    }
    defs.into_iter().map(std::sync::Arc::new).collect()
}

/// The devices `uncoild --fake` emulates: BlackWidow, Basilisk, DeathAdder V3 Pro, and Huntsman V3 Pro LP TKL 8KHz.
pub fn connected_fakes(defs: &[std::sync::Arc<DeviceDef>]) -> Vec<std::sync::Arc<DeviceDef>> {
    defs.iter()
        .filter(|d| {
            matches!(
                d.id.as_str(),
                "razer-blackwidow-v4-pro-75" | "razer-basilisk-v3-pro" | DEATHADDER_ID | HUNTSMAN_ID
            )
        })
        .cloned()
        .collect()
}

/// The Razer device without a definition that `uncoild --fake` reports in `status` (a product id no device
/// file claims).
pub fn unknown_devices() -> Vec<uncoil_core::config::UnknownDevice> {
    vec![uncoil_core::config::UnknownDevice { product_id: 0x0FFE, interfaces: vec![0, 1, 2] }]
}

/// What `uncoild --fake` reports in `status.conflicts`: Razer Synapse running, so the app's notice can be
/// tried.
pub fn conflicts() -> Vec<uncoil_core::ipc::Conflict> {
    crate::conflicts::found(["RazerAppEngine.exe"], false)
}

/// Performance and power values the fake answers with.
struct Perf {
    dpi: Dpi,
    stages: DpiStages,
    poll_hz: u16,
    battery_raw: u8,
    charging: bool,
    idle_s: u16,
    low_battery_raw: u8,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub enum FakeWriteFail {
    BeforeSend,
    AfterSend,
    CorruptEcho,
}

/// Macro memory: what the two projects that worked out the format describe, blank writes included.
pub struct FakeMacros {
    pub max_id: u16,
    pub total: u32,
    pub free: u32,
    pub recyclable: u32,
    /// id -> (header, steps)
    pub stored: BTreeMap<u16, (Vec<u8>, Vec<u8>)>,
    /// Header and step writes still to acknowledge without storing anything.
    pub blank_writes: usize,
}

impl FakeMacros {
    fn new() -> FakeMacros {
        let steps = macros::parse_steps("tap LCTRL+C").expect("fake macro parses");
        let one = (macros::header([1; 16], "Copy", steps.len()), macros::encode(&steps));
        let used = macros::footprint(one.1.len());
        let total = 360 * 256;
        let stored = BTreeMap::from([(1, one)]);
        FakeMacros { max_id: 100, total, free: total - used, recyclable: 0, stored, blank_writes: 0 }
    }

    fn answer(&mut self, r: &Report) -> (Status, Vec<u8>) {
        let a = |i: usize| r.args.get(i).copied().unwrap_or(0);
        let be = |i: usize| u16::from_be_bytes([a(i), a(i + 1)]);
        let (id, fail) = (be(0), (Status::Fail, vec![]));
        match r.id {
            macros::GET_STORAGE => {
                let mut v = self.max_id.to_be_bytes().to_vec();
                for n in [self.total, self.free, self.recyclable] {
                    v.extend(n.to_be_bytes());
                }
                (Status::Ok, v)
            }
            macros::GET_COUNT => (Status::Ok, (self.stored.len() as u16).to_be_bytes().to_vec()),
            macros::GET_IDS => {
                let mut v = r.args[..2].to_vec();
                v.extend((self.stored.len() as u16).to_be_bytes());
                for i in self.stored.keys().skip(id as usize).take(macros::IDS_PER_READ) {
                    v.extend(i.to_be_bytes());
                }
                (Status::Ok, v)
            }
            macros::CREATE => {
                let size = u32::from_be_bytes([a(2), a(3), a(4), a(5)]) as usize;
                let need = macros::footprint(size);
                if id == 0 || id > self.max_id || self.stored.contains_key(&id) || need > self.free {
                    return fail;
                }
                self.free -= need;
                self.stored.insert(id, (vec![0xFF; macros::HEADER_LEN], vec![0xFF; size]));
                (Status::Ok, r.args.clone())
            }
            macros::DELETE => match self.stored.remove(&id) {
                Some((_, d)) => {
                    self.recyclable += macros::footprint(d.len());
                    (Status::Ok, r.args.clone())
                }
                None => fail,
            },
            macros::GET_SIZE | macros::GET_DATA | macros::SET_DATA | macros::GET_HEADER | macros::SET_HEADER => {
                let Some((header, data)) = self.stored.get_mut(&id) else { return fail };
                if r.id == macros::GET_SIZE {
                    let mut v = r.args.clone();
                    v.extend((data.len() as u32).to_be_bytes());
                    return (Status::Ok, v);
                }
                let steps = matches!(r.id, macros::GET_DATA | macros::SET_DATA);
                let (memory, at, first) = if steps { (data, be(4), 7) } else { (header, be(2), 6) };
                let (at, len) = (at as usize, r.size as usize - first);
                let Some(part) = memory.get_mut(at..at + len) else { return fail };
                if r.is_read_only() {
                    let mut v = r.args.clone();
                    v.resize(first, 0);
                    v.extend_from_slice(part);
                    return (Status::Ok, v);
                }
                if self.blank_writes > 0 {
                    self.blank_writes -= 1;
                } else {
                    part.copy_from_slice(&r.args[first..]);
                }
                (Status::Ok, r.args.clone())
            }
            _ => (Status::Unsupported, vec![]),
        }
    }
}

pub struct FakeDevice {
    keymap: Option<KeymapDef>,
    /// (profile, key, layer) -> (function id, data)
    keys: HashMap<(u8, u8, u8), (u8, Vec<u8>)>,
    /// (profile, key) -> raw actuation pair (when the file has `[actuation]`)
    actuation: HashMap<(u8, u8), ActuationThreshold>,
    profile_max: u8,
    profile_ids: Vec<u8>,
    active_profile: u8,
    echo_layer: bool,
    dial_mode: u8,
    oled_brightness: u8,
    regions: Vec<u8>,
    effects: Vec<u8>,
    dpi: bool,
    poll: Option<PollKind>,
    power: bool,
    perf: Perf,
    /// Scroll wheel: (mode, acceleration, smart reel) when the file has `scroll`.
    scroll: Option<[u8; 3]>,
    /// Firmware version `[major, minor]`.
    firmware: [u8; 2],
    /// Keyboards: `00/86` layout code and variant.
    keyboard_info: Option<[u8; 2]>,
    macros: Option<FakeMacros>,
    endpoint: UsbEndpoint,
    /// (class, id, args, transaction id as the real transport would send it)
    sent: Vec<(u8, u8, Vec<u8>, u8)>,
    /// A command that answers `fail` (tests of writes that stop part-way).
    fail: Option<(u8, u8)>,
    #[cfg(test)]
    write_fail: Option<(usize, FakeWriteFail)>,
    #[cfg(test)]
    once_writes: usize,
    #[cfg(test)]
    fail_next_get_after_writes: Option<usize>,
}

fn stages(list: &[u16], active: u8) -> DpiStages {
    DpiStages { active, list: list.iter().map(|&v| Dpi { x: v, y: v }).collect() }
}

impl FakeDevice {
    pub fn for_def(def: &DeviceDef) -> FakeDevice {
        let mut keys = HashMap::new();
        if let Some(km) = &def.keymap {
            for k in &km.keys {
                let f = k.default_function().unwrap_or(match k.id {
                    1..=5 => Function::MouseButton { button: k.id },
                    _ => Function::Off,
                });
                let (f, d) = f.encode();
                for layer in [0u8, 1] {
                    keys.insert((1, k.id, layer), (f, d.clone()));
                }
            }
        }
        let keyboard = def.id == "razer-blackwidow-v4-pro-75";
        let huntsman = def.id == HUNTSMAN_ID;
        let (profile_max, profile_ids, active_profile) =
            if huntsman { (6, vec![1, 2, 3, 4, 5, 6], 3) } else { (5, vec![1], 1) };
        let mut actuation_map = HashMap::new();
        if let Some(act) = &def.actuation {
            for &p in &profile_ids {
                for k in def.actuation_keys() {
                    let th = if huntsman && p == 2 {
                        if k.id == 127 {
                            ActuationThreshold { release_raw: 21294, press_raw: 24570 }
                        } else {
                            ActuationThreshold { release_raw: 22932, press_raw: 24570 }
                        }
                    } else if huntsman {
                        ActuationThreshold { release_raw: 18018, press_raw: 19656 }
                    } else {
                        let press_raw = actuation::tenths_to_raw(act.default_tenths);
                        ActuationThreshold { release_raw: press_raw - act.release_delta, press_raw }
                    };
                    actuation_map.insert((p, k.id), th);
                }
            }
        }
        let perf = if def.id == DEATHADDER_ID {
            Perf {
                dpi: Dpi { x: 800, y: 800 },
                stages: stages(&[400, 800, 1600], 2),
                poll_hz: 1000,
                battery_raw: 163, // 64 %
                charging: true,
                idle_s: 600,
                low_battery_raw: 0x26, // 15 %
            }
        } else {
            Perf {
                dpi: Dpi { x: 1600, y: 1600 },
                stages: stages(&[400, 800, 1600, 3200, 6400], 3),
                poll_hz: 1000,
                battery_raw: 199, // 78 %
                charging: false,
                idle_s: 300,
                low_battery_raw: 0x26, // 15 %
            }
        };
        // keep the made-up values inside what the device file allows
        let mut perf = perf;
        if let Some(d) = &def.dpi {
            perf.dpi = perf.dpi.clamp(d.min, d.max);
            perf.stages.list.truncate((d.stages_max as usize).max(1));
            perf.stages = perf.stages.clamp(d.min, d.max);
        }
        if let Some(p) = &def.poll_rate {
            if !p.rates.contains(&perf.poll_hz) {
                perf.poll_hz = p.rates.iter().copied().max().unwrap_or(perf.poll_hz);
            }
        }
        let mut dev = FakeDevice {
            keymap: def.keymap.clone(),
            keys,
            actuation: actuation_map,
            profile_max,
            profile_ids,
            active_profile,
            echo_layer: keyboard,
            dial_mode: 0,
            oled_brightness: 100,
            regions: if keyboard {
                vec![5, 25, 3, 6, 18]
            } else if def.id == "razer-naga-v3-pro" {
                vec![4, 25, 3, 1, 1, 1, 25, 3, 1, 1, 5, 25, 3, 1, 1]
            } else if def.has(Feature::Lighting) {
                if def.kind == Kind::Keyboard {
                    def.matrix
                        .as_ref()
                        .map(|m| vec![def.hw_effects.as_ref().map_or(5, |h| h.led), 25, 3, m.rows as u8, m.cols as u8])
                        .unwrap_or_default()
                } else {
                    vec![1, 25, 3, 1, 1, 4, 25, 3, 1, 1, 10, 25, 3, 1, 11]
                }
            } else {
                vec![]
            },
            effects: if keyboard || huntsman { (0..=9).collect() } else { vec![0, 1, 2, 3, 5, 8] },
            dpi: def.has(Feature::Dpi),
            poll: def.poll_rate.as_ref().filter(|_| def.has(Feature::PollRate)).map(|p| p.kind),
            power: def.has(Feature::Power),
            perf,
            // tactile, acceleration on, Smart Reel off
            scroll: def.has(Feature::Scroll).then_some([0, 1, 0]),
            firmware: if keyboard {
                [1, 3]
            } else if huntsman {
                [1, 1]
            } else if def.id == DEATHADDER_ID {
                [1, 2]
            } else {
                [1, 4]
            },
            // US layout, black
            keyboard_info: (keyboard || huntsman).then_some([1, 0x00]),
            macros: def.has(Feature::Macros).then(FakeMacros::new),
            endpoint: def.usb[0].clone(),
            sent: vec![],
            fail: None,
            #[cfg(test)]
            write_fail: None,
            #[cfg(test)]
            once_writes: 0,
            #[cfg(test)]
            fail_next_get_after_writes: None,
        };
        if keyboard {
            // Fn layer as the real keyboard reported it (Fn+P before uncoil wrote it: an empty key code)
            for (key, f, d) in [
                (26u8, 2u8, vec![0u8, 0]),
                (120, 17, vec![4]),
                (121, 17, vec![3]),
                (122, 17, vec![9]),
                (123, 17, vec![8]),
                (110, 17, vec![11]),
                (76, 17, vec![76]),
            ] {
                dev.keys.insert((1, key, 1), (f, d));
            }
        }
        dev
    }

    #[cfg(test)]
    pub fn keyboard() -> FakeDevice {
        FakeDevice::for_def(
            &uncoil_core::device::builtin().into_iter().find(|d| d.id == "razer-blackwidow-v4-pro-75").unwrap(),
        )
    }

    #[cfg(test)]
    pub fn set_key(&mut self, profile: u8, key: u8, layer: u8, f: u8, data: &[u8]) {
        self.keys.insert((profile, key, layer), (f, data.to_vec()));
    }

    #[cfg(test)]
    /// Make the DPI reply read `x`×`y` (e.g. 0×0 to fail the DPI check).
    pub fn set_dpi(&mut self, x: u16, y: u16) {
        self.perf.dpi = Dpi { x, y };
    }

    #[cfg(test)]
    pub fn macros(&mut self) -> &mut FakeMacros {
        self.macros.as_mut().expect("a device with macro memory")
    }

    #[cfg(test)]
    /// Make `class`/`id` answer `fail` from now on.
    pub fn fail_on(&mut self, class: u8, id: u8) {
        self.fail = Some((class, id));
    }

    #[cfg(test)]
    pub fn set_regions(&mut self, regions: Vec<u8>) {
        self.regions = regions;
    }

    #[cfg(test)]
    pub fn set_actuation(&mut self, profile: u8, key: u8, threshold: ActuationThreshold) {
        self.actuation.insert((profile, key), threshold);
    }

    #[cfg(test)]
    pub fn fail_write_after(&mut self, ok_writes: usize, kind: FakeWriteFail) {
        self.write_fail = Some((ok_writes, kind));
    }

    #[cfg(test)]
    pub fn fail_read_after_writes(&mut self, writes: usize) {
        self.fail_next_get_after_writes = Some(writes);
    }

    #[cfg(test)]
    /// Every report received: (class, id, args).
    pub fn sent(&self) -> Vec<(u8, u8, Vec<u8>)> {
        self.sent.iter().map(|(c, i, a, _)| (*c, *i, a.clone())).collect()
    }

    #[cfg(test)]
    /// Transaction id each report would have gone out with: (class, id, tid).
    pub fn sent_tids(&self) -> Vec<(u8, u8, u8)> {
        self.sent.iter().map(|(c, i, _, t)| (*c, *i, *t)).collect()
    }

    #[cfg(test)]
    /// Reports that would change onboard memory (setters outside lighting and device mode).
    pub fn writes(&self) -> Vec<(u8, u8, Vec<u8>)> {
        self.setters().into_iter().filter(|(c, id, _)| !(*c == 0x04 && *id == 0x05)).collect()
    }

    #[cfg(test)]
    /// Every setter except lighting and device mode, including a live (not stored) DPI change.
    pub fn setters(&self) -> Vec<(u8, u8, Vec<u8>)> {
        self.sent().into_iter().filter(|(c, id, _)| id & 0x80 == 0 && *c != 0x0F && (*c, *id) != (0x00, 0x04)).collect()
    }

    fn perf_answer(&mut self, r: &Report) -> Option<(Status, Vec<u8>)> {
        let a = |i: usize| r.args.get(i).copied().unwrap_or(0);
        let be = |v: u16| v.to_be_bytes();
        let p = &mut self.perf;
        Some(match (r.class, r.id) {
            (0x04, 0x85) if self.dpi => {
                let ([xh, xl], [yh, yl]) = (be(p.dpi.x), be(p.dpi.y));
                (Status::Ok, vec![a(0), xh, xl, yh, yl, 0, 0])
            }
            (0x04, 0x05) if self.dpi => {
                p.dpi = Dpi { x: u16::from_be_bytes([a(1), a(2)]), y: u16::from_be_bytes([a(3), a(4)]) };
                (Status::Ok, r.args.clone())
            }
            (0x04, 0x86) if self.dpi => {
                let mut v = vec![1, p.stages.active, p.stages.list.len() as u8];
                for (i, d) in p.stages.list.iter().enumerate() {
                    let ([xh, xl], [yh, yl]) = (be(d.x), be(d.y));
                    v.extend_from_slice(&[i as u8, xh, xl, yh, yl, 0, 0]);
                }
                (Status::Ok, v)
            }
            (0x04, 0x06) if self.dpi => {
                let n = a(2) as usize;
                let list = (0..n)
                    .map(|i| {
                        let o = 3 + i * 7;
                        Dpi { x: u16::from_be_bytes([a(o + 1), a(o + 2)]), y: u16::from_be_bytes([a(o + 3), a(o + 4)]) }
                    })
                    .collect();
                p.stages = DpiStages { active: a(1), list };
                (Status::Ok, r.args.clone())
            }
            (0x00, 0x85) if self.poll == Some(PollKind::Classic) => {
                (Status::Ok, vec![PollKind::Classic.code(p.poll_hz).unwrap_or(0)])
            }
            (0x00, 0x05) if self.poll == Some(PollKind::Classic) => match PollKind::Classic.hz(a(0)) {
                Some(hz) => {
                    p.poll_hz = hz;
                    (Status::Ok, r.args.clone())
                }
                None => (Status::Fail, vec![]),
            },
            (0x00, 0xC0) if self.poll == Some(PollKind::Hyperpolling) => {
                (Status::Ok, vec![0, PollKind::Hyperpolling.code(p.poll_hz).unwrap_or(0)])
            }
            (0x00, 0x40) if self.poll == Some(PollKind::Hyperpolling) => match PollKind::Hyperpolling.hz(a(1)) {
                Some(hz) => {
                    p.poll_hz = hz;
                    (Status::Ok, r.args.clone())
                }
                None => (Status::Fail, vec![]),
            },
            (0x07, 0x80) if self.power => (Status::Ok, vec![0, p.battery_raw]),
            (0x07, 0x84) if self.power => (Status::Ok, vec![0, p.charging as u8]),
            (0x07, 0x83) if self.power => (Status::Ok, be(p.idle_s).to_vec()),
            (0x07, 0x03) if self.power => {
                p.idle_s = u16::from_be_bytes([a(0), a(1)]);
                (Status::Ok, r.args.clone())
            }
            (0x07, 0x81) if self.power => (Status::Ok, vec![p.low_battery_raw]),
            (0x07, 0x01) if self.power => {
                p.low_battery_raw = a(0);
                (Status::Ok, r.args.clone())
            }
            _ => return None,
        })
    }

    fn scroll_answer(&mut self, r: &Report) -> Option<(Status, Vec<u8>)> {
        let s = self.scroll.as_mut()?;
        let i = match r.id & 0x7F {
            0x14 => 0,
            0x16 => 1,
            0x17 => 2,
            _ => return None,
        };
        if r.class != 0x02 {
            return None;
        }
        let a = |i: usize| r.args.get(i).copied().unwrap_or(0);
        if r.id & 0x80 == 0 {
            if a(1) > 1 {
                return Some((Status::Fail, vec![]));
            }
            s[i] = a(1);
        }
        Some((Status::Ok, vec![a(0), s[i]]))
    }

    fn answer(&mut self, r: &Report) -> (Status, Vec<u8>) {
        if let Some(ans) = self.perf_answer(r) {
            return ans;
        }
        if let Some(ans) = self.scroll_answer(r) {
            return ans;
        }
        if let (macros::CLASS, Some(m)) = (r.class, self.macros.as_mut()) {
            return m.answer(r);
        }
        let a = |i: usize| r.args.get(i).copied().unwrap_or(0);
        let km = self.keymap.as_ref();
        match (r.class, r.id) {
            (0x00, 0x04) => (Status::Ok, r.args.clone()),
            (0x0F, 0x02) if !self.regions.is_empty() => (Status::Ok, r.args.clone()),
            (0x00, 0x84) => (Status::Ok, vec![0, 0]),
            (0x00, 0x81) => (Status::Ok, self.firmware.to_vec()),
            (0x00, 0x86) if self.keyboard_info.is_some() => {
                (Status::Ok, self.keyboard_info.unwrap_or_default().to_vec())
            }
            (0x0F, 0x80) if !self.regions.is_empty() => (Status::Ok, self.regions.clone()),
            (0x0F, 0x81) if !self.regions.is_empty() => {
                let mut v = vec![a(0)];
                v.extend(&self.effects);
                (Status::Ok, v)
            }
            (0x02, id) if km.is_some_and(|k| k.get == id) => {
                let (p, key, layer) = (a(0), a(1), a(2));
                match self.keys.get(&(p, key, layer)) {
                    Some((f, d)) => {
                        let mut v = vec![p, key, if self.echo_layer { layer } else { 0 }, *f, d.len() as u8];
                        v.extend(d);
                        v.resize(10, 0);
                        (Status::Ok, v)
                    }
                    None => (Status::Fail, vec![]),
                }
            }
            (0x02, id) if km.is_some_and(|k| k.set == id) => {
                let (p, key, layer, f, len) = (a(0), a(1), a(2), a(3), a(4) as usize);
                if !self.keys.contains_key(&(p, key, layer)) || len > 5 {
                    return (Status::Fail, vec![]);
                }
                self.keys.insert((p, key, layer), (f, r.args[5..5 + len].to_vec()));
                (Status::Ok, r.args.clone())
            }
            (0x02, actuation::GET_V3) if !self.actuation.is_empty() => {
                #[cfg(test)]
                if self.fail_next_get_after_writes.is_some_and(|w| self.once_writes >= w) {
                    return (Status::Fail, vec![]);
                }
                if r.args.len() < 7 || (r.args.len() - 2) % 5 != 0 || r.args[0] != actuation::MODE_ACTUATION {
                    return (Status::Fail, vec![]);
                }
                let p = r.args[1];
                let count = (r.args.len() - 2) / 5;
                let mut out = vec![actuation::MODE_ACTUATION, p];
                for i in 0..count {
                    let key = r.args[2 + 5 * i];
                    let Some(th) = self.actuation.get(&(p, key)) else {
                        return (Status::Fail, vec![]);
                    };
                    let [rh, rl] = th.release_raw.to_be_bytes();
                    let [ph, pl] = th.press_raw.to_be_bytes();
                    out.extend_from_slice(&[key, rh, rl, ph, pl]);
                }
                (Status::Ok, out)
            }
            (0x02, actuation::SET_V3) if !self.actuation.is_empty() => {
                if r.args.len() < 7 || (r.args.len() - 2) % 5 != 0 || r.args[0] != actuation::MODE_ACTUATION {
                    return (Status::Fail, vec![]);
                }
                let p = r.args[1];
                let count = (r.args.len() - 2) / 5;
                let mut updates = Vec::with_capacity(count);
                for i in 0..count {
                    let off = 2 + 5 * i;
                    let key = r.args[off];
                    let release_raw = u16::from_be_bytes([r.args[off + 1], r.args[off + 2]]);
                    let press_raw = u16::from_be_bytes([r.args[off + 3], r.args[off + 4]]);
                    if !self.actuation.contains_key(&(p, key)) || release_raw == 0 || release_raw >= press_raw {
                        return (Status::Fail, vec![]);
                    }
                    updates.push(((p, key), ActuationThreshold { release_raw, press_raw }));
                }
                for (k, v) in updates {
                    self.actuation.insert(k, v);
                }
                (Status::Ok, r.args.clone())
            }
            (0x05, 0x8A) => (Status::Ok, vec![self.profile_max]),
            (0x05, 0x80) => (Status::Ok, vec![self.profile_ids.len() as u8]),
            (0x05, 0x81) => {
                let mut v = vec![self.profile_ids.len() as u8];
                v.extend_from_slice(&self.profile_ids);
                (Status::Ok, v)
            }
            (0x05, 0x84) => (Status::Ok, vec![self.active_profile]),
            (0x17, 0x80) if self.echo_layer => (Status::Ok, vec![a(0), self.dial_mode, 0, 0]),
            (0x17, 0x00) if self.echo_layer => {
                self.dial_mode = a(1);
                (Status::Ok, r.args.clone())
            }
            (0x17, 0x03) if self.echo_layer => {
                self.oled_brightness = a(0);
                (Status::Ok, r.args.clone())
            }
            (0x17, id) if self.echo_layer => match id {
                0x82 => (Status::Ok, vec![0, 1, 0, 0, 0, 0, 0]),
                0x83 => (Status::Ok, vec![self.oled_brightness]),
                0x84 | 0x86 => (Status::Ok, vec![1]),
                0x85 | 0x93 => (Status::Ok, vec![0]),
                0x8D => (Status::Ok, vec![0, 0]),
                0x92 => (Status::Ok, vec![20]),
                0x94 => (Status::Ok, vec![1; 6]),
                0x96 => (Status::Ok, vec![0, 0]),
                _ => (Status::Unsupported, vec![]),
            },
            _ => (Status::Unsupported, vec![]),
        }
    }
}

impl Transport for FakeDevice {
    fn query(&mut self, r: &Report) -> anyhow::Result<Reply> {
        let tid = self.endpoint.tid_for(r);
        self.sent.push((r.class, r.id, r.args.clone(), tid));
        let (status, args) = if self.fail == Some((r.class, r.id)) { (Status::Fail, vec![]) } else { self.answer(r) };
        let mut raw = [0u8; MAX_ARGS];
        raw[..args.len()].copy_from_slice(&args);
        Ok(Reply { status, transaction_id: tid, size: args.len() as u8, class: r.class, id: r.id, raw })
    }

    fn query_once(&mut self, r: &Report) -> Result<Reply, QueryOnceError> {
        #[cfg(test)]
        if (r.class, r.id) == (actuation::CLASS, actuation::SET_V3) {
            let idx = self.once_writes;
            if let Some((at, kind)) = self.write_fail {
                if idx == at {
                    match kind {
                        FakeWriteFail::BeforeSend => {
                            return Err(QueryOnceError::BeforeSend(anyhow::anyhow!("simulated lock busy")));
                        }
                        FakeWriteFail::AfterSend => {
                            self.once_writes += 1;
                            let tid = self.endpoint.tid_for(r);
                            self.sent.push((r.class, r.id, r.args.clone(), tid));
                            let _ = self.answer(r); // may have applied before failing ACK read
                            return Err(QueryOnceError::AfterSend(anyhow::anyhow!("simulated ACK read timeout")));
                        }
                        FakeWriteFail::CorruptEcho => {
                            self.once_writes += 1;
                            let mut rep = self.query(r).map_err(QueryOnceError::AfterSend)?;
                            rep.raw[rep.size.saturating_sub(1) as usize] ^= 0xFF;
                            return Ok(rep);
                        }
                    }
                }
            }
            self.once_writes += 1;
        }
        self.query(r).map_err(QueryOnceError::AfterSend)
    }
}
