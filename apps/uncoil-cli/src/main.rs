//! `uncoil` — command line for the uncoil daemon. Every command goes through uncoild's control pipe; the CLI
//! never opens a device itself (the daemon owns them and streams lighting). Looks are the exception to the pipe:
//! they live in config.json, which the CLI edits like the app does and the daemon reloads.

use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use uncoil_core::build_info;
use uncoil_core::config::{Config, Status};
use uncoil_core::device::{Kind, Support};
use uncoil_core::features::actuation::{format_mm, parse_mm};
use uncoil_core::features::dial::{DialMode, DialState};
use uncoil_core::features::hw_effect::{parse_color, Direction, HwEffect, Storage, DEFAULT_WAVE_SPEED};
use uncoil_core::features::info::DeviceDetails;
use uncoil_core::features::keymap::{Function, KeymapFile, Layer};
use uncoil_core::features::macros::parse_steps;
use uncoil_core::features::oled::OledState;
use uncoil_core::features::parse_u8;
use uncoil_core::features::performance::{Dpi, DpiStages, PerformanceState};
use uncoil_core::features::power::PowerState;
use uncoil_core::features::profile::ProfileInfo;
use uncoil_core::features::scroll::{ScrollMode, ScrollState, Setting};
use uncoil_core::ipc::{self, *};

const HELP: &str = "\
uncoil — talk to the uncoil daemon (uncoild)

usage: uncoil [--json] [--pipe NAME] <command>

  status                               daemon status and its own footprint
  version                              CLI version and build metadata (also: --version, -V)
  devices                              connected devices
  caps [DEVICE] [--probe]              what a device supports (--probe: ask the device too)

  looks                                saved looks (* marks the one on the desk)
  look NAME                            put a saved look on the desk

  keymap get DEVICE KEY [--layer L]    one key's mapping (L: normal | fn; default normal)
  keymap dump DEVICE [--layer L]       every key on a layer
  keymap set DEVICE KEY MAPPING… --write [--layer L]
                                       write a mapping to the device, e.g.
                                         uncoil keymap set keyboard P key PRINT_SCREEN --layer fn --write
  keymap reset DEVICE KEY --write [--layer L]
                                       restore what was there before uncoil first wrote it
                                       (else the key's default from the device definition)
  keymap export DEVICE FILE [--layer L|both]
                                       back up a layer (default: both) to a TOML file
  keymap import DEVICE FILE [--write]  show what differs from FILE; with --write, apply it

  actuation dump DEVICE [--profile N]  every actuation-capable key's press/release point
  actuation get DEVICE KEY [--profile N]
                                       one key's actuation point
  actuation set DEVICE (--all | KEY…) --mm X.X [--profile N] [--write]
                                       preview or save press depth (0.1 mm steps);
                                       --write requires explicit --profile N
  actuation reset DEVICE (--all | KEY…) [--profile N] [--write]
                                       restore journaled keys to their exact original pair

  macro list DEVICE                    macros stored in the device and the room left
  macro show DEVICE ID                 one macro's steps
  macro create DEVICE NAME STEPS --write
                                       store a new macro, e.g.
                                         uncoil macro create mouse Copy \"tap LCTRL+C\" --write
  macro replace DEVICE ID STEPS [--name NAME] --write
                                       change a macro; keys that play it keep working
  macro delete DEVICE ID --write       delete a macro no key plays

  profile list DEVICE                  onboard profiles (also: profiles DEVICE)
  dial get DEVICE                      active command-dial mode
  dial set DEVICE MODE --write [--enabled A,B,…]
                                       modes: VOLUME TRACK_SELECTOR OLED_BRIGHTNESS LIGHTNING_BRIGHTNESS
                                       SWITCH_APPS ZOOM TRACK_JOGGING SCROLL_VERTICAL SCROLL_HORIZONTAL
  oled get DEVICE                      OLED display settings
  oled set DEVICE --brightness N --write
  effect hw DEVICE EFFECT [--color C]… [--direction left|right] [--speed N] [--duration N]
                                       firmware effect: off static breathing spectrum wave wheel
                                       reactive starlight. Shown until the config changes or
                                       `effect software`; add --onboard --write to save it in the device
  effect software DEVICE               back to the configured software effect

  dpi DEVICE                           current DPI, DPI stages and poll rate
  dpi DEVICE N[xM]                     set the DPI now, like the DPI button (not stored; no --write)
  dpi DEVICE --stages A,B,C… [--active N] --write
                                       store the DPI stages (each N or NxM; --active is 1-based)
  poll DEVICE [HZ --write]             show or store the poll rate
  power DEVICE                         battery, charging, sleep timer, low-battery warning
  power DEVICE [--idle SECONDS] [--low-battery PERCENT] --write
                                       store the sleep timer (60-900 s) / warning level (5-25 %)
  scroll DEVICE                        scroll wheel: tactile, free spin or precision tactile, acceleration, Smart Reel
  scroll DEVICE [tactile|free-spin|precision-tactile] [--acceleration on|off] [--smart-reel on|off] --write
                                       store scroll wheel settings in the mouse
  info DEVICE                          firmware version; keyboards: layout and colour
  check DEVICE                         run the read-only checks now (experimental devices and
                                       features not yet confirmed: their writes wait for these)

--json: print results as JSON; an error then goes to stderr as {\"error\": …, \"code\": …}.
--profile N: the onboard profile for keymap, actuation and dial commands (1-6, default 1 for keymap/dial).
--fn is short for --layer fn; --colour works like --color.
DEVICE: an id, a kind (keyboard, mouse, mat) or part of the name (basilisk).
KEY: a key name (P, F9, PAGE_UP, \"Page Up\") or #id.
MAPPING: off | key NAME [+lctrl +lshift …] | button N | razer N | power 0x82 | media B B | profile N
         | play-macro ID [TIMES] | hold-macro ID | toggle-macro ID | step-macro ID
         | dpi B… | turbo-button BUTTON MS | raw FN B…
STEPS: separated by commas: tap KEY[+KEY…] | down KEY | up KEY | click BUTTON | press BUTTON
       | release BUTTON | wheel up|down | wait MS   (BUTTON: left right middle back forward)
Every command that changes the device's onboard memory needs --write and prints before/after.
On experimental devices those writes also wait for the matching read-only check (`uncoil check`).
";

#[derive(Debug, Default)]
struct Opts {
    json: bool,
    version: bool,
    write: bool,
    probe: bool,
    onboard: bool,
    pipe: Option<String>,
    layer: Option<String>,
    profile: Option<u8>,
    brightness: Option<u8>,
    enabled: Option<String>,
    colors: Vec<String>,
    direction: Option<String>,
    speed: Option<u8>,
    duration: Option<u8>,
    stages: Option<String>,
    active: Option<u8>,
    idle: Option<u16>,
    low_battery: Option<u8>,
    acceleration: Option<bool>,
    smart_reel: Option<bool>,
    all: bool,
    mm: Option<String>,
    name: Option<String>,
}

#[derive(Debug, PartialEq)]
enum Action {
    Help,
    Version,
    /// List the saved looks.
    Looks,
    /// Use the look with this name.
    Look(String),
    /// A daemon command, with the device query if any.
    Call(Option<String>, Command),
    Export {
        device: String,
        file: String,
        layers: Vec<Layer>,
        profile: u8,
    },
    Import {
        device: String,
        file: String,
        write: bool,
    },
    ActuationSet {
        device: String,
        all: bool,
        keys: Vec<String>,
        tenths: u8,
        profile: Option<u8>,
        write: bool,
    },
    ActuationReset {
        device: String,
        all: bool,
        keys: Vec<String>,
        profile: Option<u8>,
        write: bool,
    },
}

fn parse(argv: &[String]) -> Result<(Opts, Action)> {
    let mut o = Opts::default();
    let mut pos: Vec<String> = vec![];
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        let mut val = |name: &str| it.next().cloned().ok_or_else(|| anyhow!("{name} needs a value"));
        match a.as_str() {
            "--json" => o.json = true,
            "-V" | "--version" => o.version = true,
            "--write" => o.write = true,
            "--probe" => o.probe = true,
            "--onboard" => o.onboard = true,
            "--pipe" => o.pipe = Some(val(a)?),
            "--layer" => o.layer = Some(val(a)?),
            "--fn" => o.layer = Some("fn".into()),
            "--profile" => o.profile = Some(byte(&val(a)?)?),
            "--brightness" => o.brightness = Some(byte(&val(a)?)?),
            "--enabled" => o.enabled = Some(val(a)?),
            "--color" | "--colour" => o.colors.push(val(a)?),
            "--direction" => o.direction = Some(val(a)?),
            "--speed" => o.speed = Some(byte(&val(a)?)?),
            "--duration" => o.duration = Some(byte(&val(a)?)?),
            "--stages" => o.stages = Some(val(a)?),
            "--active" => o.active = Some(byte(&val(a)?)?),
            "--idle" => o.idle = Some(number(&val(a)?)?),
            "--low-battery" => o.low_battery = Some(byte(val(a)?.trim_end_matches('%'))?),
            "--acceleration" => o.acceleration = Some(on_off(a, &val(a)?)?),
            "--name" => o.name = Some(val(a)?),
            "--smart-reel" => o.smart_reel = Some(on_off(a, &val(a)?)?),
            "--all" => o.all = true,
            "--mm" => o.mm = Some(val(a)?),
            "-h" | "--help" | "help" => return Ok((o, Action::Help)),
            s if s.starts_with("--") => bail!("unknown option {s}"),
            _ => pos.push(a.clone()),
        }
    }
    if o.version {
        return Ok((o, Action::Version));
    }
    let parse_layer = || -> Result<Layer> {
        match &o.layer {
            Some(l) => Layer::parse(l).ok_or_else(|| anyhow!("unknown layer `{l}` (normal or fn)")),
            None => Ok(Layer::Normal),
        }
    };
    let profile = o.profile.unwrap_or(1);
    let p: Vec<&str> = pos.iter().map(String::as_str).collect();
    let dev = |i: usize| p.get(i).map(|s| s.to_string()).ok_or_else(|| anyhow!("missing DEVICE (see `uncoil help`)"));
    let need = |i: usize, what: &str| p.get(i).map(|s| s.to_string()).ok_or_else(|| anyhow!("missing {what}"));
    let call = |d: String, c: Command| Action::Call(Some(d), c);
    let action = match p.as_slice() {
        [] => Action::Help,
        ["version"] => Action::Version,
        ["status"] => Action::Call(None, Command::Status),
        ["devices"] => Action::Call(None, Command::Devices),
        ["looks"] | ["look"] => Action::Looks,
        ["look", name @ ..] => Action::Look(name.join(" ")),
        ["caps" | "capabilities", rest @ ..] => Action::Call(
            rest.first().map(|s| s.to_string()),
            Command::Capabilities(CapabilitiesArgs { probe: o.probe }),
        ),
        ["keymap", "get", ..] => {
            call(dev(2)?, Command::KeymapGet(KeyArgs { key: need(3, "KEY")?, layer: parse_layer()?, profile }))
        }
        ["keymap", "dump", ..] => call(dev(2)?, Command::KeymapDump(LayerArgs { layer: parse_layer()?, profile })),
        ["keymap", "set", _, _, spec @ ..] if !spec.is_empty() => {
            let function = Function::parse_spec(&spec.join(" "))?;
            call(
                dev(2)?,
                Command::KeymapSet(KeySetArgs {
                    key: need(3, "KEY")?,
                    layer: parse_layer()?,
                    profile,
                    function,
                    write: o.write,
                }),
            )
        }
        ["keymap", "set", ..] => bail!("usage: uncoil keymap set DEVICE KEY MAPPING… --write"),
        ["keymap", "reset", ..] => call(
            dev(2)?,
            Command::KeymapReset(KeyResetArgs { key: need(3, "KEY")?, layer: parse_layer()?, profile, write: o.write }),
        ),
        ["keymap", "export", ..] => {
            let layers = match o.layer.as_deref().map(str::to_ascii_lowercase).as_deref() {
                None | Some("both" | "all") => vec![Layer::Normal, Layer::Hypershift],
                Some(_) => vec![parse_layer()?],
            };
            Action::Export { device: dev(2)?, file: need(3, "FILE")?, layers, profile }
        }
        ["keymap", "import", ..] => Action::Import { device: dev(2)?, file: need(3, "FILE")?, write: o.write },
        ["actuation", "dump", ..] => call(dev(2)?, Command::ActuationDump(ActuationDumpArgs { profile: o.profile })),
        ["actuation", "get", ..] => {
            call(dev(2)?, Command::ActuationGet(ActuationGetArgs { key: need(3, "KEY")?, profile: o.profile }))
        }
        ["actuation", "set", _, keys @ ..] => {
            let mm = o.mm.as_deref().ok_or_else(|| anyhow!("actuation set needs --mm X.X"))?;
            let tenths = parse_mm(mm)?;
            if o.all && !keys.is_empty() {
                bail!("pass either --all or key names, not both");
            }
            if !o.all && keys.is_empty() {
                bail!("usage: uncoil actuation set DEVICE (--all | KEY…) --mm X.X [--profile N] [--write]");
            }
            Action::ActuationSet {
                device: dev(2)?,
                all: o.all,
                keys: keys.iter().map(|s| s.to_string()).collect(),
                tenths,
                profile: o.profile,
                write: o.write,
            }
        }
        ["actuation", "reset", _, keys @ ..] => {
            if o.all && !keys.is_empty() {
                bail!("pass either --all or key names, not both");
            }
            if !o.all && keys.is_empty() {
                bail!("usage: uncoil actuation reset DEVICE (--all | KEY…) [--profile N] [--write]");
            }
            Action::ActuationReset {
                device: dev(2)?,
                all: o.all,
                keys: keys.iter().map(|s| s.to_string()).collect(),
                profile: o.profile,
                write: o.write,
            }
        }
        ["actuation", ..] => {
            bail!("usage: uncoil actuation (dump|get|set|reset) DEVICE …")
        }
        ["profile" | "profiles", "list", ..] | ["profiles", ..] => {
            call(dev(2).or_else(|_| dev(1))?, Command::ProfileList)
        }
        ["dial", "get", ..] => call(dev(2)?, Command::DialGet(ProfileArgs { profile })),
        ["dial", "set", _, mode, ..] => {
            let mode = DialMode::parse(mode).ok_or_else(|| anyhow!("unknown dial mode `{mode}`"))?;
            let enabled = match &o.enabled {
                Some(list) => Some(
                    list.split(',')
                        .map(|m| DialMode::parse(m.trim()).ok_or_else(|| anyhow!("unknown dial mode `{m}`")))
                        .collect::<Result<Vec<_>>>()?,
                ),
                None => None,
            };
            call(dev(2)?, Command::DialSet(DialSetArgs { mode, profile, enabled, write: o.write }))
        }
        ["oled", "get", ..] => call(dev(2)?, Command::OledGet),
        ["oled", "set", ..] => {
            call(dev(2)?, Command::OledSet(OledSetArgs { brightness: o.brightness, write: o.write }))
        }
        ["effect", "hw", _, name, ..] => {
            let effect = hw_effect(name, &o)?;
            let storage = if o.onboard { Storage::Onboard } else { Storage::Session };
            call(dev(2)?, Command::EffectHw(EffectHwArgs { effect, storage, write: o.write }))
        }
        ["effect", "software" | "sw", ..] => call(dev(2)?, Command::EffectSoftware),
        ["dpi", d, rest @ ..] => {
            let dpi = rest.first().map(|v| parse_dpi(v)).transpose()?;
            let stages = match &o.stages {
                Some(list) => {
                    let list = list.split(',').map(|v| parse_dpi(v.trim())).collect::<Result<Vec<_>>>()?;
                    Some(DpiStages { active: o.active.unwrap_or(1), list })
                }
                None if o.active.is_some() => bail!("--active goes with --stages"),
                None => None,
            };
            if dpi.is_none() && stages.is_none() {
                call(d.to_string(), Command::PerformanceGet)
            } else {
                call(
                    d.to_string(),
                    Command::PerformanceSet(PerformanceSetArgs { dpi, stages, poll_hz: None, write: o.write }),
                )
            }
        }
        ["poll", d] => call(d.to_string(), Command::PerformanceGet),
        ["poll", d, hz, ..] => {
            let hz = number(hz.trim_end_matches("Hz").trim_end_matches("hz"))?;
            call(
                d.to_string(),
                Command::PerformanceSet(PerformanceSetArgs { poll_hz: Some(hz), write: o.write, ..Default::default() }),
            )
        }
        ["power", d, ..] if o.idle.is_none() && o.low_battery.is_none() => call(d.to_string(), Command::PowerGet),
        ["power", d, ..] => call(
            d.to_string(),
            Command::PowerSet(PowerSetArgs { idle_s: o.idle, low_battery_pct: o.low_battery, write: o.write }),
        ),
        ["check" | "checks", d, ..] => call(d.to_string(), Command::CheckRun),
        ["scroll", d, rest @ ..] => {
            let mode = match rest {
                [] => None,
                [m] => Some(ScrollMode::parse(m).ok_or_else(|| anyhow!("scroll mode is tactile, free-spin or precision-tactile, not {m}"))?),
                _ => bail!("usage: uncoil scroll DEVICE [tactile|free-spin|precision-tactile] [--acceleration on|off] [--smart-reel on|off] --write"),
            };
            if mode.is_none() && o.acceleration.is_none() && o.smart_reel.is_none() {
                call(d.to_string(), Command::ScrollGet)
            } else {
                let (acceleration, smart_reel, write) = (o.acceleration, o.smart_reel, o.write);
                call(d.to_string(), Command::ScrollSet(ScrollSetArgs { mode, acceleration, smart_reel, write }))
            }
        }
        ["macro" | "macros", "list", ..] => call(dev(2)?, Command::MacroList),
        ["macro", "show" | "get", d, id] => call(d.to_string(), Command::MacroGet(MacroArgs { id: number(id)? })),
        ["macro", "create", d, name, steps @ ..] if !steps.is_empty() => {
            let steps = steps.join(" ");
            parse_steps(&steps)?;
            call(d.to_string(), Command::MacroCreate(MacroCreateArgs { name: name.to_string(), steps, write: o.write }))
        }
        ["macro", "replace", d, id, steps @ ..] if !steps.is_empty() => {
            let steps = steps.join(" ");
            parse_steps(&steps)?;
            let a = MacroReplaceArgs { id: number(id)?, name: o.name.clone(), steps, write: o.write };
            call(d.to_string(), Command::MacroReplace(a))
        }
        ["macro", "delete", d, id] => {
            call(d.to_string(), Command::MacroDelete(MacroDeleteArgs { id: number(id)?, write: o.write }))
        }
        ["macro", ..] => bail!("usage: uncoil macro list|show|create|replace|delete DEVICE … (see `uncoil help`)"),
        ["info", d, ..] => call(d.to_string(), Command::InfoGet),
        other => bail!("unknown command `{}` (see `uncoil help`)", other.join(" ")),
    };
    Ok((o, action))
}

fn byte(s: &str) -> Result<u8> {
    parse_u8(s).ok_or_else(|| anyhow!("not a number 0-255: {s}"))
}

fn on_off(option: &str, s: &str) -> Result<bool> {
    match s.to_ascii_lowercase().as_str() {
        "on" | "true" | "yes" | "1" => Ok(true),
        "off" | "false" | "no" | "0" => Ok(false),
        _ => bail!("{option} is on or off, not {s}"),
    }
}

fn number(s: &str) -> Result<u16> {
    s.trim().parse().map_err(|_| anyhow!("not a number 0-65535: {s}"))
}

/// `800` or `800x600`.
fn parse_dpi(s: &str) -> Result<Dpi> {
    let (x, y) = s.split_once(['x', 'X']).unwrap_or((s, s));
    Ok(Dpi { x: number(x)?, y: number(y)? })
}

fn check_word(s: CheckState) -> &'static str {
    match s {
        CheckState::Passed => "passed",
        CheckState::Failed => "FAILED",
        CheckState::Untested => "not run yet",
        CheckState::NotNeeded => "not needed (confirmed device)",
    }
}

fn print_performance(s: &PerformanceState) {
    let opt = |v: Option<u16>| v.map_or("?".to_string(), |x| x.to_string());
    if s.dpi_max.is_some() {
        let dpi = s.dpi.map_or("? (no answer)".to_string(), |d| d.to_string());
        println!("DPI         {dpi}  (range {}-{})", opt(s.dpi_min), opt(s.dpi_max));
    }
    if let Some(st) = &s.stages {
        let list: Vec<String> = st
            .list
            .iter()
            .enumerate()
            .map(|(i, d)| if i + 1 == st.active as usize { format!("[{d}]") } else { d.to_string() })
            .collect();
        println!("stages      {}  (up to {})", list.join(" "), s.stages_max);
    } else if s.stages_max > 0 {
        println!("stages      ? (no answer)");
    }
    if !s.poll_rates.is_empty() {
        let rates: Vec<String> = s.poll_rates.iter().map(u16::to_string).collect();
        println!("poll rate   {} Hz  (offers {} Hz)", opt(s.poll_hz), rates.join(", "));
    }
}

fn print_power(s: &PowerState) {
    if let Some(b) = s.battery_pct {
        println!("battery       {b}%{}", if s.charging == Some(true) { ", charging" } else { "" });
    }
    if s.idle_range.is_some() {
        println!("sleep after   {} s", s.idle_s.map_or("?".into(), |v| v.to_string()));
    }
    if s.low_battery_range.is_some() {
        println!("low battery   {}%", s.low_battery_pct.map_or("?".into(), |v| v.to_string()));
    }
}

fn print_scroll(s: &ScrollState) {
    // only the settings the device answered (or has) show; a setting it lacks reads null
    for (setting, shown) in [
        (Setting::Mode, s.mode.is_some()),
        (Setting::Acceleration, s.acceleration.is_some()),
        (Setting::SmartReel, s.smart_reel.is_some()),
    ] {
        if shown {
            println!("{:<20} {}", setting.name(), s.words(setting));
        }
    }
    if *s == ScrollState::default() {
        println!("no answer from the scroll wheel settings");
    }
}

fn print_macro(m: &MacroEntry) {
    println!("macro {} \"{}\" ({} bytes)", m.id, m.name, m.size);
    println!("  {}", m.steps.as_deref().unwrap_or("(holds steps uncoil can't show)"));
}

fn print_verified<T>(r: &WriteResult<T>) {
    if r.unchanged {
        println!("(already set; nothing written)");
    } else if r.verified {
        println!("written to the device and read back");
    } else {
        println!("WARNING: read-back differs from what was written");
    }
}

fn hw_effect(name: &str, o: &Opts) -> Result<HwEffect> {
    let colors = o
        .colors
        .iter()
        .map(|c| parse_color(c).ok_or_else(|| anyhow!("bad colour `{c}` (#rrggbb or r,g,b)")))
        .collect::<Result<Vec<_>>>()?;
    let first = || colors.first().copied().ok_or_else(|| anyhow!("{name} needs --color"));
    let direction = match o.direction.as_deref() {
        None => Direction::default(),
        Some("left") => Direction::Left,
        Some("right") => Direction::Right,
        Some(d) => bail!("direction is left or right, not {d}"),
    };
    let speed = o.speed.unwrap_or(DEFAULT_WAVE_SPEED);
    let duration = o.duration.unwrap_or(2);
    Ok(match name {
        "off" => HwEffect::Off,
        "static" => HwEffect::Static { color: first()? },
        "breathing" | "breath" => HwEffect::Breathing { colors },
        "spectrum" => HwEffect::Spectrum,
        "wave" => HwEffect::Wave { direction, speed },
        "wheel" => HwEffect::Wheel { direction, speed },
        "reactive" => HwEffect::Reactive { color: first()?, duration },
        "starlight" => HwEffect::Starlight { colors, duration },
        other => bail!("unknown effect `{other}`"),
    })
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&argv) {
        // with --json, a script can tell a refused write (`check_failed`, `left_click_guard`, …) from the rest
        let code = e.downcast_ref::<CodedError>().map(|c| c.code);
        if argv.iter().any(|a| a == "--json") {
            eprintln!("{}", serde_json::json!({ "error": format!("{e:#}"), "code": code }));
        } else {
            eprintln!("uncoil: {e:#}");
        }
        std::process::exit(1);
    }
}

fn connect(o: &Opts) -> Result<Client> {
    let name = o.pipe.clone().or_else(|| std::env::var("UNCOIL_PIPE").ok()).unwrap_or_else(ipc::default_pipe_name);
    Client::connect_to(&name)
}

fn run(argv: &[String]) -> Result<()> {
    let (o, action) = parse(argv)?;
    match action {
        Action::Help => print!("{HELP}"),
        Action::Version => print_version(&o)?,
        Action::Looks => list_looks(&o)?,
        Action::Look(name) => use_look(&o, &name)?,
        Action::Call(device, cmd) => {
            let mut c = connect(&o)?;
            let v: Value = c.call(device.as_deref(), &cmd)?.into_result()?;
            if o.json {
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                show(&cmd, v)?;
            }
        }
        Action::Export { device, file, layers, profile } => {
            let mut c = connect(&o)?;
            let id = resolve(&mut c, &device)?.0;
            let mut out = KeymapFile { device: id, profile, ..Default::default() };
            for layer in layers {
                let rows: Vec<KeyMapping> =
                    c.call(Some(&device), &Command::KeymapDump(LayerArgs { layer, profile }))?.into_result()?;
                *out.layer_mut(layer) = rows.into_iter().map(|r| (r.name, r.function.to_string())).collect();
            }
            let n = out.normal.len() + out.hypershift.len();
            std::fs::write(&file, out.to_toml()?).with_context(|| format!("write {file}"))?;
            if o.json {
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!("saved {n} mappings of {} to {file}", out.device);
            }
        }
        Action::Import { device, file, write } => import(&o, &device, &file, write)?,
        Action::ActuationSet { device, all, keys, tenths, profile, write } => {
            run_actuation_write(&o, &device, all, keys, Some(tenths), profile, write)?
        }
        Action::ActuationReset { device, all, keys, profile, write } => {
            run_actuation_write(&o, &device, all, keys, None, profile, write)?
        }
    }
    Ok(())
}

fn norm_key_cli(s: &str) -> String {
    let n: String = s.chars().filter(|c| !matches!(c, '_' | ' ' | '-')).flat_map(|c| c.to_uppercase()).collect();
    n.strip_prefix("KEY").filter(|r| !r.is_empty()).unwrap_or(&n).to_string()
}

fn match_dump_key<'a>(keys: &'a [KeyActuation], query: &str) -> Option<&'a KeyActuation> {
    if let Some(id) = query.strip_prefix('#').and_then(parse_u8) {
        return keys.iter().find(|k| k.key == id);
    }
    let q = norm_key_cli(query);
    keys.iter()
        .find(|k| norm_key_cli(&k.name) == q || k.led.as_deref().map(norm_key_cli).as_deref() == Some(q.as_str()))
        .or_else(|| parse_u8(query).and_then(|id| keys.iter().find(|k| k.key == id)))
}

fn print_actuation_write(device: &str, r: &ActuationWriteResult) {
    println!(
        "profile {}: {} applied, {} unchanged, {} skipped, {} unknown",
        r.profile,
        r.applied_keys.len(),
        r.unchanged_keys.len(),
        r.skipped_keys.len(),
        r.unknown_keys.len()
    );
    if r.unchanged {
        if r.unchanged_keys.is_empty() && !r.skipped_keys.is_empty() {
            println!("(no recorded originals to restore; nothing written)");
        } else {
            println!("(already set; nothing written)");
        }
    } else if r.verified && r.partial_error.is_none() {
        println!("written to the device and read back");
    } else {
        println!(
            "WARNING: incomplete or unverified write{}; run `uncoil actuation dump {device} --profile {}`",
            r.partial_error.as_deref().map(|e| format!(" ({e})")).unwrap_or_default(),
            r.profile
        );
    }
}

fn run_actuation_write(
    o: &Opts,
    device: &str,
    all: bool,
    keys: Vec<String>,
    tenths: Option<u8>,
    profile: Option<u8>,
    write: bool,
) -> Result<()> {
    let mut c = connect(o)?;
    if !write {
        if let Some(target) = tenths {
            let caps: Capabilities =
                c.call(Some(device), &Command::Capabilities(CapabilitiesArgs::default()))?.into_result()?;
            let limits = caps.actuation.ok_or_else(|| anyhow!("this keyboard does not support actuation"))?;
            if !(limits.min_tenths..=limits.max_tenths).contains(&target) {
                bail!(
                    "actuation point must be between {} and {}",
                    format_mm(limits.min_tenths),
                    format_mm(limits.max_tenths)
                );
            }
        }
        let dump: ActuationDump =
            c.call(Some(device), &Command::ActuationDump(ActuationDumpArgs { profile }))?.into_result()?;
        let selected: Vec<&KeyActuation> = if all {
            dump.keys.iter().collect()
        } else {
            let mut out = vec![];
            for q in &keys {
                let k = match_dump_key(&dump.keys, q).ok_or_else(|| anyhow!("no actuation key `{q}`"))?;
                if !out.iter().any(|x: &&KeyActuation| x.key == k.key) {
                    out.push(k);
                }
            }
            out
        };
        if o.json {
            let preview = serde_json::json!({
                "dry_run": true,
                "profile": dump.profile,
                "active_profile": dump.active_profile,
                "target_tenths": tenths,
                "keys": selected,
            });
            println!("{}", serde_json::to_string_pretty(&preview)?);
            return Ok(());
        }
        let active_tag = if dump.active_profile == Some(dump.profile) { " (active)" } else { "" };
        println!("dry run for profile {}{active_tag}:", dump.profile);
        for k in &selected {
            let cur = format_mm(k.press_tenths);
            let next = match tenths {
                Some(t) => format_mm(t),
                None if k.ambiguous_original => "blocked (ambiguous prior write)".into(),
                None => {
                    k.original_press_tenths.map(format_mm).unwrap_or_else(|| "untouched (no recorded original)".into())
                }
            };
            println!("  {:<20} {:>7} -> {next}", k.name, cur);
        }
        println!(
            "{} key(s); nothing written. Repeat with --profile {} --write to apply.",
            selected.len(),
            dump.profile
        );
        return Ok(());
    }

    let Some(pinned) = profile else {
        bail!(
            "--profile N is required with --write so you confirm the exact onboard slot; run without --write first to see the active profile"
        );
    };
    let cmd = match tenths {
        Some(t) => Command::ActuationSet(ActuationSetArgs { profile: pinned, all, keys, tenths: t, write: true }),
        None => Command::ActuationReset(ActuationResetArgs { profile: pinned, all, keys, write: true }),
    };
    let res = match c.call(Some(device), &cmd).and_then(|r| r.into_result::<ActuationWriteResult>()) {
        Ok(r) => r,
        Err(e) => {
            let msg = format!("{e:#}");
            if msg.contains("did not answer in time") {
                bail!(
                    "{msg}; write state is unknown because the command may still be running — run `uncoil actuation dump {device} --profile {pinned}` before retrying"
                );
            }
            return Err(e);
        }
    };
    if o.json {
        println!("{}", serde_json::to_string_pretty(&res)?);
    } else {
        print_actuation_write(device, &res);
    }
    if !res.verified || res.partial_error.is_some() {
        let why = res.partial_error.as_deref().unwrap_or("read-back mismatch");
        bail!(
            "actuation write incomplete ({why}); run `uncoil actuation dump {device} --profile {}` before retrying",
            res.profile
        );
    }
    Ok(())
}

/// config.json, or an error: one that can't be read must not be taken for the defaults and saved over.
fn load_config() -> Result<Config> {
    match Config::load_reporting() {
        (c, None) => Ok(c),
        (_, Some(problem)) => bail!("{problem}"),
    }
}

fn list_looks(o: &Opts) -> Result<()> {
    let c = load_config()?;
    if o.json {
        let list: Vec<Value> = c
            .looks
            .iter()
            .map(|l| serde_json::json!({ "name": l.name, "on": c.shows(l), "programs": l.programs }))
            .collect();
        println!("{}", serde_json::to_string_pretty(&list)?);
        return Ok(());
    }
    if c.looks.is_empty() {
        println!("no saved looks yet (save one on the app's Looks page)");
    }
    for l in &c.looks {
        let programs = if l.programs.is_empty() {
            String::new()
        } else {
            format!("  (switches on for {})", l.programs.join(", "))
        };
        println!("{} {}{programs}", if c.shows(l) { "*" } else { " " }, l.name);
    }
    Ok(())
}

fn use_look(o: &Opts, name: &str) -> Result<()> {
    let mut c = load_config()?;
    let look = find_look(&c, name)?.clone();
    c.use_look(&look);
    c.save().with_context(|| format!("save {}", Config::path().display()))?;
    if o.json {
        println!("{}", serde_json::json!({ "name": look.name }));
    } else {
        println!("{} is on the desk", look.name);
    }
    Ok(())
}

/// A look by name: exactly, else ignoring case.
fn find_look<'a>(c: &'a Config, name: &str) -> Result<&'a uncoil_core::look::Look> {
    let lower = name.to_lowercase();
    c.looks
        .iter()
        .find(|l| l.name == name)
        .or_else(|| c.looks.iter().find(|l| l.name.to_lowercase() == lower))
        .ok_or_else(|| anyhow!("no look named `{name}` (see `uncoil looks`)"))
}

/// The device's id and kind, from `capabilities`.
fn resolve_with(
    call: &mut impl FnMut(Option<&str>, &Command) -> Result<Response>,
    query: &str,
) -> Result<(String, Kind)> {
    let caps: Capabilities = call(Some(query), &Command::Capabilities(CapabilitiesArgs::default()))?.into_result()?;
    Ok((caps.id, caps.kind))
}

/// The device's id and kind, from `capabilities`.
fn resolve(c: &mut Client, query: &str) -> Result<(String, Kind)> {
    resolve_with(&mut |d, cmd| c.call(d, cmd), query)
}

/// One change an import makes: layer, key name, new mapping, current mapping.
type Change = (Layer, String, Function, KeyMapping);

/// Check and order an import's writes. On a mouse the normal layer must still have a left click once every
/// change is applied (else nothing is written), and the key that gains left click is written before the one
/// that loses it, so the daemon's left-click guard never stops the import half-way.
fn plan_import(kind: Kind, normal: &[KeyMapping], mut changes: Vec<Change>) -> Result<Vec<Change>> {
    if kind != Kind::Mouse || !changes.iter().any(|c| c.0 == Layer::Normal) {
        return Ok(changes);
    }
    let left = Function::MouseButton { button: 1 };
    let final_of = |row: &KeyMapping| {
        changes.iter().find(|c| c.0 == Layer::Normal && c.1 == row.name).map_or(&row.function, |c| &c.2).clone()
    };
    if !normal.iter().any(|r| final_of(r) == left) {
        bail!("this backup would leave no button that left-clicks, so nothing was written");
    }
    let rank = |c: &Change| match c.0 {
        Layer::Normal if c.2 == left && c.3.function != left => 0, // gains left click: first
        Layer::Normal if c.3.function == left && c.2 != left => 2, // loses it: last
        _ => 1,
    };
    changes.sort_by_key(rank);
    Ok(changes)
}

fn import(o: &Opts, device: &str, file: &str, write: bool) -> Result<()> {
    let mut c = connect(o)?;
    import_with(o, device, file, write, &mut |d, cmd| c.call(d, cmd))
}

fn import_with(
    o: &Opts,
    device: &str,
    file: &str,
    write: bool,
    call: &mut impl FnMut(Option<&str>, &Command) -> Result<Response>,
) -> Result<()> {
    let src = std::fs::read_to_string(file).with_context(|| format!("read {file}"))?;
    let f = KeymapFile::from_toml(&src)?;
    let (id, kind) = resolve_with(call, device)?;
    if id != f.device {
        bail!("{file} is a backup of {}, not {id}", f.device);
    }
    // what changes
    let mut changes: Vec<Change> = vec![];
    let mut normal: Vec<KeyMapping> = vec![];
    for layer in [Layer::Normal, Layer::Hypershift] {
        let wanted: &BTreeMap<String, String> = f.layer(layer);
        if wanted.is_empty() {
            continue;
        }
        let rows: Vec<KeyMapping> =
            call(Some(device), &Command::KeymapDump(LayerArgs { layer, profile: f.profile }))?.into_result()?;
        if layer == Layer::Normal {
            normal = rows.clone();
        }
        for (key, spec) in wanted {
            let target = Function::parse_spec(spec).with_context(|| format!("{file}: {key} = \"{spec}\""))?;
            let cur = rows.iter().find(|r| &r.name == key).ok_or_else(|| anyhow!("{file}: unknown key {key}"))?;
            if cur.function != target {
                changes.push((layer, key.clone(), target, cur.clone()));
            }
        }
    }
    if changes.is_empty() {
        if o.json {
            let out = serde_json::json!({
                "dry_run": !write,
                "device": id,
                "profile": f.profile,
                "changes": [],
                "results": [],
                "verified": true,
                "unchanged": true,
            });
            println!("{}", serde_json::to_string_pretty(&out)?);
        } else {
            println!("{device} already matches {file}");
        }
        return Ok(());
    }
    let changes = plan_import(kind, &normal, changes)?;
    if !write {
        if o.json {
            let items: Vec<Value> = changes
                .iter()
                .map(|(layer, key, target, cur)| {
                    serde_json::json!({
                        "layer": layer.as_str(),
                        "key": key,
                        "before": cur.function.to_string(),
                        "after": target.to_string(),
                    })
                })
                .collect();
            let out = serde_json::json!({
                "dry_run": true,
                "device": id,
                "profile": f.profile,
                "changes": items,
                "verified": true,
            });
            println!("{}", serde_json::to_string_pretty(&out)?);
        } else {
            for (layer, key, target, cur) in &changes {
                println!("  {:<10} {:<14} {:<28} -> {target}", layer.as_str(), key, cur.function.to_string());
            }
            println!("{} change(s); nothing written. Repeat with --write to apply.", changes.len());
        }
        return Ok(());
    }
    let mut results: Vec<WriteResult<KeyMapping>> = vec![];
    let mut unverified: Vec<String> = vec![];
    for (layer, key, function, cur) in &changes {
        if !o.json {
            println!("  {:<10} {:<14} {:<28} -> {function}", layer.as_str(), key, cur.function.to_string());
        }
        let r: WriteResult<KeyMapping> = call(
            Some(device),
            &Command::KeymapSet(KeySetArgs {
                key: key.clone(),
                layer: *layer,
                profile: f.profile,
                function: function.clone(),
                write: true,
            }),
        )?
        .into_result()?;
        if !r.verified {
            unverified.push(format!("{key} ({})", layer.as_str()));
        }
        if !o.json {
            print_write(key, *layer, &r);
        }
        results.push(r);
    }
    if o.json {
        let out = serde_json::json!({
            "dry_run": false,
            "device": id,
            "profile": f.profile,
            "results": results,
            "verified": unverified.is_empty(),
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
    }
    if !unverified.is_empty() {
        bail!("read-back differed for: {}", unverified.join(", "));
    }
    Ok(())
}

fn print_write(key: &str, layer: Layer, r: &WriteResult<KeyMapping>) {
    if r.unchanged {
        println!("{key} ({}) already `{}`; nothing written", layer.as_str(), r.after.function);
        return;
    }
    println!("{key} ({}, profile {}):", layer.as_str(), r.after.profile);
    println!("  before: {:<28} {}", r.before.function.to_string(), r.before.description);
    println!("  after:  {:<28} {}", r.after.function.to_string(), r.after.description);
    println!(
        "  {}",
        if r.verified {
            "written to the device and read back"
        } else {
            "WARNING: read-back differs from what was written"
        }
    );
}

fn show(cmd: &Command, v: Value) -> Result<()> {
    match cmd {
        Command::Status => {
            let s: Status = serde_json::from_value(v)?;
            let daemon_ver = build_info::version_with_build(&s.version, s.build.as_deref());
            println!("uncoild {} (pid {}), display {}, level {:.2}", daemon_ver, s.pid, s.display, s.level);
            if let Some(note) = status_drift_note(&s, build_info::VERSION, build_info::build_option().as_deref()) {
                println!("{note}");
            }
            for u in &s.unknown_devices {
                println!("  a Razer device uncoil doesn't know yet (product ID 0x{:04X})", u.product_id);
            }
            for c in &s.conflicts {
                println!("  {}", c.detail);
            }
            if let Some(look) = &s.look {
                println!("  showing the look {look}: one of its programs is in front");
            }
            println!(
                "footprint: {:.1} MB private memory, {:.2}% of one core, {:.2} MB executable",
                s.memory_bytes as f64 / 1e6,
                s.cpu_percent,
                s.exe_bytes as f64 / 1e6
            );
            for d in s.devices {
                println!("  {:<34} {:>5.1} fps  {} busy retries, {} errors", d.name, d.fps, d.busy_retries, d.errors);
            }
        }
        Command::Devices => {
            let devs: Vec<DeviceInfo> = serde_json::from_value(v)?;
            if devs.is_empty() {
                println!("no devices connected");
            }
            for d in devs {
                let f: Vec<&str> = d.features.iter().map(|f| f.as_str()).collect();
                let hw = d.hw_effect.map(|e| format!("  [firmware effect: {}]", e.name())).unwrap_or_default();
                let exp = if d.support == Support::Experimental { "  [experimental]" } else { "" };
                println!(
                    "{:<34} {:<32} {:04X} {:<7} {}{hw}{exp}",
                    d.name,
                    d.id,
                    d.product_id,
                    d.connection,
                    f.join(" ")
                );
            }
        }
        Command::Capabilities(_) => {
            let list: Vec<Capabilities> =
                if v.is_array() { serde_json::from_value(v)? } else { vec![serde_json::from_value(v)?] };
            for c in list {
                let f: Vec<&str> = c.features.iter().map(|f| f.as_str()).collect();
                println!("{} ({}){}", c.name, c.id, if c.connected { "" } else { " — not connected" });
                println!("  features:    {}", f.join(", "));
                if c.support == Support::Experimental {
                    println!(
                        "  support:     experimental (set up from OpenRazer and OpenRGB data; nobody has confirmed it)"
                    );
                }
                if !c.unverified.is_empty() {
                    let u: Vec<&str> = c.unverified.iter().map(|f| f.as_str()).collect();
                    println!("  unconfirmed: {}", u.join(", "));
                }
                for ch in c.checks.iter().filter(|ch| ch.state != CheckState::NotNeeded) {
                    println!("  check:       {:<11} {}", ch.feature.as_str(), check_word(ch.state));
                }
                if !c.hw_effects.is_empty() {
                    println!("  hw effects:  {}", c.hw_effects.join(", "));
                }
                if !c.keys.is_empty() {
                    let layers: Vec<&str> = c.keymap_layers.iter().map(|l| l.as_str()).collect();
                    let names: Vec<&str> = c.keys.iter().map(|k| k.name.as_str()).collect();
                    println!("  key map:     {} keys, layers {}", c.keys.len(), layers.join(" + "));
                    println!("               {}", names.join(" "));
                }
                if let Some(a) = &c.actuation {
                    println!(
                        "  actuation:   {}–{} ({} keys, default {})",
                        format_mm(a.min_tenths),
                        format_mm(a.max_tenths),
                        a.keys.len(),
                        format_mm(a.default_tenths)
                    );
                }
                if !c.dial_modes.is_empty() {
                    let m: Vec<&str> = c.dial_modes.iter().map(|m| m.name()).collect();
                    println!("  dial modes:  {}", m.join(" "));
                }
                if let Some(p) = c.probed {
                    for r in p.regions {
                        println!("  region:      led {} ({}x{})", r.led, r.rows, r.cols);
                    }
                    for (led, fx) in p.effects {
                        println!("  firmware:    led {led}: {}", fx.join(", "));
                    }
                }
            }
        }
        Command::KeymapGet(_) => {
            let m: KeyMapping = serde_json::from_value(v)?;
            println!("{} ({}, profile {}): {}  — {}", m.name, m.layer.as_str(), m.profile, m.function, m.description);
        }
        Command::KeymapDump(a) => {
            let rows: Vec<KeyMapping> = serde_json::from_value(v)?;
            println!("{} layer, profile {}:", a.layer.as_str(), a.profile);
            for m in rows {
                println!("  {:<24} {:<28} {}", m.name, m.function.to_string(), m.description);
            }
        }
        Command::KeymapSet(a) => print_write(&a.key, a.layer, &serde_json::from_value(v)?),
        Command::KeymapReset(a) => print_write(&a.key, a.layer, &serde_json::from_value(v)?),
        Command::ProfileList => {
            let p: ProfileInfo = serde_json::from_value(v)?;
            let ids: Vec<String> = p.ids.iter().map(u8::to_string).collect();
            println!("{} of {} onboard profiles in use: {}", p.count, p.max, ids.join(", "));
            if let Some(a) = p.active {
                println!("active (05/84, unconfirmed meaning): {a}");
            }
        }
        Command::DialGet(_) => {
            let d: DialState = serde_json::from_value(v)?;
            let name = d.mode.map(|m| m.name().to_string()).unwrap_or_else(|| format!("unknown mode {}", d.mode_id));
            println!("profile {}: {name}", d.profile);
            if let Some(m) = d.mode {
                let [cw, press, ccw] = m.synapse_actions();
                println!("  (in Synapse: turn right {cw}, press {press}, turn left {ccw})");
            }
        }
        Command::DialSet(_) => {
            let r: WriteResult<DialState> = serde_json::from_value(v)?;
            let n = |d: &DialState| d.mode.map(|m| m.name().to_string()).unwrap_or_else(|| d.mode_id.to_string());
            println!("dial mode: {} -> {}{}", n(&r.before), n(&r.after), if r.unchanged { " (unchanged)" } else { "" });
            if !r.verified {
                println!("WARNING: read-back differs from what was written");
            }
        }
        Command::OledGet => {
            let s: OledState = serde_json::from_value(v)?;
            let o = |x: Option<u8>| x.map(|v| v.to_string()).unwrap_or_else(|| "?".into());
            println!("brightness        {}%", o(s.brightness));
            println!("home screen       {} {}", s.home_screen.unwrap_or_default(), o(s.home_screen_index));
            println!("active item       {}", s.active_item.unwrap_or_default());
            println!("dim after         {} min", o(s.time_to_dim_minutes));
            println!("home after        code {} (1 = 5 s)", o(s.time_to_home));
            println!("low battery warn  {}%", o(s.low_battery_warning_percent));
            if let Some(a) = s.animations_enabled {
                println!("animations on     {}/{}", a.iter().filter(|x| **x).count(), a.len());
            }
        }
        Command::OledSet(_) => {
            let r: WriteResult<u8> = serde_json::from_value(v)?;
            println!(
                "OLED brightness: {}% -> {}%{}",
                r.before,
                r.after,
                if r.verified { "" } else { "  (WARNING: read-back differs)" }
            );
        }
        Command::EffectHw(a) => {
            println!(
                "firmware effect {} {}",
                a.effect.name(),
                if a.storage == Storage::Onboard {
                    "saved to the device"
                } else {
                    "shown (until the config changes or `uncoil effect software`)"
                }
            );
        }
        Command::EffectSoftware => println!("back to the software effect"),
        Command::Programs => {
            for p in serde_json::from_value::<Vec<Program>>(v)? {
                println!("{:<32} {}", p.exe, p.title);
            }
        }
        Command::CheckRun => {
            let list: Vec<FeatureCheck> = serde_json::from_value(v)?;
            for c in list {
                let detail = c.detail.map(|d| format!("  {d}")).unwrap_or_default();
                println!("{:<11} {}{detail}", c.feature.as_str(), check_word(c.state));
            }
        }
        Command::PerformanceGet => print_performance(&serde_json::from_value(v)?),
        Command::PerformanceSet(_) => {
            if v.get("before").is_some() {
                let r: WriteResult<PerformanceState> = serde_json::from_value(v)?;
                println!("before:");
                print_performance(&r.before);
                println!("after:");
                print_performance(&r.after);
                print_verified(&r);
            } else {
                print_performance(&serde_json::from_value(v)?);
            }
        }
        Command::PowerGet => print_power(&serde_json::from_value(v)?),
        Command::PowerSet(_) => {
            let r: WriteResult<PowerState> = serde_json::from_value(v)?;
            println!("before:");
            print_power(&r.before);
            println!("after:");
            print_power(&r.after);
            print_verified(&r);
        }
        Command::ScrollGet => print_scroll(&serde_json::from_value(v)?),
        Command::ScrollSet(_) => {
            let r: WriteResult<ScrollState> = serde_json::from_value(v)?;
            println!("before:");
            print_scroll(&r.before);
            println!("after:");
            print_scroll(&r.after);
            print_verified(&r);
        }
        Command::ActuationDump(_) => {
            let d: ActuationDump = serde_json::from_value(v)?;
            let active = if d.active_profile == Some(d.profile) { " (active)" } else { "" };
            println!("profile {}{active} ({} keys):", d.profile, d.keys.len());
            for k in d.keys {
                let tag = if k.ambiguous_original {
                    "  [original ambiguous]"
                } else if let Some(orig) = k.original_press_tenths {
                    if orig != k.press_tenths {
                        "  [changed]"
                    } else {
                        ""
                    }
                } else {
                    ""
                };
                println!(
                    "  {:<22} press {:>6}  release {:>6}  (raw {}, {}){tag}",
                    k.name,
                    format_mm(k.press_tenths),
                    format_mm(k.release_tenths),
                    k.threshold.release_raw,
                    k.threshold.press_raw
                );
            }
        }
        Command::ActuationGet(_) => {
            let k: KeyActuation = serde_json::from_value(v)?;
            println!(
                "{} (profile {}): press {}, release {} (raw {}, {})",
                k.name,
                k.profile,
                format_mm(k.press_tenths),
                format_mm(k.release_tenths),
                k.threshold.release_raw,
                k.threshold.press_raw
            );
        }
        Command::ActuationSet(_) | Command::ActuationReset(_) => {
            let r: ActuationWriteResult = serde_json::from_value(v)?;
            print_actuation_write("DEVICE", &r);
        }
        Command::MacroList => {
            let l: MacroList = serde_json::from_value(v)?;
            for m in &l.macros {
                println!("{:>5}  {:<32} {} bytes", m.id, m.name, m.size);
            }
            let s = l.storage;
            println!("{} of up to {} macros", l.macros.len(), s.max_macros);
            println!("{} of {} bytes free, {} left by deleted macros", s.free_bytes, s.total_bytes, s.recyclable_bytes);
        }
        Command::MacroGet(_) => print_macro(&serde_json::from_value(v)?),
        Command::MacroCreate(_) | Command::MacroReplace(_) | Command::MacroDelete(_) => {
            let r: WriteResult<Option<MacroEntry>> = serde_json::from_value(v)?;
            if let Some(m) = r.before.as_ref().filter(|_| !r.unchanged) {
                println!("before:");
                print_macro(m);
            }
            match &r.after {
                Some(m) => print_macro(m),
                None => println!("deleted"),
            }
            print_verified(&r);
        }
        Command::InfoGet => {
            let d: DeviceDetails = serde_json::from_value(v)?;
            println!("firmware   {}", d.firmware.as_deref().unwrap_or("? (no answer)"));
            match (&d.layout, d.layout_code) {
                (Some(name), _) => println!("layout     {name}"),
                (None, Some(code)) => println!("layout     unknown (code {code})"),
                (None, None) => {}
            }
            if let Some(v) = &d.variant {
                println!("colour     {v}");
            }
        }
    }
    Ok(())
}

fn print_version(o: &Opts) -> Result<()> {
    if o.json {
        let out = serde_json::json!({
            "name": "uncoil",
            "version": build_info::VERSION,
            "build": build_info::build_option(),
            "commit": (!build_info::COMMIT.is_empty()).then_some(build_info::COMMIT),
            "build_date": (!build_info::BUILD_DATE.is_empty()).then_some(build_info::BUILD_DATE),
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        println!("uncoil {}", build_info::full_version());
    }
    Ok(())
}

fn status_drift_note(s: &Status, cli_ver: &str, cli_build: Option<&str>) -> Option<String> {
    if s.pid == 0 || build_info::matches(&s.version, s.build.as_deref(), cli_ver, cli_build) {
        return None;
    }
    let has_engine_build = s.build.as_deref().is_some_and(|b| !b.trim().is_empty());
    let mut engine = build_info::version_with_build(&s.version, s.build.as_deref());
    if !has_engine_build {
        engine.push_str(" (no build info)");
    }
    let cli = build_info::version_with_build(cli_ver, cli_build);
    Some(format!("  note: CLI is {cli}; engine is {engine}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<(Opts, Action)> {
        let argv: Vec<String> = s.split_whitespace().map(String::from).collect();
        parse(&argv)
    }

    #[test]
    fn version_flags_and_drift_note() {
        assert_eq!(p("version").unwrap().1, Action::Version);
        assert_eq!(p("--version").unwrap().1, Action::Version);
        assert_eq!(p("-V").unwrap().1, Action::Version);
        let (o, a) = p("--json --version").unwrap();
        assert!(o.json);
        assert_eq!(a, Action::Version);
        let (o, a) = p("--version --json").unwrap();
        assert!(o.json);
        assert_eq!(a, Action::Version);

        let same = Status {
            pid: 10,
            version: "0.1.0".into(),
            build: Some("abc1234, 2026-12-31".into()),
            ..Default::default()
        };
        assert_eq!(status_drift_note(&same, "0.1.0", Some("abc1234, 2026-12-31")), None);

        let same_commit_diff_date = Status {
            pid: 10,
            version: "0.1.0".into(),
            build: Some("abc1234, 2026-12-30".into()),
            ..Default::default()
        };
        assert_eq!(status_drift_note(&same_commit_diff_date, "0.1.0", Some("abc1234, 2026-12-31")), None);

        let starting = Status { pid: 0, version: "".into(), build: None, ..Default::default() };
        assert_eq!(status_drift_note(&starting, "0.1.0", Some("abc1234, 2026-12-31")), None);

        let diff = Status {
            pid: 10,
            version: "0.1.0".into(),
            build: Some("def5678, 2026-12-30".into()),
            ..Default::default()
        };
        assert_eq!(
            status_drift_note(&diff, "0.1.0", Some("abc1234, 2026-12-31")),
            Some("  note: CLI is 0.1.0 (abc1234, 2026-12-31); engine is 0.1.0 (def5678, 2026-12-30)".into())
        );

        let old = Status { pid: 10, version: "0.1.0".into(), build: None, ..Default::default() };
        assert_eq!(
            status_drift_note(&old, "0.1.0", Some("abc1234, 2026-12-31")),
            Some("  note: CLI is 0.1.0 (abc1234, 2026-12-31); engine is 0.1.0 (no build info)".into())
        );
    }

    #[test]
    fn looks_are_listed_and_found_by_name() {
        assert_eq!(p("looks").unwrap().1, Action::Looks);
        assert_eq!(p("look").unwrap().1, Action::Looks);
        assert_eq!(p("look Late night").unwrap().1, Action::Look("Late night".into()));
        let c: Config = serde_json::from_str(
            r#"{"looks": [{"name": "Night", "effect": {"kind": "off"}}, {"name": "night", "effect": {"kind": "fire"}}]}"#,
        )
        .unwrap();
        assert_eq!(find_look(&c, "night").unwrap().name, "night", "the exact name first");
        assert_eq!(find_look(&c, "NIGHT").unwrap().name, "Night");
        assert!(find_look(&c, "day").unwrap_err().to_string().contains("uncoil looks"));
    }

    #[test]
    fn keymap_set_parses_spec_and_requires_flag_in_daemon() {
        let (_, a) = p("keymap set keyboard P key PRINT_SCREEN --layer fn --write").unwrap();
        assert_eq!(
            a,
            Action::Call(
                Some("keyboard".into()),
                Command::KeymapSet(KeySetArgs {
                    key: "P".into(),
                    layer: Layer::Hypershift,
                    profile: 1,
                    function: Function::Key { modifiers: 0, usage: 0x46 },
                    write: true
                })
            )
        );
        let (_, a) = p("keymap set keyboard P key A +lctrl").unwrap();
        match a {
            Action::Call(_, Command::KeymapSet(k)) => {
                assert!(!k.write);
                assert_eq!(k.function, Function::Key { modifiers: 1, usage: 4 });
            }
            other => panic!("{other:?}"),
        }
        assert!(p("keymap set keyboard P").is_err());
        assert!(p("keymap set keyboard P key NOPE").is_err());
    }

    #[test]
    fn other_commands() {
        assert!(matches!(p("status").unwrap().1, Action::Call(None, Command::Status)));
        assert!(matches!(
            p("caps mouse --probe").unwrap().1,
            Action::Call(Some(_), Command::Capabilities(CapabilitiesArgs { probe: true }))
        ));
        assert!(matches!(
            p("keymap dump kb --layer fn").unwrap().1,
            Action::Call(_, Command::KeymapDump(LayerArgs { layer: Layer::Hypershift, .. }))
        ));
        assert!(matches!(
            p("dial set kb zoom --write").unwrap().1,
            Action::Call(_, Command::DialSet(DialSetArgs { mode: DialMode::Zoom, write: true, .. }))
        ));
        assert!(matches!(
            p("oled set kb --brightness 40").unwrap().1,
            Action::Call(_, Command::OledSet(OledSetArgs { brightness: Some(40), write: false }))
        ));
        assert!(matches!(p("profile list mouse").unwrap().1, Action::Call(_, Command::ProfileList)));
        assert!(matches!(
            p("keymap export kb backup.toml").unwrap().1,
            Action::Export { ref layers, .. } if layers.len() == 2
        ));
        assert!(
            matches!(p("keymap export kb b.toml --layer fn").unwrap().1, Action::Export { ref layers, .. } if layers == &[Layer::Hypershift])
        );
        assert!(
            matches!(p("keymap export kb b.toml --layer both").unwrap().1, Action::Export { ref layers, .. } if layers == &[Layer::Normal, Layer::Hypershift])
        );
        assert!(
            matches!(p("keymap export kb b.toml --layer all").unwrap().1, Action::Export { ref layers, .. } if layers == &[Layer::Normal, Layer::Hypershift])
        );
        assert!(
            matches!(p("keymap export kb b.toml --layer BOTH").unwrap().1, Action::Export { ref layers, .. } if layers == &[Layer::Normal, Layer::Hypershift])
        );
        assert!(p("keymap export kb b.toml --layer sideways").is_err());
        assert!(p("keymap get kb P --layer both").is_err());
        assert!(matches!(p("keymap import kb b.toml --write").unwrap().1, Action::Import { write: true, .. }));
        assert!(matches!(p("").unwrap().1, Action::Help));
        assert!(p("frobnicate").is_err());
        assert!(p("keymap get kb P --layer sideways").is_err());
    }

    #[test]
    fn performance_power_and_checks() {
        assert!(matches!(p("dpi mouse").unwrap().1, Action::Call(_, Command::PerformanceGet)));
        match p("dpi mouse 800x600").unwrap().1 {
            Action::Call(_, Command::PerformanceSet(a)) => {
                assert_eq!(a.dpi, Some(Dpi { x: 800, y: 600 }));
                assert!(!a.write && a.stages.is_none());
            }
            other => panic!("{other:?}"),
        }
        match p("dpi mouse --stages 400,800,1600x1200 --active 2 --write").unwrap().1 {
            Action::Call(_, Command::PerformanceSet(a)) => {
                let s = a.stages.unwrap();
                assert_eq!((s.active, s.list.len(), s.list[2]), (2, 3, Dpi { x: 1600, y: 1200 }));
                assert!(a.write);
            }
            other => panic!("{other:?}"),
        }
        assert!(p("dpi mouse --active 2").is_err());
        assert!(p("dpi mouse fast").is_err());
        assert!(matches!(p("poll mouse").unwrap().1, Action::Call(_, Command::PerformanceGet)));
        assert!(matches!(
            p("poll mouse 500 --write").unwrap().1,
            Action::Call(_, Command::PerformanceSet(PerformanceSetArgs { poll_hz: Some(500), write: true, .. }))
        ));
        assert!(matches!(p("power mouse").unwrap().1, Action::Call(_, Command::PowerGet)));
        assert!(matches!(
            p("power mouse --idle 300 --low-battery 15% --write").unwrap().1,
            Action::Call(
                _,
                Command::PowerSet(PowerSetArgs { idle_s: Some(300), low_battery_pct: Some(15), write: true })
            )
        ));
        assert!(matches!(p("check deathadder").unwrap().1, Action::Call(Some(_), Command::CheckRun)));
    }

    #[test]
    fn macros() {
        assert!(matches!(p("macro list mouse").unwrap().1, Action::Call(Some(_), Command::MacroList)));
        assert!(matches!(p("macro show mouse 3").unwrap().1, Action::Call(_, Command::MacroGet(MacroArgs { id: 3 }))));
        assert_eq!(
            p("macro create mouse Copy tap LCTRL+C, wait 50 --write").unwrap().1,
            Action::Call(
                Some("mouse".into()),
                Command::MacroCreate(MacroCreateArgs {
                    name: "Copy".into(),
                    steps: "tap LCTRL+C, wait 50".into(),
                    write: true
                })
            )
        );
        match p("macro replace mouse 3 tap A --name Other").unwrap().1 {
            Action::Call(_, Command::MacroReplace(a)) => {
                assert_eq!((a.id, a.name.as_deref(), a.write), (3, Some("Other"), false));
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            p("macro delete mouse 3 --write").unwrap().1,
            Action::Call(_, Command::MacroDelete(MacroDeleteArgs { id: 3, write: true }))
        ));
        assert!(p("macro create mouse Copy down A").is_err(), "leaves A held");
        assert!(p("macro create mouse Copy").is_err());
        assert!(p("macro delete mouse").is_err());
    }

    #[test]
    fn scroll_and_info() {
        assert!(matches!(p("scroll mouse").unwrap().1, Action::Call(_, Command::ScrollGet)));
        assert_eq!(
            p("scroll mouse free-spin --smart-reel on --write").unwrap().1,
            Action::Call(
                Some("mouse".into()),
                Command::ScrollSet(ScrollSetArgs {
                    mode: Some(ScrollMode::FreeSpin),
                    acceleration: None,
                    smart_reel: Some(true),
                    write: true
                })
            )
        );
        match p("scroll mouse --acceleration off").unwrap().1 {
            Action::Call(_, Command::ScrollSet(a)) => {
                assert_eq!((a.mode, a.acceleration, a.write), (None, Some(false), false));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            p("scroll mouse precision-tactile --write").unwrap().1,
            Action::Call(
                Some("mouse".into()),
                Command::ScrollSet(ScrollSetArgs {
                    mode: Some(ScrollMode::PrecisionTactile),
                    acceleration: None,
                    smart_reel: None,
                    write: true
                })
            )
        );
        assert!(p("scroll mouse wobbly").is_err());
        assert!(p("scroll mouse --acceleration maybe").is_err());
        assert!(p("scroll mouse tactile free-spin").is_err());
        assert!(matches!(p("info keyboard").unwrap().1, Action::Call(Some(_), Command::InfoGet)));
    }

    #[test]
    fn actuation_commands_parse() {
        assert!(matches!(
            p("actuation dump huntsman --profile 3").unwrap().1,
            Action::Call(Some(_), Command::ActuationDump(ActuationDumpArgs { profile: Some(3) }))
        ));
        assert!(matches!(
            p("actuation get huntsman A").unwrap().1,
            Action::Call(Some(_), Command::ActuationGet(ActuationGetArgs { profile: None, .. }))
        ));
        assert_eq!(
            p("actuation set huntsman --all --mm 0.8 --profile 3 --write").unwrap().1,
            Action::ActuationSet {
                device: "huntsman".into(),
                all: true,
                keys: vec![],
                tenths: 8,
                profile: Some(3),
                write: true
            }
        );
        assert_eq!(
            p("actuation set huntsman W A S D --mm 0.4").unwrap().1,
            Action::ActuationSet {
                device: "huntsman".into(),
                all: false,
                keys: vec!["W".into(), "A".into(), "S".into(), "D".into()],
                tenths: 4,
                profile: None,
                write: false
            }
        );
        assert_eq!(
            p("actuation reset huntsman --all --profile 3 --write").unwrap().1,
            Action::ActuationReset {
                device: "huntsman".into(),
                all: true,
                keys: vec![],
                profile: Some(3),
                write: true
            }
        );
        assert!(p("actuation set huntsman --all --mm 1.25").is_err());
        assert!(p("actuation set huntsman --all A --mm 1.2").is_err());
        assert!(p("actuation set huntsman --mm 1.2").is_err());
        assert!(p("actuation reset huntsman").is_err());
        assert!(p("actuation bogus huntsman").is_err());
    }

    fn row(name: &str, f: &str) -> KeyMapping {
        KeyMapping::new(1, 0, name.into(), Layer::Normal, Function::parse_spec(f).unwrap())
    }

    fn change(name: &str, from: &str, to: &str) -> Change {
        (Layer::Normal, name.into(), Function::parse_spec(to).unwrap(), row(name, from))
    }

    #[test]
    fn import_moves_left_click_in_a_safe_order() {
        let normal = [row("LEFT_CLICK", "button 1"), row("RIGHT_CLICK", "button 2"), row("BACK", "button 4")];
        // swap left and back: the back button gains left click first, then the main button loses it
        let plan = plan_import(
            Kind::Mouse,
            &normal,
            vec![change("LEFT_CLICK", "button 1", "button 4"), change("BACK", "button 4", "button 1")],
        )
        .unwrap();
        let order: Vec<&str> = plan.iter().map(|c| c.1.as_str()).collect();
        assert_eq!(order, ["BACK", "LEFT_CLICK"]);
        // a backup that takes left click away entirely is refused before anything is written
        let e = plan_import(Kind::Mouse, &normal, vec![change("LEFT_CLICK", "button 1", "button 3")]);
        assert!(e.unwrap_err().to_string().contains("no button that left-clicks"));
        // keyboards and the Hypershift layer are not guarded
        assert!(plan_import(Kind::Keyboard, &normal, vec![change("LEFT_CLICK", "button 1", "button 3")]).is_ok());
        let mut fn_layer = change("LEFT_CLICK", "button 1", "button 3");
        fn_layer.0 = Layer::Hypershift;
        assert!(plan_import(Kind::Mouse, &normal, vec![fn_layer]).is_ok());
    }

    #[test]
    fn import_with_fails_closed_and_flags_unverified_writes() {
        let dir = std::env::temp_dir().join(format!("uncoil-cli-import-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("backup.toml");
        let mut km = KeymapFile { device: "kb-1".into(), profile: 1, ..Default::default() };
        km.normal.insert("P".into(), "key PRINT_SCREEN".into());
        std::fs::write(&file, km.to_toml().unwrap()).unwrap();
        let file_s = file.to_string_lossy().into_owned();
        let opts = Opts { json: true, ..Default::default() };

        // Failed resolve stops before keymap.dump or keymap.set.
        let mut seen = vec![];
        let err = import_with(&opts, "kb-1", &file_s, true, &mut |_, cmd| {
            seen.push(cmd.name().to_string());
            Ok(Response::err(None, "cannot resolve"))
        })
        .unwrap_err();
        assert!(err.to_string().contains("cannot resolve"), "{err}");
        assert_eq!(seen, vec!["capabilities"]);

        // Device mismatch stops before keymap.dump or keymap.set.
        let caps = |id: &str| Capabilities {
            id: id.into(),
            name: id.into(),
            kind: Kind::Keyboard,
            connected: true,
            features: vec![],
            hw_effects: vec![],
            scroll_v2_mode: false,
            dpi_stored: false,
            keymap_layers: vec![],
            keys: vec![],
            dial_modes: vec![],
            probed: None,
            support: Support::Supported,
            checks: vec![],
            unverified: vec![],
            actuation: None,
        };
        let mut seen = vec![];
        let err = import_with(&opts, "kb-2", &file_s, true, &mut |_, cmd| {
            seen.push(cmd.name().to_string());
            Ok(Response::ok(None, raw(&caps("kb-2"))))
        })
        .unwrap_err();
        assert!(err.to_string().contains("backup of kb-1, not kb-2"), "{err}");
        assert_eq!(seen, vec!["capabilities"]);

        // Dry-run succeeds with --json.
        assert!(import_with(&opts, "kb-1", &file_s, false, &mut |_, cmd| match cmd {
            Command::Capabilities(_) => Ok(Response::ok(None, raw(&caps("kb-1")))),
            Command::KeymapDump(_) => Ok(Response::ok(None, raw(&vec![row("P", "key P")]))),
            other => panic!("unexpected {other:?}"),
        })
        .is_ok());

        // Write returning verified=false returns Err.
        let err = import_with(&opts, "kb-1", &file_s, true, &mut |_, cmd| match cmd {
            Command::Capabilities(_) => Ok(Response::ok(None, raw(&caps("kb-1")))),
            Command::KeymapDump(_) => Ok(Response::ok(None, raw(&vec![row("P", "key P")]))),
            Command::KeymapSet(_) => Ok(Response::ok(
                None,
                raw(&WriteResult {
                    before: row("P", "key P"),
                    after: row("P", "key P"),
                    verified: false,
                    unchanged: false,
                }),
            )),
            other => panic!("unexpected {other:?}"),
        })
        .unwrap_err();
        assert!(err.to_string().contains("read-back differed"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn effects() {
        let (_, a) = p("effect hw kb wave --direction left --speed 16").unwrap();
        match a {
            Action::Call(_, Command::EffectHw(e)) => {
                assert_eq!(e.effect, HwEffect::Wave { direction: Direction::Left, speed: 16 });
                assert_eq!(e.storage, Storage::Session);
            }
            other => panic!("{other:?}"),
        }
        let (_, a) = p("effect hw mat static --color #00ff80 --onboard --write").unwrap();
        assert!(matches!(
            a,
            Action::Call(_, Command::EffectHw(EffectHwArgs { storage: Storage::Onboard, write: true, .. }))
        ));
        assert!(p("effect hw kb static").is_err(), "static needs a colour");
        assert!(p("effect hw kb disco").is_err());
    }
}
