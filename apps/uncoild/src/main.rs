//! uncoild — the uncoil background daemon.
//!
//! Drives every supported device's lighting from one shared effect field, fades with the display,
//! picks up replugged devices, hot-reloads `%APPDATA%\uncoil\config.json` and publishes
//! `%LOCALAPPDATA%\uncoil\status.json` for the GUI. No window, no console.
//!
//! It is also the single owner of device I/O for everything else (key maps, profiles, the OLED dial, firmware
//! effects): the GUI and the `uncoil` CLI send commands over the control pipe `\\.\pipe\uncoil`
//! (`pipe.rs`, `control.rs`), and each device's renderer thread runs them between frames (`exec.rs`).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod checks;
mod conflicts;
mod control;
mod exec;
#[cfg(any(test, feature = "fake"))]
mod fake;
mod front;
mod inputs;
mod log;
mod macros;
mod openrgb;
mod openrgb_live;
mod pace;
mod pipe;
mod selfstat;
mod winsec;

use anyhow::Result;
use hidapi::HidApi;
use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uncoil_core::config::{Config, DeviceStatus, Status, UnknownDevice};
use uncoil_core::device::{self, DeviceDef};
use uncoil_core::features::hw_effect::{HwEffect, Storage};
use uncoil_core::ipc;
use uncoil_core::layout;
use uncoil_hid::display::{self, DisplayState};
use uncoil_hid::hotplug;
use uncoil_hid::transport::{self, LiveDevice};

/// How often to look for other programs driving the same devices (each look lists every process).
const CONFLICT_SCAN: Duration = Duration::from_secs(30);
/// How often to look whether config.json changed.
const CONFIG_CHECK: Duration = Duration::from_millis(100);
const STATUS_EVERY: Duration = Duration::from_secs(2);
const TICK: Duration = Duration::from_millis(33);
/// How often a device whose prepare keeps failing is tried again (each try holds the shared device lock).
const PREPARE_RETRY: Duration = Duration::from_secs(1);
/// Windows' default timer resolution, the granularity of a channel's `recv_timeout`.
const TIMER_TICK: Duration = Duration::from_millis(16);

/// State shared between the main loop and device threads.
struct Shared {
    /// What the desk shows: config.json, with the look of the program in front over it if it has one.
    config: RwLock<Arc<Config>>,
    /// Bumped whenever the config changes, so threads re-place their LEDs and drop firmware effects.
    generation: AtomicU32,
    /// Bumped when the desk changes without a config change (a device connected or went away), so threads
    /// re-place their LEDs.
    desk_generation: AtomicU32,
    /// Bumped whenever a program's look comes or goes: the lighting changes, but nothing is re-placed and
    /// firmware effects stay.
    look_generation: AtomicU32,
    /// Razer devices on the bus with no definition (for status).
    unknown: Mutex<Vec<UnknownDevice>>,
    /// Other programs running that drive the same devices (for status).
    conflicts: Mutex<Vec<ipc::Conflict>>,
    /// Current brightness multiplier from the display fade (f32 bits).
    level: AtomicU32,
    /// Bumped when the display wakes: devices may have reset during sleep, so re-prepare them.
    wake: AtomicU32,
    t0: Instant,
    open_paths: Mutex<HashSet<CString>>,
    stats: Mutex<HashMap<CString, DeviceStatus>>,
    /// Connected devices, for the control pipe.
    registry: Arc<control::Registry>,
    journal: Arc<exec::Journal>,
    /// Latest status snapshot (also served over the pipe).
    status: Arc<Mutex<Status>>,
    /// Key presses (positions only), audio level and desk geometry for the effects.
    inputs: Arc<inputs::Inputs>,
    /// The look shown because one of its programs is in front (for status).
    look: Mutex<Option<String>>,
    /// Live OpenRGB: its state and the external devices it puts on the desk.
    openrgb: openrgb_live::Live,
}

impl Shared {
    fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }
    fn set_level(&self, v: f32) {
        self.level.store(v.to_bits(), Ordering::Relaxed);
    }
    fn config(&self) -> Arc<Config> {
        self.config.read().unwrap().clone()
    }

    /// Show `base` (config.json), or the look of the program in front over it. Returns whether that look
    /// changed. Only the lighting differs, so no device has to be placed or prepared again.
    fn show(&self, base: &Config, front: Option<&str>) -> bool {
        let (config, name) = base.shown_with(front);
        *self.config.write().unwrap() = Arc::new(config);
        let mut shown = self.look.lock().unwrap();
        let changed = *shown != name;
        if changed {
            log::line(&match &name {
                Some(n) => format!("look {n:?}: one of its programs is in front"),
                None => "back to the desk's own lighting".to_string(),
            });
            *shown = name;
            self.look_generation.fetch_add(1, Ordering::Release);
        }
        changed
    }

    /// Rebuild the desk from the config, the connected devices and the OpenRGB devices being driven. Returns
    /// whether any device moved.
    fn rearrange(&self, defs: &[Arc<DeviceDef>]) -> bool {
        let all: Vec<Arc<DeviceDef>> = defs.iter().cloned().chain(self.openrgb.defs()).collect();
        let desk = inputs::desk(&all, &self.config(), &self.registry.connected_ids());
        let moved = !desk.same_places(&self.inputs.desk());
        self.inputs.set_desk(desk);
        moved
    }
}

/// Control pipe / socket name. Builds with the `fake` feature let `UNCOIL_PIPE` override it (`--fake`,
/// development); release builds always use the default, so nothing in the environment can move the daemon's
/// control endpoint.
fn pipe_name(default: &str) -> String {
    #[cfg(feature = "fake")]
    if let Some(name) = std::env::var("UNCOIL_PIPE").ok().filter(|s| {
        #[cfg(windows)]
        {
            s.starts_with(r"\\.\pipe\")
        }
        #[cfg(unix)]
        {
            s.starts_with('/')
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = s;
            false
        }
    }) {
        return name;
    }
    default.into()
}

fn main() -> Result<()> {
    if std::env::args().any(|a| a == "--version") {
        println!("uncoild {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if std::env::args().any(|a| a == "--fake") {
        return fake_mode();
    }
    if std::env::args().any(|a| a == "--openrgb-once") {
        std::process::exit(openrgb::once());
    }
    log::panics();
    // Normally unelevated; the `-Elevated` install is the fallback for PCs where HID needs it.
    let elevated = winsec::init();
    let hardened = if elevated { Some(winsec::enforce_redirection_trust()) } else { None };

    let (config, config_problem) = Config::load_reporting();
    let (defs, user_errors) = device::load_installed();
    let defs: Vec<Arc<DeviceDef>> = defs.into_iter().map(Arc::new).collect();
    let registry = Arc::new(control::Registry::default());
    let status = Arc::new(Mutex::new(Status::default()));

    // The control pipe is also the single-instance lock: it is created with FILE_FLAG_FIRST_PIPE_INSTANCE,
    // so a second uncoild (or anything else that took the name first) cannot create it, and this process
    // exits before it opens a single device.
    let ctl = Arc::new(control::Control { registry: registry.clone(), defs: defs.clone(), status: status.clone() });
    let name = pipe_name(&ipc::default_pipe_name());
    if let Err(e) = pipe::serve(&name, Arc::new(move |r| ctl.handle(r))) {
        log::line(&format!(
            "control pipe {name} unavailable ({e:#}): another uncoild, or another program, holds it; exiting"
        ));
        return Ok(());
    }
    log::line(&format!(
        "start uncoild {} ({}), control pipe {name}",
        env!("CARGO_PKG_VERSION"),
        if elevated { "elevated" } else { "not elevated" }
    ));
    match hardened {
        Some(Err(e)) => log::line(&format!("redirection-trust mitigation unavailable: {e}")),
        Some(Ok(())) => log::line("elevated: junctions made by non-administrators are not followed"),
        None => {}
    }
    match config.openrgb_mode() {
        uncoil_core::config::OpenRgbMode::Off => {}
        _ if cfg!(target_os = "macos") => log::line("OpenRGB integration is unavailable on macOS"),
        _ if !elevated => log::line(
            "OpenRGB: the hand-off or server is left to the elevated uncoil-openrgb task (install-task.ps1 -OpenRgb)",
        ),
        uncoil_core::config::OpenRgbMode::Hardware => {
            let cfg = config.clone();
            thread::spawn(move || match openrgb::hand_off(&cfg) {
                Ok(s) => log::line(&s),
                Err(e) => log::line(&format!("OpenRGB hand-off: {e}")),
            });
        }
        uncoil_core::config::OpenRgbMode::Live => {
            let cfg = config.clone();
            thread::spawn(move || match openrgb::serve(&cfg) {
                Ok(()) => log::line("OpenRGB's SDK server ended"),
                Err(e) => log::line(&format!("OpenRGB server: {e}")),
            });
        }
    }
    display::spawn_watcher();
    if let uncoil_hid::guard::Opened::Without(why) = uncoil_hid::guard::razer().opened() {
        log::line(&format!("Razer device lock unavailable ({why}); running without it"));
    }
    if let Some(p) = config_problem {
        log::line(&p);
    }

    for e in device::builtin_errors() {
        log::line(&format!("built-in device file left out: {e}"));
    }
    for e in user_errors {
        log::line(&format!("device file left out: {e}"));
    }
    let shared = Arc::new(Shared {
        config: RwLock::new(Arc::new(config.clone())),
        generation: AtomicU32::new(0),
        desk_generation: AtomicU32::new(0),
        look_generation: AtomicU32::new(0),
        unknown: Mutex::new(Vec::new()),
        conflicts: Mutex::new(Vec::new()),
        level: AtomicU32::new(1.0f32.to_bits()),
        wake: AtomicU32::new(0),
        t0: Instant::now(),
        open_paths: Mutex::new(HashSet::new()),
        stats: Mutex::new(HashMap::new()),
        registry,
        journal: Arc::new(exec::Journal { path: Some(exec::Journal::default_path()) }),
        status,
        inputs: Arc::new(inputs::Inputs::new()),
        look: Mutex::new(None),
        openrgb: openrgb_live::Live::default(),
    });
    // config.json as last read; `shared.config` may have a look over it
    let mut base = config;
    let mut front = front::Front::default();
    if !cfg!(target_os = "macos") {
        openrgb_live::spawn(shared.clone());
    }
    let mut listeners = inputs::Listeners::default();
    let mut listeners_active = true;
    {
        let cfg = shared.config();
        shared.rearrange(&defs);
        listeners.sync(&cfg, &shared.inputs, &shared.registry, shared.t0, listeners_active);
    }
    let mut connected = shared.registry.connected_ids();
    let mut openrgb_gen = shared.openrgb.generation();
    let mut logged_unknown: HashSet<u16> = HashSet::new();
    let mut seen_conflicts = conflicts::Seen::default();

    let mut api = HidApi::new()?;
    let mut cfg_mtime = mtime(&Config::path());
    let mut last_cfg_check = Instant::now();
    let watching = hotplug::watch();
    if !watching {
        log::line("no device notices from the system; looking for devices every few seconds instead");
    }
    let mut rescan = pace::Rescan::new(watching);
    // paths whose failure to open was logged, so a device that stays unavailable is logged once
    let mut open_failed: HashSet<CString> = HashSet::new();
    // None: scan right away
    let mut last_conflict_scan: Option<Instant> = None;
    let mut last_status = Instant::now();
    let mut last_display = DisplayState::On;
    let started = unix_now();
    let mut prev = Instant::now();
    let mut selfstat = selfstat::SelfStat::new();

    loop {
        let now = Instant::now();
        // a fade that starts after a rest still takes ordinary steps
        let dt = now.duration_since(prev).min(TICK * 2).as_secs_f32();
        prev = now;

        // hot-reload config
        let m = if now.duration_since(last_cfg_check) >= CONFIG_CHECK {
            last_cfg_check = now;
            mtime(&Config::path())
        } else {
            cfg_mtime
        };
        if m != cfg_mtime {
            cfg_mtime = m;
            // a broken file keeps what is running (logged once per change of the file)
            match Config::reload() {
                Ok(cfg) => {
                    base = cfg;
                    shared.show(&base, front.program());
                    let cfg = shared.config();
                    shared.rearrange(&defs);
                    listeners.sync(&cfg, &shared.inputs, &shared.registry, shared.t0, listeners_active);
                    shared.generation.fetch_add(1, Ordering::Release);
                    log::line("config reloaded");
                }
                Err(why) => log::line(&why),
            }
        }
        // a look can wait for a program: follow the one in front (only while some look does)
        if front.follow(base.looks_follow_programs(), now) && shared.show(&base, front.program()) {
            listeners.sync(&shared.config(), &shared.inputs, &shared.registry, shared.t0, listeners_active);
        }
        let cfg = shared.config();

        // OpenRGB devices came or went: they join or leave the desk
        let g = shared.openrgb.generation();
        if g != openrgb_gen {
            openrgb_gen = g;
            if shared.rearrange(&defs) {
                shared.desk_generation.fetch_add(1, Ordering::Relaxed);
            }
        }

        // display fade: off -> 0, dimmed -> dim_level, on -> 1
        let ds = display::current();
        let woke = last_display == DisplayState::Off && ds != last_display;
        if ds != last_display {
            log::line(&format!("display {}", ds.as_str()));
            if woke {
                shared.wake.fetch_add(1, Ordering::Relaxed);
            }
            last_display = ds;
        }
        let target = match ds {
            DisplayState::Off if cfg.display.off_when_display_off => 0.0,
            DisplayState::Dimmed => cfg.display.dim_level.clamp(0.0, 1.0),
            _ => 1.0,
        };
        let step = dt / cfg.display.fade_s.max(0.05);
        let lvl = shared.level();
        let lvl = if lvl < target { (lvl + step).min(target) } else { (lvl - step).max(target) };
        shared.set_level(lvl);
        let active = !(cfg!(target_os = "macos")
            && ds == DisplayState::Off
            && cfg.display.off_when_display_off
            && shared.level() <= 0.0);
        if active != listeners_active {
            listeners_active = active;
            listeners.sync(&cfg, &shared.inputs, &shared.registry, shared.t0, listeners_active);
        }

        // pick up new / replugged devices
        let look = rescan.due(now, hotplug::changes(), woke);
        if let Some(look) = look {
            if look == pace::Look::List {
                let _ = api.refresh_devices();
            }
            let skip = shared.open_paths.lock().unwrap().clone();
            for cand in transport::candidates(&api, &defs, &skip) {
                let name = cand.def.name.clone();
                let pid = cand.endpoint.product_id;
                let path = cand.path.clone();
                match LiveDevice::open(&api, cand) {
                    Ok(Some(dev)) => {
                        open_failed.remove(&path);
                        log::line(&format!("opened {name} ({pid:04X}, {})", dev.endpoint.connection));
                        spawn_renderer(shared.clone(), dev);
                    }
                    Ok(None) => {} // endpoint present, nobody answering (e.g. dongle while mouse is wired)
                    Err(e) if open_failed.insert(path) => {
                        log::line(&format!("open {name} ({pid:04X}) failed: {e:#}; trying again"));
                    }
                    Err(_) => {}
                }
            }
        }
        if look == Some(pace::Look::List) {
            let unknown = transport::unknown_devices(&api, &defs);
            for u in &unknown {
                if logged_unknown.insert(u.product_id) {
                    log::line(&format!(
                        "Razer device {:04X} (interfaces {:?}) has no device definition",
                        u.product_id, u.interfaces
                    ));
                }
            }
            *shared.unknown.lock().unwrap() = unknown;
        }
        if last_conflict_scan.is_none_or(|t| now.duration_since(t) >= CONFLICT_SCAN) {
            last_conflict_scan = Some(now);
            // other programs driving the same devices (uncoil's own OpenRGB server does not count)
            let ours = shared.status.lock().unwrap().openrgb.ours;
            let found = conflicts::scan(ours);
            for l in seen_conflicts.update(&found) {
                log::line(&l);
            }
            *shared.conflicts.lock().unwrap() = found;
        }
        if look.is_some() {
            // connected devices with a layout join the desk; ones that left free their spot
            let now_connected = shared.registry.connected_ids();
            if now_connected != connected {
                connected = now_connected;
                if shared.rearrange(&defs) {
                    shared.desk_generation.fetch_add(1, Ordering::Relaxed);
                }
            }
        }

        if now.duration_since(last_status) >= STATUS_EVERY {
            last_status = now;
            write_status(&shared, started, ds, &mut selfstat);
        }

        thread::sleep(match lvl {
            _ if lvl != target => TICK,
            0.0 => Duration::from_millis(250),
            _ => pace::REST,
        });
    }
}

/// One thread per device: render the shared effect at the configured fps, and run control-pipe commands
/// for this device between frames.
fn spawn_renderer(shared: Arc<Shared>, mut dev: LiveDevice) {
    let path = dev.path.clone();
    shared.open_paths.lock().unwrap().insert(path.clone());
    let hw_state = Arc::new(Mutex::new(None::<HwEffect>));
    // read-only check results for this connection; dropped (and forgotten) when the device goes away
    let mut checks = checks::Checks::new(&dev.def);
    let (jobs, registration) = shared.registry.register(
        dev.def.clone(),
        dev.endpoint.product_id,
        dev.endpoint.connection.clone(),
        hw_state.clone(),
        checks.mirror(),
    );
    thread::Builder::new()
        .name(dev.def.id.clone())
        .spawn(move || {
            let _registration = registration;
            // a firmware effect replaces streamed frames until the config changes or `effect.software`
            let mut hw: Option<HwEffect> = None;
            let mut hw_dark = false;
            // following the display with the firmware effect failed (logged once until it works again)
            let mut hw_failing = false;
            // prepare again (after a wake, or when a firmware effect ends): tried at once, then every
            // PREPARE_RETRY until the device answers ok, since a busy lock or a busy device only delays it (and
            // every try holds the lock other programs wait on); the first failure is logged
            let mut needs_prepare = false;
            let mut prepare_failing = false;
            let mut last_prepare = Instant::now();
            let mut last_ping = Instant::now();
            let mut jobs_open = true;
            let mut gen = u32::MAX;
            let mut desk_gen = u32::MAX;
            let mut wake = shared.wake.load(Ordering::Relaxed);
            let mut positions: Vec<Vec<Option<(f32, f32)>>> = Vec::new();
            let def = dev.def.clone();
            // feature-only devices (no lighting) are only served commands, never frames
            let streams = def.streams_frames();
            let names: Vec<Vec<String>> = def.matrix.as_ref().map(|m| m.names.clone()).unwrap_or_default();
            let mut dark_frames = 0u32;
            let mut shown = pace::Shown::default();
            let mut frames = 0u32;
            let mut fps_window = Instant::now();
            loop {
                let start = Instant::now();
                // the generations first: a change in between is then seen as one on the next round
                let g = shared.generation.load(Ordering::Acquire);
                let look = shared.look_generation.load(Ordering::Acquire);
                let cfg = shared.config();
                let dg = shared.desk_generation.load(Ordering::Relaxed);
                if g != gen || dg != desk_gen {
                    let at = shared.inputs.desk().placement(&dev.def);
                    positions = layout::place(&dev.def, at).map(|p| p.positions).unwrap_or_default();
                    desk_gen = dg;
                }
                if g != gen {
                    gen = g;
                    if hw.take().is_some() {
                        // editing the config means "use the software effect again"
                        *hw_state.lock().unwrap() = None;
                        hw_dark = false;
                        needs_prepare = true;
                    }
                }
                let w = shared.wake.load(Ordering::Relaxed);
                if w != wake {
                    wake = w;
                    if hw.is_some() {
                        // count it as dark, so the effect is applied again below, and tried until it goes through
                        hw_dark = true;
                    } else {
                        needs_prepare = true;
                    }
                }
                if needs_prepare && hw.is_none() && (!prepare_failing || last_prepare.elapsed() >= PREPARE_RETRY) {
                    last_prepare = Instant::now();
                    shown.forget();
                    let res = dev.prepare();
                    if matches!(res, Ok(uncoil_core::proto::Status::Ok)) {
                        needs_prepare = false;
                        prepare_failing = false;
                    } else if !prepare_failing {
                        prepare_failing = true;
                        let why = match res {
                            Ok(st) => format!("the device answered {st:?}"),
                            Err(e) => format!("{e:#}"),
                        };
                        log::line(&format!("re-prepare {} failed ({why}); trying again", dev.def.name));
                    }
                }
                let level = shared.level();
                let dark = level <= 0.0;
                let scene = cfg.effect.is_still().then_some(pace::Scene { config: g, look, desk: dg, level });
                if hw.is_some() || !streams {
                    // no frames go out, so check now and then that the device is still there
                    if last_ping.elapsed() >= Duration::from_secs(2) {
                        last_ping = Instant::now();
                        match dev.query(&uncoil_core::proto::get_device_mode(dev.tid())) {
                            // another program held the Razer device lock: the device is still there
                            Err(e) if !uncoil_hid::guard::is_busy(&e) => {
                                log::line(&format!("lost {} ({e:#})", dev.def.name));
                                break;
                            }
                            _ => {}
                        }
                    }
                }
                if let Some(e) = &hw {
                    shown.forget();
                    // firmware effect: just follow the display (off while it is off)
                    // only a change that went through counts, so a failed one is tried again next tick
                    if dark != hw_dark {
                        let res = if dark { apply_hw(&mut dev, &HwEffect::Off) } else { apply_hw(&mut dev, e) };
                        match res {
                            Ok(()) => {
                                hw_dark = dark;
                                hw_failing = false;
                            }
                            Err(e) if !hw_failing => {
                                hw_failing = true;
                                log::line(&format!("firmware effect on {} failed: {e:#}", dev.def.name));
                            }
                            Err(_) => {}
                        }
                    }
                } else if streams && (!dark || dark_frames < 3) && (dark || !shown.settled(scene, start)) {
                    // once faded out, send a few black frames and then idle (the device holds the frame); only
                    // frames that went out count, so a skipped one (lock busy) does not leave the lights on
                    let t = shared.t0.elapsed().as_secs_f32();
                    let presses = if cfg.effect.uses_keys() { shared.inputs.presses(t) } else { Vec::new() };
                    let desk = shared.inputs.desk();
                    let inputs = desk.inputs(&presses, shared.inputs.audio());
                    let frame = cfg.effect.at_with(t, cfg.saturation, cfg.brightness * level, &inputs);
                    let (rows, cols) = def.matrix.as_ref().map_or((0, 0), |m| (m.rows, m.cols));
                    let slots = (0..rows).flat_map(|r| (0..cols).map(move |c| (r, c)));
                    let colors: Vec<[u8; 3]> = slots
                        .map(|(r, c)| match positions.get(r).and_then(|row| row.get(c)).copied().flatten() {
                            Some((x, y)) => frame.color_led(&def.id, &names[r][c], x, y).bytes(),
                            None => [0, 0, 0],
                        })
                        .collect();
                    // the device holds its last frame, so one it already shows is only repeated now and then
                    let res = if dark || shown.needs(&colors, start) {
                        dev.send_frame(|r, c| colors[r * cols + c]).map(Some)
                    } else {
                        Ok(None)
                    };
                    match res {
                        Ok(None) => {}
                        Ok(Some(sent)) => {
                            frames += sent as u32;
                            dark_frames += (dark && sent) as u32;
                            if sent {
                                shown.sent(colors, scene, start);
                            } else {
                                shown.forget();
                            }
                        }
                        Err(e) => {
                            log::line(&format!("lost {} ({e:#})", dev.def.name));
                            break;
                        }
                    }
                }
                if !dark {
                    dark_frames = 0;
                }

                let el = fps_window.elapsed();
                if el >= Duration::from_secs(2) {
                    let fps = frames as f32 / el.as_secs_f32();
                    frames = 0;
                    fps_window = Instant::now();
                    shared.stats.lock().unwrap().insert(
                        dev.path.clone(),
                        DeviceStatus {
                            id: dev.def.id.clone(),
                            name: dev.def.name.clone(),
                            product_id: dev.endpoint.product_id,
                            connection: dev.endpoint.connection.clone(),
                            fps,
                            busy_retries: dev.busy_retries,
                            errors: dev.errors,
                        },
                    );
                }

                let target = if dark || hw.is_some() || !streams {
                    Duration::from_millis(250)
                } else if shown.settled(scene, start) {
                    pace::REST
                } else {
                    Duration::from_secs_f32(1.0 / cfg.fps.clamp(5, 60) as f32)
                };
                // wait for the next frame, running any control commands for this device meanwhile. Look at the
                // queue at least once even when the frame took longer than its slot (the BlackWidow's
                // acknowledged frames do), or commands for that device would never run. The channel's timeout
                // only resolves to Windows' timer tick (about 15.6 ms), which turned a 33 ms slot into 47 ms
                // (21 fps), so wait on it only while a tick is left and sleep the last stretch (std's sleep
                // uses a high-resolution timer).
                let deadline = start + target;
                loop {
                    let rest = deadline.saturating_duration_since(Instant::now());
                    if !jobs_open {
                        thread::sleep(rest);
                        break;
                    }
                    match jobs.recv_timeout(rest.saturating_sub(TIMER_TICK)) {
                        Ok(job) => {
                            let (tid, def) = (dev.tid(), dev.def.clone());
                            match control::serve_job(job, &mut dev, &def, tid, &shared.journal, &mut checks) {
                                exec::Lighting::Hardware(e) => {
                                    log::line(&format!("{}: firmware effect {}", def.name, e.name()));
                                    *hw_state.lock().unwrap() = Some(e.clone());
                                    hw = Some(e);
                                    hw_dark = false;
                                }
                                exec::Lighting::Software => {
                                    *hw_state.lock().unwrap() = None;
                                    hw = None;
                                }
                                exec::Lighting::Unchanged => {}
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            thread::sleep(deadline.saturating_duration_since(Instant::now()));
                            break;
                        }
                        // the registry dropped this endpoint's queue (does not happen while it is registered)
                        Err(RecvTimeoutError::Disconnected) => jobs_open = false,
                    }
                }
            }
            shared.stats.lock().unwrap().remove(&path);
            shared.open_paths.lock().unwrap().remove(&path);
        })
        .expect("spawn renderer");
}

/// Show a firmware effect for this session (not saved to the device).
fn apply_hw(dev: &mut LiveDevice, e: &HwEffect) -> Result<()> {
    let led = dev.def.hw_effects.as_ref().map_or(0, |h| h.led);
    let r = e.report(dev.tid(), Storage::Session, led)?;
    uncoil_core::proto::query_ok(dev, &r)?;
    Ok(())
}

/// `uncoild --fake`: serve the control pipe for fake devices (no hardware, no lighting). For trying the CLI
/// and GUI; build with `--features fake`. Pipe: `UNCOIL_PIPE` or `\\.\pipe\uncoil-fake`.
#[cfg(feature = "fake")]
fn fake_mode() -> Result<()> {
    log::to_stderr();
    let registry = Arc::new(control::Registry::default());
    let journal = Arc::new(exec::Journal { path: None });
    let defs = fake::fake_defs();
    for d in fake::connected_fakes(&defs) {
        control::spawn_fake(&registry, d, journal.clone());
    }
    let status = Status {
        version: env!("CARGO_PKG_VERSION").into(),
        unknown_devices: fake::unknown_devices(),
        conflicts: fake::conflicts(),
        ..Default::default()
    };
    let ctl = Arc::new(control::Control { registry, defs, status: Arc::new(Mutex::new(status)) });
    let name = pipe_name(&ipc::fake_pipe_name());
    pipe::serve(&name, Arc::new(move |r| ctl.handle(r)))?;
    println!("uncoild --fake: serving fake devices on {name}");
    loop {
        thread::park();
    }
}

#[cfg(not(feature = "fake"))]
fn fake_mode() -> Result<()> {
    anyhow::bail!("this uncoild was built without the `fake` feature")
}

fn write_status(shared: &Shared, started: u64, ds: DisplayState, me: &mut selfstat::SelfStat) {
    let (memory_bytes, cpu_percent) = me.sample();
    let mut devices: Vec<DeviceStatus> = shared.stats.lock().unwrap().values().cloned().collect();
    devices.sort_by(|a, b| a.name.cmp(&b.name));
    let st = Status {
        pid: std::process::id(),
        version: env!("CARGO_PKG_VERSION").into(),
        started_unix: started,
        updated_unix: unix_now(),
        display: ds.as_str().into(),
        level: shared.level(),
        devices,
        memory_bytes,
        cpu_percent,
        exe_bytes: me.exe_bytes,
        unknown_devices: shared.unknown.lock().unwrap().clone(),
        conflicts: shared.conflicts.lock().unwrap().clone(),
        openrgb: shared.openrgb.status(),
        look: shared.look.lock().unwrap().clone(),
    };
    *shared.status.lock().unwrap() = st.clone();
    let path = Status::path();
    let tmp = path.with_extension("json.tmp");
    let written = winsec::open_user_file(&tmp, false).and_then(|mut f| {
        use std::io::Write;
        f.set_len(0)?;
        f.write_all(&serde_json::to_vec_pretty(&st).unwrap_or_default())
    });
    match written {
        // renaming replaces status.json itself, never a file it might link to
        Ok(()) => {
            let _ = std::fs::rename(tmp, path);
        }
        Err(e) => winsec::warn_once(&e),
    }
}

fn mtime(p: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}
