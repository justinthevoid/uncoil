#!/usr/bin/env python3
"""READ-ONLY Gate 0 probe for Huntsman V3 Pro Gen-2 actuation point commands.

Strictly read-only: every request must pass BOTH an explicit (class, id) allowlist
AND the high-bit getter assertion (id & 0x80 != 0). Never sends 00/04 (device mode)
or any setter command, and never calls LiveDevice::open() / prepare().

Stop uncoild before running (macOS: launchctl bootout, Windows: Stop-ScheduledTask)
and restart it afterward. Do not run while Synapse is open.

Usage:
  uv run --with hidapi python3 tools/reference/readonly_actuation_probe.py \\
    --pid 0x02E6 --baseline "$HOME/huntsman-02e6-baseline.json"
"""
from __future__ import annotations

import argparse
import collections
import datetime as dt
import json
import sys
import time
from pathlib import Path

try:
    import tomllib
except ModuleNotFoundError:  # pragma: no cover
    import tomli as tomllib  # type: ignore[no-redef]

import hid  # type: ignore[import-not-found]

VID = 0x1532
WIRE_LEN = 91
DEFAULT_IFACE = 3
DEFAULT_PAGE = 0x0C
DEFAULT_USAGE = 0x01
DEFAULT_TOML = (
    Path(__file__).resolve().parents[2]
    / "devices/experimental/razer-huntsman-v3-pro-low-profile-tkl-8khz.toml"
)

ALLOWED_GETTERS = {
    (0x00, 0x81),
    (0x00, 0x84),
    (0x05, 0x80),
    (0x05, 0x81),
    (0x05, 0x84),
    (0x05, 0x8A),
    (0x02, 0x8D),
    (0x02, 0x92),
    (0x02, 0x99),
    (0x02, 0x9A),
    (0x02, 0xA0),
    (0x02, 0xA1),
}

STATUS_NAMES = {
    0x00: "new",
    0x01: "busy",
    0x02: "ok",
    0x03: "fail",
    0x04: "timeout",
    0x05: "unsupported",
}


def status_name(st: int | None) -> str:
    if st is None:
        return "no_reply"
    return STATUS_NAMES.get(st, f"0x{st:02X}")


def build_report(tid: int, size: int, cls: int, cid: int, args: list[int] | tuple[int, ...] = ()) -> bytes:
    assert (cls, cid) in ALLOWED_GETTERS, f"refusing disallowed command {cls:02X}/{cid:02X}"
    assert cid & 0x80, f"refusing non-read command {cls:02X}/{cid:02X}"
    assert 0 <= len(args) <= size <= 80, f"bad data_size={size} for {len(args)} arg bytes"
    r = bytearray(WIRE_LEN)
    r[0] = 0x00  # report id
    r[2] = tid
    r[6] = size
    r[7] = cls
    r[8] = cid
    r[9 : 9 + len(args)] = bytes(args)
    crc = 0
    for b in r[3:89]:
        crc ^= b
    r[89] = crc
    return bytes(r)


def open_collection(pid: int, iface: int, page: int, usage: int) -> hid.device:
    matches = [
        i
        for i in hid.enumerate(VID, pid)
        if (i["interface_number"], i["usage_page"], i["usage"]) == (iface, page, usage)
    ]
    if not matches:
        available = sorted(
            {(i["interface_number"], hex(i["usage_page"]), hex(i["usage"])) for i in hid.enumerate(VID, pid)}
        )
        raise SystemExit(
            f"HID collection (0x{VID:04X}:0x{pid:04X} iface={iface} page=0x{page:02X} usage=0x{usage:02X}) "
            f"not found. Available: {available}"
        )
    if len(matches) > 1:
        raise SystemExit(f"Multiple matching HID collections ({len(matches)}) for 0x{VID:04X}:0x{pid:04X}; aborting")
    d = hid.device()
    d.open_path(matches[0]["path"])
    return d


def ask(
    d: hid.device,
    tid: int,
    size: int,
    cls: int,
    cid: int,
    args: list[int] | tuple[int, ...] = (),
) -> dict:
    pkt = build_report(tid, size, cls, cid, args)
    last: dict | None = None
    for attempt in range(6):
        d.send_feature_report(pkt)
        time.sleep(0.010 + attempt * 0.010)
        r = d.get_feature_report(0, WIRE_LEN)
        rlen = len(r)
        if rlen != WIRE_LEN:
            last = {"len": rlen, "status": None, "tid": None, "size": 0, "cls": None, "cid": None, "args": list(r)}
            continue
        st, rtid, rsz, rcls, rcid = r[1], r[2], r[6], r[7], r[8]
        raw_args = list(r[9:89])
        rec = {
            "len": rlen,
            "status": st,
            "tid": rtid,
            "size": rsz,
            "cls": rcls,
            "cid": rcid,
            "args": raw_args,
        }
        last = rec
        if (rcls, rcid) != (cls, cid) or st in (0x00, 0x01):
            continue
        return rec
    return last or {"len": 0, "status": None, "tid": None, "size": 0, "cls": None, "cid": None, "args": []}


def fmt_hex(bs: list[int], limit: int = 16) -> str:
    shown = " ".join(f"{b:02X}" for b in bs[:limit])
    return f"{shown} ..." if len(bs) > limit else shown


def show_reply(label: str, rec: dict, preview: int = 16) -> None:
    rtid = f"0x{rec['tid']:02X}" if rec["tid"] is not None else "None"
    print(
        f"  {label:46s} len={rec['len']:2d} st={status_name(rec['status']):11s} "
        f"tid={rtid} sz={rec['size']:<2d} args=[{fmt_hex(rec['args'], preview)}]"
    )


def encode_0299_args(profile: int, keys: list[int]) -> list[int]:
    """02/99 expects 5-byte-strided tuples: [mode=0x00, profile, {fwID, 0, 0, 0, 0} * k]."""
    args = [0x00, profile]
    for k in keys:
        args.extend([k, 0, 0, 0, 0])
    return args


def size_for_0299(n_keys: int) -> int:
    return 2 + 5 * n_keys


def parse_0299(rec: dict, profile: int, keys: list[int]) -> tuple[bool, list[tuple[int, int, int]], str]:
    if rec["len"] != WIRE_LEN:
        return False, [], f"bad wire len {rec['len']}"
    if rec["status"] != 0x02:
        return False, [], f"status {status_name(rec['status'])}"
    if (rec["cls"], rec["cid"]) != (0x02, 0x99):
        return False, [], f"wrong class/id {rec['cls']:02X}/{rec['cid']:02X}"
    need = 2 + 5 * len(keys)
    declared = rec["size"]
    if declared < need:
        return False, [], f"declared size {declared} < needed {need}"
    args = rec["args"]
    if args[0] != 0x00:
        return False, [], f"mode byte 0x{args[0]:02X} != 0x00"
    if args[1] != profile:
        return False, [], f"profile echo {args[1]} != {profile}"
    tuples: list[tuple[int, int, int]] = []
    for i, expected_id in enumerate(keys):
        off = 2 + 5 * i
        fw_id = args[off]
        if fw_id != expected_id:
            return False, tuples, f"slot {i}: fwID {fw_id} != expected {expected_id}"
        h_val = (args[off + 1] << 8) | args[off + 2]
        l_val = (args[off + 3] << 8) | args[off + 4]
        tuples.append((fw_id, h_val, l_val))
    return True, tuples, "ok"


def parse_profile_ids(rec: dict) -> list[int]:
    if rec["status"] != 0x02 or rec["size"] < 1:
        return []
    count = rec["args"][0]
    declared = rec["size"]
    return [b for b in rec["args"][1 : min(1 + count, declared)] if b != 0]


def load_toml_keys(path: Path) -> list[tuple[int, str]]:
    data = tomllib.loads(path.read_text(encoding="utf-8"))
    return [(k["id"], k["name"]) for k in data["keymap"]["keys"]]


def chunks(seq: list[int], size: int) -> list[list[int]]:
    return [seq[i : i + size] for i in range(0, len(seq), size)]


def main() -> int:
    ap = argparse.ArgumentParser(description="Read-only Gate 0 actuation probe for Razer Huntsman V3 Pro Gen-2")
    ap.add_argument("--pid", type=lambda s: int(s, 0), default=0x02E6)
    ap.add_argument("--interface", type=int, default=DEFAULT_IFACE)
    ap.add_argument("--usage-page", type=lambda s: int(s, 0), default=DEFAULT_PAGE)
    ap.add_argument("--usage", type=lambda s: int(s, 0), default=DEFAULT_USAGE)
    ap.add_argument("--toml", type=Path, default=DEFAULT_TOML)
    ap.add_argument(
        "--baseline",
        type=Path,
        default=Path.home() / "huntsman-02e6-baseline.json",
        help="Path outside the repo to write raw baseline JSON",
    )
    args = ap.parse_args()

    repo_root = Path(__file__).resolve().parents[2]
    baseline_resolved = args.baseline.resolve()
    try:
        baseline_resolved.relative_to(repo_root)
        raise SystemExit(f"ERROR: --baseline ({baseline_resolved}) must be outside the repository")
    except ValueError:
        pass

    toml_keys = load_toml_keys(args.toml)
    id_to_name = {kid: name for kid, name in toml_keys}
    id_to_name.setdefault(127, "LEFT_GUI")
    id_to_name.setdefault(59, "RIGHT_FN")
    id_to_name.setdefault(129, "APPLICATION")

    d = open_collection(args.pid, args.interface, args.usage_page, args.usage)
    try:
        print(f"Opened 0x{VID:04X}:0x{args.pid:04X} iface={args.interface} page=0x{args.usage_page:02X} usage=0x{args.usage:02X}")

        # Step A: Firmware (00/81) and Device Mode (00/84) using device group tid=0xFF
        print("\n[Step A] Firmware & Device Mode (tid=0xFF)")
        fw = ask(d, 0xFF, 0x02, 0x00, 0x81)
        show_reply("00/81 firmware", fw, 4)
        mode = ask(d, 0xFF, 0x02, 0x00, 0x84)
        show_reply("00/84 device mode", mode, 4)
        if mode["len"] != WIRE_LEN or mode["status"] != 0x02 or mode["size"] < 1 or mode["args"][0] != 0x00:
            print("ABORT: device is not confirmed in Normal mode (0x00)")
            return 2
        fw_str = f"{fw['args'][0]}.{fw['args'][1]:02d}" if fw["status"] == 0x02 else "unknown"
        print(f"  -> firmware={fw_str}, mode=normal (0x00)")

        # Step B: Profiles (tid=0x1F)
        print("\n[Step B] Profiles (tid=0x1F)")
        p_max = ask(d, 0x1F, 0x01, 0x05, 0x8A)
        show_reply("05/8A max profiles", p_max, 4)
        p_cnt = ask(d, 0x1F, 0x01, 0x05, 0x80)
        show_reply("05/80 profile count", p_cnt, 4)
        p_ids = ask(d, 0x1F, 0x50, 0x05, 0x81)
        show_reply("05/81 profile ids (size=0x50)", p_ids, 12)
        p_act = ask(d, 0x1F, 0x50, 0x05, 0x84)
        show_reply("05/84 active profile (size=0x50)", p_act, 4)
        if p_act["status"] != 0x02 or p_act["size"] < 1:
            p_act = ask(d, 0x1F, 0x01, 0x05, 0x84)
            show_reply("05/84 active profile (size=0x01)", p_act, 4)

        profiles = parse_profile_ids(p_ids)
        active = p_act["args"][0] if (p_act["status"] == 0x02 and p_act["size"] >= 1) else None
        print(f"  -> listed profiles={profiles}, 05/84 active={active}")
        if not profiles:
            print("ABORT: 05/81 returned no profiles")
            return 2
        target_profile = active if (active in profiles) else profiles[0]
        if active not in profiles:
            print(f"  WARNING: 05/84 ({active}) not in 05/81 ({profiles}); probing with {target_profile}")

        # Step C: Verify 5-byte-strided 02/99 on key A (31)
        working_tid = 0x1F
        print(f"\n[Step C] 02/99 5-byte-strided probe (profile={target_profile}, key=31 A, tid=0x{working_tid:02X})")
        rec = ask(d, working_tid, size_for_0299(1), 0x02, 0x99, encode_0299_args(target_profile, [31]))
        ok, tuples, reason = parse_0299(rec, target_profile, [31])
        show_reply("02/99 strided 1-key [A] sz=7", rec, 12)
        print(f"     parse: {reason}" + (f" -> H={tuples[0][1]} L={tuples[0][2]}" if ok else ""))
        if not ok:
            print("\nHARD STOP: 5-byte-strided 02/99 failed.")
            return 3

        # Step D: special keys, small batch shapes, and 15-key batches
        print(f"\n[Step D] Special keys, batch shapes, and 15-key batches (profile={target_profile})")
        special_ok: dict[int, bool] = {}
        for kid in (127, 129, 59):
            rec = ask(d, working_tid, size_for_0299(1), 0x02, 0x99, encode_0299_args(target_profile, [kid]))
            ok, tuples, reason = parse_0299(rec, target_profile, [kid])
            special_ok[kid] = ok
            show_reply(f"02/99 individual {kid} ({id_to_name[kid]})", rec, 12)
            if ok:
                _, h, l = tuples[0]
                print(f"     H={h} L={l} delta={l - h} L/16380={l / 16380.0:.4f} mm")
            else:
                print(f"     parse failed: {reason}")

        # Small batch shape checks: 1-key, 2-key, 3-key anchor
        for label, batch in [("1-key [A]", [31]), ("2-key [P,A]", [26, 31]), ("3-key [P,A,ESC]", [26, 31, 110])]:
            rec = ask(
                d,
                working_tid,
                size_for_0299(len(batch)),
                0x02,
                0x99,
                encode_0299_args(target_profile, batch),
            )
            ok, tuples, reason = parse_0299(rec, target_profile, batch)
            show_reply(f"02/99 strided {label}", rec, 20)
            if ok:
                summary = ", ".join(f"{id_to_name[k]}(H={h},L={l},d={l - h})" for k, h, l in tuples)
                print(f"     {summary}")
            else:
                print(f"     parse failed: {reason}")

        # Build 83-key roster from TOML keys (+ 127 if accepted, excluding 129 if rejected; 59 tracked separately)
        roster: list[int] = []
        seen: set[int] = set()
        for kid, _ in toml_keys:
            if kid in special_ok and not special_ok[kid]:
                continue
            if kid not in seen:
                roster.append(kid)
                seen.add(kid)
        if special_ok.get(127) and 127 not in seen:
            roster.append(127)
            seen.add(127)

        print(f"\n  Testing disjoint strided 15-key batches across {len(roster)} keys on profile {target_profile}:")
        batch_ok = True
        for bi, batch in enumerate(chunks(roster, 15), 1):
            rec = ask(
                d,
                working_tid,
                size_for_0299(len(batch)),
                0x02,
                0x99,
                encode_0299_args(target_profile, batch),
            )
            ok, tuples, reason = parse_0299(rec, target_profile, batch)
            print(
                f"    batch {bi} ({len(batch):2d} keys, sz={size_for_0299(len(batch)):2d}): "
                f"len={rec['len']} st={status_name(rec['status'])} rsz={rec['size']} parse={reason}"
            )
            if not ok:
                batch_ok = False
                show_reply(f"    batch {bi} raw", rec, 80)

        # Read key 59 (RIGHT_FN) separately across all profiles
        print(f"\n  Key 59 (RIGHT_FN) across profiles [0] + {profiles}:")
        right_fn_by_profile: dict[str, dict[str, int] | str] = {}
        for p in [0, *profiles]:
            rec = ask(d, working_tid, size_for_0299(1), 0x02, 0x99, encode_0299_args(p, [59]))
            ok, tuples, reason = parse_0299(rec, p, [59])
            if ok:
                _, h, l = tuples[0]
                right_fn_by_profile[str(p)] = {"H": h, "L": l}
                print(f"    profile {p}: H={h} L={l} delta={l - h} (L/16380={l / 16380.0:.4f} mm)")
            else:
                right_fn_by_profile[str(p)] = f"error: {reason}"
                print(f"    profile {p}: FAILED ({reason})")

        # Step E: Cross-checks across all listed profiles
        print(f"\n[Step E] RT / Continuous RT / Snap Tap cross-checks across profiles {profiles} (tid=0x1F)")
        show_reply("02/92 [active,31,0] sz=0x50", ask(d, 0x1F, 0x50, 0x02, 0x92, [target_profile, 31, 0]), 16)
        show_reply("02/8D [active,31,0] sz=0x50", ask(d, 0x1F, 0x50, 0x02, 0x8D, [target_profile, 31, 0]), 16)
        profile_features: dict[str, dict[str, list[int]]] = {}
        for p in profiles:
            rt = ask(d, 0x1F, 0x08, 0x02, 0x9A, [0x00, p, 31, 0, 0, 0, 0, 0])
            crt = ask(d, 0x1F, 0x02, 0x02, 0xA0, [p])
            st = ask(d, 0x1F, 0x04, 0x02, 0xA1, [p])
            profile_features[str(p)] = {
                "rt_A": rt["args"][:8],
                "continuous_rt": crt["args"][:2],
                "snap_tap": st["args"][:4],
            }
            print(
                f"  profile {p}: "
                f"02/9A(A)=[{fmt_hex(rt['args'][:8], 8)}] ({status_name(rt['status'])}) | "
                f"02/A0=[{fmt_hex(crt['args'][:2], 2)}] ({status_name(crt['status'])}) | "
                f"02/A1=[{fmt_hex(st['args'][:4], 4)}] ({status_name(st['status'])})"
            )

        # Step F: Full raw baseline across profile 0 (RAM) + every listed profile
        print(f"\n[Step F] Full raw baseline across profile 0 (RAM) + profiles {profiles}")
        baseline_profiles: dict[str, dict[str, dict[str, int]]] = {}
        failures: list[str] = []
        for p in [0, *profiles]:
            p_map: dict[str, dict[str, int]] = {}
            for batch in chunks(roster, 15):
                rec = ask(
                    d,
                    working_tid,
                    size_for_0299(len(batch)),
                    0x02,
                    0x99,
                    encode_0299_args(p, batch),
                )
                ok, tuples, reason = parse_0299(rec, p, batch)
                if not ok:
                    failures.append(f"profile {p} batch {batch}: {reason}")
                    continue
                for fw_id, h_val, l_val in tuples:
                    p_map[str(fw_id)] = {"H": h_val, "L": l_val}
            baseline_profiles[str(p)] = p_map

            pairs = collections.Counter((v["H"], v["L"]) for v in p_map.values())
            deltas = collections.Counter(v["L"] - v["H"] for v in p_map.values())
            hs = [v["H"] for v in p_map.values()]
            ls = [v["L"] for v in p_map.values()]
            bad_order = [int(k) for k, v in p_map.items() if v["H"] >= v["L"]]
            label = "profile 0 (RAM)" if p == 0 else f"profile {p}"
            print(f"  {label}: {len(p_map)}/{len(roster)} keys read")
            if p_map:
                print(f"    H range: {min(hs)}..{max(hs)} | L range: {min(ls)}..{max(ls)}")
                print(f"    unique deltas (L - H): {dict(deltas)}")
                print(f"    keys with H >= L: {bad_order}")
                print(f"    unique (H, L) count: {len(pairs)}")
                for (h, l), n in pairs.most_common(12):
                    print(f"      (H={h}, L={l}, d={l - h}) -> L/16380={l / 16380.0:.3f}mm : {n} key(s)")
                if len(pairs) > 12:
                    print(f"      ... ({len(pairs) - 12} more unique pairs)")

        p0 = baseline_profiles.get("0", {})
        pa = baseline_profiles.get(str(target_profile), {})
        diffs_p0_pa = [
            int(k) for k in set(p0) | set(pa) if p0.get(k) != pa.get(k)
        ]
        print(f"\n  profile 0 (RAM) vs profile {target_profile} (active): {len(diffs_p0_pa)} differing key(s)")
        if diffs_p0_pa:
            print(f"    differing fwIDs: {sorted(diffs_p0_pa)[:20]}")

        if failures:
            print("  FAILURES:")
            for f in failures:
                print(f"    - {f}")

        payload = {
            "timestamp_utc": dt.datetime.now(dt.timezone.utc).isoformat(),
            "vid": f"0x{VID:04X}",
            "pid": f"0x{args.pid:04X}",
            "firmware": fw_str,
            "working_tid": f"0x{working_tid:02X}",
            "request_encoding": "5-byte-strided: [0x00, profile, {fwID, 0, 0, 0, 0} * k], size = 2 + 5 * k",
            "active_profile_0584": active,
            "listed_profiles_0581": profiles,
            "special_keys_ok": {str(k): v for k, v in special_ok.items()},
            "right_fn_59_by_profile": right_fn_by_profile,
            "profile_features": profile_features,
            "batch_15_ok": batch_ok,
            "roster_count": len(roster),
            "profile_0_matches_active": len(diffs_p0_pa) == 0,
            "profiles": baseline_profiles,
        }
        baseline_resolved.parent.mkdir(parents=True, exist_ok=True)
        baseline_resolved.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
        print(f"\nSaved raw baseline outside repo: ~/{baseline_resolved.name} ({baseline_resolved.stat().st_size} bytes)")
        return 0 if (batch_ok and not failures) else 4
    finally:
        d.close()


if __name__ == "__main__":
    sys.exit(main())
