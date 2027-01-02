# Razer HID protocol notes

What uncoil knows about talking to Razer peripherals, how it was learned, and the device quirks that
cost the most time. Machine-readable catalog of every command Razer's own software sent to the
BlackWidow V4 Pro 75%: [`protocol-catalog.json`](protocol-catalog.json). How uncoil's daemon uses all of
this: [`ARCHITECTURE.md`](ARCHITECTURE.md).

## How this was learned

1. **Prior art.** The report format is public thanks to [OpenRazer](https://github.com/openrazer/openrazer)
   and [OpenRGB](https://gitlab.com/CalcProgrammer1/OpenRGB). uncoil re-implements it from those facts.
   Onboard key mapping and profile commands come from [OpenSynapse](https://github.com/A1mAssist/OpenSynapse)
   (MIT, `ViperObmProtocol.cs`).
2. **Razer's own logs.** Synapse 4 logs every command it sends, with a human-readable name *and* the raw
   bytes, under `%LOCALAPPDATA%\Razer\RazerAppEngine\User Data\Logs`. Mining 130 MB of those logs
   ([`tools/reference/mine_synapse_logs.py`](../tools/reference/mine_synapse_logs.py)) produced the
   catalog above: 30 commands and 116 distinct input events, no USB sniffer required. A second pass over
   all ~600 MB (2026-10-03) added the command-dial mode table, the mouse button table and the
   function-data samples quoted below.
3. **Live probing** of real hardware with small Python scripts (`tools/reference/`), reading back status
   codes and asking a human what the LEDs actually did. Everything marked *read 2026-10-03* was read with
   [`readonly_probe.py`](../tools/reference/readonly_probe.py), which refuses to send any command without
   the "get" bit, on the maintainer's BlackWidow V4 Pro 75% (`02B3`), Basilisk V3 Pro (`00AA`) and
   Goliathus Chroma Extended (`0C02`).

Status words used below: **verified** (sent by uncoil or its scripts and confirmed on hardware),
**logged** (bytes seen in Synapse's logs), **read** (a read-only command answered on hardware),
**prior art** (OpenRazer / OpenRGB / OpenSynapse), **inferred** (consistent with the above, not tested).

## Transport

One 90-byte **feature report**, written with report id `0` (91 bytes through hidapi) on almost all devices.
Some devices require a non-zero HID feature `report_id` in byte 0 on both send and receive (for example
`0x07` on the Leviathan V2 X `0x054A`, verified 2026-12-25; prior art OpenRazer PR #2903 and OpenRGB).

| offset | field | notes |
|---:|---|---|
| 0 | status | `0x00` new, `0x01` busy, `0x02` ok, `0x03` fail, `0x04` timeout / no answer, `0x05` unsupported |
| 1 | transaction id | per device: `0x1F` keyboard + mouse, `0x3F` Goliathus mat (Synapse itself uses a rolling counter); some firmwares want another id for some command groups, see below |
| 2–3 | remaining packets | 0 |
| 4 | protocol type | 0 |
| 5 | data size | number of argument bytes; getters often announce more (`0x50`) than they send |
| 6 | command class | |
| 7 | command id | high bit set = "get" (read-only) |
| 8–87 | arguments | up to 80 bytes |
| 88 | CRC | XOR of bytes 2–87 |
| 89 | reserved | |

Each device answers on one specific HID collection (interface + usage page + usage); see `devices/*.toml`.
Some keyboards moved their collection in a firmware update (BlackWidow V4 / V4 Pro: page `0x01` usage
`0x00` before 1.5, `0x0C` / `0x01` after, same interface 3, per OpenRGB), so a device file can accept more
than one (`alt_usages`).

**Transaction ids per command group** (prior art, OpenRazer): a few devices use different ids for
different commands, e.g. Viper Mini lighting `0x3F` but DPI / poll `0xFF`; BlackWidow V3 custom-frame rows
`0x1F` but effects `0x3F`; the Basilisk V3 Pro, Viper V2 Pro and Cobra Pro send only the low-battery
threshold pair (`07/01`, `07/81`) with `0xFF`. Device files say so in `[usb.transaction_ids]` (groups in
[`ARCHITECTURE.md`](ARCHITECTURE.md#transaction-ids-per-command-group)). Wireless receivers also need a
longer pause before the reply (OpenRazer: 31 ms for HyperSpeed mice, 59.9 ms for Viper-class receivers,
4.9 ms for wireless keyboards), `reply_wait_us` in the device file.
A reply echoes class and id. Right after a request the device may still show `busy`, `new` or the
previous command's reply; uncoil re-reads with growing pauses and only then re-sends.

Synapse's logs contain a second, older command table for the same keyboard (`rzDevice30`, 2025 to May
2026) in which several OLED getters sit at different ids. The current firmware/Synapse pair uses the
`rzDevice25` table, which is the one documented here and confirmed by the reads.

## Commands used by uncoil

| class/id | name | args → reply | status |
|---|---|---|---|
| `00/04` | Set Device Mode | `[mode, 0]` — `0x00` normal (firmware runs Fn, media keys, dial, DPI buttons), `0x03` driver | verified, logged |
| `00/84` | Get Device Mode | → `[mode, 0]` (`[0, 0]` on all three devices) | read |
| `00/81` `00/86` | Firmware version, keyboard layout and colour | see [Device info](#device-info) | prior art |
| `0F/02` | Set effect (extended matrix) | see [Firmware effects](#firmware-effects) | verified (custom frame, wave) |
| `0F/03` | Custom frame row | `[0, 0, row, start_col, stop_col, r,g,b, …]` | verified |
| `0F/80` | Lighting regions | → 5-byte records `[led, 25, 3, rows, cols]` | read |
| `0F/81` | Effects of a region | `[led]` → `[led, effect ids…]` | read |
| `0F/84` | Get brightness | `[storage, led]` → `[storage, led, 0-255]` (keyboard backlight: 114) | read |
| `02/8D` `02/0D` | Get / set key mapping (keyboard) | see [Onboard key mappings](#onboard-key-mappings-the-fn-layer-lives-in-the-keyboard) | verified |
| `02/8C` `02/0C` `02/84` | Get / set button mapping, list buttons (mouse) | | read / prior art |
| `05/80` `05/81` `05/84` `05/8A` | Profiles | see [Profiles](#profiles) | read |
| `17/00` `17/80` | Set / get command dial mode | see [Command dial](#command-dial-blackwidow-v4-pro-75) | logged / read |
| `17/03` | Set OLED brightness | `[percent]` | logged |
| `17/82`–`17/96` | OLED getters | see [OLED](#oled-display) | logged, read |

See [Macros](#macros) for the macro commands and [Shared mouse commands](#shared-mouse-commands) for DPI, poll
rate, power and the scroll wheel. Every request and its reply run under a lock other programs share; see
[The shared device lock](#the-shared-device-lock).

## Shared mouse commands

From OpenRazer (`razerchromacommon.c` and `razermouse_driver.c` at a84cd0ae; facts transcribed into
`tools/reference/device-research/`). **Verified on the Basilisk V3 Pro (2026-10-07):** DPI (`04/05`,
`04/85`), DPI stages written as `[3000, 6000]` with either stage active (`04/06`, `04/86`) and the classic
poll rate 1000 → 125 → 1000 Hz (`00/05`, `00/85`), each read back unchanged after the write. Battery,
charging and the sleep timer read sensibly; the low-battery threshold does not (below), so `power` stays
`unverified` in its device file and uncoil reads those values back (read-only check) before changing them.

| class/id | name | args → reply | notes |
|---|---|---|---|
| `04/05` | set DPI | `[storage, x_hi, x_lo, y_hi, y_lo, 0, 0]` (size 7) | storage `0` (NOSTORE) on almost every modern mouse: the DPI lasts until the DPI button changes it; `1` (VARSTORE) on Naga V2 Pro, Naga Pro and a few older mice |
| `04/85` | get DPI | `[storage]` (size 7) → `[storage, x_hi, x_lo, y_hi, y_lo]` | |
| `04/06` | set DPI stages | `[1, active, count, count × [index, x_hi, x_lo, y_hi, y_lo, 0, 0]]` (size `0x26`) | always VARSTORE (stored); active is 1-based, each record's index 0-based; at most 5 stages |
| `04/86` | get DPI stages | `[1]` (size `0x26`) → same layout | |
| `00/05` / `00/85` | poll rate, classic | `[code]` (size 1): `1` = 1000, `2` = 500, `8` = 125 Hz | most mice |
| `00/40` / `00/C0` | poll rate, HyperPolling | `[arg, code]` (size 2): `0x01` 8000, `0x02` 4000, `0x04` 2000, `0x08` 1000, `0x10` 500, `0x20` 250, `0x40` 125 Hz; reply code in argument 1 | DeathAdder V3, Viper V3 Pro wireless, Viper 8K, Viper Mini SE, DeathAdder V4 Pro, the HyperPolling dongle, and (among uncoil's experimental files) the BlackWidow V4 / V4 Pro / V4 75% and Huntsman V2 / V2 Tenkeyless keyboards. OpenRazer sends the set twice to some of these mice, argument `0` then `1` (`set_twice` in the device file) |
| `07/80` | battery | size 2 → `[_, 0–255]` | shown as a percentage |
| `07/84` | charging | size 2 → `[_, 0/1]` | |
| `07/03` / `07/83` | sleep timer | `[secs_hi, secs_lo]` | 60–900 s, no storage byte |
| `07/01` / `07/81` | low-battery threshold | `[raw]` (size 1) | `0x0C`–`0x3F` of 255 (about 5–25 %); transaction id `0xFF` on the Basilisk V3 Pro, which **read `0x4C`** (30 %) on 2026-10-07, wired and fully charged, with no threshold ever set by its owner. Unexplained (a factory default, or not the threshold on this firmware), so the `power` check fails and power writes stay refused there |

uncoil clamps DPI to the device file's `[dpi]` range, the sleep timer to 60–900 s and the threshold to
`0x0C`–`0x3F` before sending.

### Scroll wheel

Also from OpenRazer (`razerchromacommon.c` and `razermouse_driver.c` at a84cd0ae; meanings from its
`mouse_scroll_wheel.py`), listed there for the Basilisk V3 family. **Verified on the Basilisk V3 Pro
(2026-10-07):** scroll mode tactile ↔ free spin and Smart Reel off ↔ on, written and read back, and the
wheel changed feel. Acceleration has been read but not yet written, so the Basilisk V3 Pro still lists
`scroll` as `unverified`; the Basilisk V3 and V3 35K files are experimental. Writes wait for the `scroll`
read-only check.

| class/id | name | args → reply | notes |
|---|---|---|---|
| `02/14` / `02/94` | scroll mode | `[1, 0 tactile / 1 free spin]`; the get sends `[1]` | |
| `02/30` / `02/B0` | scroll mode (HyperScroll Gen-2) | `[1, 0 tactile / 1 free spin / 2 precision tactile]`; the get sends `[1]` | read on Naga V3 Pro (`0x00E7`, `0x00E8`, 2026-12-25); wrote mode 2 and restored mode 0 with readback on both writes (`0x00E8`, firmware 1.01, 2026-12-27); prior art OpenRazer PR #2945 |
| `02/16` / `02/96` | scroll acceleration | `[1, 0 off / 1 on]` | |
| `02/17` / `02/97` | Smart Reel | `[1, 0 off / 1 on]` | switches to free spin when the wheel is flicked fast |

Every command has size 2 and the reply carries the value in argument 1. Argument 0 is `1` (VARSTORE): the
value is stored in the mouse, so every set is an onboard write. OpenRazer sends them with the endpoint's
default transaction id (`0x1F` on the Basilisk V3 Pro); device files can move them with the `scroll` group.
HyperScroll Gen-2 devices set `v2_mode = true` in `[scroll]`, which switches only scroll mode to
`02/30`/`02/B0` (still in the `scroll` transaction-id group) while leaving `02/16`/`02/96` and `02/17`/`02/97`
unchanged.
Related, from Synapse's logs: the Basilisk's scroll-mode button (`02/84` id 106), function 18
`ScrollWheelMode` and input event `57` (notch / free spin) in [Input reports](#input-reports-keyboard-vendor-collection).

## Device info

Read-only, on any device; uncoil reads them once per connection and never asks for the serial number
(`00/82`).

| class/id | name | args → reply | source |
|---|---|---|---|
| `00/81` | firmware version | size 2 → `[major, minor]` | OpenRazer `razerchromacommon.c` (`get_firmware_version`), OpenRGB `RazerController.cpp` |
| `00/86` | keyboard info | size 2 → `[layout, variant]` | OpenRazer `razerkbd_driver.c` (`kbd_layout`), OpenRGB `RazerController.cpp` (`razer_get_keyboard_info`) |

uncoil shows the firmware as major, then the minor with two digits: `[1, 4]` is `1.04`, the way Razer writes
its versions. OpenRazer and OpenRGB print the same bytes as `v1.4`. An all-zero reply means no version.

Layout codes are OpenRGB's table (`RazerController.h`, where most are marked "unconfirmed") plus OpenRazer's
`0x81`; the physical shape is OpenRGB's mapping:

| code | layout | code | layout |
|---:|---|---:|---|
| 1 | US (ANSI) | 12 | Japanese (JIS) |
| 2 | Greek (ISO) | 13 | Portuguese, Brazil (ISO) |
| 3 | German (ISO) | 14 | Spanish, Latin America (ISO) |
| 4 | French (ISO) | 15 | Swiss (ISO) |
| 5 | Russian (ANSI) | 16 | Spanish, Spain (ISO) |
| 6 | UK (ISO) | 17 | Italian (ISO) |
| 7 | Nordic (ISO) | 18 | Portuguese, Portugal (ISO) |
| 8 | Traditional Chinese (ANSI) | 19 | Hebrew (ISO) |
| 9 | Korean (ISO) | 20 | Arabic (ANSI) |
| 10 | Turkish (ANSI) | `0x81` | US, Mac (ANSI) |
| 11 | Thai (ANSI) | | |

`0` means no layout; other codes are shown as the raw number. The variant byte is the colour: `0x00` Black,
`0x80` Quartz (pink), `0x82` Mercury (white). Synapse's logs have a "Get Edition Information" getter at id
`0x86` whose reply `[1, 0, 0]` it decodes as `keyboardLayout` 1 (`PC_English_United_States`) and edition 0,
which fits (inferred to be the same command).

## The shared device lock

OpenRGB takes a named Windows mutex, `Global\RazerLinkReadWriteGuardMutex`, around every report it sends to
or reads from a Razer device (`RazerDeviceGuard.cpp`), and Razer's own software appears to share it (not confirmed).
Since 2026-10-04 uncoil takes it around each request and its reply,
so a request from one program can never be answered with another program's reply. uncoil waits at most
25 ms: the rest of a frame is skipped, a command is tried once more and then fails with "another program is
talking to … right now". One lock thread holds the mutex for the whole daemon in turns of 20 ms: during a
turn every device sends in parallel, and between turns it lets go, so a program waiting for the lock gets
it. Each device thread taking the mutex itself had the BlackWidow's acknowledged rows (about 55 ms a frame)
keep it busy almost all the time, and the mouse and mat dropped from 29.7 to about 12 fps (held per frame)
or 22 fps (per report). With turns they run at 29.7 fps beside the keyboard's 18 (measured on the
maintainer's PC, 2026-10-07, with live OpenRGB running). How uncoil uses it:
[`ARCHITECTURE.md`](ARCHITECTURE.md#sharing-devices-with-other-programs).

## Firmware effects

`0F/02 Set effect` uses one argument layout for every effect (OpenRGB
`razer_create_mode_effect_extended_matrix_report`; the byte captures in OpenRazer's `razerchromacommon.c`
agree, and uncoil's tests assert them byte for byte):

| arg | meaning |
|---:|---|
| 0 | storage: `0` this session only, `1` save to onboard memory (OpenRazer `VARSTORE`) |
| 1 | LED / region: `0` whole device, `1` scroll wheel, `4` logo, `5` keyboard backlight, `10` underglow |
| 2 | effect: `0` off, `1` static, `2` breathing, `3` spectrum, `4` wave, `5` reactive, `6` ripple, `7` starlight, `8` custom frame, `9` fire, `10` wheel |
| 3 | flags: wave/wheel direction (OpenRGB: `1` right, `2` left; older devices `0`/`1`), or colour count for breathing / starlight |
| 4 | rate: wave speed (lower = faster, firmware default `0x28`), reactive duration `1..4`, starlight `1..3` |
| 5 | colour count |
| 6… | colours, 3 bytes each |

Data size is `6 + 3 × colours`. OpenRazer writes starlight with flags `0`; OpenRGB (newer) uses the colour
count, which uncoil follows. Note storage `1` is an onboard write; uncoil defaults to `0`.

What each device runs:

| device | LED id | lists itself (`0F/81`, read 2026-10-03) | uncoil offers | source |
|---|---|---|---|---|
| BlackWidow V4 Pro 75% | `5` (`0F/80`: one 6×18 region) | 0–9 | off, static, breathing, spectrum, wave, wheel, reactive, starlight | OpenRazer (V4 family, incl. wheel) |
| Basilisk V3 Pro | `0` (regions 1, 4, 10 = wheel, logo, 11-LED strip) | 0, 1, 2, 3, 5, 8 per region | off, static, breathing, spectrum, wave, reactive | OpenRazer adds wave; OpenRGB notes the list is not exhaustive |
| Goliathus Chroma Extended | `0` (region 4, 1×1) | 0, 1, 2, 3, 5, 8 | off, static, breathing, spectrum | reactive needs input the mat lacks |

Verified on hardware (2026-10-07), session-only: static red on the Goliathus, spectrum on the BlackWidow and
green breathing on the Basilisk V3 Pro each showed as expected, and `uncoil effect software` brought the
streamed effect back. The other effects and onboard storage (`--onboard --write`) are not yet verified.

`0F/80` returns 5-byte records `[led, ?, ?, rows, cols]` terminated by an empty `led = 0` record (`0x0`
dimensions). Some devices report whole-device region `led = 0` with non-zero dimensions before the zero
padding, so parsers must check `rows`/`cols` rather than stopping on `led == 0` alone.

### Additional devices probed (2026-12-25)

Read-only checks and live per-LED lighting were run against three experimental devices (onboard writes remain
gated in `devices/experimental/`):

| device | USB | transport / matrix | verified findings |
|---|---|---|---|
| Leviathan V2 X | `0x054A` (wired) | interface 0, usage `0x0C`/`0x01`, feature `report_id = 0x07`, txn `0x1F` | `0F/80` returns `[0, 0x32, 0x03, 1, 14]` (whole-device `led = 0`, 1×14 zones); live lighting and 2/2 read-only checks passed |
| Huntsman V3 Pro Low-profile TKL 8KHz | `0x02E6` (wired) | interface 3, usage `0x0C`/`0x01`, txn `0x1F` (frame/effect `0x3F`, device `0xFF`) | firmware 1.01; `0F/80` reports region `led = 5` as 6×18; live lighting, 4/4 read-only checks, and actuation point (`02/99`, `02/19`, 6 profiles) passed; physical 6×18 LED column alignment verified via live per-column colour probes (2027-01-01: main keys start at col 0, blanks at (0,10)/(0,15)/(1,13)/(2,14)/(3,12)/(4,1)/(4,12)/(5,13), both small media buttons share (0,16)); other onboard writes unconfirmed |
| Naga V3 Pro | `0x00E7` (wired), `0x00E8` (dongle) | both interface 3, usage `0x01`/`0x03`, txn `0x1F` (dongle `reply_wait_us = 99900`) | 1×3 lighting (Logo, Scroll Wheel, Numpad); HyperScroll Gen-2 `02/30`/`02/B0` with mode `2` = precision tactile; live lighting and 8/8 read-only checks passed on both endpoints |

On 2026-12-31, live read-only probing (`0F/80`) on the Naga V3 Pro dongle (`0x00E8`, firmware 1.01) showed
three 1×1 regions (`4` logo, `1` scroll wheel, `5` numpad / backlight), matching OpenRazer PR #2945's
per-zone effects. Sending `0F/02` to whole-device LED `0x00` returns `Status::Ok` without changing any zone,
so device files can specify `leds = [0x01, 0x04, 0x05]` in `[hw_effects]` to send `0F/02` to every region.

## Input reports (keyboard, vendor collection)

| report | meaning |
|---|---|
| `2` | media keys |
| `4` | "Razer keys": up to 7 held Razer key codes. Fn = `1`; dial click `82`; next `83`; prev `84`; play/pause `85`; dial `96` |
| `5` | hardware events `[5, event, value…]`: `81` OLED mode (0 normal, 1 home, 2 command dial, 3 driver, 4 Fn, 5 off, 6 BLE pairing, 7 low battery), `82` OLED menu (5 = home screen change), `85` OLED low power (1 enter, 0 exit), `49` battery (`value*100/255` %), `9` wireless connect (3) / disconnect (2) for mouse (1) or keyboard (2), `12` external power removed, `57` scroll notch (0) / free spin (1), `2` DPI change `[x_hi, x_lo, y_hi, y_lo]` (mouse) |

## Quirks (the expensive lessons)

- **Driver mode sticks.** Synapse leaves devices in driver mode (`0x03`). Kill Synapse without restoring
  them and the BlackWidow's dial scrolls instead of changing volume and the media keys go dead until the
  device is power-cycled. uncoil puts every device in normal mode on connect.
- **Custom-frame effect: send once.** Re-sending `0F/02 0x08` every frame makes the BlackWidow freeze on the
  first frame. The mouse and mat don't care.
- **The keyboard needs every reply read.** Stream frame rows without reading the reply and the BlackWidow
  silently stops applying them after a while (all statuses still report ok). Reading the reply after each
  row (~4 ms) fixes it; occasional `busy` replies are retried. Mouse and mat are fine fire-and-forget.
- **Underglow LEDs live in odd matrix slots.** The BlackWidow V4 Pro 75%'s 18 underglow LEDs are packed into
  spare cells of its 6×18 matrix: three *left* underglow LEDs sit at top-row columns 14–16, three *right*
  ones around the spacebar. Treat the matrix as a grid and the side lighting shows colours from the wrong
  side of the board. `devices/razer-blackwidow-v4-pro-75.toml` maps every slot to its physical position.
- **The HyperSpeed dongle answers `0x04`** while the mouse is on its cable or asleep; treat that as
  "not here yet". Wireless mice behind a dongle can exit session lighting (`0F/02 0x08` and session firmware
  effects) after idle sleep or power-off while the dongle stays enumerated on USB; while the display is on,
  `uncoild` uses mouse-only activity-gated `00/84` checks (no probes during active use; pauses polling on
  `0x04` with a slow 60 s fallback) and re-prepares lighting when the answer transitions from `0x04` (timeout)
  back to `0x02` (ok).
- **OpenRGB 1.0's SDK server** accepted per-LED updates for these devices but never pushed them to the
  hardware, leaving animations frozen; uncoil drives Razer devices directly.
- **Mice echo layer 0** in key-mapping replies even for Hypershift requests (OpenSynapse saw the same on the
  Viper), and the Basilisk stores its DPI-clutch mapping as `len 1` followed by all five data bytes.

## Onboard key mappings (the Fn layer lives in the keyboard)

The BlackWidow stores a two-layer key map per profile in its own memory: **Normal** and **Hypershift**.
On this keyboard Hypershift *is* the Fn layer, so "Synapse-only" Fn combinations are simply empty or
"send a Razer key to the host" entries. Write a real key code into the Hypershift layer and the firmware
handles the combination itself: no driver mode, no daemon, works on any PC.

| class/id | name | args → reply | status |
|---|---|---|---|
| `02/8D` | **get key mapping** (keyboard) | `[profile, key, layer]` → `[profile, key, layer, fn, len, data…]` | verified |
| `02/0D` | **set key mapping** (keyboard) | `[profile, key, layer, fn, len, data…]` (data size byte `0x50`) | verified |
| `02/8C` / `02/0C` | the same for mice | reply always 10 bytes: data padded to 5 | read / prior art |
| `02/84` | list button ids (mouse) | → `[count, ids…]`; keyboard answers `0x05` | read |
| `02/8F` | bulk get (keyboard) | `[profile, key, layer]` → `[profile, key]` echo + nine 8-byte records `[key, fn, len, data(5)]` | read, not understood |

`02/8F` answered with the normal-layer records for keys 1–9 whatever start key and layer were asked
(read 2026-10-03), so uncoil reads layers key by key with `02/8D` (79 reads, about half a second).

- `layer`: 0 Normal, 1 Hypershift (Fn).
- `key`: Razer key ids, e.g. 26 = P, 76 = Delete, 120–123 = F9–F12, 124 = Print Screen. The 79 keys of
  the 75% board, with their LED names and factory normal-layer mappings, are in
  `devices/razer-blackwidow-v4-pro-75.toml` (`[keymap]`); Synapse's full id table is
  [`blackwidow-keyids.json`](blackwidow-keyids.json). Left Windows and Fn have no id there.
- The ids are the IBM PC/AT key positions the USB HID Usage Tables print as "Typical AT-101 Position"
  (checked against HUT 1.12: A = 31, P = 26, Esc = 110, F1 = 112, Print Screen = 124, Space = 61, …; every
  id in `blackwidow-keyids.json` matches), so the table very likely holds for other Razer keyboards too
  (inferred). The scheme predicts **Left GUI = 127, Right GUI = 128** (untested; probably the missing Left
  Windows id). Keys with no AT-101 position (Fn, macro keys, the dial, media keys) use Razer ids that are
  not documented anywhere. Mouse button ids are a different numbering (52 is tilt left on the Basilisk, not
  a key).
- Basilisk V3 Pro button ids (`02/84`, read): 1 left, 2 right, 3 wheel click, 4 back, 5 forward, 9/10 wheel
  up/down, 52/53 wheel tilt left/right, 14 profile button (`DKM_SB_01`), 15 DPI clutch (`DKM_SB_02`),
  96 DPI button (`DKM_SB_03`), 106 scroll-mode button (`DKM_M_106`). Names in parentheses are Synapse's.

`fn` (function id, shared with Razer mice; names are Synapse's `fnIdEnum`):

| fn | name | data | status |
|---:|---|---|---|
| 0 | Off | — | prior art |
| 1 | ButtonCode | `[button]`: 1 left, 2 right, 3 middle, 4 back, 5 forward, 9/10 wheel up/down, 104/105 tilt left/right | read, logged |
| 2 | KeyCode | `[modifier bits, HID usage]`; bits 1 LCtrl, 2 LShift, 4 LAlt, 8 LWin, 16 RCtrl, 32 RShift, 64 RAlt, 128 RWin; modifier keys are `[bit, 0]` | verified |
| 3, 4, 5, 15 | MacroTypeI–IV | macro id (u16): 3 `[id, times]` plays it so many times, 4 `[id]` while held, 5 `[id]` until pressed again, 15 `[id]` one key per press; Synapse logged `MacroTypeII [0, 250]`. See [Macros](#macros) | logged, prior art |
| 6 | DPI | `[6]` cycle up, `[5, x_hi, x_lo, y_hi, y_lo]` clutch (400×400 logged); OpenSynapse also accepts `[1]`, `[2]`, `[7]` (stage up / down, cycle down: inferred) | read, logged |
| 7 | Profile | `[4]` cycle up (the only value logged) | read, logged |
| 8 | Lighting | not mapped | |
| 9 | PowerKeys | `[0x82]` system sleep (HID generic desktop usage) | logged |
| 10 | MediaKeys | 2 bytes (OpenSynapse); keyboard layout not mapped | prior art |
| 11 | DoubleClick | `[1]` | prior art |
| 12 | ModeButtonKey (Hypershift) | `[1]` | prior art |
| 13 | TurboModeKey | 4 bytes, not mapped | prior art |
| 14 | TurboModeButton | `[button, interval_hi, interval_lo]`, interval in ms (`[104, 0, 20]` = tilt left at 50/s) | logged |
| 16 | Controller | not mapped | |
| 17 | RazerKey | `[code]`, reported to the host in input report 4: 3 game mode, 4 macro record, 8/9 backlight up/down, 11 low-power mode, 76 sleep | verified, logged |
| 18 | WindowsShortcutsKey (keyboard) / ScrollWheelMode (Basilisk, `[1]` = notch/free-spin toggle) | | read, logged |

Verified on hardware (2026-10-03): Fn+Delete reads `17 [76]` (exactly the `04 01 4C` seen in a driver-mode
capture), Fn+F9 reads `17 [4]`, Fn+Space reads `2 [0, 44]` (the key itself), and Fn+P read `2 [0, 0]` — an
empty key code, which is why Fn+P (Print Screen on the keycap) does nothing without Synapse. Writing
`02/0D [1, 26, 1, 2, 2, 0, 0x46]` made Fn+P a native Print Screen, and it still reads `2 [0, 0x46]`.
Tool: `tools/reference/obm_set_fnp.py`; the daemon equivalent is
`uncoil keymap set keyboard P key PRINT_SCREEN --layer fn --write`.

## Macros

Class `06`. **Confirmed on the Basilisk V3 Pro (firmware 2.01, wired, 2027-01-01):** a two-key macro was
created, read back, given to a button with function 3, played by pressing it and deleted. Not tried there: functions
4, 5 and 15, replacing a macro, and mouse, wheel and wait steps. **Only read on the BlackWidow (2026-12-27).**
Storage, count and ids answered on the
BlackWidow V4 Pro 75% (firmware 1.03: 100 macros, 307,200 bytes, all free) and the Basilisk V3 Pro (firmware
2.01, wired: 100 macros, 311,296 bytes, 219,136 free, 91,904 recyclable). Both held no
macros at first. Two independent open
projects worked the format out and agree on it, both on a Basilisk V3:
[secbird](https://github.com/infinityInfinite/secbird) (MIT OR Apache-2.0) from Synapse's code, and
[razerqdhid](https://github.com/geezmolycos/razerqdhid) (MIT). uncoil's catalog has only `06/8E`, from
Synapse's logs. `macros` stays in the BlackWidow's `unverified` list, so there a read-only check of the memory's own
numbers comes before the first write.

Macros belong to the device, not to a profile. Each has a 16-bit id, a 250-byte header and a list of steps.
Ids, offsets and sizes are big-endian.

| Command | Meaning | Arguments |
|---|---|---|
| `06/8E` | Storage | → `[max id u16, total u32, free u32, recyclable u32]` |
| `06/80` | Count | → `[count u16]` |
| `06/8B` | Ids | `[start u16]` → `[start u16, count u16, ids u16…]`, 32 at most, size `2n + 4` |
| `06/08` `06/88` | Create with a size / get size | `[id u16, size u32]` |
| `06/09` `06/89` | Set / get steps | `[id u16, offset u32, len, data…]`, size `len + 7`; uncoil sends 64 bytes at a time |
| `06/0C` `06/8C` | Set / get header | `[id u16, offset u16, 250 u16, data…]`, 64 bytes at a time; the get sends `[id, offset]` |
| `06/03` | Delete | `[id u16]` |
| `06/0A` | Format: **erases every macro** | uncoil never sends it |

The header is a 16-byte GUID, the step count (u32, **little-endian**), and the name as UTF-8 from byte 20 (at
most 99 bytes, zero-filled). Steps follow each other without padding:

| Byte | Step | Data |
|---:|---|---|
| 1, 2 | key down, key up | HID usage; modifiers are `0xE0`–`0xE7` |
| 8 | mouse buttons held from now on | bits 1 left, 2 right, 4 middle, 8 back, 16 forward |
| 10 | wheel | `1` up, `0xFF` down |
| 17, 18 | wait | milliseconds, u8 / u16 |
| 19, 20 | wait | u24 / u32; read by uncoil, never written (one source only) |
| 3–6, 21 | power keys, media keys, cursor position | not read or written by uncoil |

Two things to know, both from secbird: about one data write in four on its Basilisk V3 was acknowledged and
left the flash blank, so everything written has to be read back and written again if it differs; and the space
of a deleted macro only counts as *recyclable* until the memory is formatted, which is Synapse's job.

A key plays a macro through functions 3, 4, 5 and 15 in the key map table above.

## Profiles

| class/id | name | BlackWidow (read) | Basilisk (read) |
|---|---|---|---|
| `05/8A` | max profiles | `[5]` | `[5]` |
| `05/80` | profile count | `[1]` | `[1]` |
| `05/81` | profile ids `[count, ids…]` | `[1, 1]` (size 80) | `[5, 1]` (size 2) |
| `05/84` | **probably** the active profile | `[1]` | `[1]` |

With one profile on each device `05/84` cannot be told apart from "first profile id"; treat it as unconfirmed.
On the keyboard `05/82`, `05/83`, `05/85`–`05/87` and `05/89` answer unsupported and `05/88` fails.
Switching profiles was not seen in Synapse's logs or OpenSynapse; by convention it would be `05/04 [id]`,
which uncoil does not send.

## Actuation point (Analog Optical Gen-2)

Verified on the **Razer Huntsman V3 Pro Low-profile Tenkeyless 8KHz** (`1532:02E6`, firmware `1.01`,
interface 3, usage `0x0C`/`0x01`, `tid = 0x1F`, 2026-12-25):

| class/id | name | args → reply | status |
|---|---|---|---|
| `02/99` | get actuation thresholds | `[0x00, profile, {fwID, 0, 0, 0, 0} × k]` (`size = 2 + 5k`, max `k = 15`) → `[0x00, profile, {fwID, release_hi, release_lo, press_hi, press_lo} × k]` | verified |
| `02/19` | set actuation thresholds | `[0x00, profile, {fwID, release_hi, release_lo, press_hi, press_lo} × k]` → echoes the exact payload with `Status::Ok` | verified |

- **5-byte stride is mandatory on `02/99` as well as `02/19`.** Packed `[0x00, profile, fwID_0, fwID_1, …]`
  and `size = 0x50` both fail; firmware indexes each key id at offset `2 + 5 * i`.
- **Field order & scale:** First `u16 BE` is `release_raw`, second `u16 BE` is `press_raw` (`0 < release_raw < press_raw`),
  scaled at **`1638` (`0x0666`) raw units per `0.1 mm`**. On the low-profile `0x02E6` (`2.8 mm` rated travel),
  `1.2 mm` is `19656` (`0x4CC8`) with factory release `18018` (`0x4662`, gap `1638`).
- **Working ceiling on `0x02E6` fw `1.01`:** Live typing tests on Profile 2 confirmed `0.1–2.7 mm` work
  reliably across keycap sizes from `1.0u` to `6.25u`:
  - `CLOSE_SQUARE_BRACKET` (`28`, `1.0u`): `0.4 mm` (`4914, 6552`), `1.5 mm` (`22932, 24570`), `2.0 mm`
    (`31122, 32760`), `2.5 mm` (`39312, 40950`), and `2.7 mm` (`42588, 44226`) register normally with
    increasing travel depth.
  - Representative multi-size batch (`K` `1.0u`, `RIGHT_ALT` `1.25u`, `BACKSLASH` `1.5u`, `RIGHT_SHIFT`
    `2.75u` stabilized, `SPACEBAR` `6.25u` stabilized): all 5 trigger and release cleanly at **`0.1 mm`**
    (`1382, 1638`, `delta = 256`, no chatter/sticking/phantom presses) and register cleanly at **`2.7 mm`**
    (`42588, 44226`, including off-center stabilized presses).
  - At **`2.8 mm` (`44226, 45864`)**, the threshold equals rated full travel and keys never register even
    bottomed out (though the onboard right-side LED depth bar still reacts). Writes therefore cap at
    **`2.7 mm`** (`max_tenths = 27`), while read-only checks accept any valid protocol value (`0.1–4.0 mm`,
    `1638..=65520`) so a board holding `2.8 mm` remains readable and recoverable.
- **0.1 mm floor:** Writing `release_raw = 1382, press_raw = 1638` (`delta = 256`) succeeded and read back
  verbatim.
- **Profiles & RAM:** `0x02E6` reports `05/8A = 6`, `05/81 = [1, 2, 3, 4, 5, 6]`, `05/84 = 3` (active).
  Writing active profile `3` automatically updated RAM `profile 0`; writing inactive profile `1` left
  profile `3`, RAM `profile 0`, and `05/84` untouched. All side features (`02/8D`, `02/9A` Rapid Trigger,
  `02/A0` Continuous RT, `02/A1` Snap Tap) stayed byte-identical across single-key (`14.6–15.3 ms`) and
  15-key (`24.5–24.7 ms`) writes.
- **Key roster:** All 82 `[keymap]` keys (including `APPLICATION 129`) plus `LEFT_GUI 127` (`83` keys) read
  and write cleanly. `RIGHT_FN 59` also responds on `02/99` but stays excluded from user-editable keys.

## Command dial (BlackWidow V4 Pro 75%)

`17/00 Set OLED Command dial active mode [profile, mode, display_order, enabled_functions]` (logged:
`{"profileId":1,"mode":0,"modeEnum":"VOLUME","displayOrder":1,"totalEnabledFunctions":6}` ↔ `[1, 0, 1, 6]`).
`display_order` is the 1-based position of the mode among the enabled modes in id order, and
`enabled_functions` how many are enabled (logged: TRACK_SELECTOR `[1, 1, 2, 6]`, OLED_BRIGHTNESS `[1, 2, 3, 7]`
with SCROLL_VERTICAL enabled). `17/80 [profile]` reads it back (read 2026-10-03: `[1, 0, 0, 0]`: VOLUME;
the firmware does not keep the order and total). The older `rzDevice30` stack sent a 3-byte variant
`[1, 2, 6]`.

Modes, with what Synapse binds to turning right / pressing / turning left (Synapse `commandDial.modes`):

| id | mode | right | press | left | Synapse default |
|---:|---|---|---|---|---|
| 0 | VOLUME | VolumeUp | MuteVolume | VolumeDown | on |
| 1 | TRACK_SELECTOR | NextTrack | Play | PrevTrack | on |
| 2 | OLED_BRIGHTNESS | OLED brightness up | toggle | down | on |
| 3 | LIGHTNING_BRIGHTNESS (sic; backlight) | BrightnessUp | BrightnessToggle | BrightnessDown | on |
| 4 | SWITCH_APPS | SwitchAppRight | CycleApps | SwitchAppLeft | on |
| 5 | ZOOM | OfficeZoomIn | OfficeZoomReset | OfficeZoomOut | on |
| 6 | TRACK_JOGGING | TrackJoggingForward | Play | TrackJoggingBackward | off |
| 7 | SCROLL_VERTICAL | ScrollUp | — | ScrollDown | off |
| 8 | SCROLL_HORIZONTAL | ScrollRight | — | ScrollLeft | off |

Known: in normal mode the dial sends consumer volume codes (`E9`/`EA`, press = mute `E2`), also in driver
mode; dial click / next / prev / play are Razer keys 82–85 in report 4; while the dial menu is on screen the
keyboard reports OLED mode 2 "Command_Dial_Mode" (event `81`). **Unknown:** whether the firmware performs the non-volume modes
itself once `17/00` selects them in normal mode, or only shows them (Synapse performs them in driver mode),
and whether the enabled-mode list is stored anywhere in the device. `uncoil dial set` is the experiment;
it is an onboard write and needs `--write`.

## OLED display

Getters (current table, logged with names; values read 2026-10-03 on the maintainer's keyboard):

| class/id | name | size | reply |
|---|---|---:|---|
| `17/82` | home screen | 7 | `[type, index…]`: type 0 ANIMATION (gif index), 1 IMAGE (image index); read `[0, 1]` |
| `17/83` | brightness | 1 | percent; read 100 |
| `17/84` | time to home screen | 1 | `1` = TIME_5S (the only value seen) |
| `17/85` | language | 1 | `0` = ENGLISH |
| `17/86` | time to dim | 1 | minutes; read 1 |
| `17/8D` | home screen active item | 2 | `[item, item]`: 0 ANIMATION, 3 KEYBOARD_INFO, 7 OFF |
| `17/8F` | image GUID | 22 | `[type, index, guid(20)]`; type 2 has slots 0–5, type 9 slots 0–9; all GUIDs zero |
| `17/92` | low battery warning | 1 | percent; read 20 |
| `17/93` | OLED low power mode | 1 | `0` = INACTIVE |
| `17/94` | home screen animation state | 6 | one enable flag per built-in animation |
| `17/95` | home screen image state | 10 | one enable flag per image slot |
| `17/96` | screensaver option | 2 | `[mode, item]` |

Setters seen in the logs: `17/03 [percent]` (brightness, every slider step), `17/17 Set OLED Menu Chroma
Effect [profile, 14]` and `17/18 Set Chroma Brightness Status [profile, region, status]` (meaning not
mapped). The other setters very likely mirror the getters without the high bit; uncoil does not send
unobserved writes. Synapse keeps `timeToHomeScreenSeconds`, `timeToDimMinutes`, the low-battery warning and
the screensaver in its own `oledSettings`; how (or whether) those reach the device is not in the logs.

**Future work:** OLED image / animation upload. The slots and their GUIDs are readable, but the upload
command, image format and chunking never appear in the logs.

## Still to map

- Firmware effects (`0F/02`) beyond the three verified session effects, onboard storage, and `dial set` /
  `oled set` on hardware.
- Profile switching and confirmation of `05/84`.
- The rest of the shared mouse commands on the Basilisk V3 Pro: the low-battery threshold (reads `0x4C`),
  the sleep-timer write and scroll acceleration (DPI, stages, poll rate, scroll mode and Smart Reel were
  confirmed on 2026-10-07).
- The layout codes OpenRGB marks unconfirmed (`00/81` and `00/86` answered on uncoil's own devices on
  2026-10-07: firmware 1.03 / 2.01 / 2.00, the keyboard US ANSI and black).
- Every file in `devices/experimental/` (built from OpenRazer / OpenRGB data).
- Macros: writing and playing one on the BlackWidow, and the parts not yet tried on the Basilisk V3 Pro ([Macros](#macros)).
- Media-key (`fn` 10), lighting and Windows-shortcut data layouts on the keyboard.
- The `02/8F` bulk-read paging, and the factory Hypershift defaults for keys Synapse never wrote.
- OLED setters beyond brightness; OLED image upload.
