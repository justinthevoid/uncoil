//! Onboard keystroke actuation point configuration for Razer Analog Optical Switch Gen-2 keyboards
//! (class `0x02`, `02/99` get, `02/19` set).
//!
//! Verified read-only and read/write on the Razer Huntsman V3 Pro Low-profile Tenkeyless 8KHz
//! (`1532:02E6`, firmware `1.01`, `tid = 0x1F`, 2026-12-25):
//!
//! - Request/reply layout is **5-byte-strided** (`size = 2 + 5 * k`, max `k = 15` → 77 bytes):
//!   - `02/99` get: `[0x00, profile, {fwID, 0, 0, 0, 0} × k]`
//!     → `[0x00, profile, {fwID, release_hi, release_lo, press_hi, press_lo} × k]`
//!   - `02/19` set: `[0x00, profile, {fwID, release_hi, release_lo, press_hi, press_lo} × k]`
//!     → echoes exact `[0x00, profile, {fwID, release_hi, release_lo, press_hi, press_lo} × k]` with `Status::Ok`
//! - First `u16 BE` is `release_raw` (`H`), second `u16 BE` is `press_raw` (`L`), strictly `0 < H < L`.
//! - Scale: `1638` (`0x0666`) raw units per `0.1 mm`. On the low-profile `0x02E6` (`2.8 mm` rated travel),
//!   `1.2 mm` is `19656` (`0x4CC8`) with factory release `18018` (`0x4662`, `delta = 1638`). Live typing
//!   tests on fw `1.01` across `1.0u–6.25u` keys confirmed `0.1–2.7 mm` register and release cleanly
//!   (`delta = 256` at `0.1 mm`), whereas `2.8 mm` (`45864`) never registers even bottomed out, so `0x02E6`
//!   caps writes at `2.7 mm` (`max_tenths = 27`).
//! - At `0.1 mm` (`press_raw = 1638`), firmware accepts `release_raw = 1382` (`delta = 256`) verbatim.

use crate::features::keymap::KeyDef;
use crate::proto::{Reply, Report, Status};
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

pub const CLASS: u8 = 0x02;
pub const GET_V3: u8 = 0x99;
pub const SET_V3: u8 = 0x19;
pub const MODE_ACTUATION: u8 = 0x00;
/// Most keys per `02/99` or `02/19` report (`2 + 5 * 15 = 77 <= 80`).
pub const MAX_BATCH: usize = 15;
/// Raw units per tenth of a millimetre (`0x0666`), verified on `0x02E6` fw `1.01`.
pub const RAW_PER_TENTH: u16 = 1638;
pub const MIN_TENTHS: u8 = 1;
/// Highest tenth that fits `u16` (`40 * 1638 = 65520`).
pub const MAX_PROTOCOL_TENTHS: u8 = 40;
/// Fallback release gap (`press_raw - release_raw`) when the current gap cannot fit the target press depth.
pub const DEFAULT_RELEASE_DELTA: u16 = 256;

fn default_release_delta() -> u16 {
    DEFAULT_RELEASE_DELTA
}

/// One key's raw actuation pair. Field order matches the wire: `release_raw` first, `press_raw` second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActuationThreshold {
    pub release_raw: u16,
    pub press_raw: u16,
}

/// One firmware key id paired with its raw actuation threshold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyThreshold {
    pub key: u8,
    pub threshold: ActuationThreshold,
}

/// `[actuation]` in a device TOML file: required with the `actuation` feature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActuationDef {
    /// Maximum writable press depth in tenths of a mm (e.g. `27` for `2.7 mm` on `0x02E6`, `40` for `4.0 mm`).
    pub max_tenths: u8,
    /// Typical factory press depth in tenths of a mm (e.g. `12` for `1.2 mm`).
    pub default_tenths: u8,
    /// Fallback `press_raw - release_raw` gap when preserving the current gap would hit `0` or fail `H < L`.
    #[serde(default = "default_release_delta")]
    pub release_delta: u16,
    /// Actuation-capable keys not listed in `[keymap]` (e.g. Left GUI `127`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_keys: Vec<KeyDef>,
    /// Key ids from `[keymap]` excluded from actuation reads/writes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_keys: Vec<u8>,
    /// True once writing an inactive slot has been confirmed isolated from the active slot and RAM on hardware.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multi_profile_verified: bool,
}

pub fn tenths_to_raw(tenths: u8) -> u16 {
    u16::from(tenths.min(MAX_PROTOCOL_TENTHS)) * RAW_PER_TENTH
}

pub fn raw_to_tenths(raw: u16) -> u8 {
    ((u32::from(raw) + u32::from(RAW_PER_TENTH) / 2) / u32::from(RAW_PER_TENTH)) as u8
}

/// Compute the new `release_raw` for `new_press_raw`, preserving `prev`'s hysteresis gap when it stays
/// strictly inside `0 < release_raw < new_press_raw`, otherwise falling back to `fallback_delta`.
pub fn next_release(prev: ActuationThreshold, new_press_raw: u16, fallback_delta: u16) -> Result<u16> {
    let delta = prev.press_raw.saturating_sub(prev.release_raw);
    let use_delta = if delta == 0 || delta >= new_press_raw { fallback_delta } else { delta };
    if use_delta == 0 || use_delta >= new_press_raw {
        bail!("release delta {use_delta} cannot fit below press threshold {new_press_raw}");
    }
    Ok(new_press_raw - use_delta)
}

/// Parse a millimetre string at 0.1 mm resolution (`"1.2"`, `"1.2mm"`, `"0.1"`, `"2"`), returning tenths.
pub fn parse_mm(s: &str) -> Result<u8> {
    let raw = s.trim();
    let stripped = raw.strip_suffix("mm").or_else(|| raw.strip_suffix("MM")).unwrap_or(raw).trim();
    if stripped.is_empty() || stripped.starts_with('-') || stripped.starts_with('+') {
        bail!("invalid millimetre value `{s}` (expected e.g. 0.1, 1.2, 2.8)");
    }
    let tenths: i32 = match stripped.split_once('.') {
        Some((whole, frac)) => {
            if whole.is_empty()
                || frac.is_empty()
                || frac.len() > 1
                || !whole.bytes().all(|b| b.is_ascii_digit())
                || !frac.bytes().all(|b| b.is_ascii_digit())
            {
                bail!("invalid millimetre value `{s}` (use at most one decimal place, e.g. 1.2)");
            }
            let w: i32 = whole.parse().map_err(|_| anyhow::anyhow!("invalid millimetre value `{s}`"))?;
            let f: i32 = frac.parse().map_err(|_| anyhow::anyhow!("invalid millimetre value `{s}`"))?;
            w.checked_mul(10)
                .and_then(|v| v.checked_add(f))
                .ok_or_else(|| anyhow::anyhow!("value out of range: `{s}`"))?
        }
        None => {
            if !stripped.bytes().all(|b| b.is_ascii_digit()) {
                bail!("invalid millimetre value `{s}` (expected e.g. 0.1, 1.2, 2.8)");
            }
            let w: i32 = stripped.parse().map_err(|_| anyhow::anyhow!("invalid millimetre value `{s}`"))?;
            w.checked_mul(10).ok_or_else(|| anyhow::anyhow!("value out of range: `{s}`"))?
        }
    };
    if !(i32::from(MIN_TENTHS)..=i32::from(MAX_PROTOCOL_TENTHS)).contains(&tenths) {
        bail!("actuation point `{s}` is outside 0.1–4.0 mm");
    }
    Ok(tenths as u8)
}

pub fn format_mm(tenths: u8) -> String {
    format!("{}.{} mm", tenths / 10, tenths % 10)
}

fn validate_key_id(key: u8) -> Result<()> {
    if key == 0 || key == 0xFF {
        bail!("invalid actuation key id {key} (0 and 255 are not allowed)");
    }
    Ok(())
}

/// Build a 5-byte-strided `02/99` read report for up to [`MAX_BATCH`] keys.
pub fn get_v3(tid: u8, profile: u8, keys: &[u8]) -> Result<Report> {
    if keys.is_empty() || keys.len() > MAX_BATCH {
        bail!("actuation read batch must contain 1..={MAX_BATCH} keys, got {}", keys.len());
    }
    let mut args = Vec::with_capacity(2 + 5 * keys.len());
    args.push(MODE_ACTUATION);
    args.push(profile);
    for &key in keys {
        validate_key_id(key)?;
        args.extend_from_slice(&[key, 0, 0, 0, 0]);
    }
    let size = args.len() as u8;
    let r = Report::sized(tid, size, CLASS, GET_V3, &args);
    debug_assert!(r.is_read_only());
    Ok(r)
}

fn encode_entries(profile: u8, entries: &[KeyThreshold]) -> Result<Vec<u8>> {
    if profile == 0 {
        bail!("actuation write requires a non-zero onboard profile (profile 0 is RAM)");
    }
    if entries.is_empty() || entries.len() > MAX_BATCH {
        bail!("actuation write batch must contain 1..={MAX_BATCH} keys, got {}", entries.len());
    }
    let mut seen = [false; 256];
    let mut args = Vec::with_capacity(2 + 5 * entries.len());
    args.push(MODE_ACTUATION);
    args.push(profile);
    for e in entries {
        validate_key_id(e.key)?;
        if seen[e.key as usize] {
            bail!("actuation write batch contains duplicate key id {}", e.key);
        }
        seen[e.key as usize] = true;
        if e.threshold.release_raw == 0 || e.threshold.release_raw >= e.threshold.press_raw {
            bail!(
                "invalid actuation threshold for key {}: release {} must be above 0 and below press {}",
                e.key,
                e.threshold.release_raw,
                e.threshold.press_raw
            );
        }
        let [rh, rl] = e.threshold.release_raw.to_be_bytes();
        let [ph, pl] = e.threshold.press_raw.to_be_bytes();
        args.extend_from_slice(&[e.key, rh, rl, ph, pl]);
    }
    Ok(args)
}

/// Build a 5-byte-strided `02/19` write report for up to [`MAX_BATCH`] keys.
pub fn set_v3(tid: u8, profile: u8, entries: &[KeyThreshold]) -> Result<Report> {
    let args = encode_entries(profile, entries)?;
    Ok(Report::sized(tid, args.len() as u8, CLASS, SET_V3, &args))
}

/// Parse a `02/99` reply strictly: checks class, id, status, declared size, mode byte, profile echo,
/// and that every returned firmware key id matches `expected_keys` in exact request order.
pub fn parse_v3_reply(reply: &Reply, profile: u8, expected_keys: &[u8]) -> Result<Vec<KeyThreshold>> {
    if reply.class != CLASS || reply.id != GET_V3 {
        bail!("unexpected reply {:02X}/{:02X} for actuation read", reply.class, reply.id);
    }
    if reply.status != Status::Ok {
        bail!("actuation read answered {:?}", reply.status);
    }
    let need = 2 + 5 * expected_keys.len();
    let a = reply.args();
    if a.len() < need {
        bail!("actuation reply declared {} bytes, expected at least {need}", a.len());
    }
    if a[0] != MODE_ACTUATION {
        bail!("actuation reply mode byte 0x{:02X} != 0x{MODE_ACTUATION:02X}", a[0]);
    }
    if a[1] != profile {
        bail!("actuation reply is for profile {}, expected profile {profile}", a[1]);
    }
    let mut out = Vec::with_capacity(expected_keys.len());
    for (i, &exp_id) in expected_keys.iter().enumerate() {
        let off = 2 + 5 * i;
        let got_id = a[off];
        if got_id != exp_id {
            bail!("actuation reply slot {i} returned key {got_id}, expected {exp_id}");
        }
        let release_raw = u16::from_be_bytes([a[off + 1], a[off + 2]]);
        let press_raw = u16::from_be_bytes([a[off + 3], a[off + 4]]);
        out.push(KeyThreshold { key: got_id, threshold: ActuationThreshold { release_raw, press_raw } });
    }
    Ok(out)
}

/// Validate a `02/19` write reply: requires `Status::Ok` and exact byte-for-byte echo of the sent arguments.
pub fn parse_v3_set_reply(reply: &Reply, profile: u8, expected: &[KeyThreshold]) -> Result<()> {
    if reply.class != CLASS || reply.id != SET_V3 {
        bail!("unexpected reply {:02X}/{:02X} for actuation write", reply.class, reply.id);
    }
    if reply.status != Status::Ok {
        bail!("actuation write answered {:?}", reply.status);
    }
    let want = encode_entries(profile, expected)?;
    let a = reply.args();
    if a.len() < want.len() || a[..want.len()] != want[..] {
        bail!("actuation write ACK echo did not match the sent payload");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::MAX_ARGS;

    fn mk_reply(status: Status, class: u8, id: u8, args: &[u8]) -> Reply {
        let mut raw = [0u8; MAX_ARGS];
        raw[..args.len()].copy_from_slice(args);
        Reply { status, transaction_id: 0x1F, size: args.len() as u8, class, id, raw }
    }

    #[test]
    fn wire_bytes_match_gate0_and_gate1_captures() {
        let get = get_v3(0x1F, 3, &[75]).unwrap();
        assert!(get.is_read_only());
        assert_eq!(get.size, 7);
        assert_eq!(get.args, vec![0x00, 0x03, 0x4B, 0x00, 0x00, 0x00, 0x00]);

        let set = set_v3(
            0x1F,
            3,
            &[KeyThreshold { key: 75, threshold: ActuationThreshold { release_raw: 19656, press_raw: 21294 } }],
        )
        .unwrap();
        assert!(!set.is_read_only());
        assert_eq!(set.size, 7);
        assert_eq!(set.args, vec![0x00, 0x03, 0x4B, 0x4C, 0xC8, 0x53, 0x2E]);

        let floor = set_v3(
            0x1F,
            3,
            &[KeyThreshold { key: 75, threshold: ActuationThreshold { release_raw: 1382, press_raw: 1638 } }],
        )
        .unwrap();
        assert_eq!(floor.args, vec![0x00, 0x03, 0x4B, 0x05, 0x66, 0x06, 0x66]);

        let batch: Vec<u8> = (1..=15).collect();
        let bget = get_v3(0x1F, 3, &batch).unwrap();
        assert_eq!(bget.size, 77);
        assert_eq!(bget.args.len(), 77);
        assert!(get_v3(0x1F, 3, &(1..=16).collect::<Vec<_>>()).is_err());
        assert!(get_v3(0x1F, 3, &[0]).is_err());
        assert!(get_v3(0x1F, 3, &[0xFF]).is_err());
        assert!(get_v3(0x1F, 3, &[]).is_err());

        let one = KeyThreshold { key: 75, threshold: ActuationThreshold { release_raw: 18018, press_raw: 19656 } };
        assert!(set_v3(0x1F, 0, &[one]).is_err(), "profile 0 is RAM");
        assert!(set_v3(0x1F, 3, &[one, one]).is_err(), "duplicate key id");
    }

    #[test]
    fn parse_v3_reply_rejects_stale_wrong_profile_short_and_bad_mode() {
        let ok =
            mk_reply(Status::Ok, CLASS, GET_V3, &[0x00, 0x03, 75, 0x46, 0x62, 0x4C, 0xC8, 31, 0x46, 0x62, 0x4C, 0xC8]);
        let parsed = parse_v3_reply(&ok, 3, &[75, 31]).unwrap();
        assert_eq!(
            parsed,
            vec![
                KeyThreshold { key: 75, threshold: ActuationThreshold { release_raw: 18018, press_raw: 19656 } },
                KeyThreshold { key: 31, threshold: ActuationThreshold { release_raw: 18018, press_raw: 19656 } },
            ]
        );
        // stale batch / wrong key order
        assert!(parse_v3_reply(&ok, 3, &[31, 75]).is_err());
        // wrong profile
        assert!(parse_v3_reply(&ok, 1, &[75, 31]).is_err());
        // declared size too small
        let mut short = ok.clone();
        short.size = 11;
        assert!(parse_v3_reply(&short, 3, &[75, 31]).is_err());
        // wrong mode byte
        let mut bad_mode = ok.clone();
        bad_mode.raw[0] = 0x01;
        assert!(parse_v3_reply(&bad_mode, 3, &[75, 31]).is_err());
        // non-Ok status
        let mut fail = ok;
        fail.status = Status::Fail;
        assert!(parse_v3_reply(&fail, 3, &[75, 31]).is_err());
    }

    #[test]
    fn parse_v3_set_reply_requires_ok_and_exact_echo() {
        let entries =
            [KeyThreshold { key: 75, threshold: ActuationThreshold { release_raw: 19656, press_raw: 21294 } }];
        let good = mk_reply(Status::Ok, CLASS, SET_V3, &[0x00, 0x03, 0x4B, 0x4C, 0xC8, 0x53, 0x2E]);
        assert!(parse_v3_set_reply(&good, 3, &entries).is_ok());

        let mut fail = good.clone();
        fail.status = Status::Fail;
        assert!(parse_v3_set_reply(&fail, 3, &entries).is_err());

        let mut mismatch = good.clone();
        mismatch.raw[6] = 0x2F;
        assert!(parse_v3_set_reply(&mismatch, 3, &entries).is_err());

        let mut short = good;
        short.size = 6;
        assert!(parse_v3_set_reply(&short, 3, &entries).is_err());
    }

    #[test]
    fn next_release_preserves_gap_and_never_saturates_to_zero() {
        // Factory gap (1638) preserved when moving 1.2 -> 1.3 mm
        let factory = ActuationThreshold { release_raw: 18018, press_raw: 19656 };
        assert_eq!(next_release(factory, tenths_to_raw(13), DEFAULT_RELEASE_DELTA).unwrap(), 19656);

        // Moving to 0.1 mm floor (1638) cannot keep gap 1638 -> falls back to 256 -> 1382
        assert_eq!(next_release(factory, tenths_to_raw(1), DEFAULT_RELEASE_DELTA).unwrap(), 1382);

        // Large Synapse gap: press 2.0 mm (32760), release 0.5 mm (8190), delta 24570 -> move to 1.0 mm (16380)
        // Must fall back instead of saturating release to 0.
        let wide = ActuationThreshold { release_raw: 8190, press_raw: 32760 };
        let rel = next_release(wide, tenths_to_raw(10), DEFAULT_RELEASE_DELTA).unwrap();
        assert_eq!(rel, 16380 - 256);
        assert!(rel > 0 && rel < 16380);

        // Zero delta falls back
        let zero_gap = ActuationThreshold { release_raw: 19656, press_raw: 19656 };
        assert_eq!(next_release(zero_gap, 19656, DEFAULT_RELEASE_DELTA).unwrap(), 19656 - 256);

        // Unusable fallback rejected
        assert!(next_release(wide, 1638, 1638).is_err());
        assert!(next_release(wide, 1638, 0).is_err());
    }

    #[test]
    fn mm_parsing_formatting_and_raw_conversions() {
        for t in 1..=40u8 {
            let raw = tenths_to_raw(t);
            assert_eq!(raw_to_tenths(raw), t);
            let s = format_mm(t);
            assert_eq!(parse_mm(&s).unwrap(), t, "{s}");
        }
        assert_eq!(tenths_to_raw(12), 19656);
        assert_eq!(tenths_to_raw(28), 45864);
        assert_eq!(tenths_to_raw(40), 65520);
        assert_eq!(tenths_to_raw(41), 65520);
        assert_eq!(tenths_to_raw(255), 65520);
        assert_eq!(parse_mm("2").unwrap(), 20);
        assert_eq!(parse_mm("0.1mm").unwrap(), 1);
        assert_eq!(parse_mm(" 1.5 MM ").unwrap(), 15);
        for bad in ["", "0", "0.0", "4.1", "-1.0", "+1.0", "1.25", "1.", ".5", "abc", "NaN"] {
            assert!(parse_mm(bad).is_err(), "{bad:?}");
        }
    }
}
