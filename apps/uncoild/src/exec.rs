//! Runs control-pipe commands against one device. Generic over [`Transport`], so the same code drives the
//! real HID device (from its renderer thread, between frames) and the fake device used by tests.
//!
//! Every command that writes onboard memory is refused unless the request says `write: true`; when it runs,
//! the value is read before and after, the write is logged, and it is journalled
//! (`%LOCALAPPDATA%\uncoil\onboard-writes.jsonl`): a `pending` entry with the value from before goes in
//! before anything is sent, a `done` entry after the read-back, and a `failed` entry (with what was already
//! applied) when a write stops part-way or cannot be read back. `keymap.reset` restores what was there before
//! uncoil first touched a key.
//!
//! Every report sent while reading (gets, dumps, checks, probes) goes through `proto::query_read`, which
//! refuses anything but a "get" command.
//!
//! On experimental devices (and a supported device's `unverified` features) every write first passes the
//! feature's read-only check (`checks.rs`). On every mouse, a key map change that would leave no button
//! producing left click is refused (`left_click_guard`).

use crate::checks::Checks;
use crate::macros;
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use uncoil_core::device::{DeviceDef, Kind};
use uncoil_core::features::actuation::{self, ActuationDef, ActuationThreshold, KeyThreshold};
use uncoil_core::features::dial::{self, DialMode, DialState};
use uncoil_core::features::hw_effect::{self, HwEffect, Storage};
use uncoil_core::features::info::{self, DeviceDetails};
use uncoil_core::features::keymap::{self, Function, KeyDef, KeymapDef, Layer};
use uncoil_core::features::oled::{self, OledState};
use uncoil_core::features::performance::{self as perf, DpiStorage, PerformanceState};
use uncoil_core::features::power::{self, PowerState};
use uncoil_core::features::profile::{self, ProfileInfo};
use uncoil_core::features::scroll::{self, ScrollState, Setting};
use uncoil_core::features::Feature;
use uncoil_core::ipc::{
    self, coded, codes, ActuationDump, ActuationWriteResult, Command, EffectState, KeyActuation, KeyMapping,
    LightingProbe, PerformanceSetArgs, PowerSetArgs, Raw, ScrollSetArgs, WriteResult,
};
use uncoil_core::proto::{self, query_ok, query_read, DeviceMode, QueryOnceError, Report, Transport};

/// Keymap and dial commands retain their original profile range.
pub const MAX_PROFILES: u8 = 5;
/// Actuation also checks that the requested profile exists on the keyboard.
const MAX_ACTUATION_PROFILES: u8 = 6;

/// What the renderer must do with the lighting after a command.
#[derive(Debug, Clone, PartialEq)]
pub enum Lighting {
    Unchanged,
    /// A firmware effect is now showing: stop streaming frames.
    Hardware(HwEffect),
    /// Back to the software effect: frames resume (the custom-frame effect was re-sent).
    Software,
}

#[derive(Debug)]
pub struct Outcome {
    pub result: Raw,
    pub lighting: Lighting,
    /// Lines for uncoild.log (every onboard write is logged here).
    pub log: Vec<String>,
}

impl Outcome {
    pub(crate) fn value(result: Raw) -> Outcome {
        Outcome { result, lighting: Lighting::Unchanged, log: vec![] }
    }
}

/// Append-only record of onboard writes.
pub struct Journal {
    pub path: Option<PathBuf>,
}

/// Where an onboard write got to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum State {
    /// About to send; `after` is what was asked for.
    Pending,
    /// Sent and read back; `after` is what the device now holds. (Entries from before states existed.)
    #[default]
    Done,
    /// Stopped part-way, or sent but not read back; `after` says what was applied.
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct JournalEntry {
    pub t: u64,
    pub device: String,
    pub cmd: String,
    #[serde(default)]
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<Layer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    pub before: String,
    pub after: String,
}

impl JournalEntry {
    /// A `pending` entry for `cmd` on `def`; the fields the command does not use stay empty.
    pub fn new(def: &DeviceDef, cmd: &str) -> JournalEntry {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        JournalEntry {
            t,
            device: def.id.clone(),
            cmd: cmd.into(),
            state: State::Pending,
            profile: None,
            key: None,
            layer: None,
            batch_id: None,
            before: String::new(),
            after: String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ActuationBatchOutcome {
    #[serde(default)]
    applied: Vec<u8>,
    #[serde(default)]
    unchanged: Vec<u8>,
    #[serde(default)]
    unknown: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Default)]
struct ActuationOriginals {
    originals: HashMap<u8, ActuationThreshold>,
    ambiguous: HashSet<u8>,
}

fn parse_actuation_map(s: &str) -> BTreeMap<u8, ActuationThreshold> {
    let Ok(raw) = serde_json::from_str::<BTreeMap<String, [u16; 2]>>(s) else {
        return BTreeMap::new();
    };
    raw.into_iter()
        .filter_map(|(k, [release_raw, press_raw])| {
            k.parse::<u8>().ok().map(|id| (id, ActuationThreshold { release_raw, press_raw }))
        })
        .collect()
}

fn format_actuation_map(entries: &[KeyThreshold]) -> String {
    let map: BTreeMap<String, [u16; 2]> =
        entries.iter().map(|e| (e.key.to_string(), [e.threshold.release_raw, e.threshold.press_raw])).collect();
    serde_json::to_string(&map).unwrap_or_else(|_| "{}".into())
}

impl Journal {
    pub fn default_path() -> PathBuf {
        uncoil_core::config::Config::state_dir().join("onboard-writes.jsonl")
    }

    /// Append `e` with `state`. A journal that cannot be written is logged, not fatal.
    pub(crate) fn record(&self, e: &JournalEntry, state: State) {
        let Some(p) = &self.path else { return };
        let line = serde_json::to_string(&JournalEntry { state, ..e.clone() }).unwrap_or_default();
        let res = crate::winsec::open_user_file(p, true).and_then(|mut f| writeln!(f, "{line}"));
        if let Err(err) = res {
            crate::log::line(&format!("journal {} not written ({err}): {line}", p.display()));
        }
    }

    /// Append `e` with `state`, flush and `sync_all()`. Fails closed if the backup cannot be persisted.
    fn record_strict(&self, e: &JournalEntry, state: State) -> Result<()> {
        let Some(p) = &self.path else { return Ok(()) };
        let line =
            serde_json::to_string(&JournalEntry { state, ..e.clone() }).context("serialize actuation journal entry")?;
        let mut f = crate::winsec::open_user_file(p, true)
            .with_context(|| format!("open actuation journal {}", p.display()))?;
        writeln!(f, "{line}").with_context(|| format!("write actuation journal {}", p.display()))?;
        f.flush().with_context(|| format!("flush actuation journal {}", p.display()))?;
        f.sync_all().with_context(|| format!("sync actuation journal {}", p.display()))?;
        Ok(())
    }

    /// The mapping a key had before uncoil's first write to it, if uncoil ever wrote it.
    fn original(&self, device: &str, profile: u8, key: u8, layer: Layer) -> Option<String> {
        let f = std::fs::File::open(self.path.as_ref()?).ok()?;
        std::io::BufReader::new(f).lines().map_while(|l| l.ok()).find_map(|l| {
            let e: JournalEntry = serde_json::from_str(&l).ok()?;
            (e.device == device
                && e.cmd == "keymap"
                && e.profile == Some(profile)
                && e.key == Some(key)
                && e.layer == Some(layer))
            .then_some(e.before)
        })
    }

    /// Reconstruct restorable original raw `(release_raw, press_raw)` pairs for `(device, profile)`,
    /// pairing each `Pending` entry with its terminal record (`Done` / `Failed`) and flagging keys
    /// touched by orphaned `Pending` entries whose origin cannot be proven safely as `ambiguous`.
    fn actuation_originals(
        &self,
        device: &str,
        profile: u8,
        current: &HashMap<u8, ActuationThreshold>,
    ) -> ActuationOriginals {
        let mut out = ActuationOriginals::default();
        let Some(path) = self.path.as_ref() else { return out };
        let Ok(f) = std::fs::File::open(path) else { return out };
        let entries: Vec<JournalEntry> = std::io::BufReader::new(f)
            .lines()
            .map_while(|l| l.ok())
            .filter_map(|l| serde_json::from_str::<JournalEntry>(&l).ok())
            .filter(|e| e.device == device && e.cmd == "actuation" && e.profile == Some(profile))
            .collect();

        // Pair each Pending entry with its terminal Done/Failed entry.
        enum Pairing<'a> {
            Done,
            Failed(&'a JournalEntry),
            Orphan,
        }
        let mut pendings: Vec<(usize, &JournalEntry, BTreeMap<u8, ActuationThreshold>, Pairing<'_>)> = vec![];
        for (i, e) in entries.iter().enumerate() {
            if e.state != State::Pending {
                continue;
            }
            let before = parse_actuation_map(&e.before);
            let terminal = match &e.batch_id {
                Some(bid) => entries
                    .iter()
                    .skip(i + 1)
                    .find(|t| t.state != State::Pending && t.batch_id.as_deref() == Some(bid.as_str())),
                None => entries.get(i + 1).filter(|t| t.state != State::Pending),
            };
            let pairing = match terminal {
                Some(t) if t.state == State::Done => Pairing::Done,
                Some(t) => Pairing::Failed(t),
                None => Pairing::Orphan,
            };
            pendings.push((i, e, before, pairing));
        }

        // Keys touched by a paired write (Done, or Failed with applied/unknown; malformed JSON fails closed).
        let parse_outcome = |t: &JournalEntry| serde_json::from_str::<ActuationBatchOutcome>(&t.after);
        let touched_keys = |before: &BTreeMap<u8, ActuationThreshold>, pairing: &Pairing<'_>| -> HashSet<u8> {
            match pairing {
                Pairing::Done => before.keys().copied().collect(),
                Pairing::Failed(t) => match parse_outcome(t) {
                    Ok(parsed) => parsed.applied.into_iter().chain(parsed.unknown).collect(),
                    Err(_) => before.keys().copied().collect(),
                },
                Pairing::Orphan => HashSet::new(),
            }
        };

        let paired_touches: Vec<HashSet<u8>> =
            pendings.iter().map(|(_, _, before, pairing)| touched_keys(before, pairing)).collect();

        for (p_idx, (_, _, before, pairing)) in pendings.iter().enumerate() {
            match pairing {
                Pairing::Done => {
                    for &k in &paired_touches[p_idx] {
                        if !out.ambiguous.contains(&k) {
                            if let Some(&orig) = before.get(&k) {
                                out.originals.entry(k).or_insert(orig);
                            }
                        }
                    }
                }
                Pairing::Failed(t) => match parse_outcome(t) {
                    Ok(parsed) => {
                        for k in parsed.applied.into_iter().chain(parsed.unknown) {
                            if !out.ambiguous.contains(&k) {
                                if let Some(&orig) = before.get(&k) {
                                    out.originals.entry(k).or_insert(orig);
                                }
                            }
                        }
                    }
                    Err(_) => {
                        for &k in before.keys() {
                            if !out.originals.contains_key(&k) {
                                out.ambiguous.insert(k);
                            }
                        }
                    }
                },
                Pairing::Orphan => {
                    for (&k, &orig) in before {
                        if out.originals.contains_key(&k) {
                            // An earlier paired write already proved the pre-uncoil original.
                            continue;
                        }
                        let later_touched = paired_touches[p_idx + 1..].iter().any(|s| s.contains(&k));
                        if !later_touched && current.get(&k) == Some(&orig) {
                            // Unchanged and never written afterwards: treat crash-before-send as harmless.
                            continue;
                        }
                        // Cannot tell whether crash happened before or after HID delivery.
                        out.ambiguous.insert(k);
                    }
                }
            }
        }
        out
    }
}

fn not_supported(def: &DeviceDef, what: &str) -> anyhow::Error {
    coded(codes::NOT_SUPPORTED, format!("{} does not support {what}", def.name))
}

/// The onboard profile a command names, if it names one.
fn profile_of(cmd: &Command) -> Option<u8> {
    match cmd {
        Command::KeymapGet(a) => Some(a.profile),
        Command::KeymapSet(a) => Some(a.profile),
        Command::KeymapReset(a) => Some(a.profile),
        Command::KeymapDump(a) => Some(a.profile),
        Command::DialGet(a) => Some(a.profile),
        Command::DialSet(a) => Some(a.profile),
        Command::ActuationDump(a) => a.profile,
        Command::ActuationGet(a) => a.profile,
        Command::ActuationSet(a) => Some(a.profile),
        Command::ActuationReset(a) => Some(a.profile),
        _ => None,
    }
}

/// Run one device-level command. `checks` is the device's check cache for this connection.
pub fn run(
    t: &mut dyn Transport,
    def: &DeviceDef,
    tid: u8,
    cmd: &Command,
    journal: &Journal,
    checks: &mut Checks,
) -> Result<Outcome> {
    let policy = cmd.policy(def);
    if let Some(what) = policy.unsupported(def) {
        return Err(not_supported(def, &what));
    }
    if policy.needs_write && !cmd.write_confirmed() {
        bail!("this writes {}'s onboard memory; repeat with write=true (CLI: --write)", def.name);
    }
    if let Some(p) = profile_of(cmd) {
        let max = match cmd {
            Command::ActuationGet(_)
            | Command::ActuationDump(_)
            | Command::ActuationSet(_)
            | Command::ActuationReset(_) => MAX_ACTUATION_PROFILES,
            _ => MAX_PROFILES,
        };
        if !(1..=max).contains(&p) {
            bail!("profile {p} does not exist (profiles are 1 to {max})");
        }
    }
    for f in policy.gated {
        checks.require(t, def, tid, f)?;
    }
    match cmd {
        Command::KeymapGet(a) => {
            let at = key_of(def, &a.key, a.layer, a.profile)?;
            Ok(Outcome::value(ipc::raw(&read_key(t, tid, at)?)))
        }
        Command::KeymapDump(a) => {
            let km = keymap_of(def)?;
            check_layer(km, a.layer)?;
            let rows: Vec<KeyMapping> = km
                .keys
                .iter()
                .map(|key| read_key(t, tid, KeyAt { km, key, profile: a.profile, layer: a.layer }))
                .collect::<Result<_>>()?;
            Ok(Outcome::value(ipc::raw(&rows)))
        }
        Command::KeymapSet(a) => {
            let at = key_of(def, &a.key, a.layer, a.profile)?;
            write_key(t, tid, def, at, &a.function, journal, cmd.name())
        }
        Command::KeymapReset(a) => {
            let at = key_of(def, &a.key, a.layer, a.profile)?;
            let target = match journal.original(&def.id, a.profile, at.key.id, a.layer) {
                Some(spec) => Function::parse_spec(&spec).with_context(|| format!("journal entry `{spec}`"))?,
                None if a.layer == Layer::Hypershift => {
                    bail!(
                        "no recorded original for {} on the hypershift layer (factory defaults only exist for the normal layer)",
                        at.key.name
                    );
                }
                None => at.key.default_function().ok_or_else(|| {
                    anyhow!("no recorded original and no default for {} in the device definition", at.key.name)
                })?,
            };
            write_key(t, tid, def, at, &target, journal, cmd.name())
        }
        Command::ProfileList => {
            let max = profile::parse_byte_checked(&query_read(t, &profile::get_max(tid))?)
                .ok_or_else(|| anyhow!("max profiles reply declared 0 bytes"))?;
            let count = profile::parse_byte_checked(&query_read(t, &profile::get_count(tid))?)
                .ok_or_else(|| anyhow!("profile count reply declared 0 bytes"))?;
            let ids = profile::parse_ids(&query_read(t, &profile::get_ids(tid))?);
            let active = query_read(t, &profile::get_active(tid)).ok().and_then(|r| profile::parse_byte_checked(&r));
            Ok(Outcome::value(ipc::raw(&ProfileInfo { max, count, ids, active })))
        }
        Command::DialGet(a) => Ok(Outcome::value(ipc::raw(&dial::parse_state(
            &query_read(t, &dial::get_active_mode(tid, a.profile))?,
            a.profile,
        )?))),
        Command::DialSet(a) => {
            let enabled = a.enabled.clone().unwrap_or_else(|| DialMode::DEFAULT_ENABLED.to_vec());
            let report = dial::set_active_mode(tid, a.profile, a.mode, &enabled)?;
            let read = |t: &mut dyn Transport| -> Result<DialState> {
                dial::parse_state(&query_read(t, &dial::get_active_mode(tid, a.profile))?, a.profile)
            };
            let mut entry = JournalEntry::new(def, "dial");
            entry.profile = Some(a.profile);
            let w = OnboardWrite {
                entry,
                requested: Some(a.mode.name().into()),
                tag: "",
                read: &read,
                wants: &|s: &DialState| s.mode == Some(a.mode),
                show: &|s: &DialState| name_of_mode(s.mode_id),
            };
            let label = format!("dial mode {}", a.mode.name());
            verified_write(
                t,
                journal,
                w,
                |_, _| Ok(vec![(label, vec![report])]),
                |b, af, _| {
                    format!(
                        "dial mode profile {} {} -> {}",
                        a.profile,
                        name_of_mode(b.mode_id),
                        name_of_mode(af.mode_id)
                    )
                },
            )
        }
        Command::OledGet => Ok(Outcome::value(ipc::raw(&read_oled(t, tid)?))),
        Command::OledSet(a) => {
            let pct = a.brightness.ok_or_else(|| anyhow!("nothing to set (supported: brightness)"))?.min(100);
            let read = |t: &mut dyn Transport| -> Result<u8> {
                oled::parse_brightness(&query_read(t, &oled::get(tid, oled::BRIGHTNESS))?)
            };
            let w = OnboardWrite {
                entry: JournalEntry::new(def, "oled.brightness"),
                requested: Some(pct.to_string()),
                tag: "",
                read: &read,
                wants: &|v: &u8| *v == pct,
                show: &|v: &u8| v.to_string(),
            };
            let step = (format!("OLED brightness {pct}%"), vec![oled::set_brightness(tid, pct)]);
            verified_write(t, journal, w, |_, _| Ok(vec![step]), |b, af, _| format!("OLED brightness {b}% -> {af}%"))
        }
        Command::EffectHw(a) => {
            let hw = def.hw_effects.as_ref().ok_or_else(|| anyhow!("{} has no firmware effects", def.name))?;
            if !hw.effects.iter().any(|e| e == a.effect.name()) {
                bail!("{} does not run the {} effect (it runs: {})", def.name, a.effect.name(), hw.effects.join(", "));
            }
            let report = a.effect.report(tid, a.storage, hw.led)?;
            let mut log = vec![];
            if a.storage == Storage::Onboard {
                // the device has no getter for its saved effect, so there is no before-state to record
                let after = serde_json::to_string(&a.effect).unwrap_or_default();
                let e = JournalEntry { after, ..JournalEntry::new(def, "effect") };
                journal.record(&e, State::Pending);
                if let Err(err) = query_ok(t, &report) {
                    let after = format!("{}; failed: {err:#}", e.after);
                    journal.record(&JournalEntry { after, ..e }, State::Failed);
                    return Err(err);
                }
                journal.record(&e, State::Done);
                log.push(format!("ONBOARD WRITE {}: firmware effect {} saved to the device", def.id, a.effect.name()));
            } else {
                query_ok(t, &report)?;
            }
            Ok(Outcome {
                result: ipc::raw(&EffectState { effect: Some(a.effect.clone()), storage: a.storage }),
                lighting: Lighting::Hardware(a.effect.clone()),
                log,
            })
        }
        Command::EffectSoftware => {
            query_ok(t, &proto::set_device_mode(tid, DeviceMode::Normal))?;
            query_ok(t, &proto::effect_custom_frame(tid))?;
            Ok(Outcome {
                result: ipc::raw(&EffectState { effect: None, storage: Storage::Session }),
                lighting: Lighting::Software,
                log: vec![],
            })
        }
        Command::CheckRun => Ok(Outcome::value(ipc::raw(&checks.run_all(t, def, tid)))),
        Command::PerformanceGet => Ok(Outcome::value(ipc::raw(&read_performance(t, def, tid)))),
        Command::PerformanceSet(a) => set_performance(t, def, tid, a, journal),
        Command::PowerGet => Ok(Outcome::value(ipc::raw(&read_power(t, def, tid)))),
        Command::PowerSet(a) => set_power(t, def, tid, a, journal),
        Command::ScrollGet => Ok(Outcome::value(ipc::raw(&read_scroll(t, def, tid)))),
        Command::ScrollSet(a) => set_scroll(t, def, tid, a, journal),
        Command::ActuationDump(a) => actuation_dump(t, def, tid, a.profile, journal),
        Command::ActuationGet(a) => actuation_get(t, def, tid, &a.key, a.profile, journal),
        Command::ActuationSet(a) => {
            actuation_write(t, def, tid, a.profile, a.all, &a.keys, Some(a.tenths), journal, cmd.name())
        }
        Command::ActuationReset(a) => {
            actuation_write(t, def, tid, a.profile, a.all, &a.keys, None, journal, cmd.name())
        }
        Command::MacroList => macros::list(t, tid),
        Command::MacroGet(a) => macros::get(t, tid, a.id),
        Command::MacroCreate(a) => macros::create(t, def, tid, a, journal),
        Command::MacroReplace(a) => macros::replace(t, def, tid, a, journal),
        Command::MacroDelete(a) => macros::delete(t, def, tid, a, journal),
        Command::InfoGet => {
            if checks.details.is_none() {
                let d = read_details(t, def, tid);
                // Only cache once firmware and (on keyboards) layout/variant succeeded, so transient 00/86 failures retry.
                let complete = d.firmware.is_some()
                    && (def.kind != Kind::Keyboard || d.layout_code.is_some() || d.variant.is_some());
                if complete {
                    checks.details = Some(d.clone());
                }
                return Ok(Outcome::value(ipc::raw(&d)));
            }
            Ok(Outcome::value(ipc::raw(&checks.details)))
        }
        Command::Status | Command::Devices | Command::Capabilities(_) | Command::Programs => {
            bail!("{:?} is answered by the daemon", cmd)
        }
    }
}

/// Everything readable about DPI and poll rate; `None` where the device lacks it or did not answer.
fn read_performance(t: &mut dyn Transport, def: &DeviceDef, tid: u8) -> PerformanceState {
    read_performance_for(t, def, tid, false, false, false).expect("best-effort read never fails")
}

/// Read performance fields; propagate errors for any field flagged as required.
fn read_performance_for(
    t: &mut dyn Transport,
    def: &DeviceDef,
    tid: u8,
    need_dpi: bool,
    need_stages: bool,
    need_poll: bool,
) -> Result<PerformanceState> {
    let mut s = PerformanceState::default();
    if let (true, Some(d)) = (def.has(Feature::Dpi), &def.dpi) {
        let dpi_res = query_read(t, &perf::get_dpi(tid, d.storage)).and_then(|r| perf::parse_dpi(&r));
        s.dpi = if need_dpi { Some(dpi_res?) } else { dpi_res.ok() };
        s.dpi_min = Some(d.min);
        s.dpi_max = Some(d.max);
        s.stages_max = d.stages_max;
        if d.stages_max > 0 {
            let st_res = query_read(t, &perf::get_stages(tid)).and_then(|r| perf::parse_stages(&r));
            s.stages = if need_stages { Some(st_res?) } else { st_res.ok() };
        }
    }
    if let (true, Some(p)) = (def.has(Feature::PollRate), &def.poll_rate) {
        let poll_res = query_read(t, &perf::get_poll(tid, p.kind)).and_then(|r| perf::parse_poll(&r, p.kind));
        s.poll_hz = if need_poll { Some(poll_res?) } else { poll_res.ok() };
        s.poll_rates = p.rates.clone();
    }
    Ok(s)
}

fn set_performance(
    t: &mut dyn Transport,
    def: &DeviceDef,
    tid: u8,
    a: &PerformanceSetArgs,
    journal: &Journal,
) -> Result<Outcome> {
    if a.dpi.is_none() && a.stages.is_none() && a.poll_hz.is_none() {
        bail!("nothing to set (dpi, stages, poll_hz)");
    }
    // targets, clamped to what the device file allows
    let dpi_def = def.dpi.as_ref();
    let dpi = match (a.dpi, dpi_def) {
        (Some(d), Some(dd)) => Some(d.clamp(dd.min, dd.max)),
        _ => None,
    };
    let stages = match (&a.stages, dpi_def) {
        (Some(s), Some(dd)) => {
            if s.list.len() > dd.stages_max as usize {
                bail!("{} keeps at most {} DPI stages, not {}", def.name, dd.stages_max, s.list.len());
            }
            let s = s.clamp(dd.min, dd.max);
            perf::set_stages(tid, &s)?; // validates count and active stage
            Some(s)
        }
        _ => None,
    };
    let poll = match (a.poll_hz, def.poll_rate.as_ref()) {
        (Some(hz), Some(p)) => {
            if !p.rates.contains(&hz) {
                let rates: Vec<String> = p.rates.iter().map(u16::to_string).collect();
                bail!("{} runs at {} Hz, not {hz} Hz", def.name, rates.join(", "));
            }
            Some((hz, p))
        }
        _ => None,
    };
    let dpi_report = |d| perf::set_dpi(tid, dpi_def.map_or(DpiStorage::Nostore, |x| x.storage), d);

    // DPI alone: live, like pressing the DPI button (unless the device stores it)
    let stored_dpi = dpi_def.is_some_and(|d| d.storage == DpiStorage::Varstore);
    if stages.is_none() && poll.is_none() && !stored_dpi {
        if let Some(d) = dpi {
            query_ok(t, &dpi_report(d))?;
        }
        return Ok(Outcome::value(ipc::raw(&read_performance_for(t, def, tid, dpi.is_some(), false, false)?)));
    }

    let read = |t: &mut dyn Transport| -> Result<PerformanceState> {
        read_performance_for(t, def, tid, dpi.is_some(), stages.is_some(), poll.is_some())
    };
    let wants = |s: &PerformanceState| {
        dpi.is_none_or(|d| s.dpi == Some(d))
            && stages.as_ref().is_none_or(|x| s.stages.as_ref() == Some(x))
            && poll.is_none_or(|(hz, _)| s.poll_hz == Some(hz))
    };
    let w = OnboardWrite {
        entry: JournalEntry::new(def, "performance"),
        requested: None,
        tag: "",
        read: &read,
        wants: &wants,
        show: &|s: &PerformanceState| serde_json::to_string(s).unwrap_or_default(),
    };
    let steps = |_: &mut dyn Transport, before: &PerformanceState| -> Result<Vec<Step>> {
        let mut steps: Vec<Step> = vec![];
        if let Some(d) = dpi {
            steps.push((format!("DPI {d}"), vec![dpi_report(d)]));
        }
        if let Some(s) = &stages {
            let l: Vec<String> = s.list.iter().map(|d| d.to_string()).collect();
            steps.push((format!("DPI stages [{}] active {}", l.join(", "), s.active), vec![perf::set_stages(tid, s)?]));
        }
        if let Some((hz, p)) = poll {
            let from = before.poll_hz.map_or("?".into(), |h| h.to_string());
            steps.push((format!("poll rate {from} -> {hz} Hz"), perf::set_poll(tid, p.kind, hz, p.set_twice)?));
        }
        Ok(steps)
    };
    verified_write(t, journal, w, steps, |_, _, labels| labels.join(", "))
}

fn read_power(t: &mut dyn Transport, def: &DeviceDef, tid: u8) -> PowerState {
    read_power_for(t, def, tid, false, false).expect("best-effort read never fails")
}

/// Read power fields; propagate errors for any field flagged as required.
fn read_power_for(
    t: &mut dyn Transport,
    def: &DeviceDef,
    tid: u8,
    need_idle: bool,
    need_low_battery: bool,
) -> Result<PowerState> {
    let mut s = PowerState::default();
    let Some(p) = &def.power else { return Ok(s) };
    if p.battery {
        s.battery_pct = query_read(t, &power::get_battery(tid)).ok().map(|r| power::parse_battery(&r));
        s.charging = query_read(t, &power::get_charging(tid)).and_then(|r| power::parse_charging(&r)).ok();
    }
    if p.idle {
        let idle_res = query_read(t, &power::get_idle(tid)).and_then(|r| power::parse_idle(&r));
        s.idle_s = if need_idle { Some(idle_res?) } else { idle_res.ok() };
        s.idle_range = Some((power::IDLE_MIN, power::IDLE_MAX));
    }
    if p.low_battery {
        let low_res = query_read(t, &power::get_low_battery(tid)).and_then(|r| power::parse_low_battery(&r));
        s.low_battery_pct =
            if need_low_battery { Some(power::raw_to_pct(low_res?)) } else { low_res.ok().map(power::raw_to_pct) };
        s.low_battery_range = Some(power::low_battery_range_pct());
    }
    Ok(s)
}

fn set_power(t: &mut dyn Transport, def: &DeviceDef, tid: u8, a: &PowerSetArgs, journal: &Journal) -> Result<Outcome> {
    let p = def.power.clone().unwrap_or_default();
    if a.idle_s.is_none() && a.low_battery_pct.is_none() {
        bail!("nothing to set (idle_s, low_battery_pct)");
    }
    if a.idle_s.is_some() && !p.idle {
        return Err(not_supported(def, "a sleep timer"));
    }
    if a.low_battery_pct.is_some() && !p.low_battery {
        return Err(not_supported(def, "a low-battery threshold"));
    }
    let idle = a.idle_s.map(|s| s.clamp(power::IDLE_MIN, power::IDLE_MAX));
    let low_raw =
        a.low_battery_pct.map(|pct| power::pct_to_raw(pct).clamp(power::LOW_BATTERY_MIN, power::LOW_BATTERY_MAX));
    let wants = |s: &PowerState| {
        idle.is_none_or(|v| s.idle_s == Some(v))
            && low_raw.is_none_or(|r| s.low_battery_pct == Some(power::raw_to_pct(r)))
    };
    let read = |t: &mut dyn Transport| -> Result<PowerState> {
        read_power_for(t, def, tid, idle.is_some(), low_raw.is_some())
    };
    let w = OnboardWrite {
        entry: JournalEntry::new(def, "power"),
        requested: None,
        tag: "",
        read: &read,
        wants: &wants,
        show: &|s: &PowerState| serde_json::to_string(s).unwrap_or_default(),
    };
    let steps = |_: &mut dyn Transport, before: &PowerState| -> Result<Vec<Step>> {
        let opt = |v: Option<u16>| v.map_or("?".to_string(), |x| x.to_string());
        let mut steps: Vec<Step> = vec![];
        if let Some(v) = idle {
            steps.push((format!("sleep after {} -> {v} s", opt(before.idle_s)), vec![power::set_idle(tid, v)]));
        }
        if let Some(r) = low_raw {
            let pct = power::raw_to_pct(r);
            let label = format!("low battery {}% -> {pct}%", opt(before.low_battery_pct.map(u16::from)));
            steps.push((label, vec![power::set_low_battery(tid, r)]));
        }
        Ok(steps)
    };
    verified_write(t, journal, w, steps, |_, _, labels| labels.join(", "))
}

/// The scroll wheel settings the device file enables; `None` where it lacks one or did not answer.
fn read_scroll(t: &mut dyn Transport, def: &DeviceDef, tid: u8) -> ScrollState {
    read_scroll_for(t, def, tid, &[]).expect("best-effort read never fails")
}

/// Read scroll wheel settings; propagate errors for any setting listed in `required`.
fn read_scroll_for(t: &mut dyn Transport, def: &DeviceDef, tid: u8, required: &[Setting]) -> Result<ScrollState> {
    let mut s = ScrollState::default();
    let Some(d) = &def.scroll else { return Ok(s) };
    for setting in Setting::ALL.into_iter().filter(|x| d.has(*x)) {
        let res = query_read(t, &scroll::get_for(tid, setting, d.v2_mode))
            .and_then(|r| scroll::parse_for(&r, setting, d.v2_mode));
        if required.contains(&setting) {
            s.apply(setting, res?);
        } else if let Ok(v) = res {
            s.apply(setting, v);
        }
    }
    Ok(s)
}

fn set_scroll(
    t: &mut dyn Transport,
    def: &DeviceDef,
    tid: u8,
    a: &ScrollSetArgs,
    journal: &Journal,
) -> Result<Outcome> {
    let d = def.scroll.clone().unwrap_or_default();
    if a.mode == Some(scroll::ScrollMode::PrecisionTactile) && !d.v2_mode {
        return Err(not_supported(def, "precision tactile scroll mode"));
    }
    let wanted: Vec<(Setting, u8)> = [
        (Setting::Mode, a.mode.map(|m| m.byte())),
        (Setting::Acceleration, a.acceleration.map(u8::from)),
        (Setting::SmartReel, a.smart_reel.map(u8::from)),
    ]
    .into_iter()
    .filter_map(|(s, v)| Some((s, v?)))
    .collect();
    if wanted.is_empty() {
        bail!("nothing to set (mode, acceleration, smart_reel)");
    }
    if let Some((s, _)) = wanted.iter().find(|(s, _)| !d.has(*s)) {
        return Err(not_supported(def, s.name()));
    }
    let required: Vec<Setting> = wanted.iter().map(|(s, _)| *s).collect();
    let read = |t: &mut dyn Transport| -> Result<ScrollState> { read_scroll_for(t, def, tid, &required) };
    let wants = |s: &ScrollState| wanted.iter().all(|(setting, v)| s.byte(*setting) == Some(*v));
    let w = OnboardWrite {
        entry: JournalEntry::new(def, "scroll"),
        requested: None,
        tag: "",
        read: &read,
        wants: &wants,
        show: &|s: &ScrollState| serde_json::to_string(s).unwrap_or_default(),
    };
    let steps = |_: &mut dyn Transport, before: &ScrollState| -> Result<Vec<Step>> {
        Ok(wanted
            .iter()
            .filter(|(s, v)| before.byte(*s) != Some(*v))
            .map(|&(s, v)| {
                let mut after = before.clone();
                after.apply(s, v);
                (
                    format!("{} {} -> {}", s.name(), before.words(s), after.words(s)),
                    vec![scroll::set_for(tid, s, v, d.v2_mode)],
                )
            })
            .collect())
    };
    verified_write(t, journal, w, steps, |_, _, labels| labels.join(", "))
}

/// Firmware version (every device) and, on keyboards, layout and colour variant. Never the serial number.
fn read_details(t: &mut dyn Transport, def: &DeviceDef, tid: u8) -> DeviceDetails {
    let mut d = DeviceDetails {
        firmware: query_read(t, &info::get_firmware(tid)).ok().and_then(|r| info::parse_firmware(&r)),
        ..Default::default()
    };
    if def.kind == Kind::Keyboard {
        if let Ok(r) = query_read(t, &info::get_keyboard_info(tid)) {
            d.apply_keyboard_info(&r);
        }
    }
    d
}

/// One labelled part of an onboard write: its reports, sent in order.
type Step = (String, Vec<Report>);

/// One onboard write for [`verified_write`]: how to read the value, when it is what was asked for, and how
/// the journal shows it.
struct OnboardWrite<'a, T> {
    /// Device, command and (for keys) profile, key and layer; `before` and `after` are filled in.
    entry: JournalEntry,
    /// What the `pending` entry records as asked for; `None`: the labels of the steps.
    requested: Option<String>,
    /// Goes right after the device id in the log line (`" (keymap.set)"`).
    tag: &'a str,
    read: &'a dyn Fn(&mut dyn Transport) -> Result<T>,
    wants: &'a dyn Fn(&T) -> bool,
    show: &'a dyn Fn(&T) -> String,
}

/// Every onboard write goes through here: read the value; if the device already holds what was asked for,
/// send nothing; else build the steps (`steps` may still refuse, as the left-click guard does), journal
/// `pending` with the value from before, send each step (one that fails journals `failed` with what was
/// already applied), read back, journal `done` with what the device now holds, and log `ONBOARD WRITE …`
/// (`describe` gives the middle of that line).
fn verified_write<T: Serialize + Clone>(
    t: &mut dyn Transport,
    journal: &Journal,
    w: OnboardWrite<T>,
    steps: impl FnOnce(&mut dyn Transport, &T) -> Result<Vec<Step>>,
    describe: impl FnOnce(&T, &T, &[String]) -> String,
) -> Result<Outcome> {
    let before = (w.read)(t)?;
    if (w.wants)(&before) {
        let r = WriteResult { after: before.clone(), before, verified: true, unchanged: true };
        return Ok(Outcome::value(ipc::raw(&r)));
    }
    let steps = steps(t, &before)?;
    let entry = JournalEntry { before: (w.show)(&before), ..w.entry };
    let labels = send_journalled(t, journal, &entry, w.requested, &steps)?;
    let after = match (w.read)(t) {
        Ok(a) => a,
        Err(e) => {
            // sent, but not read back: the journal says so rather than staying `pending`
            let after = format!("applied: {}; read back failed: {e:#}", labels.join(", "));
            journal.record(&JournalEntry { after, ..entry }, State::Failed);
            return Err(e);
        }
    };
    let verified = (w.wants)(&after);
    let line = format!(
        "ONBOARD WRITE {}{}: {} (verified {verified})",
        entry.device,
        w.tag,
        describe(&before, &after, &labels)
    );
    journal.record(&JournalEntry { after: (w.show)(&after), ..entry }, State::Done);
    Ok(Outcome {
        result: ipc::raw(&WriteResult { before, after, verified, unchanged: false }),
        lighting: Lighting::Unchanged,
        log: vec![line],
    })
}

/// The part of [`verified_write`] that is the same for every value type (kept out of the generic function,
/// so it is compiled once): journal `pending`, send each step, and on a failed report journal `failed` with
/// what was already applied. Returns the step labels.
fn send_journalled(
    t: &mut dyn Transport,
    journal: &Journal,
    entry: &JournalEntry,
    requested: Option<String>,
    steps: &[Step],
) -> Result<Vec<String>> {
    let labels: Vec<String> = steps.iter().map(|(l, _)| l.clone()).collect();
    let requested = requested.unwrap_or_else(|| format!("requested: {}", labels.join(", ")));
    journal.record(&JournalEntry { after: requested, ..entry.clone() }, State::Pending);
    let mut applied: Vec<&str> = vec![];
    for (label, reports) in steps {
        for r in reports {
            if let Err(e) = query_ok(t, r) {
                let done = if applied.is_empty() { "nothing".to_string() } else { applied.join(", ") };
                let after = format!("applied: {done}; failed at {label}: {e:#}");
                journal.record(&JournalEntry { after, ..entry.clone() }, State::Failed);
                // one step: its own error says it all
                return Err(if steps.len() > 1 {
                    e.context(format!("{label} failed (already applied: {done})"))
                } else {
                    e
                });
            }
        }
        applied.push(label);
    }
    Ok(labels)
}

fn actuation_of(def: &DeviceDef) -> Result<&ActuationDef> {
    def.actuation.as_ref().ok_or_else(|| not_supported(def, "actuation"))
}

fn read_profile_context(t: &mut dyn Transport, tid: u8) -> Result<(Vec<u8>, Option<u8>)> {
    let ids = profile::parse_ids(&query_read(t, &profile::get_ids(tid))?);
    if ids.is_empty() {
        bail!("profile list (05/81) returned no profiles");
    }
    let active = query_read(t, &profile::get_active(tid))
        .ok()
        .and_then(|r| profile::parse_byte_checked(&r))
        .filter(|a| ids.contains(a));
    Ok((ids, active))
}

fn read_thresholds_batched(
    t: &mut dyn Transport,
    tid: u8,
    profile: u8,
    key_ids: &[u8],
) -> Result<HashMap<u8, ActuationThreshold>> {
    let mut out = HashMap::with_capacity(key_ids.len());
    for batch in key_ids.chunks(actuation::MAX_BATCH) {
        let reply = query_read(t, &actuation::get_v3(tid, profile, batch)?)?;
        for kt in actuation::parse_v3_reply(&reply, profile, batch)? {
            out.insert(kt.key, kt.threshold);
        }
    }
    Ok(out)
}

fn build_key_actuation(
    profile: u8,
    k: &KeyDef,
    threshold: ActuationThreshold,
    orig: &ActuationOriginals,
) -> KeyActuation {
    let ambiguous_original = orig.ambiguous.contains(&k.id);
    let original = if ambiguous_original { None } else { orig.originals.get(&k.id).copied() };
    KeyActuation {
        profile,
        key: k.id,
        name: k.name.clone(),
        led: k.led.clone(),
        threshold,
        press_tenths: actuation::raw_to_tenths(threshold.press_raw),
        release_tenths: actuation::raw_to_tenths(threshold.release_raw),
        has_original: original.is_some(),
        original_press_tenths: original.map(|o| actuation::raw_to_tenths(o.press_raw)),
        ambiguous_original,
    }
}

fn actuation_dump(
    t: &mut dyn Transport,
    def: &DeviceDef,
    tid: u8,
    requested_profile: Option<u8>,
    journal: &Journal,
) -> Result<Outcome> {
    let _ = actuation_of(def)?;
    let roster = def.actuation_keys();
    let (profiles, active_profile) = read_profile_context(t, tid)?;
    let profile = match requested_profile {
        Some(p) if profiles.contains(&p) => p,
        Some(p) => bail!("profile {p} is not present on {} (available: {:?})", def.name, profiles),
        None => active_profile.ok_or_else(|| {
            anyhow!("could not determine active profile on {}; pass --profile N (available: {:?})", def.name, profiles)
        })?,
    };
    let ids: Vec<u8> = roster.iter().map(|k| k.id).collect();
    let current = read_thresholds_batched(t, tid, profile, &ids)?;
    let orig = journal.actuation_originals(&def.id, profile, &current);
    let keys: Vec<KeyActuation> = roster
        .iter()
        .filter_map(|k| current.get(&k.id).map(|&th| build_key_actuation(profile, k, th, &orig)))
        .collect();
    Ok(Outcome::value(ipc::raw(&ActuationDump { profile, active_profile, profiles, keys })))
}

fn actuation_get(
    t: &mut dyn Transport,
    def: &DeviceDef,
    tid: u8,
    key_query: &str,
    requested_profile: Option<u8>,
    journal: &Journal,
) -> Result<Outcome> {
    let _ = actuation_of(def)?;
    let key = def
        .find_actuation_key(key_query)
        .ok_or_else(|| anyhow!("{} has no actuation key \"{key_query}\"", def.name))?;
    let (profiles, active_profile) = read_profile_context(t, tid)?;
    let profile = match requested_profile {
        Some(p) if profiles.contains(&p) => p,
        Some(p) => bail!("profile {p} is not present on {} (available: {:?})", def.name, profiles),
        None => active_profile.ok_or_else(|| {
            anyhow!("could not determine active profile on {}; pass --profile N (available: {:?})", def.name, profiles)
        })?,
    };
    let current = read_thresholds_batched(t, tid, profile, &[key.id])?;
    let th = *current.get(&key.id).ok_or_else(|| anyhow!("missing actuation reading for {}", key.name))?;
    let orig = journal.actuation_originals(&def.id, profile, &current);
    Ok(Outcome::value(ipc::raw(&build_key_actuation(profile, &key, th, &orig))))
}

#[allow(clippy::too_many_arguments)]
fn actuation_write(
    t: &mut dyn Transport,
    def: &DeviceDef,
    tid: u8,
    profile: u8,
    all: bool,
    key_queries: &[String],
    target_tenths: Option<u8>,
    journal: &Journal,
    cmd_name: &str,
) -> Result<Outcome> {
    let act_def = actuation_of(def)?;
    if all && !key_queries.is_empty() {
        bail!("specify either all=true or a list of keys, not both");
    }
    if !all && key_queries.is_empty() {
        bail!("specify either all=true or at least one key");
    }
    if let Some(tenths) = target_tenths {
        if !(actuation::MIN_TENTHS..=act_def.max_tenths).contains(&tenths) {
            bail!(
                "actuation point {} is outside {}..={} for {}",
                actuation::format_mm(tenths),
                actuation::format_mm(actuation::MIN_TENTHS),
                actuation::format_mm(act_def.max_tenths),
                def.name
            );
        }
    }
    let (profiles, _) = read_profile_context(t, tid)?;
    if !profiles.contains(&profile) {
        bail!("profile {profile} is not present on {} (available: {:?})", def.name, profiles);
    }
    if profiles.len() > 1 && !act_def.multi_profile_verified {
        bail!(
            "{} has {} onboard profiles and inactive-slot isolation is not yet verified on this model; refusing actuation write",
            def.name,
            profiles.len()
        );
    }

    let roster = def.actuation_keys();
    let targets: Vec<KeyDef> = if all {
        roster.clone()
    } else {
        let mut wanted_ids = HashSet::new();
        for q in key_queries {
            let k = def.find_actuation_key(q).ok_or_else(|| anyhow!("{} has no actuation key \"{q}\"", def.name))?;
            wanted_ids.insert(k.id);
        }
        roster.iter().filter(|k| wanted_ids.contains(&k.id)).cloned().collect()
    };
    let target_ids: Vec<u8> = targets.iter().map(|k| k.id).collect();
    let before_map = read_thresholds_batched(t, tid, profile, &target_ids)?;
    let orig = journal.actuation_originals(&def.id, profile, &before_map);
    let before_rows: Vec<KeyActuation> =
        targets.iter().map(|k| build_key_actuation(profile, k, before_map[&k.id], &orig)).collect();

    let mut changes: Vec<KeyThreshold> = vec![];
    let mut unchanged_keys: Vec<u8> = vec![];
    let mut skipped_keys: Vec<u8> = vec![];

    match target_tenths {
        Some(tenths) => {
            let press_raw = actuation::tenths_to_raw(tenths);
            for k in &targets {
                let cur = before_map[&k.id];
                let release_raw = actuation::next_release(cur, press_raw, act_def.release_delta)?;
                let want = ActuationThreshold { release_raw, press_raw };
                if cur == want {
                    unchanged_keys.push(k.id);
                } else {
                    changes.push(KeyThreshold { key: k.id, threshold: want });
                }
            }
        }
        None => {
            if !all {
                let amb: Vec<&str> =
                    targets.iter().filter(|k| orig.ambiguous.contains(&k.id)).map(|k| k.name.as_str()).collect();
                if !amb.is_empty() {
                    bail!(
                        "automatic restore is blocked for {} because an earlier actuation write ended ambiguously",
                        amb.join(", ")
                    );
                }
            }
            for k in &targets {
                let cur = before_map[&k.id];
                match orig.originals.get(&k.id).copied() {
                    Some(want) if !orig.ambiguous.contains(&k.id) => {
                        if cur == want {
                            unchanged_keys.push(k.id);
                        } else {
                            changes.push(KeyThreshold { key: k.id, threshold: want });
                        }
                    }
                    _ => skipped_keys.push(k.id),
                }
            }
            if all && changes.is_empty() && unchanged_keys.is_empty() && !orig.ambiguous.is_empty() {
                bail!("automatic restore is blocked because earlier actuation writes ended ambiguously");
            }
        }
    }

    if changes.is_empty() {
        let r = ActuationWriteResult {
            profile,
            before: before_rows.clone(),
            after: before_rows,
            applied_keys: vec![],
            unchanged_keys,
            skipped_keys,
            unknown_keys: vec![],
            verified: true,
            unchanged: true,
            partial_error: None,
        };
        return Ok(Outcome::value(ipc::raw(&r)));
    }

    let before_by_id: HashMap<u8, ActuationThreshold> = before_map.clone();
    let mut observed_map = before_map;
    let mut applied_keys: Vec<u8> = vec![];
    let mut unknown_keys: Vec<u8> = vec![];
    let mut partial_error: Option<String> = None;
    let batch_reports: Vec<(&[KeyThreshold], Report)> = changes
        .chunks(actuation::MAX_BATCH)
        .map(|batch| Ok((batch, actuation::set_v3(tid, profile, batch)?)))
        .collect::<Result<_>>()?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());

    for (idx, (batch, report)) in batch_reports.iter().enumerate() {
        let batch_ids: Vec<u8> = batch.iter().map(|e| e.key).collect();
        let batch_before: Vec<KeyThreshold> =
            batch.iter().map(|e| KeyThreshold { key: e.key, threshold: before_by_id[&e.key] }).collect();
        let batch_id = format!("{stamp}-{}-{idx}", std::process::id());
        let mut entry = JournalEntry::new(def, "actuation");
        entry.profile = Some(profile);
        entry.batch_id = Some(batch_id);
        entry.before = format_actuation_map(&batch_before);
        entry.after = format_actuation_map(batch);

        if let Err(je) = journal.record_strict(&entry, State::Pending) {
            if idx == 0 {
                return Err(je);
            }
            for (rem, _) in &batch_reports[idx..] {
                unchanged_keys.extend(rem.iter().map(|e| e.key));
            }
            partial_error = Some(format!("journal backup failed before batch {}: {je:#}", idx + 1));
            break;
        }

        let send_res = t.query_once(report);
        match send_res {
            Err(QueryOnceError::BeforeSend(e)) => {
                let outcome = ActuationBatchOutcome {
                    applied: vec![],
                    unchanged: batch_ids.clone(),
                    unknown: vec![],
                    error: Some(format!("{e:#}")),
                };
                journal.record(
                    &JournalEntry { after: serde_json::to_string(&outcome).unwrap_or_default(), ..entry },
                    State::Failed,
                );
                if idx == 0 {
                    return Err(e);
                }
                for (rem, _) in &batch_reports[idx..] {
                    unchanged_keys.extend(rem.iter().map(|e| e.key));
                }
                partial_error = Some(format!("batch {} failed before sending: {e:#}", idx + 1));
                break;
            }
            Err(QueryOnceError::AfterSend(e)) => {
                let (b_app, b_unch, b_unk) =
                    classify_batch_after_error(t, tid, profile, batch, &before_by_id, &mut observed_map);
                let outcome = ActuationBatchOutcome {
                    applied: b_app.clone(),
                    unchanged: b_unch.clone(),
                    unknown: b_unk.clone(),
                    error: Some(format!("{e:#}")),
                };
                journal.record(
                    &JournalEntry { after: serde_json::to_string(&outcome).unwrap_or_default(), ..entry },
                    State::Failed,
                );
                applied_keys.extend(b_app);
                unchanged_keys.extend(b_unch);
                unknown_keys.extend(b_unk);
                for (rem, _) in &batch_reports[idx + 1..] {
                    unchanged_keys.extend(rem.iter().map(|e| e.key));
                }
                partial_error = Some(format!("batch {} write outcome uncertain: {e:#}", idx + 1));
                break;
            }
            Ok(reply) => {
                if let Err(echo_err) = actuation::parse_v3_set_reply(&reply, profile, batch) {
                    let (b_app, b_unch, b_unk) =
                        classify_batch_after_error(t, tid, profile, batch, &before_by_id, &mut observed_map);
                    let outcome = ActuationBatchOutcome {
                        applied: b_app.clone(),
                        unchanged: b_unch.clone(),
                        unknown: b_unk.clone(),
                        error: Some(format!("{echo_err:#}")),
                    };
                    journal.record(
                        &JournalEntry { after: serde_json::to_string(&outcome).unwrap_or_default(), ..entry },
                        State::Failed,
                    );
                    applied_keys.extend(b_app);
                    unchanged_keys.extend(b_unch);
                    unknown_keys.extend(b_unk);
                    for (rem, _) in &batch_reports[idx + 1..] {
                        unchanged_keys.extend(rem.iter().map(|e| e.key));
                    }
                    partial_error = Some(format!("batch {} ACK verification failed: {echo_err:#}", idx + 1));
                    break;
                }
                match read_thresholds_batched(t, tid, profile, &batch_ids) {
                    Ok(rb) => {
                        observed_map.extend(&rb);
                        let mut b_app = vec![];
                        let mut b_unch = vec![];
                        let mut b_unk = vec![];
                        for e in *batch {
                            match rb.get(&e.key).copied() {
                                Some(got) if got == e.threshold => b_app.push(e.key),
                                Some(got) if got == before_by_id[&e.key] => b_unch.push(e.key),
                                _ => b_unk.push(e.key),
                            }
                        }
                        if b_app.len() == batch.len() {
                            let done_entries: Vec<KeyThreshold> =
                                batch.iter().map(|e| KeyThreshold { key: e.key, threshold: rb[&e.key] }).collect();
                            journal.record(
                                &JournalEntry { after: format_actuation_map(&done_entries), ..entry },
                                State::Done,
                            );
                            applied_keys.extend(b_app);
                        } else {
                            let msg = format!(
                                "batch {} read-back mismatch ({} applied, {} unchanged, {} unknown)",
                                idx + 1,
                                b_app.len(),
                                b_unch.len(),
                                b_unk.len()
                            );
                            let outcome = ActuationBatchOutcome {
                                applied: b_app.clone(),
                                unchanged: b_unch.clone(),
                                unknown: b_unk.clone(),
                                error: Some(msg.clone()),
                            };
                            journal.record(
                                &JournalEntry { after: serde_json::to_string(&outcome).unwrap_or_default(), ..entry },
                                State::Failed,
                            );
                            applied_keys.extend(b_app);
                            unchanged_keys.extend(b_unch);
                            unknown_keys.extend(b_unk);
                            for (rem, _) in &batch_reports[idx + 1..] {
                                unchanged_keys.extend(rem.iter().map(|e| e.key));
                            }
                            partial_error = Some(msg);
                            break;
                        }
                    }
                    Err(re) => {
                        let outcome = ActuationBatchOutcome {
                            applied: vec![],
                            unchanged: vec![],
                            unknown: batch_ids.clone(),
                            error: Some(format!("read-back failed: {re:#}")),
                        };
                        journal.record(
                            &JournalEntry { after: serde_json::to_string(&outcome).unwrap_or_default(), ..entry },
                            State::Failed,
                        );
                        unknown_keys.extend(batch_ids);
                        for (rem, _) in &batch_reports[idx + 1..] {
                            unchanged_keys.extend(rem.iter().map(|e| e.key));
                        }
                        partial_error = Some(format!("batch {} read-back failed: {re:#}", idx + 1));
                        break;
                    }
                }
            }
        }
    }

    let final_map = match read_thresholds_batched(t, tid, profile, &target_ids) {
        Ok(map) => map,
        Err(re) => {
            if partial_error.is_none() {
                partial_error = Some(format!("final read-back failed: {re:#}"));
            }
            observed_map
        }
    };
    let verified = partial_error.is_none();
    let final_orig = journal.actuation_originals(&def.id, profile, &final_map);
    let after_rows: Vec<KeyActuation> = targets
        .iter()
        .filter_map(|k| final_map.get(&k.id).map(|&th| build_key_actuation(profile, k, th, &final_orig)))
        .collect();
    let log_line = if let Some(err) = &partial_error {
        format!(
            "ONBOARD WRITE PARTIAL/FAILED {} ({cmd_name}): profile {profile}, {} applied, {} unchanged, {} unknown ({err})",
            def.id,
            applied_keys.len(),
            unchanged_keys.len(),
            unknown_keys.len()
        )
    } else {
        format!(
            "ONBOARD WRITE {} ({cmd_name}): profile {profile}, {} key(s) updated (verified true)",
            def.id,
            applied_keys.len()
        )
    };
    let res = ActuationWriteResult {
        profile,
        before: before_rows,
        after: after_rows,
        applied_keys,
        unchanged_keys,
        skipped_keys,
        unknown_keys,
        verified,
        unchanged: false,
        partial_error,
    };
    Ok(Outcome { result: ipc::raw(&res), lighting: Lighting::Unchanged, log: vec![log_line] })
}

fn classify_batch_after_error(
    t: &mut dyn Transport,
    tid: u8,
    profile: u8,
    batch: &[KeyThreshold],
    before_by_id: &HashMap<u8, ActuationThreshold>,
    observed_map: &mut HashMap<u8, ActuationThreshold>,
) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let ids: Vec<u8> = batch.iter().map(|e| e.key).collect();
    let Ok(rb) = read_thresholds_batched(t, tid, profile, &ids) else {
        return (vec![], vec![], ids);
    };
    observed_map.extend(&rb);
    let mut applied = vec![];
    let mut unchanged = vec![];
    let mut unknown = vec![];
    for e in batch {
        match rb.get(&e.key).copied() {
            Some(got) if got == e.threshold => applied.push(e.key),
            Some(got) if got == before_by_id[&e.key] => unchanged.push(e.key),
            _ => unknown.push(e.key),
        }
    }
    (applied, unchanged, unknown)
}

/// Read `0F/80` regions and `0F/81` effects for each (read-only).
pub fn probe_lighting(t: &mut dyn Transport, tid: u8) -> Result<LightingProbe> {
    let regions = hw_effect::parse_regions(&query_read(t, &hw_effect::get_regions(tid))?);
    let mut effects = vec![];
    for r in &regions {
        if let Ok(reply) = query_read(t, &hw_effect::get_supported_effects(tid, r.led)) {
            let names = hw_effect::parse_supported_effects(&reply)
                .into_iter()
                .map(|e| hw_effect::effect_name(e).to_string())
                .collect();
            effects.push((r.led, names));
        }
    }
    Ok(LightingProbe { regions, effects })
}

fn name_of_mode(id: u8) -> String {
    DialMode::from_id(id).map(|m| m.name().to_string()).unwrap_or_else(|| format!("MODE_{id}"))
}

fn keymap_of(def: &DeviceDef) -> Result<&KeymapDef> {
    def.keymap.as_ref().ok_or_else(|| anyhow!("{} has no key map definition", def.name))
}

fn check_layer(km: &KeymapDef, layer: Layer) -> Result<()> {
    if km.layers.contains(&layer) {
        Ok(())
    } else {
        bail!("this device has no {} layer", layer.as_str())
    }
}

/// One key of a key map, on one layer of one profile.
#[derive(Clone, Copy)]
pub(crate) struct KeyAt<'a> {
    pub km: &'a KeymapDef,
    pub key: &'a KeyDef,
    pub profile: u8,
    pub layer: Layer,
}

fn key_of<'a>(def: &'a DeviceDef, key: &str, layer: Layer, profile: u8) -> Result<KeyAt<'a>> {
    let km = keymap_of(def)?;
    check_layer(km, layer)?;
    let k = km.find(key).ok_or_else(|| {
        let names: Vec<&str> = km.keys.iter().map(|k| k.name.as_str()).collect();
        anyhow!("{} has no key \"{key}\" (keys: {})", def.name, names.join(" "))
    })?;
    Ok(KeyAt { km, key: k, profile, layer })
}

pub(crate) fn read_key(t: &mut dyn Transport, tid: u8, at: KeyAt) -> Result<KeyMapping> {
    let reply = query_read(t, &at.km.get_report(tid, at.profile, at.key.id, at.layer))?;
    let f = keymap::parse_reply(&reply, at.profile, at.key.id)?;
    Ok(KeyMapping::new(at.profile, at.key.id, at.key.name.clone(), at.layer, f))
}

fn write_key(
    t: &mut dyn Transport,
    tid: u8,
    def: &DeviceDef,
    at: KeyAt,
    f: &Function,
    journal: &Journal,
    cmd: &str,
) -> Result<Outcome> {
    let report = at.km.set_report(tid, at.profile, at.key.id, at.layer, f)?;
    let read = |t: &mut dyn Transport| -> Result<KeyMapping> { read_key(t, tid, at) };
    let journal_cmd = if cmd == "keymap.reset" { "keymap.reset" } else { "keymap" };
    let mut entry = JournalEntry::new(def, journal_cmd);
    (entry.profile, entry.key, entry.layer) = (Some(at.profile), Some(at.key.id), Some(at.layer));
    let tag = format!(" ({cmd})");
    let w = OnboardWrite {
        entry,
        requested: Some(f.to_string()),
        tag: &tag,
        read: &read,
        wants: &|m: &KeyMapping| &m.function == f,
        show: &|m: &KeyMapping| m.function.to_string(),
    };
    let steps = |t: &mut dyn Transport, before: &KeyMapping| -> Result<Vec<Step>> {
        left_click_guard(t, tid, def, at, &before.function, f)?;
        macros::must_exist(t, def, tid, f)?;
        Ok(vec![(format!("{} {}", at.layer.as_str(), at.key.name), vec![report])])
    };
    verified_write(t, journal, w, steps, |b, a, _| {
        format!("profile {} {} {} `{}` -> `{}`", at.profile, at.layer.as_str(), at.key.name, b.function, a.function)
    })
}

/// On a mouse's normal layer, refuse to take left click away from the last button that has it.
fn left_click_guard(
    t: &mut dyn Transport,
    tid: u8,
    def: &DeviceDef,
    at: KeyAt,
    current: &Function,
    new: &Function,
) -> Result<()> {
    let left = Function::MouseButton { button: 1 };
    if def.kind != Kind::Mouse || at.layer != Layer::Normal || current != &left || new == &left {
        return Ok(());
    }
    for key in at.km.keys.iter().filter(|k| k.id != at.key.id) {
        if read_key(t, tid, KeyAt { key, ..at })?.function == left {
            return Ok(());
        }
    }
    Err(coded(
        codes::LEFT_CLICK_GUARD,
        "This would leave no button that left-clicks. Map another button to left click first.",
    ))
}

fn read_oled(t: &mut dyn Transport, tid: u8) -> Result<OledState> {
    let mut s = OledState::default();
    let mut any = false;
    for g in oled::STATE_GETTERS {
        if let Ok(reply) = query_read(t, &oled::get(tid, g)) {
            any |= s.apply(&reply);
        }
    }
    if !any {
        bail!("the device answered none of the OLED getters");
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeDevice;
    use serde_json::json;
    use uncoil_core::device::builtin;
    use uncoil_core::features::keymap::Function;

    fn kb() -> DeviceDef {
        builtin().into_iter().find(|d| d.id == "razer-blackwidow-v4-pro-75").unwrap()
    }

    fn journal() -> (Journal, PathBuf) {
        let p =
            std::env::temp_dir().join(format!("uncoil-test-journal-{}-{}.jsonl", std::process::id(), rand_suffix()));
        let _ = std::fs::remove_file(&p);
        (Journal { path: Some(p.clone()) }, p)
    }

    fn rand_suffix() -> u128 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    }

    /// `run` with a fresh check cache (supported devices need none).
    fn go(dev: &mut FakeDevice, def: &DeviceDef, tid: u8, cmd: &Command, j: &Journal) -> Result<Outcome> {
        run(dev, def, tid, cmd, j, &mut Checks::new(def))
    }

    fn cmd(name: &str, args: serde_json::Value) -> Command {
        Command::from_parts(name, Some(&args.to_string())).unwrap()
    }

    fn from_raw<T: serde::de::DeserializeOwned>(r: impl AsRef<serde_json::value::RawValue>) -> serde_json::Result<T> {
        serde_json::from_str(r.as_ref().get())
    }

    #[test]
    fn keymap_get_reads_without_writing() {
        let def = kb();
        let mut dev = FakeDevice::keyboard();
        let (j, _) = journal();
        let out = go(&mut dev, &def, 0x1F, &cmd("keymap.get", json!({"key": "P", "layer": "fn"})), &j).unwrap();
        let m: KeyMapping = from_raw(out.result).unwrap();
        assert_eq!(m.function, Function::Key { modifiers: 0, usage: 0 }, "the fake starts as Synapse left Fn+P");
        assert_eq!(m.key, 26);
        assert!(dev.writes().is_empty());
    }

    #[test]
    fn keymap_set_requires_write_flag() {
        let def = kb();
        let mut dev = FakeDevice::keyboard();
        let (j, _) = journal();
        let c = cmd("keymap.set", json!({"key": "P", "layer": "fn", "function": "key PRINT_SCREEN"}));
        let err = go(&mut dev, &def, 0x1F, &c, &j).unwrap_err().to_string();
        assert!(err.contains("write=true"), "{err}");
        assert!(dev.writes().is_empty(), "nothing may reach the device without write=true");
    }

    #[test]
    fn keymap_set_writes_verifies_journals_and_resets() {
        let def = kb();
        let mut dev = FakeDevice::keyboard();
        let (j, path) = journal();
        let c = cmd("keymap.set", json!({"key": "P", "layer": "fn", "function": "key PRINT_SCREEN", "write": true}));
        let out = go(&mut dev, &def, 0x1F, &c, &j).unwrap();
        let r: WriteResult<KeyMapping> = from_raw(out.result).unwrap();
        assert!(r.verified && !r.unchanged);
        assert_eq!(r.before.function.to_string(), "key NONE");
        assert_eq!(r.after.function.to_string(), "key PRINT_SCREEN");
        // exactly the bytes obm_set_fnp.py wrote
        assert_eq!(dev.writes(), vec![(0x02, 0x0D, vec![1, 26, 1, 2, 2, 0, 0x46])]);
        assert!(out.log[0].contains("ONBOARD WRITE"));
        assert!(std::fs::read_to_string(&path).unwrap().contains("\"before\":\"key NONE\""));

        // writing the same thing again sends nothing
        let again = go(&mut dev, &def, 0x1F, &c, &j).unwrap();
        assert!(from_raw::<WriteResult<KeyMapping>>(again.result).unwrap().unchanged);
        assert_eq!(dev.writes().len(), 1);

        // reset restores what was there before uncoil's first write (from the journal)
        let reset = cmd("keymap.reset", json!({"key": "P", "layer": "fn", "write": true}));
        let r: WriteResult<KeyMapping> = from_raw(go(&mut dev, &def, 0x1F, &reset, &j).unwrap().result).unwrap();
        assert_eq!(r.after.function.to_string(), "key NONE");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn reset_without_journal_uses_the_definition_default() {
        let def = kb();
        let mut dev = FakeDevice::keyboard();
        let j = Journal { path: None };
        dev.set_key(1, 26, 0, 17, &[4]);
        let reset = cmd("keymap.reset", json!({"key": "P", "write": true}));
        let r: WriteResult<KeyMapping> = from_raw(go(&mut dev, &def, 0x1F, &reset, &j).unwrap().result).unwrap();
        assert_eq!(r.after.function, Function::Key { modifiers: 0, usage: 0x13 });
    }

    #[test]
    fn dump_reads_every_key() {
        let def = kb();
        let mut dev = FakeDevice::keyboard();
        let rows: Vec<KeyMapping> = from_raw(
            go(&mut dev, &def, 0x1F, &cmd("keymap.dump", json!({"layer": "hypershift"})), &Journal { path: None })
                .unwrap()
                .result,
        )
        .unwrap();
        assert_eq!(rows.len(), def.keymap.as_ref().unwrap().keys.len());
        assert!(rows.iter().any(|r| r.name == "F9" && r.function == Function::RazerKey { code: 4 }));
        assert!(dev.writes().is_empty());
    }

    #[test]
    fn unknown_key_and_unsupported_feature() {
        let def = kb();
        let mut dev = FakeDevice::keyboard();
        let j = Journal { path: None };
        assert!(go(&mut dev, &def, 0x1F, &cmd("keymap.get", json!({"key": "NOPE"})), &j).is_err());
        let mat = builtin().into_iter().find(|d| d.id == "razer-goliathus-chroma-extended").unwrap();
        let e = go(&mut dev, &mat, 0x3F, &cmd("keymap.get", json!({"key": "P"})), &j).unwrap_err().to_string();
        assert!(e.contains("does not support keymap"), "{e}");
    }

    #[test]
    fn profiles_dial_oled() {
        let def = kb();
        let mut dev = FakeDevice::keyboard();
        let j = Journal { path: None };
        let p: ProfileInfo = from_raw(go(&mut dev, &def, 0x1F, &Command::ProfileList, &j).unwrap().result).unwrap();
        assert_eq!(p, ProfileInfo { max: 5, count: 1, ids: vec![1], active: Some(1) });
        let d: dial::DialState =
            from_raw(go(&mut dev, &def, 0x1F, &cmd("dial.get", json!({})), &j).unwrap().result).unwrap();
        assert_eq!(d.mode, Some(DialMode::Volume));
        let o: OledState = from_raw(go(&mut dev, &def, 0x1F, &Command::OledGet, &j).unwrap().result).unwrap();
        assert_eq!(o.brightness, Some(100));
        assert!(dev.writes().is_empty());

        // writes need the flag, then go through with read-back
        assert!(go(&mut dev, &def, 0x1F, &cmd("dial.set", json!({"mode": "ZOOM"})), &j).is_err());
        let w: WriteResult<dial::DialState> = from_raw(
            go(&mut dev, &def, 0x1F, &cmd("dial.set", json!({"mode": "ZOOM", "write": true})), &j).unwrap().result,
        )
        .unwrap();
        assert!(w.verified);
        assert_eq!(dev.writes(), vec![(0x17, 0x00, vec![1, 5, 6, 6])]);
        let w: WriteResult<u8> = from_raw(
            go(&mut dev, &def, 0x1F, &cmd("oled.set", json!({"brightness": 40, "write": true})), &j).unwrap().result,
        )
        .unwrap();
        assert_eq!((w.before, w.after, w.verified), (100, 40, true));
    }

    #[test]
    fn hardware_effects() {
        let def = kb();
        let mut dev = FakeDevice::keyboard();
        let j = Journal { path: None };
        let out = go(&mut dev, &def, 0x1F, &cmd("effect.hw", json!({"effect": "spectrum"})), &j).unwrap();
        assert_eq!(out.lighting, Lighting::Hardware(HwEffect::Spectrum));
        assert_eq!(dev.sent().last().unwrap(), &(0x0F, 0x02, vec![0, 5, 3, 0, 0, 0]));
        assert!(out.log.is_empty(), "session effects are not onboard writes");
        // saving to the device needs write
        assert!(go(&mut dev, &def, 0x1F, &cmd("effect.hw", json!({"effect": "spectrum", "storage": "onboard"})), &j)
            .is_err());
        // the mat cannot do reactive
        let mat = builtin().into_iter().find(|d| d.id == "razer-goliathus-chroma-extended").unwrap();
        let e = go(&mut dev, &mat, 0x3F, &cmd("effect.hw", json!({"effect": "reactive #ff0000"})), &j);
        assert!(e.unwrap_err().to_string().contains("does not run"));
        let back = go(&mut dev, &def, 0x1F, &Command::EffectSoftware, &j).unwrap();
        assert_eq!(back.lighting, Lighting::Software);
    }

    #[test]
    fn lighting_probe() {
        let mut dev = FakeDevice::keyboard();
        let p = probe_lighting(&mut dev, 0x1F).unwrap();
        assert_eq!(p.regions.len(), 1);
        assert_eq!(p.effects[0].1[4], "wave");
    }

    fn mouse() -> DeviceDef {
        builtin().into_iter().find(|d| d.id == "razer-basilisk-v3-pro").unwrap()
    }

    fn code(e: &anyhow::Error) -> Option<&'static str> {
        e.downcast_ref::<ipc::CodedError>().map(|c| c.code)
    }

    #[test]
    fn performance_get_reads_dpi_stages_and_poll() {
        let def = mouse();
        let mut dev = FakeDevice::for_def(&def);
        let j = Journal { path: None };
        let s: PerformanceState =
            from_raw(go(&mut dev, &def, 0x1F, &Command::PerformanceGet, &j).unwrap().result).unwrap();
        assert_eq!(s.dpi, Some(perf::Dpi { x: 1600, y: 1600 }));
        assert_eq!((s.dpi_min, s.dpi_max, s.stages_max), (Some(100), Some(30000), 5));
        let st = s.stages.unwrap();
        assert_eq!(st.active, 3);
        assert_eq!(st.list.iter().map(|d| d.x).collect::<Vec<_>>(), vec![400, 800, 1600, 3200, 6400]);
        assert_eq!((s.poll_hz, s.poll_rates), (Some(1000), vec![125, 500, 1000]));
        assert!(dev.setters().is_empty());
        // the keyboard has neither
        let kb = kb();
        let e = go(&mut FakeDevice::keyboard(), &kb, 0x1F, &Command::PerformanceGet, &j).unwrap_err();
        assert_eq!(code(&e), Some(codes::NOT_SUPPORTED));
    }

    #[test]
    fn live_dpi_needs_no_write_flag_but_passes_the_check() {
        // as on a mouse whose DPI is not confirmed yet
        let mut def = mouse();
        def.unverified.push(Feature::Dpi);
        let mut dev = FakeDevice::for_def(&def);
        let j = Journal { path: None };
        let mut checks = Checks::new(&def);
        let c = cmd("performance.set", json!({"dpi": {"x": 50, "y": 800}}));
        let s: PerformanceState = from_raw(run(&mut dev, &def, 0x1F, &c, &j, &mut checks).unwrap().result).unwrap();
        assert_eq!(s.dpi, Some(perf::Dpi { x: 100, y: 800 }), "clamped to the file's minimum");
        // the DPI check ran first (read-only), then one live set
        assert_eq!(dev.setters(), vec![(0x04, 0x05, vec![0, 0, 100, 3, 0x20, 0, 0])]);
        assert!(dev.writes().is_empty(), "a live DPI change is not an onboard write");
        assert!(checks.list().iter().any(|c| c.feature == Feature::Dpi && c.state == ipc::CheckState::Passed));
    }

    #[test]
    fn stages_and_poll_need_write_and_are_read_back() {
        let def = mouse();
        let mut dev = FakeDevice::for_def(&def);
        let (j, path) = journal();
        let c = cmd("performance.set", json!({"poll_hz": 500}));
        assert!(go(&mut dev, &def, 0x1F, &c, &j).unwrap_err().to_string().contains("write=true"));
        assert!(dev.setters().is_empty());
        let c = cmd(
            "performance.set",
            json!({"poll_hz": 500, "stages": {"active": 2, "list": [{"x": 400, "y": 400}, {"x": 900, "y": 900}]}, "write": true}),
        );
        let out = go(&mut dev, &def, 0x1F, &c, &j).unwrap();
        let w: WriteResult<PerformanceState> = from_raw(out.result).unwrap();
        assert!(w.verified && !w.unchanged);
        assert_eq!((w.before.poll_hz, w.after.poll_hz), (Some(1000), Some(500)));
        assert_eq!(w.after.stages.unwrap().list.len(), 2);
        assert!(out.log[0].starts_with("ONBOARD WRITE razer-basilisk-v3-pro"), "{}", out.log[0]);
        assert!(std::fs::read_to_string(&path).unwrap().contains("\"cmd\":\"performance\""));
        assert!(go(&mut dev, &def, 0x1F, &cmd("performance.set", json!({"poll_hz": 8000, "write": true})), &j).is_err());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn power_get_and_set() {
        let def = mouse();
        let mut dev = FakeDevice::for_def(&def);
        let j = Journal { path: None };
        let s: PowerState = from_raw(go(&mut dev, &def, 0x1F, &Command::PowerGet, &j).unwrap().result).unwrap();
        assert_eq!(
            s,
            PowerState {
                battery_pct: Some(78),
                charging: Some(false),
                idle_s: Some(300),
                idle_range: Some((60, 900)),
                low_battery_pct: Some(15),
                low_battery_range: Some((5, 25)),
            }
        );
        assert!(go(&mut dev, &def, 0x1F, &cmd("power.set", json!({"idle_s": 600})), &j).is_err());
        let w: WriteResult<PowerState> = from_raw(
            go(
                &mut dev,
                &def,
                0x1F,
                &cmd("power.set", json!({"idle_s": 9000, "low_battery_pct": 20, "write": true})),
                &j,
            )
            .unwrap()
            .result,
        )
        .unwrap();
        assert!(w.verified);
        assert_eq!((w.after.idle_s, w.after.low_battery_pct), (Some(900), Some(20)));
        // low battery went out with transaction id 0xFF (OpenRazer), everything else with 0x1F
        let tids = dev.sent_tids();
        assert!(tids.iter().filter(|(c, i, _)| *c == 0x07 && (*i == 0x01 || *i == 0x81)).all(|(_, _, t)| *t == 0xFF));
        assert!(tids.iter().filter(|(c, i, _)| *c == 0x07 && *i == 0x03).all(|(_, _, t)| *t == 0x1F));
        assert!(tids.iter().any(|(c, i, _)| (*c, *i) == (0x07, 0x01)));
    }

    #[test]
    fn experimental_writes_wait_for_their_check() {
        let def = crate::fake::deathadder();
        let mut dev = FakeDevice::for_def(&def);
        let j = Journal { path: None };
        let mut checks = Checks::new(&def);
        assert!(checks.list().iter().all(|c| c.state == ipc::CheckState::Untested));
        // a failing DPI check blocks DPI changes with check_failed; reads still work
        dev.set_dpi(0, 0);
        let c = cmd("performance.set", json!({"dpi": {"x": 800, "y": 800}}));
        let e = run(&mut dev, &def, 0x1F, &c, &j, &mut checks).unwrap_err();
        assert_eq!(code(&e), Some(codes::CHECK_FAILED), "{e}");
        assert!(!e.to_string().contains("Lighting still works"), "this mouse has no lighting");
        assert!(dev.setters().is_empty());
        assert!(run(&mut dev, &def, 0x1F, &Command::PerformanceGet, &j, &mut checks).is_ok());
        // check.run after the device answers properly: everything passes, then writes go through
        dev.set_dpi(800, 800);
        let list: Vec<ipc::FeatureCheck> =
            from_raw(run(&mut dev, &def, 0x1F, &Command::CheckRun, &j, &mut checks).unwrap().result).unwrap();
        assert!(list.iter().all(|c| c.state == ipc::CheckState::Passed), "{list:?}");
        assert!(run(&mut dev, &def, 0x1F, &c, &j, &mut checks).is_ok());
    }

    /// Every read command, on every fake device, sends only "get" reports.
    #[test]
    fn read_paths_send_only_get_reports() {
        let j = Journal { path: None };
        for def in [kb(), mouse(), crate::fake::deathadder(), huntsman()] {
            let mut dev = FakeDevice::for_def(&def);
            let mut checks = Checks::new(&def);
            for c in [
                cmd("keymap.get", json!({"key": "#1"})),
                cmd("keymap.dump", json!({})),
                cmd("profile.list", json!({})),
                cmd("dial.get", json!({})),
                cmd("oled.get", json!({})),
                cmd("check.run", json!({})),
                cmd("performance.get", json!({})),
                cmd("power.get", json!({})),
                cmd("scroll.get", json!({})),
                cmd("actuation.dump", json!({})),
                cmd("actuation.get", json!({"key": "A"})),
                cmd("info.get", json!({})),
                cmd("macro.list", json!({})),
                cmd("macro.get", json!({"id": 1})),
            ] {
                let _ = run(&mut dev, &def, 0x1F, &c, &j, &mut checks);
            }
            let _ = probe_lighting(&mut dev, 0x1F);
            assert!(!dev.sent().is_empty());
            assert!(dev.sent().iter().all(|(_, id, _)| id & 0x80 != 0), "{}: {:?}", def.id, dev.sent());
        }
    }

    #[test]
    fn scroll_get_and_set_wait_for_the_check_and_journal() {
        let def = mouse();
        let mut dev = FakeDevice::for_def(&def);
        let (j, path) = journal();
        let mut checks = Checks::new(&def);
        let s: ScrollState =
            from_raw(run(&mut dev, &def, 0x1F, &Command::ScrollGet, &j, &mut checks).unwrap().result).unwrap();
        assert_eq!(
            s,
            ScrollState { mode: Some(scroll::ScrollMode::Tactile), acceleration: Some(true), smart_reel: Some(false) }
        );
        // stored in the mouse: needs write
        let c = cmd("scroll.set", json!({"mode": "free_spin", "smart_reel": true}));
        assert!(run(&mut dev, &def, 0x1F, &c, &j, &mut checks).unwrap_err().to_string().contains("write=true"));
        assert!(dev.setters().is_empty());
        // the scroll check runs first (the mouse lists scroll as unverified), then only what differs is sent
        let c =
            cmd("scroll.set", json!({"mode": "free_spin", "acceleration": true, "smart_reel": true, "write": true}));
        let out = run(&mut dev, &def, 0x1F, &c, &j, &mut checks).unwrap();
        let w: WriteResult<ScrollState> = from_raw(out.result).unwrap();
        assert!(w.verified && !w.unchanged);
        assert_eq!(w.after.mode, Some(scroll::ScrollMode::FreeSpin));
        assert_eq!(dev.writes(), vec![(0x02, 0x14, vec![1, 1]), (0x02, 0x17, vec![1, 1])]);
        assert!(checks.list().iter().any(|c| c.feature == Feature::Scroll && c.state == ipc::CheckState::Passed));
        assert_eq!(
            out.log,
            ["ONBOARD WRITE razer-basilisk-v3-pro: scroll mode tactile -> free spin, Smart Reel off -> on (verified true)"]
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"cmd\":\"scroll\"") && text.contains("\"state\":\"done\""), "{text}");
        // again: nothing sent
        let again: WriteResult<ScrollState> =
            from_raw(run(&mut dev, &def, 0x1F, &c, &j, &mut checks).unwrap().result).unwrap();
        assert!(again.unchanged);
        assert!(run(&mut dev, &def, 0x1F, &cmd("scroll.set", json!({"write": true})), &j, &mut checks).is_err());
        // the keyboard has no scroll wheel
        let e = go(&mut FakeDevice::keyboard(), &kb(), 0x1F, &Command::ScrollGet, &j).unwrap_err();
        assert_eq!(code(&e), Some(codes::NOT_SUPPORTED));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_failing_scroll_check_refuses_the_write() {
        let def = mouse();
        let mut dev = FakeDevice::for_def(&def);
        dev.fail_on(0x02, 0x96);
        let j = Journal { path: None };
        let c = cmd("scroll.set", json!({"mode": "free_spin", "write": true}));
        let e = run(&mut dev, &def, 0x1F, &c, &j, &mut Checks::new(&def)).unwrap_err();
        assert_eq!(code(&e), Some(codes::CHECK_FAILED), "{e}");
        assert!(e.to_string().contains("won't change its scroll wheel settings"), "{e}");
        assert!(dev.setters().is_empty());
    }

    #[test]
    fn device_info_reads_once_per_connection_and_never_the_serial() {
        let j = Journal { path: None };
        let def = kb();
        let mut dev = FakeDevice::keyboard();
        let mut checks = Checks::new(&def);
        let d: DeviceDetails =
            from_raw(run(&mut dev, &def, 0x1F, &Command::InfoGet, &j, &mut checks).unwrap().result).unwrap();
        assert_eq!(
            d,
            DeviceDetails {
                firmware: Some("1.03".into()),
                layout: Some("US (ANSI)".into()),
                layout_code: Some(1),
                variant: Some("Black".into())
            }
        );
        let n = dev.sent().len();
        let again: DeviceDetails =
            from_raw(run(&mut dev, &def, 0x1F, &Command::InfoGet, &j, &mut checks).unwrap().result).unwrap();
        assert_eq!((again, dev.sent().len()), (d, n), "cached for this connection");
        // a mouse: firmware only; the device group's transaction id; never 00/82
        let m = mouse();
        let mut dev = FakeDevice::for_def(&m);
        let d: DeviceDetails = from_raw(go(&mut dev, &m, 0x1F, &Command::InfoGet, &j).unwrap().result).unwrap();
        assert_eq!((d.firmware.as_deref(), d.layout_code), (Some("1.04"), None));
        assert_eq!(dev.sent_tids(), vec![(0x00, 0x81, 0x1F)]);
        // an experimental device with no checks run: still answered (never gated)
        let da = crate::fake::deathadder();
        let mut dev = FakeDevice::for_def(&da);
        assert!(go(&mut dev, &da, 0x1F, &Command::InfoGet, &j).is_ok());
        assert!(!dev.sent().iter().any(|(c, i, _)| (*c, *i) == (0x00, 0x82)));
    }

    #[test]
    fn profiles_out_of_range_are_refused_before_any_io() {
        let def = kb();
        let hm = huntsman();
        let mut dev = FakeDevice::keyboard();
        let j = Journal { path: None };
        for p in [0, 6, 7, 255] {
            for command in [
                cmd("keymap.get", json!({"key": "P", "profile": p})),
                cmd("keymap.set", json!({"key": "P", "profile": p, "function": "key C", "write": true})),
                cmd("dial.set", json!({"mode": "ZOOM", "profile": p, "write": true})),
            ] {
                let e = go(&mut dev, &def, 0x1F, &command, &j).unwrap_err();
                assert!(e.to_string().contains("profiles are 1 to 5"), "{e}");
            }
        }
        for p in [0, 7, 255] {
            for act_cmd in [
                cmd("actuation.dump", json!({"profile": p})),
                cmd("actuation.get", json!({"key": "A", "profile": p})),
                cmd("actuation.set", json!({"profile": p, "all": true, "tenths": 12, "write": true})),
                cmd("actuation.reset", json!({"profile": p, "all": true, "write": true})),
            ] {
                let e = go(&mut dev, &hm, 0x1F, &act_cmd, &j).unwrap_err();
                assert!(e.to_string().contains("profiles are 1 to 6"), "{e}");
            }
        }
        assert!(dev.sent().is_empty());
    }

    #[test]
    fn actuation_allows_profile_six_when_the_keyboard_reports_it() {
        let def = huntsman();
        let mut dev = FakeDevice::for_def(&def);
        let journal = Journal { path: None };
        let command = cmd("actuation.dump", json!({"profile": 6}));
        let dump: ActuationDump = from_raw(go(&mut dev, &def, 0x1F, &command, &journal).unwrap().result).unwrap();
        assert_eq!(dump.profile, 6);
        assert!(dump.profiles.contains(&6));
    }

    #[test]
    fn saving_an_effect_on_an_unconfirmed_device_waits_for_its_check() {
        // an experimental keyboard whose regions do not add up to its matrix
        let def = builtin()
            .into_iter()
            .find(|d| {
                d.is_experimental() && d.hw_effects.as_ref().is_some_and(|h| h.effects.iter().any(|e| e == "spectrum"))
            })
            .unwrap();
        let mut dev = FakeDevice::for_def(&def);
        dev.set_regions(vec![1, 25, 3, 1, 1]);
        let j = Journal { path: None };
        let mut checks = Checks::new(&def);
        let effect = "spectrum";
        let save = cmd("effect.hw", json!({"effect": effect, "storage": "onboard", "write": true}));
        let e = run(&mut dev, &def, 0x1F, &save, &j, &mut checks).unwrap_err();
        assert_eq!(code(&e), Some(codes::CHECK_FAILED), "{e}");
        assert!(!dev.sent().iter().any(|(c, id, _)| (*c, *id) == (0x0F, 0x02)), "nothing saved");
        // showing it for the session is never refused
        let show = cmd("effect.hw", json!({"effect": effect}));
        assert!(run(&mut dev, &def, 0x1F, &show, &j, &mut checks).is_ok());
    }

    #[test]
    fn journal_has_pending_before_the_write_and_failed_when_it_stops_part_way() {
        let def = mouse();
        let mut dev = FakeDevice::for_def(&def);
        let (j, path) = journal();
        // a key map write: pending (with the before-state) then done
        let c = cmd("keymap.set", json!({"key": "BACK", "function": "button 5", "write": true}));
        go(&mut dev, &def, 0x1F, &c, &j).unwrap();
        let lines: Vec<serde_json::Value> =
            std::fs::read_to_string(&path).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!((lines[0]["state"].as_str(), lines[0]["after"].as_str()), (Some("pending"), Some("button 5")));
        assert_eq!(lines[0]["before"], "button 4");
        assert_eq!(lines[1]["state"], "done");
        // a power write whose second report fails: the first is recorded as applied
        let _ = std::fs::remove_file(&path);
        dev.fail_on(0x07, 0x01);
        let c = cmd("power.set", json!({"idle_s": 120, "low_battery_pct": 20, "write": true}));
        let e = format!("{:#}", go(&mut dev, &def, 0x1F, &c, &j).unwrap_err());
        assert!(e.contains("already applied: sleep after 300 -> 120 s"), "{e}");
        let text = std::fs::read_to_string(&path).unwrap();
        let last: serde_json::Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        assert_eq!(last["state"], "failed");
        assert!(last["after"]
            .as_str()
            .unwrap()
            .starts_with("applied: sleep after 300 -> 120 s; failed at low battery"));
        assert!(text.lines().next().unwrap().contains("\"pending\""));
        // reset still finds the original mapping (the pending entry carries it)
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_failed_onboard_effect_never_leaves_the_journal_pending() {
        let def = kb();
        let mut dev = FakeDevice::keyboard();
        let (j, path) = journal();
        dev.fail_on(0x0F, 0x02);
        let save = cmd("effect.hw", json!({"effect": "spectrum", "storage": "onboard", "write": true}));
        assert!(go(&mut dev, &def, 0x1F, &save, &j).is_err());
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let states: Vec<String> = text
            .lines()
            .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["state"].as_str().unwrap().into())
            .collect();
        assert_eq!(states, ["pending", "failed"]);
    }

    #[test]
    fn single_report_writes_journal_like_the_others() {
        let def = kb();
        let mut dev = FakeDevice::keyboard();
        let (j, path) = journal();
        let lines = || -> Vec<serde_json::Value> {
            std::fs::read_to_string(&path).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
        };
        let out = go(&mut dev, &def, 0x1F, &cmd("dial.set", json!({"mode": "ZOOM", "write": true})), &j).unwrap();
        assert_eq!(
            out.log,
            ["ONBOARD WRITE razer-blackwidow-v4-pro-75: dial mode profile 1 VOLUME -> ZOOM (verified true)"]
        );
        let l = lines();
        assert_eq!(
            (l[0]["state"].as_str(), l[0]["before"].as_str(), l[0]["after"].as_str()),
            (Some("pending"), Some("VOLUME"), Some("ZOOM"))
        );
        assert_eq!(
            (l[1]["state"].as_str(), l[1]["after"].as_str(), l[1]["profile"].as_u64()),
            (Some("done"), Some("ZOOM"), Some(1))
        );
        // a single report that fails: `failed`, nothing applied, and the device's own error
        dev.fail_on(0x17, 0x03);
        let e = go(&mut dev, &def, 0x1F, &cmd("oled.set", json!({"brightness": 60, "write": true})), &j).unwrap_err();
        assert!(!format!("{e:#}").contains("already applied"), "{e:#}");
        let last = lines().pop().unwrap();
        assert_eq!((last["cmd"].as_str(), last["state"].as_str()), (Some("oled.brightness"), Some("failed")));
        assert!(
            last["after"].as_str().unwrap().starts_with("applied: nothing; failed at OLED brightness 60%"),
            "{last}"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn left_click_guard_keeps_one_left_click() {
        let def = mouse();
        let mut dev = FakeDevice::for_def(&def);
        let j = Journal { path: None };
        let take = cmd("keymap.set", json!({"key": "LEFT_CLICK", "function": "button 3", "write": true}));
        let e = go(&mut dev, &def, 0x1F, &take, &j).unwrap_err();
        assert_eq!(code(&e), Some(codes::LEFT_CLICK_GUARD));
        assert_eq!(
            e.to_string(),
            "This would leave no button that left-clicks. Map another button to left click first."
        );
        assert!(dev.writes().is_empty());
        // give left click to the back button first, then the main button may change
        go(&mut dev, &def, 0x1F, &cmd("keymap.set", json!({"key": "BACK", "function": "button 1", "write": true})), &j)
            .unwrap();
        assert!(go(&mut dev, &def, 0x1F, &take, &j).is_ok());
        // the Hypershift layer is not guarded
        let fnl = cmd("keymap.set", json!({"key": "BACK", "layer": "fn", "function": "button 3", "write": true}));
        assert!(go(&mut dev, &def, 0x1F, &fnl, &j).is_ok());
    }

    #[test]
    fn left_click_guard_covers_reset_too() {
        let def = mouse();
        let mut dev = FakeDevice::for_def(&def);
        let (j, path) = journal();
        // left click moves to the back button, then the main button gives it up
        go(&mut dev, &def, 0x1F, &cmd("keymap.set", json!({"key": "BACK", "function": "button 1", "write": true})), &j)
            .unwrap();
        go(
            &mut dev,
            &def,
            0x1F,
            &cmd("keymap.set", json!({"key": "LEFT_CLICK", "function": "button 3", "write": true})),
            &j,
        )
        .unwrap();
        // resetting the back button to what it was (button 4) would leave nothing that left-clicks
        let n = dev.writes().len();
        let e = go(&mut dev, &def, 0x1F, &cmd("keymap.reset", json!({"key": "BACK", "write": true})), &j).unwrap_err();
        assert_eq!(code(&e), Some(codes::LEFT_CLICK_GUARD));
        assert_eq!(dev.writes().len(), n, "nothing sent");
        // reset the main button first, then the back button may go back too
        go(&mut dev, &def, 0x1F, &cmd("keymap.reset", json!({"key": "LEFT_CLICK", "write": true})), &j).unwrap();
        let r: WriteResult<KeyMapping> = from_raw(
            go(&mut dev, &def, 0x1F, &cmd("keymap.reset", json!({"key": "BACK", "write": true})), &j).unwrap().result,
        )
        .unwrap();
        assert_eq!(r.after.function.to_string(), "button 4");
        let _ = std::fs::remove_file(path);
    }

    fn huntsman() -> DeviceDef {
        builtin().into_iter().find(|d| d.id == crate::fake::HUNTSMAN_ID).unwrap()
    }

    #[test]
    fn actuation_dump_get_set_reset_roundtrip() {
        let def = huntsman();
        let mut dev = FakeDevice::for_def(&def);
        let (j, path) = journal();
        let mut checks = Checks::new(&def);

        // Dump reads all 83 keys on active profile 3
        let d: ActuationDump =
            from_raw(run(&mut dev, &def, 0x1F, &cmd("actuation.dump", json!({})), &j, &mut checks).unwrap().result)
                .unwrap();
        assert_eq!((d.profile, d.active_profile, d.profiles.len(), d.keys.len()), (3, Some(3), 6, 83));
        assert!(d.keys.iter().any(|k| k.key == 127 && k.name == "LEFT_GUI"));
        assert!(dev.writes().is_empty());

        // Set 0.1 mm on INSERT (75) -> exact (1382, 1638) using release_delta = 256
        let out = run(
            &mut dev,
            &def,
            0x1F,
            &cmd("actuation.set", json!({"profile": 3, "keys": ["INSERT"], "tenths": 1, "write": true})),
            &j,
            &mut checks,
        )
        .unwrap();
        let r: ActuationWriteResult = from_raw(out.result).unwrap();
        assert!(r.verified && !r.unchanged && r.partial_error.is_none());
        assert_eq!(r.after[0].threshold, ActuationThreshold { release_raw: 1382, press_raw: 1638 });
        assert!(out.log[0].contains("ONBOARD WRITE"));

        // Set 1.5 mm across >15 keys (multi-batch, 17 keys including INSERT and LEFT_GUI)
        let batch_keys: Vec<&str> = d.keys.iter().take(17).map(|k| k.name.as_str()).collect();
        let out2 = run(
            &mut dev,
            &def,
            0x1F,
            &cmd("actuation.set", json!({"profile": 3, "keys": batch_keys, "tenths": 15, "write": true})),
            &j,
            &mut checks,
        )
        .unwrap();
        let r2: ActuationWriteResult = from_raw(out2.result).unwrap();
        assert!(r2.verified && r2.applied_keys.len() == 17);

        // Reset --all only restores journaled keys (18 keys: 17 + INSERT) and skips the untouched 65 keys
        let out3 = run(
            &mut dev,
            &def,
            0x1F,
            &cmd("actuation.reset", json!({"profile": 3, "all": true, "write": true})),
            &j,
            &mut checks,
        )
        .unwrap();
        let r3: ActuationWriteResult = from_raw(out3.result).unwrap();
        assert!(r3.verified);
        assert_eq!(r3.applied_keys.len(), 18);
        assert_eq!(r3.skipped_keys.len(), 65);
        assert!(r3.after.iter().all(|k| k.threshold == ActuationThreshold { release_raw: 18018, press_raw: 19656 }));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn actuation_before_send_batch1_returns_err_and_closes_pending() {
        let def = huntsman();
        let mut dev = FakeDevice::for_def(&def);
        dev.fail_write_after(0, crate::fake::FakeWriteFail::BeforeSend);
        let (j, path) = journal();
        let mut checks = Checks::new(&def);
        let err = run(
            &mut dev,
            &def,
            0x1F,
            &cmd("actuation.set", json!({"profile": 3, "keys": ["A"], "tenths": 15, "write": true})),
            &j,
            &mut checks,
        )
        .unwrap_err();
        assert!(err.to_string().contains("lock busy"), "{err}");
        let lines: Vec<JournalEntry> =
            std::fs::read_to_string(&path).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!((lines[0].state, lines[1].state), (State::Pending, State::Failed));
        assert_eq!(lines[0].batch_id, lines[1].batch_id);
        let parsed: ActuationBatchOutcome = serde_json::from_str(&lines[1].after).unwrap();
        assert_eq!(parsed.unchanged, vec![31]);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn actuation_before_send_batch2_returns_partial_and_closes_pending() {
        let def = huntsman();
        let mut dev = FakeDevice::for_def(&def);
        dev.fail_write_after(1, crate::fake::FakeWriteFail::BeforeSend);
        let (j, path) = journal();
        let mut checks = Checks::new(&def);
        let keys: Vec<String> = def.actuation_keys().into_iter().take(17).map(|k| k.name).collect();
        let out = run(
            &mut dev,
            &def,
            0x1F,
            &cmd("actuation.set", json!({"profile": 3, "keys": keys, "tenths": 15, "write": true})),
            &j,
            &mut checks,
        )
        .unwrap();
        let r: ActuationWriteResult = from_raw(out.result).unwrap();
        assert!(!r.verified && r.partial_error.is_some());
        assert_eq!(r.applied_keys.len(), 15);
        assert_eq!(r.unchanged_keys.len(), 2);
        assert!(out.log[0].contains("PARTIAL/FAILED"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn actuation_after_send_and_mismatch_stop_remaining_batches() {
        let def = huntsman();
        let mut checks = Checks::new(&def);
        let keys: Vec<String> = def.actuation_keys().into_iter().take(20).map(|k| k.name).collect();

        // AfterSend on batch 1 (applied before ACK read timeout -> reconciled as applied, batch 2 untouched)
        let mut dev = FakeDevice::for_def(&def);
        dev.fail_write_after(0, crate::fake::FakeWriteFail::AfterSend);
        let (j, path) = journal();
        let out = run(
            &mut dev,
            &def,
            0x1F,
            &cmd("actuation.set", json!({"profile": 3, "keys": keys, "tenths": 15, "write": true})),
            &j,
            &mut checks,
        )
        .unwrap();
        let r: ActuationWriteResult = from_raw(out.result).unwrap();
        assert!(!r.verified && r.partial_error.is_some());
        assert_eq!(r.applied_keys.len(), 15);
        assert_eq!(r.unchanged_keys.len(), 5);
        let _ = std::fs::remove_file(path);

        // CorruptEcho on batch 1 stops batch 2
        let mut dev2 = FakeDevice::for_def(&def);
        dev2.fail_write_after(0, crate::fake::FakeWriteFail::CorruptEcho);
        let (j2, path2) = journal();
        let out2 = run(
            &mut dev2,
            &def,
            0x1F,
            &cmd("actuation.set", json!({"profile": 3, "keys": keys, "tenths": 15, "write": true})),
            &j2,
            &mut checks,
        )
        .unwrap();
        let r2: ActuationWriteResult = from_raw(out2.result).unwrap();
        assert!(!r2.verified && r2.partial_error.is_some());
        assert_eq!(r2.unchanged_keys.len(), 5);
        let _ = std::fs::remove_file(path2);

        // Read-back failure after batch 1 leaves batch 1 unknown and stops batch 2
        let mut dev3 = FakeDevice::for_def(&def);
        dev3.fail_read_after_writes(1);
        let (j3, path3) = journal();
        let out3 = run(
            &mut dev3,
            &def,
            0x1F,
            &cmd("actuation.set", json!({"profile": 3, "keys": keys, "tenths": 15, "write": true})),
            &j3,
            &mut checks,
        )
        .unwrap();
        let r3: ActuationWriteResult = from_raw(out3.result).unwrap();
        assert!(!r3.verified && r3.unknown_keys.len() == 15 && r3.unchanged_keys.len() == 5);
        let _ = std::fs::remove_file(path3);
    }

    #[test]
    fn actuation_orphan_reconciliation_blocks_ambiguous_keys_only() {
        let def = huntsman();
        let mut dev = FakeDevice::for_def(&def);
        let (j, path) = journal();
        let mut checks = Checks::new(&def);

        // History 1: crash before HID send on key 75 (INSERT) with no later write and unchanged current value -> harmless
        let orphan_ok = JournalEntry {
            t: 1,
            device: def.id.clone(),
            cmd: "actuation".into(),
            state: State::Pending,
            profile: Some(3),
            key: None,
            layer: None,
            batch_id: Some("b-orphan-1".into()),
            before: r#"{"75":[18018,19656]}"#.into(),
            after: r#"{"75":[19656,21294]}"#.into(),
        };
        j.record_strict(&orphan_ok, State::Pending).unwrap();
        let d: ActuationDump =
            from_raw(run(&mut dev, &def, 0x1F, &cmd("actuation.dump", json!({})), &j, &mut checks).unwrap().result)
                .unwrap();
        let k75 = d.keys.iter().find(|k| k.key == 75).unwrap();
        assert!(!k75.has_original && !k75.ambiguous_original);

        // History 2: orphan on key 31 (A), followed by external change + later paired write on key 31,
        // while key 32 (S) only has a clean paired write.
        let orphan_a = JournalEntry {
            batch_id: Some("b-orphan-a".into()),
            before: r#"{"31":[18018,19656]}"#.into(),
            after: r#"{"31":[19656,21294]}"#.into(),
            ..orphan_ok.clone()
        };
        j.record_strict(&orphan_a, State::Pending).unwrap();
        dev.set_actuation(3, 31, ActuationThreshold { release_raw: 21294, press_raw: 22932 });
        run(
            &mut dev,
            &def,
            0x1F,
            &cmd("actuation.set", json!({"profile": 3, "keys": ["A", "S"], "tenths": 16, "write": true})),
            &j,
            &mut checks,
        )
        .unwrap();

        let d2: ActuationDump =
            from_raw(run(&mut dev, &def, 0x1F, &cmd("actuation.dump", json!({})), &j, &mut checks).unwrap().result)
                .unwrap();
        let ka = d2.keys.iter().find(|k| k.key == 31).unwrap();
        let ks = d2.keys.iter().find(|k| k.key == 32).unwrap();
        assert!(ka.ambiguous_original && !ka.has_original);
        assert!(!ks.ambiguous_original && ks.has_original);

        // Explicit restore of ambiguous key A is blocked
        let e = run(
            &mut dev,
            &def,
            0x1F,
            &cmd("actuation.reset", json!({"profile": 3, "keys": ["A"], "write": true})),
            &j,
            &mut checks,
        )
        .unwrap_err();
        assert!(e.to_string().contains("ambiguously"), "{e}");

        // Restore --all skips ambiguous A and restores unaffected S cleanly
        let r: ActuationWriteResult = from_raw(
            run(
                &mut dev,
                &def,
                0x1F,
                &cmd("actuation.reset", json!({"profile": 3, "all": true, "write": true})),
                &j,
                &mut checks,
            )
            .unwrap()
            .result,
        )
        .unwrap();
        assert_eq!(r.applied_keys, vec![32]);
        assert!(r.skipped_keys.contains(&31));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn actuation_multi_slot_guard_blocks_unverified_device() {
        let mut def = huntsman();
        def.actuation.as_mut().unwrap().multi_profile_verified = false;
        let mut dev = FakeDevice::for_def(&def);
        let j = Journal { path: None };
        let mut checks = Checks::new(&def);
        let e = run(
            &mut dev,
            &def,
            0x1F,
            &cmd("actuation.set", json!({"profile": 3, "keys": ["A"], "tenths": 15, "write": true})),
            &j,
            &mut checks,
        )
        .unwrap_err();
        assert!(e.to_string().contains("inactive-slot isolation"), "{e}");
        assert!(dev.writes().is_empty());
    }

    #[test]
    fn actuation_strict_journal_failure_aborts_before_send() {
        let def = huntsman();
        let mut dev = FakeDevice::for_def(&def);
        // Point the journal at an existing directory so open_user_file fails.
        let bad_path = std::env::temp_dir();
        let j = Journal { path: Some(bad_path) };
        let mut checks = Checks::new(&def);
        let e = run(
            &mut dev,
            &def,
            0x1F,
            &cmd("actuation.set", json!({"profile": 3, "keys": ["A"], "tenths": 15, "write": true})),
            &j,
            &mut checks,
        )
        .unwrap_err();
        assert!(e.to_string().contains("journal"), "{e}");
        assert!(dev.writes().is_empty());
    }

    #[test]
    fn actuation_set_rejects_above_max_tenths_and_accepts_max() {
        let def = huntsman();
        let mut dev = FakeDevice::for_def(&def);
        let j = Journal { path: None };
        let mut checks = Checks::new(&def);

        let e = run(
            &mut dev,
            &def,
            0x1F,
            &cmd("actuation.set", json!({"profile": 3, "keys": ["A"], "tenths": 28, "write": true})),
            &j,
            &mut checks,
        )
        .unwrap_err();
        assert!(e.to_string().contains("outside 0.1 mm..=2.7 mm"), "{e}");
        assert!(dev.writes().is_empty());

        let r: ActuationWriteResult = from_raw(
            run(
                &mut dev,
                &def,
                0x1F,
                &cmd("actuation.set", json!({"profile": 3, "keys": ["A"], "tenths": 27, "write": true})),
                &j,
                &mut checks,
            )
            .unwrap()
            .result,
        )
        .unwrap();
        assert!(r.verified);
        assert_eq!(r.after[0].threshold, ActuationThreshold { release_raw: 42588, press_raw: 44226 });
    }

    #[test]
    fn keymap_reset_refuses_hypershift_without_journal_and_does_not_toggle() {
        let def = kb();
        let mut dev = FakeDevice::keyboard();
        let (j, path) = journal();
        // Hypershift reset with no journal entry must refuse rather than fall back to Normal-layer default.
        let fn_reset = cmd("keymap.reset", json!({"key": "P", "layer": "fn", "write": true}));
        let err = go(&mut dev, &def, 0x1F, &fn_reset, &j).unwrap_err();
        assert!(err.to_string().contains("hypershift"), "{err}");
        assert!(dev.writes().is_empty());

        // Normal-layer reset with no journal entry writes the device default and logs cmd = "keymap.reset",
        // so a second reset does NOT treat the first reset's `before` as a user original.
        dev.set_key(1, 26, 0, 17, &[4]);
        let normal_reset = cmd("keymap.reset", json!({"key": "P", "write": true}));
        let r1: WriteResult<KeyMapping> =
            from_raw(go(&mut dev, &def, 0x1F, &normal_reset, &j).unwrap().result).unwrap();
        assert_eq!(r1.after.function, Function::Key { modifiers: 0, usage: 0x13 });
        let r2: WriteResult<KeyMapping> =
            from_raw(go(&mut dev, &def, 0x1F, &normal_reset, &j).unwrap().result).unwrap();
        assert!(r2.unchanged && r2.after.function == Function::Key { modifiers: 0, usage: 0x13 });
        assert!(j.original(&def.id, 1, 26, Layer::Normal).is_none());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn strict_readers_abort_pre_write_and_mark_failed_on_readback_error() {
        struct FailGet {
            inner: FakeDevice,
            fail_match: (u8, u8),
            after_writes: usize,
            writes: usize,
        }
        impl Transport for FailGet {
            fn query(&mut self, r: &Report) -> Result<proto::Reply> {
                if !r.is_read_only() && r.class != 0x0F && (r.class, r.id) != (0x00, 0x04) {
                    self.writes += 1;
                }
                if (r.class, r.id) == self.fail_match && self.writes >= self.after_writes {
                    return Ok(proto::Reply {
                        status: proto::Status::Fail,
                        transaction_id: 0x1F,
                        size: 0,
                        class: r.class,
                        id: r.id,
                        raw: [0; proto::MAX_ARGS],
                    });
                }
                self.inner.query(r)
            }

            fn query_once(&mut self, r: &Report) -> Result<proto::Reply, QueryOnceError> {
                self.query(r).map_err(QueryOnceError::AfterSend)
            }
        }

        let def = mouse();
        let cases = [
            ((0x00, 0x85), cmd("performance.set", json!({"poll_hz": 500, "write": true}))),
            ((0x07, 0x83), cmd("power.set", json!({"idle_s": 600, "write": true}))),
            ((0x02, 0x94), cmd("scroll.set", json!({"mode": "free_spin", "write": true}))),
        ];

        for (fail_match, c) in cases {
            let (j, path) = journal();
            // Pre-write read failure aborts before sending any setter.
            let mut pre = FailGet { inner: FakeDevice::for_def(&def), fail_match, after_writes: 0, writes: 0 };
            let mut pre_checks = Checks::new(&def);
            if matches!(c, Command::ScrollSet(_)) {
                pre_checks.run_all(&mut pre.inner, &def, 0x1F);
            }
            assert!(run(&mut pre, &def, 0x1F, &c, &j, &mut pre_checks).is_err());
            assert!(pre.inner.setters().is_empty(), "{c:?} should not write on failed pre-read");

            // Post-write read-back failure journals State::Failed and returns Err.
            let mut post = FailGet { inner: FakeDevice::for_def(&def), fail_match, after_writes: 1, writes: 0 };
            // Seed scroll check so scroll.set hits verified_write directly.
            let mut checks = Checks::new(&def);
            if matches!(c, Command::ScrollSet(_)) {
                checks.run_all(&mut post.inner, &def, 0x1F);
            }
            assert!(run(&mut post, &def, 0x1F, &c, &j, &mut checks).is_err());
            let last: JournalEntry =
                serde_json::from_str(std::fs::read_to_string(&path).unwrap().lines().last().unwrap()).unwrap();
            assert_eq!(last.state, State::Failed, "{c:?} should journal failed on read-back error");
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn actuation_final_readback_failure_reports_unverified_with_observed_values() {
        struct FailFinalGet {
            inner: FakeDevice,
            gets_after_write: usize,
            wrote: bool,
        }
        impl Transport for FailFinalGet {
            fn query(&mut self, r: &Report) -> Result<proto::Reply> {
                if (r.class, r.id) == (actuation::CLASS, actuation::GET_V3) && self.wrote {
                    self.gets_after_write += 1;
                    // First post-write GET_V3 is the per-batch read-back (succeeds); second is the final read-back.
                    if self.gets_after_write >= 2 {
                        return Ok(proto::Reply {
                            status: proto::Status::Fail,
                            transaction_id: 0x1F,
                            size: 0,
                            class: r.class,
                            id: r.id,
                            raw: [0; proto::MAX_ARGS],
                        });
                    }
                }
                if (r.class, r.id) == (actuation::CLASS, actuation::SET_V3) {
                    self.wrote = true;
                }
                self.inner.query(r)
            }

            fn query_once(&mut self, r: &Report) -> Result<proto::Reply, QueryOnceError> {
                if (r.class, r.id) == (actuation::CLASS, actuation::SET_V3) {
                    self.wrote = true;
                }
                self.inner.query_once(r)
            }
        }

        let def = huntsman();
        let mut dev = FailFinalGet { inner: FakeDevice::for_def(&def), gets_after_write: 0, wrote: false };
        let (j, path) = journal();
        let mut checks = Checks::new(&def);
        let out = run(
            &mut dev,
            &def,
            0x1F,
            &cmd("actuation.set", json!({"profile": 3, "keys": ["A"], "tenths": 15, "write": true})),
            &j,
            &mut checks,
        )
        .unwrap();
        let r: ActuationWriteResult = from_raw(out.result).unwrap();
        assert!(!r.verified);
        assert!(r.partial_error.as_deref().unwrap().contains("final read-back failed"));
        // Uses the per-batch verified read-back (1.5 mm) rather than stale before_map (1.2 mm).
        assert_eq!(r.after[0].press_tenths, 15);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn actuation_journal_preserves_proven_original_and_fails_closed_on_malformed_failed_entry() {
        let def = huntsman();
        let (j, path) = journal();
        let base_entry = |state: State, bid: &str, before: &str, after: &str| JournalEntry {
            t: 1,
            device: def.id.clone(),
            cmd: "actuation".into(),
            state,
            profile: Some(3),
            key: None,
            layer: None,
            batch_id: Some(bid.into()),
            before: before.into(),
            after: after.into(),
        };

        // Proven original for key 31 from a Done write, followed by a later Orphan on key 31.
        let proven = ActuationThreshold { release_raw: 18018, press_raw: 19656 };
        let changed = ActuationThreshold { release_raw: 22932, press_raw: 24570 };
        j.record_strict(
            &base_entry(State::Pending, "b1", r#"{"31":[18018,19656]}"#, r#"{"31":[22932,24570]}"#),
            State::Pending,
        )
        .unwrap();
        j.record_strict(
            &base_entry(State::Done, "b1", r#"{"31":[18018,19656]}"#, r#"{"31":[22932,24570]}"#),
            State::Done,
        )
        .unwrap();
        j.record_strict(
            &base_entry(State::Pending, "b2", r#"{"31":[22932,24570]}"#, r#"{"31":[26208,27846]}"#),
            State::Pending,
        )
        .unwrap();

        // Malformed Failed outcome for key 32 must fail closed (mark ambiguous, not silently ignore).
        j.record_strict(
            &base_entry(State::Pending, "b3", r#"{"32":[18018,19656]}"#, r#"{"32":[22932,24570]}"#),
            State::Pending,
        )
        .unwrap();
        j.record_strict(&base_entry(State::Failed, "b3", r#"{"32":[18018,19656]}"#, "not valid json"), State::Failed)
            .unwrap();

        let current = HashMap::from([(31u8, changed), (32u8, changed)]);
        let orig = j.actuation_originals(&def.id, 3, &current);
        assert_eq!(orig.originals.get(&31), Some(&proven));
        assert!(!orig.ambiguous.contains(&31));
        assert!(orig.ambiguous.contains(&32));
        assert!(!orig.originals.contains_key(&32));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn info_get_retries_when_keyboard_info_fails_transiently() {
        struct TransientKbInfo {
            inner: FakeDevice,
            fail_once: bool,
        }
        impl Transport for TransientKbInfo {
            fn query(&mut self, r: &Report) -> Result<proto::Reply> {
                if (r.class, r.id) == (0x00, 0x86) && self.fail_once {
                    self.fail_once = false;
                    return Ok(proto::Reply {
                        status: proto::Status::Fail,
                        transaction_id: 0x1F,
                        size: 0,
                        class: 0x00,
                        id: 0x86,
                        raw: [0; proto::MAX_ARGS],
                    });
                }
                self.inner.query(r)
            }

            fn query_once(&mut self, r: &Report) -> Result<proto::Reply, QueryOnceError> {
                self.query(r).map_err(QueryOnceError::AfterSend)
            }
        }

        let def = kb();
        let mut dev = TransientKbInfo { inner: FakeDevice::keyboard(), fail_once: true };
        let j = Journal { path: None };
        let mut checks = Checks::new(&def);
        let first: DeviceDetails =
            from_raw(run(&mut dev, &def, 0x1F, &Command::InfoGet, &j, &mut checks).unwrap().result).unwrap();
        assert!(first.firmware.is_some() && first.layout_code.is_none());
        assert!(checks.details.is_none(), "incomplete keyboard info must not be cached");

        let second: DeviceDetails =
            from_raw(run(&mut dev, &def, 0x1F, &Command::InfoGet, &j, &mut checks).unwrap().result).unwrap();
        assert_eq!(second.layout_code, Some(1));
        assert!(checks.details.is_some(), "complete keyboard info should be cached");
    }

    #[test]
    fn profile_dial_and_oled_reject_short_replies() {
        struct EmptyOk;
        impl Transport for EmptyOk {
            fn query(&mut self, r: &Report) -> Result<proto::Reply> {
                Ok(proto::Reply {
                    status: proto::Status::Ok,
                    transaction_id: 0x1F,
                    size: 0,
                    class: r.class,
                    id: r.id,
                    raw: [0; proto::MAX_ARGS],
                })
            }

            fn query_once(&mut self, r: &Report) -> Result<proto::Reply, QueryOnceError> {
                self.query(r).map_err(QueryOnceError::AfterSend)
            }
        }

        let def = kb();
        let j = Journal { path: None };
        let mut checks = Checks::new(&def);
        let mut t = EmptyOk;
        assert!(run(&mut t, &def, 0x1F, &Command::ProfileList, &j, &mut checks).is_err());
        assert!(run(&mut t, &def, 0x1F, &cmd("dial.get", json!({})), &j, &mut checks).is_err());
        assert!(run(&mut t, &def, 0x1F, &Command::OledGet, &j, &mut checks).is_err());
        assert!(run(&mut t, &def, 0x1F, &cmd("oled.set", json!({"brightness": 50, "write": true})), &j, &mut checks)
            .is_err());
    }
}
