# Confirm or add a device

You need the device, and usually no Rust. Pick your row:

| Your device | What to do | Tools |
|---|---|---|
| Is in the README's [Experimental list](../README.md#experimental) | [Confirm it](#confirm-an-experimental-device) and send a report | an installed uncoil |
| Isn't listed anywhere | [Add it](#add-a-new-device) with one TOML file | a clone and Python 3.11+; Rust to run every test |
| Isn't listed, and you'd rather not write the file | Open a [device support request](https://github.com/justinthevoid/uncoil/issues/new?template=device_support.yml) | none |

Before you start:

- **Quit Synapse**, and OpenRGB or SignalRGB if you use them. Two programs driving one device make it flicker.
- **Know what writes.** Lighting and `uncoil check` store nothing on the device. Commands with `--write` do;
  nothing below needs one unless it says so.
- **Keep private things out** of reports and commits: serial numbers, usernames, Synapse logs, HID captures.
  See [Privacy](../CONTRIBUTING.md#privacy-what-never-gets-committed).

## Confirm an experimental device

Experimental files come from OpenRazer and OpenRGB data, and nobody has tried them on the real device. One good
report is enough to move a device to the supported list.

1. [Install uncoil](../README.md#install) and plug the device in. On Windows the release has everything; put
   `uncoil.exe` where you can run it. macOS builds from source.
2. See whether uncoil found it:

   ```powershell
   uncoil devices
   ```

   The line should name your device and end in `[experimental]`. If it's missing, see
   [When something is wrong](#when-something-is-wrong).
3. Look at the lights, using the [lighting check](#the-lighting-check).
4. Run the read-only checks. Use part of the device's name:

   ```powershell
   uncoil check deathadder
   ```

   You get a line for each feature:

   ```
   dpi         passed  DPI 800, 3 stages, stage 2 active
   poll_rate   passed  1000 Hz
   ```

   Compare the values with what you know about the device. A check can pass and still show a wrong number.
5. For a wireless device, repeat steps 2 to 4 on the cable and on the dongle.
6. Send an [experimental device report](https://github.com/justinthevoid/uncoil/issues/new?template=device_report.yml)
   with the output of both commands. "This part is wrong" helps as much as "it works".

You can stop there. To make the change yourself, see [Promoting a device](#promoting-an-experimental-device).

## Add a new device

### 1. Find its product ID

Plug it in, start uncoil and run `uncoil status`. A device uncoil has no file for shows up as:

```
a Razer device uncoil doesn't know yet (product ID 0x0FFE)
```

The [log](#files-and-restarting) also lists its USB interfaces. A wireless device has one product ID on the cable
and another on the dongle; note both.

### 2. Look it up

Search for the product ID in [OpenRazer](https://github.com/openrazer/openrazer) and
[OpenRGB](https://gitlab.com/CalcProgrammer1/OpenRGB), including open pull requests. You are looking for the
interface, usage page and usage, the transaction ID, the matrix size and the LED order. Note where each value came
from; it goes in the file.

This lists the interfaces and usages your computer sees. It sends nothing to the device
(`pip install hidapi` first):

```python
import hid
for d in hid.enumerate(0x1532):
    print(hex(d['product_id']), d['interface_number'], hex(d['usage_page']), hex(d['usage']), d['product_string'])
```

If neither project knows the device, open a
[device support request](https://github.com/justinthevoid/uncoil/issues/new?template=device_support.yml) with what
you found before going further.

### 3. Copy the closest file

| Your device | Start from |
|---|---|
| Keyboard | [`razer-huntsman-v3-pro-low-profile-tkl-8khz.toml`](../devices/razer-huntsman-v3-pro-low-profile-tkl-8khz.toml) |
| Keyboard with underglow, a dial or a screen | [`razer-blackwidow-v4-pro-75.toml`](../devices/razer-blackwidow-v4-pro-75.toml) |
| Mouse with a few lights | [`razer-naga-v3-pro.toml`](../devices/razer-naga-v3-pro.toml) |
| Mouse with a light strip | [`razer-basilisk-v3-pro.toml`](../devices/razer-basilisk-v3-pro.toml) |
| Mouse without lights | [`razer-deathadder-v3.toml`](../devices/experimental/razer-deathadder-v3.toml) |
| Mat or anything with one light | [`razer-goliathus-chroma-extended.toml`](../devices/razer-goliathus-chroma-extended.toml) |
| Speaker or light bar | [`razer-leviathan-v2-x.toml`](../devices/razer-leviathan-v2-x.toml) |

Then change:

- **`id` and the file name.** They must match: `id = "razer-example"` goes in `razer-example.toml`.
- **`name`, `kind` and every `[[usb]]` entry.** List only connections you can test. Put others in a comment.
- **`features`.** List what the device can do, and keep a section for each: `[dpi]` for `dpi`, and so on. Leave out
  anything you have no source for.
- **`[matrix]` and `[layout]`.** The matrix names each LED in the order the device expects. The layout says where
  each one sits, in key widths (19.05 mm) from the centre of the device; keyboards list rows of keys instead.
- **`[sources]` and the comment at the top.** Say where the values came from.
- **`support`.** Leave this line out.

[Anatomy of a device file](https://uncoil.justinthevoid.com/docs/devices/#anatomy-of-a-device-file) explains every
section, and [ARCHITECTURE.md](ARCHITECTURE.md#device-capabilities-are-data) has the limits.

### 4. Try it without building

Put the file in your [devices folder](#files-and-restarting), restart the daemon and run `uncoil devices`. uncoil
treats a file there as experimental, so it won't change stored settings until that feature's read-only check passes.

Release 0.1.0 doesn't know `report_id` or `[scroll] v2_mode`. If your file needs either, build the daemon from
`main`; see [Development setup](../CONTRIBUTING.md#development-setup).

Now do the [lighting check](#the-lighting-check) and run `uncoil check <device>`, on each connection you listed.
Edit, restart and repeat until both are right. Keep the `check` output for the pull request, because a device in the
supported list no longer runs checks for its confirmed features.

### 5. Say what you confirmed

In the comment at the top, write what you saw working, on which connection and firmware, and the date.
`uncoil info <device>` shows the firmware version.

List every feature you haven't fully tried in `unverified`. A passed read-only check shows that reading works, not
that changing the setting does, so a feature you only read belongs there too:

```toml
unverified = ["hw_effects", "dpi", "poll_rate"]
```

People can still use those features. uncoil runs the read-only check before it changes them.

**Confirming a setting is optional, and it changes what's stored on your device.** Note the current value, change it
with the matching `--write` command, check that the new value reads back, then put the old one back. After that you
can take the feature out of `unverified`.

### 6. Open a pull request

Put these in one pull request, with nothing unrelated:

- [ ] The new file in `devices/`. (`devices/experimental/` is only for generated files.)
- [ ] The new supported count in the `builtins_parse_and_validate` test in
      [`device.rs`](../crates/uncoil-core/src/device.rs): add one to the number in `supported.len()`.
- [ ] A row in the README's [Supported devices](../README.md#supported-devices) table.
- [ ] A line in `CHANGELOG.md` under `[Unreleased]`.

The website's device list updates itself. A [drawing of the device](../tools/art/README.md) for the app is welcome
but optional.

Run the checks from the root of the repository:

```powershell
python tools/devices/validate.py     # should start with "ok:"
cargo test -p uncoil-core
```

If you don't have Rust, say so in the pull request; the same tests run there. On your first pull request they wait
until the maintainer approves the run. In the description, give the device name, connections, product IDs and
firmware, what you saw, and the `uncoil check` output.

### If a file isn't enough

Some devices need something uncoil can't do yet. Open an issue first, with what you found and where. The daemon
change can then be a general option in the device file rather than a special case for one product.

[Pull request 51](https://github.com/justinthevoid/uncoil/pull/51) is a full example. It added a keyboard, a mouse
and a speaker, along with the new `report_id` and `v2_mode` options that two of them needed.

## The lighting check

In the app, open **Lighting** and try these:

1. **Static**, in pure red, then green, then blue. Every light should show that colour.
2. **Wave**, slow, with the direction at 0°. Colours should cross the device from left to right.
3. **Wave** at 90°. Colours should move from the back of the device to the front.

Watch for a light that stays dark, or one that shows a colour from the wrong side. Leave the wave running for about
ten minutes too, because some devices freeze after a while. A device with a single light only needs step 1.

If the device lists `hw_effects`, try one of its own effects. This shows it without saving it to the device:

```powershell
uncoil effect hw <device> spectrum
uncoil effect software <device>      # back to uncoil's lighting
```

## Promoting an experimental device

After a good report, anyone can open this pull request:

1. Move the file from `devices/experimental/` to `devices/` and delete its `support = "experimental"` line. It is
   edited by hand from now on.
2. Rewrite the comment at the top to say [what was confirmed](#5-say-what-you-confirmed), fix anything the report
   found, and list the rest in `unverified`.
3. Add the device to `skip` in [`tools/devices/overrides.json`](../tools/devices/overrides.json), so the generator
   stops writing it:

   ```json
   "razer-example": "promoted, see devices/"
   ```

4. Follow [Open a pull request](#6-open-a-pull-request). Also take the device off the README's Experimental list,
   and link the report from the changelog line.

If the report says something is wrong, you can try a fix by copying the experimental file to your
[devices folder](#files-and-restarting) and editing it there; it replaces the built-in one. The lasting fix goes in
the generator's inputs, described under [Experimental devices](../CONTRIBUTING.md#experimental-devices).

## When something is wrong

| What you see | Likely cause |
|---|---|
| `uncoil status` says it doesn't know the device | No loaded file has that product ID. Check the ID and the folder, and restart the daemon. |
| The log says `device file left out` | The file has a mistake. The rest of the line names the field. |
| No `opened` line in the log, and no error | `interface`, `usage_page` or `usage` doesn't match, or the device didn't answer: try the other `transaction_id` from your sources. A dongle also stays silent while the mouse is asleep or on its cable. |
| The lights freeze after a while | Set `ack_every_report = true` under `[quirks]`. |
| A colour is on the wrong side | The LED order in `[matrix]` or the positions in `[layout]` are off. |
| The lighting check says the regions "do not add up" | `rows` or `cols` in `[matrix]` differs from what the device reports. |
| A check says `not run yet` and gives a reason | Another program was using the device. Quit it and run the check again. |
| A check says `FAILED` | The line gives the reason. Include it in your report, or leave that feature out of the file. |
| `validate.py` says a file is `out of date` | An experimental file was edited or moved by hand. See [Promoting an experimental device](#promoting-an-experimental-device). |

## Files and restarting

The daemon reads device files only when it starts.

| | Windows | macOS |
|---|---|---|
| Devices folder (create it if it's missing) | `%APPDATA%\uncoil\devices\` | `~/Library/Application Support/uncoil/devices/` |
| Log | `%LOCALAPPDATA%\uncoil\uncoild.log` | `~/Library/Application Support/uncoil/uncoild.log` |

Restart on Windows:

```powershell
Stop-ScheduledTask uncoil; Start-ScheduledTask uncoil
```

Restart on macOS:

```bash
launchctl kickstart -k "gui/$(id -u)/io.github.justinthevoid.uncoil.daemon"
```

Once your device ships in a release, delete your copy from the devices folder. It would keep overriding the
built-in one.
