//! Macros stored in the device itself (class `06`), so a key plays one without any software running.
//!
//! A macro is a list of steps kept in the device's flash under a 16-bit id, with a 250-byte header that
//! holds its name. Macros belong to the device, not to a profile; keys point at them through the key map
//! (functions 3, 4, 5 and 15, see [`super::keymap`]).
//!
//! | class/id | name | args → reply |
//! |---|---|---|
//! | `06/8E` | storage | → `[max id u16, total u32, free u32, recyclable u32]` |
//! | `06/80` | count | → `[count u16]` |
//! | `06/8B` | ids | `[start u16]` → `[start u16, count u16, ids u16…]`, 32 at most |
//! | `06/08` / `06/88` | create with a size / get size | `[id u16, size u32]` |
//! | `06/09` / `06/89` | steps | `[id u16, offset u32, len, data…]` |
//! | `06/0C` / `06/8C` | header | `[id u16, offset u16, 250 u16, data…]` |
//! | `06/03` | delete | `[id u16]` |
//!
//! Everything is big-endian except the step count inside the header. The layout comes from two independent
//! open projects, both checked by their authors on a Basilisk V3: secbird (MIT OR Apache-2.0) and razerqdhid
//! (MIT). Nobody has confirmed it on the devices uncoil lists yet, so writes wait for a read-only check.
//!
//! Flash that a deleted macro used only becomes free again when the whole macro memory is formatted, which
//! erases every macro. uncoil never sends that command.

use crate::features::keymap::{modifier_bit, usage_from_name, usage_name, MODIFIERS};
use crate::proto::{Reply, Report};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};

pub const CLASS: u8 = 0x06;
pub const GET_STORAGE: u8 = 0x8E;
pub const GET_COUNT: u8 = 0x80;
pub const GET_IDS: u8 = 0x8B;
pub const GET_SIZE: u8 = 0x88;
pub const CREATE: u8 = 0x08;
pub const GET_DATA: u8 = 0x89;
pub const SET_DATA: u8 = 0x09;
pub const GET_HEADER: u8 = 0x8C;
pub const SET_HEADER: u8 = 0x0C;
pub const DELETE: u8 = 0x03;

/// Ids one `06/8B` reply holds.
pub const IDS_PER_READ: usize = 32;
/// Bytes of steps or header per report.
pub const CHUNK: usize = 64;
pub const HEADER_LEN: usize = 250;
/// Longest name the header holds, in UTF-8 bytes.
pub const MAX_NAME: usize = 99;
/// Largest macro uncoil writes or shows, in bytes of steps (about 250 key presses with pauses). The device
/// takes more; this keeps one command short enough not to hold up the lighting.
pub const MAX_SIZE: usize = 2048;
/// How long `tap` and `click` hold the key or button.
pub const TAP_MS: u32 = 50;

const PAGE: u32 = 256;
const NAME_AT: usize = 20;

/// Macro memory (`06/8E`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacroStorage {
    /// Highest macro id, so also how many macros fit.
    pub max_macros: u16,
    pub total_bytes: u32,
    pub free_bytes: u32,
    /// Left by deleted macros; not usable until the device's macro memory is formatted.
    pub recyclable_bytes: u32,
}

/// Macro memory a macro with `size` bytes of steps takes: steps plus header, in 256-byte pages.
pub fn footprint(size: usize) -> u32 {
    (size as u32 + PAGE).div_ceil(PAGE) * PAGE
}

// ---- reports ------------------------------------------------------------------------------------

pub fn get_storage(tid: u8) -> Report {
    Report::sized(tid, 14, CLASS, GET_STORAGE, &[])
}

pub fn get_count(tid: u8) -> Report {
    Report::sized(tid, 2, CLASS, GET_COUNT, &[])
}

/// Up to [`IDS_PER_READ`] ids from the `start`-th on.
pub fn get_ids(tid: u8, start: u16, n: usize) -> Report {
    Report::sized(tid, (2 * n.min(IDS_PER_READ) + 4) as u8, CLASS, GET_IDS, &start.to_be_bytes())
}

pub fn get_size(tid: u8, id: u16) -> Report {
    Report::sized(tid, 6, CLASS, GET_SIZE, &id.to_be_bytes())
}

/// Create macro `id` with room for `size` bytes of steps.
pub fn create(tid: u8, id: u16, size: u32) -> Report {
    let mut a = id.to_be_bytes().to_vec();
    a.extend(size.to_be_bytes());
    Report::new(tid, CLASS, CREATE, &a)
}

pub fn delete(tid: u8, id: u16) -> Report {
    Report::new(tid, CLASS, DELETE, &id.to_be_bytes())
}

fn data_args(id: u16, offset: usize, len: usize) -> Vec<u8> {
    let mut a = id.to_be_bytes().to_vec();
    a.extend((offset as u32).to_be_bytes());
    a.push(len as u8);
    a
}

fn header_args(id: u16, offset: usize) -> Vec<u8> {
    let mut a = id.to_be_bytes().to_vec();
    a.extend((offset as u16).to_be_bytes());
    a.extend((HEADER_LEN as u16).to_be_bytes());
    a
}

/// `len` bytes of steps from `offset` (at most [`CHUNK`]).
pub fn get_data(tid: u8, id: u16, offset: usize, len: usize) -> Result<Report> {
    if len > CHUNK {
        bail!("macro data chunk length {len} exceeds {CHUNK}");
    }
    Ok(Report::sized(tid, (len + 7) as u8, CLASS, GET_DATA, &data_args(id, offset, len)))
}

pub fn get_header(tid: u8, id: u16, offset: usize, len: usize) -> Result<Report> {
    if len > CHUNK {
        bail!("macro header chunk length {len} exceeds {CHUNK}");
    }
    let a = header_args(id, offset);
    Ok(Report::sized(tid, (len + 6) as u8, CLASS, GET_HEADER, &a[..4]))
}

/// The reports that store `data` as the steps of macro `id`.
pub fn set_data(tid: u8, id: u16, data: &[u8]) -> Vec<Report> {
    let chunk = |(i, c): (usize, &[u8])| {
        let mut a = data_args(id, i * CHUNK, c.len());
        a.extend_from_slice(c);
        Report::new(tid, CLASS, SET_DATA, &a)
    };
    data.chunks(CHUNK).enumerate().map(chunk).collect()
}

pub fn set_header(tid: u8, id: u16, header: &[u8]) -> Vec<Report> {
    let chunk = |(i, c): (usize, &[u8])| {
        let mut a = header_args(id, i * CHUNK);
        a.extend_from_slice(c);
        Report::new(tid, CLASS, SET_HEADER, &a)
    };
    header.chunks(CHUNK).enumerate().map(chunk).collect()
}

// ---- replies ------------------------------------------------------------------------------------

fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

pub fn parse_storage(r: &Reply) -> MacroStorage {
    let a = &r.raw;
    MacroStorage {
        max_macros: be16(a),
        total_bytes: be32(&a[2..]),
        free_bytes: be32(&a[6..]),
        recyclable_bytes: be32(&a[10..]),
    }
}

pub fn parse_count(r: &Reply) -> u16 {
    be16(&r.raw)
}

// Reads of consecutive pieces share a command, so a late reply to the previous piece would pass for this
// one: every parser below checks the reply names the piece that was asked for.

/// The `n` ids of a [`get_ids`] reply.
pub fn parse_ids(r: &Reply, start: u16, n: usize) -> Result<Vec<u16>> {
    let want = n.min(IDS_PER_READ);
    let a = r.args();
    let need = 4 + 2 * want;
    if a.len() < need {
        bail!("macro list reply declared {} bytes, expected at least {need}", a.len());
    }
    if be16(a) != start {
        bail!("macro list reply starts at {}, asked for {start}", be16(a));
    }
    let count = be16(&a[2..4]) as usize;
    if count < want {
        bail!("macro list reply reports {count} macros, expected at least {want}");
    }
    Ok(a[4..need].chunks_exact(2).map(be16).collect())
}

fn same_macro(r: &Reply, id: u16) -> Result<()> {
    let a = r.args();
    if a.len() < 2 {
        bail!("macro reply declared {} bytes, expected at least 2", a.len());
    }
    if be16(a) != id {
        bail!("reply is for macro {}, asked for {id}", be16(a));
    }
    Ok(())
}

pub fn parse_size(r: &Reply, id: u16) -> Result<u32> {
    let a = r.args();
    if a.len() < 6 {
        bail!("macro {id} size reply declared {} bytes, expected at least 6", a.len());
    }
    same_macro(r, id)?;
    Ok(be32(&a[2..6]))
}

pub fn parse_data(r: &Reply, id: u16, offset: usize, len: usize) -> Result<Vec<u8>> {
    if len > CHUNK {
        bail!("macro data chunk length {len} exceeds {CHUNK}");
    }
    let a = r.args();
    let need = 7 + len;
    if a.len() < need {
        bail!("macro {id} data reply declared {} bytes, expected at least {need}", a.len());
    }
    same_macro(r, id)?;
    let (at, got) = (be32(&a[2..6]) as usize, a[6] as usize);
    if at != offset || got != len {
        bail!("macro {id} answered {got} bytes at {at}, asked for {len} at {offset}");
    }
    Ok(a[7..need].to_vec())
}

pub fn parse_header(r: &Reply, id: u16, offset: usize, len: usize) -> Result<Vec<u8>> {
    if len > CHUNK {
        bail!("macro header chunk length {len} exceeds {CHUNK}");
    }
    let a = r.args();
    let need = 6 + len;
    if a.len() < need {
        bail!("macro {id} header reply declared {} bytes, expected at least {need}", a.len());
    }
    same_macro(r, id)?;
    let at = be16(&a[2..4]) as usize;
    if at != offset {
        bail!("macro {id} answered its header at {at}, asked for {offset}");
    }
    Ok(a[6..need].to_vec())
}

// ---- header -------------------------------------------------------------------------------------

/// The header for a macro: an id Synapse tells macros apart by (16 bytes), the step count (little-endian)
/// and the name. The rest is Synapse's own and stays zero.
pub fn header(guid: [u8; 16], name: &str, steps: usize) -> Vec<u8> {
    let mut h = vec![0u8; HEADER_LEN];
    h[..16].copy_from_slice(&guid);
    h[16..NAME_AT].copy_from_slice(&(steps as u32).to_le_bytes());
    let mut end = name.len().min(MAX_NAME);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    h[NAME_AT..NAME_AT + end].copy_from_slice(&name.as_bytes()[..end]);
    h
}

pub fn header_guid(h: &[u8]) -> [u8; 16] {
    let mut g = [0u8; 16];
    if let Some(src) = h.get(..16) {
        g.copy_from_slice(src);
    }
    g
}

/// The name in a header; empty when it has none (a blank header reads as all 0xFF or zero).
pub fn header_name(h: &[u8]) -> String {
    let Some(rest) = h.get(NAME_AT..) else {
        return String::new();
    };
    let name = &rest[..rest.len().min(MAX_NAME)];
    let end = name.iter().position(|&b| b == 0 || b == 0xFF).unwrap_or(name.len());
    String::from_utf8_lossy(&name[..end]).trim().to_string()
}

/// A macro name as uncoil stores it: trimmed, not empty, one line, at most [`MAX_NAME`] bytes.
pub fn check_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() {
        bail!("a macro needs a name");
    }
    if name.len() > MAX_NAME {
        bail!("that name is too long (at most {MAX_NAME} bytes)");
    }
    if name.chars().any(char::is_control) {
        bail!("a macro name is one line of plain text");
    }
    Ok(name)
}

// ---- steps --------------------------------------------------------------------------------------

/// One step of a macro.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// A key goes down (HID usage; modifiers are 0xE0-0xE7).
    KeyDown(u8),
    KeyUp(u8),
    /// The mouse buttons held from now on: 1 left, 2 right, 4 middle, 8 back, 16 forward.
    Buttons(u8),
    /// One notch up (`true`) or down.
    Wheel(bool),
    /// Milliseconds.
    Wait(u32),
}

const KEY_DOWN: u8 = 1;
const KEY_UP: u8 = 2;
const BUTTONS: u8 = 8;
const WHEEL: u8 = 10;
const WAIT_8: u8 = 17;
const WAIT_16: u8 = 18;
const WAIT_24: u8 = 19;
const WAIT_32: u8 = 20;
const MAX_WAIT: u32 = 0xFFFF;

const MOUSE: [(u8, &str); 5] = [(1, "left"), (2, "right"), (4, "middle"), (8, "back"), (16, "forward")];

/// Steps as the device stores them. Only step types both sources agree on are ever written, so a wait is at
/// most 65535 ms ([`parse_steps`] refuses longer ones).
pub fn encode(steps: &[Step]) -> Vec<u8> {
    let mut out = vec![];
    for s in steps {
        match *s {
            Step::KeyDown(k) => out.extend([KEY_DOWN, k]),
            Step::KeyUp(k) => out.extend([KEY_UP, k]),
            Step::Buttons(mask) => out.extend([BUTTONS, mask]),
            Step::Wheel(up) => out.extend([WHEEL, if up { 1 } else { 0xFF }]),
            Step::Wait(ms) if ms <= 0xFF => out.extend([WAIT_8, ms as u8]),
            Step::Wait(ms) => {
                let [hi, lo] = (ms.min(MAX_WAIT) as u16).to_be_bytes();
                out.extend([WAIT_16, hi, lo]);
            }
        }
    }
    out
}

/// The steps in `bytes`, or `None` when it holds a kind uncoil doesn't know (Synapse also has media keys,
/// power keys and cursor moves).
pub fn decode(mut bytes: &[u8]) -> Option<Vec<Step>> {
    let mut steps = vec![];
    while let Some((&op, rest)) = bytes.split_first() {
        let len = match op {
            KEY_DOWN | KEY_UP | BUTTONS | WHEEL | WAIT_8 => 1,
            WAIT_16 => 2,
            WAIT_24 => 3,
            WAIT_32 => 4,
            _ => return None,
        };
        let (data, tail) = rest.split_at_checked(len)?;
        steps.push(match (op, data[0]) {
            (KEY_DOWN, k) => Step::KeyDown(k),
            (KEY_UP, k) => Step::KeyUp(k),
            (BUTTONS, m) if m < 0x20 => Step::Buttons(m),
            (WHEEL, 1) => Step::Wheel(true),
            (WHEEL, 0xFF) => Step::Wheel(false),
            (BUTTONS | WHEEL, _) => return None,
            _ => Step::Wait(data.iter().fold(0, |ms, &b| (ms << 8) | b as u32)),
        });
        bytes = tail;
    }
    Some(steps)
}

fn key_name(usage: u8) -> String {
    match usage {
        0xE0..=0xE7 => MODIFIERS[usage as usize - 0xE0].1.to_ascii_uppercase(),
        _ => usage_name(usage).unwrap_or_else(|| format!("0x{usage:02X}")),
    }
}

fn key_usage(name: &str) -> Result<u8> {
    modifier_bit(name)
        .map(|bit| 0xE0 + bit.trailing_zeros() as u8)
        .or_else(|| usage_from_name(name))
        .filter(|&u| u > 3)
        .ok_or_else(|| anyhow!("unknown key `{name}`"))
}

fn mouse_bit(name: &str) -> Result<u8> {
    let n = name.to_ascii_lowercase();
    MOUSE
        .iter()
        .find(|(_, m)| *m == n)
        .map(|(bit, _)| *bit)
        .ok_or_else(|| anyhow!("unknown mouse button `{name}` (left, right, middle, back, forward)"))
}

fn wait_ms(s: &str) -> Result<u32> {
    let s = s.to_ascii_lowercase();
    let ms = s.trim_end_matches("ms").trim();
    match ms.parse() {
        Ok(ms @ 1..=MAX_WAIT) => Ok(ms),
        Ok(_) => bail!("a wait is 1 to {MAX_WAIT} ms, not {s}"),
        Err(_) => bail!("`wait` takes milliseconds, not `{s}`"),
    }
}

/// Parse steps written as text, separated by commas or new lines:
///
/// `tap A`, `tap LCTRL+C`, `down LSHIFT`, `up LSHIFT`, `wait 50`, `click left`, `press right`,
/// `release right`, `wheel up`, `wheel down`. Key names are those of the key map.
///
/// Refuses a macro that would leave a key or button held, since only another key press would let go of it.
pub fn parse_steps(text: &str) -> Result<Vec<Step>> {
    let mut steps = vec![];
    let mut keys: Vec<u8> = vec![];
    let mut buttons = 0u8;
    for part in text.split([',', '\n']).map(str::trim).filter(|p| !p.is_empty()) {
        let (verb, what) = part.split_once(char::is_whitespace).map_or((part, ""), |(v, w)| (v, w.trim()));
        if what.is_empty() {
            bail!("`{part}` is not a whole step (for example `tap A`, `wait 50`, `click left`)");
        }
        let verb = verb.to_ascii_lowercase();
        match verb.as_str() {
            "down" | "up" | "tap" => {
                let list = what.split('+').map(|k| key_usage(k.trim())).collect::<Result<Vec<u8>>>()?;
                if verb != "up" {
                    for &k in &list {
                        if keys.contains(&k) {
                            bail!("`{part}`: {} is already held down", key_name(k));
                        }
                        keys.push(k);
                        steps.push(Step::KeyDown(k));
                    }
                }
                if verb == "tap" {
                    steps.push(Step::Wait(TAP_MS));
                }
                if verb != "down" {
                    for &k in list.iter().rev() {
                        let at = keys.iter().position(|h| *h == k);
                        keys.remove(at.ok_or_else(|| anyhow!("`{part}`: {} is not held down", key_name(k)))?);
                        steps.push(Step::KeyUp(k));
                    }
                }
            }
            "press" | "release" | "click" => {
                let bit = mouse_bit(what)?;
                if verb != "release" {
                    if buttons & bit != 0 {
                        bail!("`{part}`: that button is already held down");
                    }
                    buttons |= bit;
                    steps.push(Step::Buttons(buttons));
                }
                if verb == "click" {
                    steps.push(Step::Wait(TAP_MS));
                }
                if verb != "press" {
                    if buttons & bit == 0 {
                        bail!("`{part}`: that button is not held down");
                    }
                    buttons &= !bit;
                    steps.push(Step::Buttons(buttons));
                }
            }
            "wheel" => steps.push(Step::Wheel(match what.to_ascii_lowercase().as_str() {
                "up" => true,
                "down" => false,
                _ => bail!("the wheel turns up or down, not `{what}`"),
            })),
            "wait" => steps.push(Step::Wait(wait_ms(what)?)),
            _ => bail!("unknown step `{part}` (tap, down, up, click, press, release, wheel, wait)"),
        }
    }
    if let Some(&k) = keys.first() {
        bail!("this macro would leave {0} held down; add `up {0}`", key_name(k));
    }
    if let Some((_, b)) = MOUSE.iter().find(|(bit, _)| buttons & bit != 0) {
        bail!("this macro would leave the {b} mouse button held down; add `release {b}`");
    }
    if steps.is_empty() {
        bail!("a macro needs at least one step");
    }
    let size = encode(&steps).len();
    if size > MAX_SIZE {
        bail!("this macro is too long ({size} bytes; uncoil stores up to {MAX_SIZE})");
    }
    Ok(steps)
}

/// Steps as text that [`parse_steps`] reads back.
pub fn steps_text(steps: &[Step]) -> String {
    let mut out: Vec<String> = vec![];
    let mut held = 0u8;
    let mut i = 0;
    while i < steps.len() {
        let rest = &steps[i..];
        // down k1 … kn, wait 50, up kn … k1
        let n = rest.iter().take_while(|s| matches!(s, Step::KeyDown(_))).count();
        if n > 0 && rest.len() > 2 * n && rest[n] == Step::Wait(TAP_MS) {
            let keys: Vec<u8> =
                rest[..n].iter().filter_map(|s| if let Step::KeyDown(k) = s { Some(*k) } else { None }).collect();
            if keys.iter().rev().zip(&rest[n + 1..]).all(|(k, s)| *s == Step::KeyUp(*k)) {
                out.push(format!("tap {}", keys.iter().map(|k| key_name(*k)).collect::<Vec<_>>().join("+")));
                i += 2 * n + 1;
                continue;
            }
        }
        match rest[0] {
            Step::KeyDown(k) => out.push(format!("down {}", key_name(k))),
            Step::KeyUp(k) => out.push(format!("up {}", key_name(k))),
            Step::Wheel(up) => out.push(format!("wheel {}", if up { "up" } else { "down" })),
            Step::Wait(ms) => out.push(format!("wait {ms}")),
            Step::Buttons(mask) => {
                let changed = MOUSE.iter().filter(|(bit, _)| (mask ^ held) & bit != 0).collect::<Vec<_>>();
                if let ([(bit, name)], [_, Step::Wait(TAP_MS), Step::Buttons(after), ..]) = (&changed[..], rest) {
                    if mask & bit != 0 && *after == held {
                        out.push(format!("click {name}"));
                        i += 3;
                        continue;
                    }
                }
                for (bit, name) in changed {
                    out.push(format!("{} {name}", if mask & bit != 0 { "press" } else { "release" }));
                }
                held = mask;
            }
        }
        i += 1;
    }
    out.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{Status, MAX_ARGS};

    fn reply(args: &[u8]) -> Reply {
        let mut raw = [0u8; MAX_ARGS];
        raw[..args.len()].copy_from_slice(args);
        Reply { status: Status::Ok, transaction_id: 0x1F, size: args.len() as u8, class: CLASS, id: 0, raw }
    }

    #[test]
    fn steps_encode_as_documented() {
        let s = parse_steps("tap LCTRL+C, wait 300, click left, wheel up, wheel down").unwrap();
        assert_eq!(
            encode(&s),
            [
                1, 0xE0, 1, 0x06, 17, 50, 2, 0x06, 2, 0xE0, // Ctrl+C
                18, 1, 44, // 300 ms
                8, 1, 17, 50, 8, 0, // left click
                10, 1, 10, 0xFF
            ]
        );
        assert_eq!(decode(&encode(&s)).unwrap(), s);
        // razerqdhid's example: left down, right down, left up, right up
        let s = parse_steps("press left, press right, release left, release right").unwrap();
        assert_eq!(encode(&s), [8, 1, 8, 3, 8, 2, 8, 0]);
    }

    #[test]
    fn text_roundtrips() {
        for t in [
            "tap A",
            "tap LCTRL+LSHIFT+ESCAPE, wait 1000",
            "down LSHIFT, tap H, tap I, up LSHIFT",
            "down A, wait 20, up A",
            "press left, wait 50, wheel down, release left",
            "press right, click left, release right, click forward",
            "tap COMMA, tap KP_1, tap F24, tap RWIN",
        ] {
            let steps = parse_steps(t).unwrap();
            assert_eq!(steps_text(&steps), t);
            assert_eq!(steps_text(&decode(&encode(&steps)).unwrap()), t);
        }
        // other spellings come back in the usual one
        assert_eq!(steps_text(&parse_steps("TAP ctrl+esc\n wait 5ms\n").unwrap()), "tap LCTRL+ESCAPE, wait 5");
    }

    #[test]
    fn every_key_name_reads_back() {
        for u in (4..=0xE7u8).filter(|u| *u >= 0xE0 || usage_name(*u).is_some()) {
            assert_eq!(key_usage(&key_name(u)).unwrap(), u, "{}", key_name(u));
        }
    }

    #[test]
    fn bad_macros_are_refused() {
        for (t, why) in [
            ("", "at least one step"),
            ("down A", "leave A held down"),
            ("press left", "leave the left mouse button held"),
            ("up A", "not held down"),
            ("release left", "not held down"),
            ("down A, tap A, up A", "already held"),
            ("tap NOPE", "unknown key"),
            ("tap NONE", "unknown key"),
            ("click 7", "unknown mouse button"),
            ("wait 0", "1 to 65535"),
            ("wait 70000", "1 to 65535"),
            ("wait soon", "milliseconds"),
            ("wheel left", "up or down"),
            ("dance A", "unknown step"),
            ("tap", "whole step"),
        ] {
            let e = parse_steps(t).unwrap_err().to_string();
            assert!(e.contains(why), "{t}: {e}");
        }
        assert!(parse_steps(&"tap A, ".repeat(1000)).unwrap_err().to_string().contains("too long"));
    }

    #[test]
    fn foreign_steps_are_not_guessed() {
        assert_eq!(decode(&[5, 0, 0xE9]), None, "a media key");
        assert_eq!(decode(&[1, 4, 21, 0, 1, 0, 1]), None, "a cursor move");
        assert_eq!(decode(&[1]), None, "cut short");
        assert_eq!(decode(&[0xFF; 8]), None, "blank flash");
        assert_eq!(decode(&[19, 1, 0, 0]), Some(vec![Step::Wait(0x10000)]));
        assert_eq!(decode(&[]), Some(vec![]));
    }

    #[test]
    fn reports_and_replies() {
        assert_eq!(create(1, 3, 70).args, [0, 3, 0, 0, 0, 70]);
        assert_eq!(delete(1, 0x0102).args, [1, 2]);
        assert_eq!((get_storage(1).size, get_ids(1, 32, 99).size), (14, 68));
        let data: Vec<u8> = (0..70).collect();
        let w = set_data(1, 3, &data);
        assert_eq!(w.len(), 2);
        assert_eq!(w[1].args, [0, 3, 0, 0, 0, 64, 6, 64, 65, 66, 67, 68, 69]);
        assert_eq!(get_data(1, 3, 64, 6).unwrap().size, 13);
        assert!(get_data(1, 3, 0, CHUNK + 1).is_err());
        assert!(get_header(1, 3, 0, CHUNK + 1).is_err());
        assert!(get_header(1, 3, 0, 250).is_err());
        let h = set_header(1, 3, &[0; HEADER_LEN]);
        assert_eq!((h.len(), h[3].size), (4, 58 + 6));
        assert_eq!(h[3].args[..6], [0, 3, 0, 192, 0, 250]);

        let s = parse_storage(&reply(&[0, 100, 0, 1, 0x68, 0, 0, 1, 0, 0, 0, 0, 2, 0]));
        assert_eq!(
            s,
            MacroStorage { max_macros: 100, total_bytes: 0x16800, free_bytes: 0x10000, recyclable_bytes: 512 }
        );
        assert_eq!(parse_ids(&reply(&[0, 0, 0, 2, 0, 1, 0, 250]), 0, 2).unwrap(), [1, 250]);
        // Total-count firmware reports count > IDS_PER_READ across pages; accept when count >= want.
        let mut page = vec![0, 0, 0, 70];
        for i in 1..=32u16 {
            page.extend(i.to_be_bytes());
        }
        assert_eq!(parse_ids(&reply(&page), 0, 32).unwrap().len(), 32);
        // Short replies, wrong start, and count < want (including all-zero header) are rejected.
        assert!(parse_ids(&reply(&[0, 0, 0, 2]), 0, 2).is_err());
        assert!(parse_ids(&reply(&[0, 0, 0, 2, 0, 1]), 0, 2).is_err());
        assert!(parse_ids(&reply(&[0, 0, 0, 1, 0, 1, 0, 2]), 0, 2).is_err());
        assert!(parse_ids(&reply(&[0, 0, 0, 0, 0, 0]), 0, 1).is_err());
        assert!(parse_ids(&reply(&[0, 0, 0, 2]), 32, 2).is_err());
        // Short size reply is rejected.
        assert!(parse_size(&reply(&[0, 3, 0, 0, 0]), 3).is_err());
        // the reply to the previous piece is not taken for this one
        let r = reply(&w[0].args);
        assert_eq!(parse_data(&r, 3, 0, 64).unwrap(), data[..64]);
        assert!(parse_data(&r, 3, 64, 6).is_err());
        assert!(parse_data(&r, 4, 0, 64).is_err());
        assert!(parse_data(&r, 3, 0, CHUNK + 1).is_err());
        assert!(parse_data(&reply(&w[0].args[..7 + 63]), 3, 0, 64).is_err());
        assert!(parse_header(&reply(&h[0].args), 3, 64, 64).is_err());
        assert!(parse_header(&reply(&h[0].args), 3, 0, CHUNK + 1).is_err());
        assert!(parse_header(&reply(&h[0].args[..6 + 63]), 3, 0, 64).is_err());
        // Bytes 4..6 on 06/8C replies are 0 in FakeMacros and unverified on hardware.
        let mut fake_hdr = vec![0, 3, 0, 0, 0, 0];
        fake_hdr.extend(vec![0xAA; 64]);
        assert_eq!(parse_header(&reply(&fake_hdr), 3, 0, 64).unwrap().len(), 64);
    }

    #[test]
    fn header_holds_guid_count_and_name() {
        let h = header([7; 16], "Déjà vu", 3);
        assert_eq!(h.len(), HEADER_LEN);
        assert_eq!(h[16..20], [3, 0, 0, 0]);
        assert_eq!((header_name(&h).as_str(), header_guid(&h)), ("Déjà vu", [7; 16]));
        assert_eq!(header_name(&[0xFF; HEADER_LEN]), "");
        assert_eq!(header_name(&header([0; 16], &"é".repeat(80), 1)), "é".repeat(49), "cut between characters");
        // Short slices do not panic and names are bounded to MAX_NAME (99) bytes.
        assert_eq!(header_guid(&[]), [0; 16]);
        assert_eq!(header_guid(&[1; 15]), [0; 16]);
        assert_eq!(header_name(&[]), "");
        assert_eq!(header_name(&[b'x'; NAME_AT - 1]), "");
        assert_eq!(header_name(&[b'x'; NAME_AT + 5]), "xxxxx");
        assert_eq!(header_name(&[b'x'; HEADER_LEN]).len(), MAX_NAME);
        assert_eq!(check_name("  Paste ").unwrap(), "Paste");
        assert!(check_name(" ").is_err() && check_name("a\nb").is_err() && check_name(&"x".repeat(100)).is_err());
    }

    #[test]
    fn footprint_counts_pages() {
        assert_eq!((footprint(1), footprint(256), footprint(257)), (512, 512, 768));
    }
}
