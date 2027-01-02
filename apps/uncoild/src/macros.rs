//! Macros in the device's own memory: list, read, create, replace, delete.
//!
//! Flash writes can be acknowledged and still leave the memory blank (seen by secbird's author on a
//! Basilisk V3), so everything written is read back and written again if it differs. A macro that cannot be
//! stored whole is deleted again, and a replaced one is put back from the copy read before. The command that
//! formats macro memory, erasing every macro, is never sent.

use crate::exec::{self, Journal, JournalEntry, KeyAt, Lighting, Outcome, State};
use anyhow::{anyhow, bail, Context, Result};
use std::time::{Duration, Instant};
use uncoil_core::device::DeviceDef;
use uncoil_core::features::keymap::Function;
use uncoil_core::features::macros::{self as mac, MacroStorage, CHUNK, HEADER_LEN};
use uncoil_core::features::{profile, Feature};
use uncoil_core::ipc::{
    self, MacroCreateArgs, MacroDeleteArgs, MacroEntry, MacroInfo, MacroList, MacroReplaceArgs, WriteResult,
};
use uncoil_core::proto::{query_ok, query_read, Reply, Report, Transport};

/// Times a piece is written, or read, before giving up on it.
const TRIES: usize = 3;
/// Longest a delete looks for keys that use the macro; clients stop waiting after `control::DEVICE_TIMEOUT`.
const SCAN_LIMIT: Duration = Duration::from_secs(9);
/// Largest macro uncoil reads whole. It must hold a copy to replace or delete one.
const MAX_COPY: usize = 8 * 1024;

/// A macro as the device holds it.
struct Stored {
    id: u16,
    size: u32,
    header: Vec<u8>,
    /// `None`: longer than [`MAX_COPY`].
    data: Option<Vec<u8>>,
}

impl Stored {
    fn entry(&self) -> MacroEntry {
        MacroEntry {
            id: self.id,
            name: mac::header_name(&self.header),
            size: self.size,
            steps: self.data.as_deref().and_then(mac::decode).map(|s| mac::steps_text(&s)),
        }
    }

    /// Everything needed to put it back, for the journal.
    fn copy(&self) -> String {
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02X}")).collect::<String>();
        format!("macro {} header {} steps {}", self.id, hex(&self.header), hex(self.data.as_deref().unwrap_or(&[])))
    }

    /// The steps, which uncoil needs a copy of before it erases them.
    fn data(&self) -> Result<&[u8]> {
        self.data
            .as_deref()
            .ok_or_else(|| anyhow!("macro {} is too long for uncoil to keep a copy of, so it leaves it alone", self.id))
    }
}

/// Send one report, waiting out another program that holds the Razer device lock.
fn patiently<T>(mut f: impl FnMut() -> Result<T>) -> Result<T> {
    for _ in 1..TRIES {
        match f() {
            Err(e) if uncoil_hid::guard::is_busy(&e) => {}
            r => return r,
        }
    }
    f()
}

fn send(t: &mut dyn Transport, r: &Report) -> Result<()> {
    patiently(|| query_ok(t, r)).map(drop)
}

/// Read one piece; a late reply to the piece before it fails `parse`, so ask again.
fn read<T>(t: &mut dyn Transport, r: &Report, parse: impl Fn(&Reply) -> Result<T>) -> Result<T> {
    for _ in 1..TRIES {
        if let Ok(v) = parse(&patiently(|| query_read(t, r))?) {
            return Ok(v);
        }
    }
    parse(&patiently(|| query_read(t, r))?)
}

fn storage(t: &mut dyn Transport, tid: u8) -> Result<MacroStorage> {
    read(t, &mac::get_storage(tid), |r| Ok(mac::parse_storage(r)))
}

fn ids(t: &mut dyn Transport, tid: u8, max: u16) -> Result<Vec<u16>> {
    let count = read(t, &mac::get_count(tid), |r| Ok(mac::parse_count(r)))?;
    if count > max {
        bail!("the device reports {count} macros but room for {max}");
    }
    let mut out: Vec<u16> = vec![];
    while out.len() < count as usize {
        let (start, n) = (out.len() as u16, (count as usize - out.len()).min(mac::IDS_PER_READ));
        out.extend(read(t, &mac::get_ids(tid, start, n), |r| mac::parse_ids(r, start, n))?);
    }
    Ok(out)
}

fn size_of(t: &mut dyn Transport, tid: u8, id: u16) -> Result<u32> {
    read(t, &mac::get_size(tid, id), |r| mac::parse_size(r, id))
}

/// Offsets and lengths of the reports that carry `len` bytes.
fn pieces(len: usize) -> impl Iterator<Item = (usize, usize)> {
    (0..len).step_by(CHUNK).map(move |at| (at, CHUNK.min(len - at)))
}

fn read_header(t: &mut dyn Transport, tid: u8, id: u16) -> Result<Vec<u8>> {
    read_header_to(t, tid, id, HEADER_LEN)
}

/// The header's first `len` bytes.
fn read_header_to(t: &mut dyn Transport, tid: u8, id: u16, len: usize) -> Result<Vec<u8>> {
    let mut out = vec![];
    for (at, n) in pieces(len) {
        out.extend(read(t, &mac::get_header(tid, id, at, n)?, |r| mac::parse_header(r, id, at, n))?);
    }
    Ok(out)
}

fn read_data(t: &mut dyn Transport, tid: u8, id: u16, size: usize) -> Result<Vec<u8>> {
    let mut out = vec![];
    for (at, n) in pieces(size) {
        out.extend(read(t, &mac::get_data(tid, id, at, n)?, |r| mac::parse_data(r, id, at, n))?);
    }
    Ok(out)
}

/// Read macro `id`, which must be in `known`.
fn read_macro(t: &mut dyn Transport, tid: u8, id: u16, known: &[u16]) -> Result<Stored> {
    if !known.contains(&id) {
        bail!("the device has no macro {id}");
    }
    let size = size_of(t, tid, id)?;
    let header = read_header(t, tid, id)?;
    let data = if size as usize <= MAX_COPY { Some(read_data(t, tid, id, size as usize)?) } else { None };
    Ok(Stored { id, size, header, data })
}

/// The read-only check before any macro write: the memory's own numbers must make sense.
pub fn check(t: &mut dyn Transport, tid: u8) -> Result<String> {
    let s = storage(t, tid)?;
    if s.max_macros == 0 || s.total_bytes == 0 || s.free_bytes as u64 + s.recyclable_bytes as u64 > s.total_bytes as u64
    {
        bail!(
            "macro memory reads {} free and {} recyclable of {} bytes, for {} macros",
            s.free_bytes,
            s.recyclable_bytes,
            s.total_bytes,
            s.max_macros
        );
    }
    let ids = ids(t, tid, s.max_macros)?;
    if let Some(bad) = ids.iter().find(|&&id| id == 0) {
        bail!("the macro list has an entry with id {bad}");
    }
    if let Some(&id) = ids.first() {
        let size = size_of(t, tid, id)?;
        if size > s.total_bytes {
            bail!("macro {id} reads {size} bytes long, more than the memory holds");
        }
    }
    Ok(format!("{} macros, {} of {} bytes free", ids.len(), s.free_bytes, s.total_bytes))
}

pub fn list(t: &mut dyn Transport, tid: u8) -> Result<Outcome> {
    let storage = storage(t, tid)?;
    let macros = ids(t, tid, storage.max_macros)?
        .into_iter()
        .map(|id| {
            let name = mac::header_name(&read_header_to(t, tid, id, 2 * CHUNK)?);
            Ok(MacroInfo { id, name, size: size_of(t, tid, id)? })
        })
        .collect::<Result<_>>()?;
    Ok(Outcome::value(ipc::raw(&MacroList { storage, macros })))
}

pub fn get(t: &mut dyn Transport, tid: u8, id: u16) -> Result<Outcome> {
    let max = storage(t, tid)?.max_macros;
    let known = ids(t, tid, max)?;
    Ok(Outcome::value(ipc::raw(&read_macro(t, tid, id, &known)?.entry())))
}

/// Write `want` with `reports` until `read_back` returns it.
fn write_until_it_sticks(
    t: &mut dyn Transport,
    what: &str,
    reports: &[Report],
    want: &[u8],
    read_back: impl Fn(&mut dyn Transport) -> Result<Vec<u8>>,
) -> Result<()> {
    for _ in 0..TRIES {
        for r in reports {
            send(t, r).with_context(|| format!("writing the {what}"))?;
        }
        if read_back(t)? == want {
            return Ok(());
        }
    }
    bail!("the {what} still read back wrong after {TRIES} tries")
}

/// Store a macro under a free id.
fn store(t: &mut dyn Transport, tid: u8, id: u16, header: &[u8], data: &[u8]) -> Result<()> {
    let size = data.len() as u32;
    if let Err(e) = send(t, &mac::create(tid, id, size)) {
        // the transport repeats a request whose answer is late; the repeat fails because the first one worked
        if size_of(t, tid, id).ok() != Some(size) {
            return Err(e.context("making room for the macro"));
        }
    }
    write_until_it_sticks(t, "macro's name", &mac::set_header(tid, id, header), header, |t| read_header(t, tid, id))?;
    write_until_it_sticks(t, "steps", &mac::set_data(tid, id, data), data, |t| read_data(t, tid, id, data.len()))
}

fn erase(t: &mut dyn Transport, tid: u8, id: u16, max: u16) -> Result<()> {
    match send(t, &mac::delete(tid, id)) {
        // as in `store`: a repeated delete fails although the macro is gone
        Err(e) if ids(t, tid, max).map_or(true, |l| l.contains(&id)) => Err(e.context("deleting the macro")),
        _ => Ok(()),
    }
}

fn need_room(s: &MacroStorage, bytes: u32) -> Result<()> {
    if bytes <= s.free_bytes {
        return Ok(());
    }
    let more = match s.recyclable_bytes {
        0 => String::new(),
        n => format!(" Deleted macros still take up {n} bytes, which uncoil can't free; Razer Synapse can."),
    };
    bail!("not enough macro memory: this needs {bytes} bytes and {} are free.{more}", s.free_bytes)
}

/// A random id for the header, by which Synapse tells macros apart.
fn guid() -> [u8; 16] {
    use std::hash::{BuildHasher, Hasher, RandomState};
    let mut out = [0u8; 16];
    for half in out.chunks_mut(8) {
        half.copy_from_slice(&RandomState::new().build_hasher().finish().to_le_bytes());
    }
    out
}

fn written(def: &DeviceDef, line: String, before: Option<MacroEntry>, after: Option<MacroEntry>) -> Outcome {
    Outcome {
        result: ipc::raw(&WriteResult { before, after, verified: true, unchanged: false }),
        lighting: Lighting::Unchanged,
        // names only: the steps may be something typed
        log: vec![format!("ONBOARD WRITE {}: {line} (verified true)", def.id)],
    }
}

pub fn create(
    t: &mut dyn Transport,
    def: &DeviceDef,
    tid: u8,
    a: &MacroCreateArgs,
    journal: &Journal,
) -> Result<Outcome> {
    let name = mac::check_name(&a.name)?;
    let steps = mac::parse_steps(&a.steps)?;
    let data = mac::encode(&steps);
    let room = storage(t, tid)?;
    need_room(&room, mac::footprint(data.len()))?;
    let known = ids(t, tid, room.max_macros)?;
    let id = (1..=room.max_macros)
        .find(|i| !known.contains(i))
        .ok_or_else(|| anyhow!("the device is full: it holds at most {} macros", room.max_macros))?;
    let new = Stored { id, size: data.len() as u32, header: mac::header(guid(), name, steps.len()), data: Some(data) };

    let e = JournalEntry { before: "none".into(), after: new.copy(), ..JournalEntry::new(def, "macro.create") };
    journal.record(&e, State::Pending);
    if let Err(err) = store(t, tid, id, &new.header, new.data()?) {
        let left = match erase(t, tid, id, room.max_macros) {
            Ok(()) => "nothing was kept".to_string(),
            Err(x) => format!("an unfinished macro {id} may be left: {x:#}"),
        };
        journal.record(&JournalEntry { after: format!("{err:#}; {left}"), ..e }, State::Failed);
        return Err(err.context(format!("the macro was not saved ({left})")));
    }
    journal.record(&e, State::Done);
    Ok(written(def, format!("macro {id} \"{name}\" created"), None, Some(new.entry())))
}

pub fn replace(
    t: &mut dyn Transport,
    def: &DeviceDef,
    tid: u8,
    a: &MacroReplaceArgs,
    journal: &Journal,
) -> Result<Outcome> {
    let id = a.id;
    let steps = mac::parse_steps(&a.steps)?;
    let data = mac::encode(&steps);
    let room = storage(t, tid)?;
    let known = ids(t, tid, room.max_macros)?;
    let old = read_macro(t, tid, id, &known)?;
    let (before, old_data) = (old.entry(), old.data()?);
    let name = match &a.name {
        Some(n) => mac::check_name(n)?,
        None => &before.name,
    };
    if name == before.name && old_data == data {
        let same = WriteResult { before: Some(before.clone()), after: Some(before), verified: true, unchanged: true };
        return Ok(Outcome::value(ipc::raw(&same)));
    }
    // the old macro's memory is not free again after deleting it, and putting it back needs as much again
    need_room(&room, mac::footprint(data.len()) + mac::footprint(old_data.len()))?;
    let header = mac::header(mac::header_guid(&old.header), name, steps.len());
    let new = Stored { id, size: data.len() as u32, header, data: Some(data) };

    let e = JournalEntry { before: old.copy(), after: new.copy(), ..JournalEntry::new(def, "macro.replace") };
    journal.record(&e, State::Pending);
    let max = room.max_macros;
    let done = erase(t, tid, id, max).and_then(|()| store(t, tid, id, &new.header, new.data()?));
    if let Err(err) = done {
        let left = match put_back(t, tid, &old, max) {
            Ok(()) => "the old one is back".to_string(),
            Err(x) => format!("the old one could not be put back: {x:#}; onboard-writes.jsonl has a copy"),
        };
        journal.record(&JournalEntry { after: format!("{err:#}; {left}"), ..e }, State::Failed);
        return Err(err.context(format!("the macro was not changed ({left})")));
    }
    journal.record(&e, State::Done);
    Ok(written(def, format!("macro {id} \"{name}\" changed"), Some(before), Some(new.entry())))
}

/// After a failed replace: whatever holds the id now goes, unless it is still the old macro.
fn put_back(t: &mut dyn Transport, tid: u8, old: &Stored, max: u16) -> Result<()> {
    let known = ids(t, tid, max)?;
    if known.contains(&old.id) {
        // If reading the replacement fails (e.g. half-written flash), proceed to erase and restore.
        if let Ok(now) = read_macro(t, tid, old.id, &known) {
            if now.header == old.header && now.data == old.data {
                return Ok(());
            }
        }
        erase(t, tid, old.id, max)?;
    }
    store(t, tid, old.id, &old.header, old.data()?)
}

pub fn delete(
    t: &mut dyn Transport,
    def: &DeviceDef,
    tid: u8,
    a: &MacroDeleteArgs,
    journal: &Journal,
) -> Result<Outcome> {
    let max = storage(t, tid)?.max_macros;
    let known = ids(t, tid, max)?;
    let old = read_macro(t, tid, a.id, &known)?;
    old.data()?;
    let used = keys_playing(t, def, tid, a.id)?;
    if !used.is_empty() {
        bail!("macro {} is still used by {}. Give that something else to do first.", a.id, used.join(", "));
    }
    let e = JournalEntry { before: old.copy(), after: "none".into(), ..JournalEntry::new(def, "macro.delete") };
    journal.record(&e, State::Pending);
    let gone = erase(t, tid, a.id, max).and_then(|()| {
        if ids(t, tid, max)?.contains(&a.id) {
            bail!("the device still lists macro {}", a.id);
        }
        Ok(())
    });
    if let Err(err) = gone {
        journal.record(&JournalEntry { after: format!("{err:#}"), ..e }, State::Failed);
        return Err(err);
    }
    journal.record(&e, State::Done);
    let before = old.entry();
    Ok(written(def, format!("macro {} \"{}\" deleted", a.id, before.name), Some(before), None))
}

/// Refuse to point a key at a macro the device doesn't have. A device whose macro memory can't be read is
/// given the benefit of the doubt: it may be a mapping Synapse made, being put back.
pub fn must_exist(t: &mut dyn Transport, def: &DeviceDef, tid: u8, f: &Function) -> Result<()> {
    let Some(id) = f.macro_id().filter(|_| def.has(Feature::Macros)) else { return Ok(()) };
    match storage(t, tid).and_then(|s| ids(t, tid, s.max_macros)) {
        Ok(known) if !known.contains(&id) => bail!("the device has no macro {id}"),
        _ => Ok(()),
    }
}

/// Keys that play macro `id`, on every layer of every profile the device has.
fn keys_playing(t: &mut dyn Transport, def: &DeviceDef, tid: u8, id: u16) -> Result<Vec<String>> {
    let Some(km) = def.keymap.as_ref().filter(|_| def.has(Feature::Keymap)) else { return Ok(vec![]) };
    let profiles =
        if def.has(Feature::Profiles) { profile::parse_ids(&query_read(t, &profile::get_ids(tid))?) } else { vec![1] };
    if profiles.is_empty() {
        bail!("profile list (05/81) returned no profiles; refusing to delete macro {id} without checking key mappings");
    }
    let (mut used, start) = (vec![], Instant::now());
    for &profile in &profiles {
        for &layer in &km.layers {
            for key in &km.keys {
                if start.elapsed() > SCAN_LIMIT {
                    bail!("checking which keys use macro {id} took too long, so it was not deleted");
                }
                let f: Function = exec::read_key(t, tid, KeyAt { km, key, profile, layer })?.function;
                if f.macro_id() == Some(id) {
                    used.push(format!("{} ({} layer, profile {profile})", key.name, layer.as_str()));
                }
            }
        }
    }
    Ok(used)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checks::Checks;
    use crate::fake::FakeDevice;
    use serde::de::DeserializeOwned;
    use serde_json::json;
    use uncoil_core::ipc::Command;

    fn mouse() -> DeviceDef {
        uncoil_core::device::builtin().into_iter().find(|d| d.id == "razer-basilisk-v3-pro").unwrap()
    }

    fn go<T: DeserializeOwned>(dev: &mut FakeDevice, cmd: &str, args: serde_json::Value) -> Result<T> {
        go_logged(dev, cmd, args, &Journal { path: None }).map(|(v, _)| v)
    }

    fn go_logged<T: DeserializeOwned>(
        dev: &mut FakeDevice,
        cmd: &str,
        args: serde_json::Value,
        j: &Journal,
    ) -> Result<(T, Vec<String>)> {
        let def = mouse();
        let c = Command::from_parts(cmd, Some(&args.to_string())).unwrap();
        let out = exec::run(dev, &def, 0x1F, &c, j, &mut Checks::new(&def))?;
        Ok((serde_json::from_str(out.result.get()).unwrap(), out.log))
    }

    type Written = WriteResult<Option<MacroEntry>>;

    fn names(dev: &mut FakeDevice) -> Vec<(u16, String)> {
        let l: MacroList = go(dev, "macro.list", json!({})).unwrap();
        l.macros.into_iter().map(|m| (m.id, m.name)).collect()
    }

    fn steps(dev: &mut FakeDevice, id: u16) -> Option<String> {
        go::<MacroEntry>(dev, "macro.get", json!({ "id": id })).unwrap().steps
    }

    const LONG: &str = "tap H, tap E, tap L, tap L, tap O, tap SPACE, tap W, tap O, tap R, tap L, tap D, wait 500, \
                        click left, wheel up";

    #[test]
    fn create_read_replace_delete() {
        let mut dev = FakeDevice::for_def(&mouse());
        // the fake starts with one macro, as Synapse would leave it
        assert_eq!(names(&mut dev), [(1, "Copy".to_string())]);
        let w: Written =
            go(&mut dev, "macro.create", json!({"name": " Hello ", "steps": LONG, "write": true})).unwrap();
        let made = w.after.unwrap();
        assert!(w.verified && w.before.is_none());
        assert_eq!((made.id, made.name.as_str(), made.steps.as_deref()), (2, "Hello", Some(LONG)));
        assert_eq!(names(&mut dev), [(1, "Copy".into()), (2, "Hello".into())]);
        assert_eq!(steps(&mut dev, 2).as_deref(), Some(LONG));

        // same id after a change; a name left out stays
        let w: Written = go(&mut dev, "macro.replace", json!({"id": 2, "steps": "tap B", "write": true})).unwrap();
        assert_eq!(w.before.unwrap().steps.as_deref(), Some(LONG));
        let after = w.after.unwrap();
        assert_eq!((after.id, after.name.as_str(), after.steps.as_deref()), (2, "Hello", Some("tap B")));
        // the same again writes nothing
        let n = dev.setters().len();
        let w: Written = go(&mut dev, "macro.replace", json!({"id": 2, "steps": "tap B", "write": true})).unwrap();
        assert!(w.unchanged);
        assert_eq!(dev.setters().len(), n);

        let w: Written = go(&mut dev, "macro.delete", json!({"id": 2, "write": true})).unwrap();
        assert!(w.after.is_none());
        assert_eq!(names(&mut dev), [(1, "Copy".into())]);
        let e = go::<MacroEntry>(&mut dev, "macro.get", json!({"id": 2})).unwrap_err();
        assert!(e.to_string().contains("no macro 2"), "{e}");
        // only the documented macro commands went out: never a format (06/0A) or anything else
        assert!(dev.setters().iter().all(|(c, id, _)| *c == 6 && [0x08, 0x09, 0x0C, 0x03].contains(id)));
    }

    #[test]
    fn writes_need_the_flag_and_a_sane_memory() {
        let mut dev = FakeDevice::for_def(&mouse());
        let e = go::<Written>(&mut dev, "macro.create", json!({"name": "x", "steps": "tap A"})).unwrap_err();
        assert!(e.to_string().contains("write=true"), "{e}");
        assert!(dev.setters().is_empty());
        // not yet confirmed on the BlackWidow, so its memory has to read sensibly first
        let keyboard =
            uncoil_core::device::builtin().into_iter().find(|d| d.id == "razer-blackwidow-v4-pro-75").unwrap();
        let mut dev = FakeDevice::for_def(&keyboard);
        dev.macros().max_id = 0;
        let args = json!({"name": "x", "steps": "tap A", "write": true}).to_string();
        let c = Command::from_parts("macro.create", Some(&args)).unwrap();
        let j = Journal { path: None };
        let e = exec::run(&mut dev, &keyboard, 0x1F, &c, &j, &mut Checks::new(&keyboard)).err().unwrap();
        assert_eq!(e.downcast_ref::<ipc::CodedError>().unwrap().code, ipc::codes::CHECK_FAILED, "{e}");
        assert!(dev.setters().is_empty());
    }

    #[test]
    fn bad_input_reaches_nothing() {
        let mut dev = FakeDevice::for_def(&mouse());
        for a in [
            json!({"name": "x", "steps": "down A", "write": true}),
            json!({"name": " ", "steps": "tap A", "write": true}),
        ] {
            assert!(go::<Written>(&mut dev, "macro.create", a).is_err());
        }
        assert!(go::<Written>(&mut dev, "macro.delete", json!({"id": 9, "write": true})).is_err());
        assert!(dev.setters().is_empty());
    }

    #[test]
    fn a_write_that_leaves_flash_blank_is_repeated() {
        let mut dev = FakeDevice::for_def(&mouse());
        dev.macros().blank_writes = 2;
        let w: Written = go(&mut dev, "macro.create", json!({"name": "x", "steps": LONG, "write": true})).unwrap();
        assert_eq!(steps(&mut dev, w.after.unwrap().id).as_deref(), Some(LONG));
    }

    #[test]
    fn a_macro_that_never_sticks_is_not_left_behind() {
        let mut dev = FakeDevice::for_def(&mouse());
        dev.macros().blank_writes = 1000;
        let a = json!({"name": "x", "steps": "tap A", "write": true});
        let e = format!("{:#}", go::<Written>(&mut dev, "macro.create", a).unwrap_err());
        assert!(e.contains("not saved (nothing was kept)"), "{e}");
        assert_eq!(names(&mut dev).len(), 1);
    }

    #[test]
    fn a_failed_replace_puts_the_old_macro_back() {
        let mut dev = FakeDevice::for_def(&mouse());
        let old = steps(&mut dev, 1);
        // the new header (4 reports) goes wrong three times, then the memory behaves again
        dev.macros().blank_writes = 12;
        let a = json!({"id": 1, "name": "New", "steps": "tap A", "write": true});
        let e = format!("{:#}", go::<Written>(&mut dev, "macro.replace", a).unwrap_err());
        assert!(e.contains("not changed (the old one is back)"), "{e}");
        assert_eq!(names(&mut dev), [(1, "Copy".into())]);
        assert_eq!(steps(&mut dev, 1), old);
        // refused before anything is erased: the device keeps the old one
        dev.fail_on(6, 0x03);
        let a = json!({"id": 1, "steps": "tap A", "write": true});
        let e = format!("{:#}", go::<Written>(&mut dev, "macro.replace", a).unwrap_err());
        assert!(e.contains("the old one is back"), "{e}");
        assert_eq!(steps(&mut dev, 1), old);
    }

    #[test]
    fn a_macro_in_use_is_not_deleted() {
        let mut dev = FakeDevice::for_def(&mouse());
        dev.set_key(1, 4, 1, 4, &[0, 1]);
        let e = go::<Written>(&mut dev, "macro.delete", json!({"id": 1, "write": true})).unwrap_err();
        assert!(e.to_string().contains("BACK (hypershift layer, profile 1)"), "{e}");
        assert!(dev.setters().is_empty());
        let map = |dev: &mut FakeDevice, id: u16| {
            let a = json!({"key": "FORWARD", "function": format!("hold-macro {id}"), "write": true});
            go::<WriteResult<ipc::KeyMapping>>(dev, "keymap.set", a)
        };
        assert!(map(&mut dev, 7).unwrap_err().to_string().contains("no macro 7"));
        assert_eq!(map(&mut dev, 1).unwrap().after.description, "plays macro 1 while held");
        // but it can be changed, and the key keeps pointing at it
        go::<Written>(&mut dev, "macro.replace", json!({"id": 1, "steps": "tap A", "write": true})).unwrap();
        assert_eq!(names(&mut dev)[0].0, 1);
    }

    #[test]
    fn a_full_memory_is_said_so_before_anything_is_erased() {
        let mut dev = FakeDevice::for_def(&mouse());
        dev.macros().free = 512;
        dev.macros().recyclable = 1024;
        let e = go::<Written>(&mut dev, "macro.replace", json!({"id": 1, "steps": "tap A", "write": true}));
        let e = e.unwrap_err().to_string();
        assert!(e.contains("needs 1024 bytes and 512 are free") && e.contains("1024 bytes"), "{e}");
        assert!(dev.setters().is_empty());
    }

    #[test]
    fn foreign_steps_show_as_unknown_and_survive_a_failed_replace() {
        let mut dev = FakeDevice::for_def(&mouse());
        let raw = vec![5, 0, 0xE9, 5, 0, 0];
        dev.macros().stored.get_mut(&1).unwrap().1 = raw.clone();
        assert_eq!(steps(&mut dev, 1), None);
        dev.macros().blank_writes = 12;
        assert!(go::<Written>(&mut dev, "macro.replace", json!({"id": 1, "steps": "tap A", "write": true})).is_err());
        assert_eq!(dev.macros().stored[&1].1, raw);
    }

    #[test]
    fn more_ids_than_one_reply_holds() {
        let mut dev = FakeDevice::for_def(&mouse());
        for i in 2..=70 {
            let one = dev.macros().stored[&1].clone();
            dev.macros().stored.insert(i, one);
        }
        assert_eq!(names(&mut dev).len(), 70);
    }

    #[test]
    fn the_journal_can_restore_and_the_log_keeps_quiet() {
        let path = std::env::temp_dir().join(format!("uncoil-test-macros-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let j = Journal { path: Some(path.clone()) };
        let mut dev = FakeDevice::for_def(&mouse());
        let data: String = dev.macros().stored[&1].1.iter().map(|b| format!("{b:02X}")).collect();
        let (_, log) = go_logged::<Written>(&mut dev, "macro.delete", json!({"id": 1, "write": true}), &j).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(text.lines().count(), 2, "pending and done");
        assert!(text.lines().all(|l| l.contains(&format!("steps {data}"))), "{text}");
        assert!(log[0].contains("macro 1 \"Copy\" deleted") && !log[0].contains("LCTRL"), "{log:?}");
    }

    #[test]
    fn delete_fails_closed_when_profile_list_is_empty() {
        struct EmptyProfiles(FakeDevice);
        impl Transport for EmptyProfiles {
            fn query(&mut self, r: &Report) -> Result<Reply> {
                if (r.class, r.id) == (profile::CLASS, profile::GET_IDS) {
                    return Ok(Reply {
                        status: uncoil_core::proto::Status::Ok,
                        transaction_id: 0x1F,
                        size: 1,
                        class: profile::CLASS,
                        id: profile::GET_IDS,
                        raw: [0; uncoil_core::proto::MAX_ARGS],
                    });
                }
                self.0.query(r)
            }

            fn query_once(&mut self, r: &Report) -> Result<Reply, uncoil_core::proto::QueryOnceError> {
                self.query(r).map_err(uncoil_core::proto::QueryOnceError::AfterSend)
            }
        }

        let def = mouse();
        let mut dev = EmptyProfiles(FakeDevice::for_def(&def));
        let c = Command::from_parts("macro.delete", Some(r#"{"id": 1, "write": true}"#)).unwrap();
        let e = exec::run(&mut dev, &def, 0x1F, &c, &Journal { path: None }, &mut Checks::new(&def)).unwrap_err();
        assert!(e.to_string().contains("no profiles"), "{e}");
        assert!(dev.0.setters().is_empty());
    }

    #[test]
    fn put_back_erases_and_restores_when_reading_corrupt_replacement_fails() {
        let mut base = FakeDevice::for_def(&mouse());
        let old = read_macro(&mut base, 0x1F, 1, &[1]).unwrap();
        // Replace stored data with something different while GET_DATA fails on read-back.
        base.macros().stored.get_mut(&1).unwrap().1 = vec![0xFF; old.data.as_ref().unwrap().len()];
        // After erase succeeds, reading back the restored data needs GET_DATA to work again.
        struct FailGetDataUntilDelete {
            inner: FakeDevice,
            deleted: bool,
        }
        impl Transport for FailGetDataUntilDelete {
            fn query(&mut self, r: &Report) -> Result<Reply> {
                if !self.deleted && (r.class, r.id) == (mac::CLASS, mac::GET_DATA) {
                    return Ok(Reply {
                        status: uncoil_core::proto::Status::Fail,
                        transaction_id: 0x1F,
                        size: 0,
                        class: mac::CLASS,
                        id: mac::GET_DATA,
                        raw: [0; uncoil_core::proto::MAX_ARGS],
                    });
                }
                if (r.class, r.id) == (mac::CLASS, mac::DELETE) {
                    self.deleted = true;
                }
                self.inner.query(r)
            }

            fn query_once(&mut self, r: &Report) -> Result<Reply, uncoil_core::proto::QueryOnceError> {
                self.query(r).map_err(uncoil_core::proto::QueryOnceError::AfterSend)
            }
        }

        let mut t = FailGetDataUntilDelete { inner: base, deleted: false };
        put_back(&mut t, 0x1F, &old, 100).unwrap();
        assert!(t.deleted);
        let restored = read_macro(&mut t.inner, 0x1F, 1, &[1]).unwrap();
        assert_eq!(restored.header, old.header);
        assert_eq!(restored.data, old.data);
    }
}
