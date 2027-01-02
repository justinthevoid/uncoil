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
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uncoil_core::config::{Config, DeviceStatus, OpenRgbDevice, OpenRgbLive, OpenRgbMode, Status, UnknownDevice};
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
const MAX_TRANSIENT_IO_ERRORS: u32 = 3;
const OPEN_RETRY: Duration = Duration::from_secs(5);
const OPEN_RETRY_MAX: Duration = Duration::from_secs(30);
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
    present_paths: Mutex<HashSet<CString>>,
    open_failed: Mutex<HashMap<CString, pace::Backoff>>,
    registry_changed: AtomicBool,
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

    fn open_failed(&self, path: CString, name: &str, pid: u16, error: &anyhow::Error) {
        if uncoil_hid::guard::is_busy(error) {
            return;
        }
        let mut failures = self.open_failed.lock().unwrap();
        let next = failures.entry(path).or_insert_with(|| {
            let message = transport::annotate_hid_message(&format!("{error:#}"));
            log::line(&format!("open {name} ({pid:04X}) failed: {message}; trying again"));
            pace::Backoff::new(OPEN_RETRY, OPEN_RETRY_MAX)
        });
        next.fail(Instant::now());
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

/// Reserve the path during preparation and rendering, releasing it on every exit.
struct OpenPath {
    shared: Arc<Shared>,
    path: CString,
}

impl Drop for OpenPath {
    fn drop(&mut self) {
        self.shared.stats.lock().unwrap().remove(&self.path);
        self.shared.open_paths.lock().unwrap().remove(&self.path);
        self.shared.registry_changed.store(true, Ordering::Release);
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
        println!("uncoild {}", uncoil_core::build_info::full_version());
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
        uncoil_core::build_info::full_version(),
        if elevated { "elevated" } else { "not elevated" }
    ));
    match hardened {
        Some(Err(e)) => log::line(&format!("redirection-trust mitigation unavailable: {e}")),
        Some(Ok(())) => log::line("elevated: junctions made by non-administrators are not followed"),
        None => {}
    }
    let openrgb_tx = if elevated && !cfg!(target_os = "macos") {
        Some(spawn_elevated_openrgb(config.clone()))
    } else {
        match config.openrgb_mode() {
            OpenRgbMode::Off => {}
            _ if cfg!(target_os = "macos") => log::line("OpenRGB integration is unavailable on macOS"),
            _ => log::line(
                "OpenRGB: the hand-off or server is left to the elevated uncoil-openrgb task (install-task.ps1 -OpenRgb)",
            ),
        }
        None
    };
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
        present_paths: Mutex::new(HashSet::new()),
        open_failed: Mutex::new(HashMap::new()),
        registry_changed: AtomicBool::new(false),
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
    *shared.present_paths.lock().unwrap() = api.device_list().map(|info| info.path().to_owned()).collect();
    let mut cfg_mtime = mtime(&Config::path());
    let mut last_cfg_check = Instant::now();
    let watching = hotplug::watch();
    if !watching {
        log::line("no device notices from the system; looking for devices every few seconds instead");
    }
    let mut rescan = pace::Rescan::new(watching);
    // None: scan right away
    let mut last_conflict_scan: Option<Instant> = None;
    let mut last_status = Instant::now();
    let debounce = if cfg!(target_os = "macos") { Duration::from_secs(3) } else { Duration::ZERO };
    let mut display_filter = pace::DisplayFilter::new(display::current(), debounce, display::system_wakes());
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
                    if let Some(tx) = &openrgb_tx {
                        let _ = tx.send(base.clone());
                    }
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
        let (ds, transition, woke) = display_filter.update(display::current(), display::system_wakes(), now);
        if let Some(state) = transition {
            log::line(&format!("display {}", state.as_str()));
        }
        if woke {
            shared.open_failed.lock().unwrap().clear();
            shared.wake.fetch_add(1, Ordering::Relaxed);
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
            if look == pace::Look::List && api.refresh_devices().is_ok() {
                let present: HashSet<CString> = api.device_list().map(|info| info.path().to_owned()).collect();
                shared.open_failed.lock().unwrap().retain(|path, _| present.contains(path));
                *shared.present_paths.lock().unwrap() = present;
            }
            let skip = shared.open_paths.lock().unwrap().clone();
            for cand in transport::candidates(&api, &defs, &skip) {
                let path = cand.path.clone();
                if !shared.open_failed.lock().unwrap().get(&path).is_none_or(|retry| retry.due(now)) {
                    continue;
                }
                let name = cand.def.name.clone();
                let pid = cand.endpoint.product_id;
                match LiveDevice::open_handle(&api, cand) {
                    Ok(dev) => spawn_renderer(shared.clone(), dev),
                    Err(e) => shared.open_failed(path, &name, pid, &e),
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
            let ours = openrgb::ours();
            let found = conflicts::scan(ours);
            for l in seen_conflicts.update(&found) {
                log::line(&l);
            }
            *shared.conflicts.lock().unwrap() = found;
        }
        let registry_changed = shared.registry_changed.swap(false, Ordering::AcqRel);
        if look.is_some() || registry_changed {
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
fn spawn_renderer(shared: Arc<Shared>, dev: LiveDevice) {
    let path = dev.path.clone();
    shared.open_paths.lock().unwrap().insert(path.clone());
    let reservation = OpenPath { shared: shared.clone(), path };
    let device_name = dev.def.name.clone();
    let _ = thread::Builder::new()
        .name(dev.def.id.clone())
        .spawn(move || {
            let _reservation = reservation;
            let mut dev = dev;
            match dev.prepare() {
                Ok(uncoil_core::proto::Status::Ok) => {
                    shared.open_failed.lock().unwrap().remove(&dev.path);
                    log::line(&format!(
                        "opened {} ({:04X}, {})",
                        dev.def.name, dev.endpoint.product_id, dev.endpoint.connection
                    ));
                }
                Ok(_) => {
                    shared.open_failed.lock().unwrap().remove(&dev.path);
                    return;
                }
                Err(e) => {
                    shared.open_failed(dev.path.clone(), &dev.def.name, dev.endpoint.product_id, &e);
                    return;
                }
            }
            let hw_state = Arc::new(Mutex::new(None::<HwEffect>));
            // Read-only checks belong to this connection and are forgotten on disconnect.
            let mut checks = checks::Checks::new(&dev.def);
            let (jobs, _registration) = shared.registry.register(
                dev.def.clone(),
                dev.endpoint.product_id,
                dev.endpoint.connection.clone(),
                hw_state.clone(),
                checks.mirror(),
            );
            shared.registry_changed.store(true, Ordering::Release);
            // a firmware effect replaces streamed frames until the config changes or `effect.software`
            let mut hw: Option<HwEffect> = None;
            let mut hw_dark = false;
            // following the display with the firmware effect failed (logged once until it works again)
            let mut hw_failing = false;
            // Keep trying every second so a mouse that wakes after the display gets its lighting promptly.
            let mut needs_prepare = false;
            let mut prepare_retry = pace::Backoff::new(PREPARE_RETRY, PREPARE_RETRY);
            let mut io_errors = 0u32;
            let mut frame_retry_at = None;
            let mut last_ping = Instant::now();
            let mut jobs_open = true;
            let mut gen = u32::MAX;
            let mut desk_gen = u32::MAX;
            let mut wake = shared.wake.load(Ordering::Relaxed);
            let mut positions: Vec<Vec<Option<(f32, f32)>>> = Vec::new();
            let def = dev.def.clone();
            // feature-only devices (no lighting) are only served commands, never frames
            let streams = def.streams_frames();
            let min_frame_interval = dev.min_frame_interval();
            let names: Vec<Vec<String>> = def.matrix.as_ref().map(|m| m.names.clone()).unwrap_or_default();
            let mut dark_frames = 0u32;
            let mut shown = pace::Shown::default();
            let mut frames = 0u32;
            let mut fps_window = Instant::now();
            loop {
                let start = Instant::now();
                if !shared.present_paths.lock().unwrap().contains(&dev.path) {
                    log::line(&format!("lost {} (disconnected)", dev.def.name));
                    break;
                }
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
                        prepare_retry.reset();
                    }
                }
                let w = shared.wake.load(Ordering::Relaxed);
                if w != wake {
                    wake = w;
                    io_errors = 0;
                    frame_retry_at = None;
                    prepare_retry.reset();
                    if hw.is_some() {
                        // count it as dark, so the effect is applied again below, and tried until it goes through
                        hw_dark = true;
                    } else {
                        needs_prepare = true;
                    }
                }
                if needs_prepare && hw.is_none() && prepare_retry.due(start) {
                    shown.forget();
                    let res = dev.prepare();
                    match res {
                        Ok(uncoil_core::proto::Status::Ok) => {
                            needs_prepare = false;
                            io_errors = 0;
                            dark_frames = 0;
                            prepare_retry.reset();
                        }
                        Ok(st) => {
                            if prepare_retry.first_attempt() {
                                log::line(&format!(
                                    "re-prepare {} failed (the device answered {st:?}); trying again",
                                    dev.def.name
                                ));
                            }
                            io_errors = 0;
                            prepare_retry.fail(Instant::now());
                        }
                        Err(e) => {
                            if !uncoil_hid::guard::is_busy(&e) && !retry_io(&e, &mut io_errors) {
                                log_lost(&dev, &e);
                                break;
                            }
                            if prepare_retry.first_attempt() {
                                let why = transport::annotate_hid_message(&format!("{e:#}"));
                                log::line(&format!("re-prepare {} failed ({why}); trying again", dev.def.name));
                            }
                            prepare_retry.fail(Instant::now());
                        }
                    }
                }
                let level = shared.level();
                let dark = level <= 0.0;
                let scene = cfg.effect.is_still().then_some(pace::Scene { config: g, look, desk: dg, level });
                if !needs_prepare && (hw.is_some() || !streams) && last_ping.elapsed() >= Duration::from_secs(2) {
                    // These endpoints have no frames to reveal a disconnect.
                    last_ping = Instant::now();
                    match dev.query(&uncoil_core::proto::get_device_mode(dev.tid())) {
                        Ok(_) => io_errors = 0,
                        Err(e) if uncoil_hid::guard::is_busy(&e) => {}
                        Err(e) if retry_io(&e, &mut io_errors) => dev.errors += 1,
                        Err(e) => {
                            log_lost(&dev, &e);
                            break;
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
                } else if streams
                    && !needs_prepare
                    && (!dark || dark_frames < 3)
                    && (dark || !shown.settled(scene, start))
                    && frame_retry_at.is_none_or(|retry| start >= retry)
                {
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
                                io_errors = 0;
                                frame_retry_at = None;
                            } else {
                                shown.forget();
                            }
                        }
                        Err(e) if retry_io(&e, &mut io_errors) => {
                            dev.errors += 1;
                            shown.forget();
                            frame_retry_at = Some(Instant::now() + Duration::from_millis(250 * u64::from(io_errors)));
                        }
                        Err(e) => {
                            log_lost(&dev, &e);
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

                let target = if dark || hw.is_some() || !streams || needs_prepare {
                    Duration::from_millis(250)
                } else if shown.settled(scene, start) {
                    pace::REST.max(min_frame_interval)
                } else {
                    Duration::from_secs_f32(1.0 / cfg.fps.clamp(5, 60) as f32).max(min_frame_interval)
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
        })
        .inspect_err(|error| log::line(&format!("start renderer for {device_name}: {error}")));
}

fn retry_io(error: &anyhow::Error, consecutive: &mut u32) -> bool {
    if !transport::is_transient_io_error(error) {
        return false;
    }
    *consecutive += 1;
    *consecutive < MAX_TRANSIENT_IO_ERRORS
}

fn log_lost(dev: &LiveDevice, error: &anyhow::Error) {
    let message = transport::annotate_hid_message(&format!("{error:#}"));
    log::line(&format!("lost {} ({message})", dev.def.name));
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
        version: uncoil_core::build_info::VERSION.into(),
        build: uncoil_core::build_info::build_option(),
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
        version: uncoil_core::build_info::VERSION.into(),
        build: uncoil_core::build_info::build_option(),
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

#[derive(PartialEq)]
enum OpenRgbKey {
    Off,
    Hardware(Vec<OpenRgbDevice>),
    Live(OpenRgbLive),
}

impl OpenRgbKey {
    fn from_config(cfg: &Config) -> Self {
        match cfg.openrgb_mode() {
            OpenRgbMode::Off => Self::Off,
            OpenRgbMode::Hardware => Self::Hardware(cfg.openrgb.devices.clone()),
            OpenRgbMode::Live => Self::Live(cfg.openrgb_live()),
        }
    }
}

fn run_elevated_openrgb(rx: mpsc::Receiver<Config>, mut hand_off: impl FnMut(&Config), mut serve: impl FnMut(&Config)) {
    let mut last_key: Option<OpenRgbKey> = None;
    let mut pending: Option<Config> = None;
    loop {
        let mut cfg = match pending.take() {
            Some(c) => c,
            None => match rx.recv() {
                Ok(c) => c,
                Err(_) => return,
            },
        };
        let mut saw_change = last_key.as_ref() != Some(&OpenRgbKey::from_config(&cfg));
        while let Ok(next) = rx.try_recv() {
            if last_key.as_ref() != Some(&OpenRgbKey::from_config(&next)) {
                saw_change = true;
            }
            cfg = next;
        }
        if !saw_change {
            continue;
        }
        last_key = Some(OpenRgbKey::from_config(&cfg));
        match cfg.openrgb_mode() {
            OpenRgbMode::Off => {}
            OpenRgbMode::Hardware => hand_off(&cfg),
            OpenRgbMode::Live => {
                serve(&cfg);
                if let Ok(next) = rx.try_recv() {
                    pending = Some(next);
                }
            }
        }
    }
}

fn spawn_elevated_openrgb(initial: Config) -> mpsc::Sender<Config> {
    let (tx, rx) = mpsc::channel();
    let _ = tx.send(initial);
    let _ = thread::Builder::new().name("openrgb-elevated".into()).spawn(move || {
        run_elevated_openrgb(
            rx,
            |cfg| match openrgb::hand_off(cfg) {
                Ok(s) => log::line(&s),
                Err(e) => log::line(&format!("OpenRGB hand-off: {e}")),
            },
            |cfg| match openrgb::serve(cfg) {
                Ok(()) => log::line("OpenRGB's SDK server ended"),
                Err(e) => log::line(&format!("OpenRGB server: {e}")),
            },
        );
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_mode(mode: OpenRgbMode) -> Config {
        let mut cfg = Config::default();
        cfg.openrgb.mode = Some(mode);
        cfg
    }

    #[test]
    fn elevated_openrgb_hot_reloads_without_overlapping() {
        let (tx, rx) = mpsc::channel();
        let events = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let active = Arc::new(AtomicU32::new(0));
        let max_active = Arc::new(AtomicU32::new(0));

        let ev = events.clone();
        let act = active.clone();
        let max = max_active.clone();
        let mut tx_live = Some(tx.clone());
        let worker = thread::spawn(move || {
            let mut live_runs = 0u32;
            run_elevated_openrgb(
                rx,
                |_cfg| {
                    let cur = act.fetch_add(1, Ordering::SeqCst) + 1;
                    max.fetch_max(cur, Ordering::SeqCst);
                    ev.lock().unwrap().push("handoff");
                    act.fetch_sub(1, Ordering::SeqCst);
                },
                |_cfg| {
                    let cur = act.fetch_add(1, Ordering::SeqCst) + 1;
                    max.fetch_max(cur, Ordering::SeqCst);
                    live_runs += 1;
                    ev.lock().unwrap().push("serve-start");
                    if live_runs == 1 {
                        // Queue Off -> Live while the first server is exiting.
                        let sender = tx_live.as_ref().unwrap();
                        sender.send(cfg_mode(OpenRgbMode::Off)).unwrap();
                        sender.send(cfg_mode(OpenRgbMode::Live)).unwrap();
                    } else if live_runs == 2 {
                        // Queue Hardware transition while the second server is exiting, then drop the sender so
                        // `run_elevated_openrgb` exits once it processes Hardware.
                        if let Some(sender) = tx_live.take() {
                            sender.send(cfg_mode(OpenRgbMode::Hardware)).unwrap();
                        }
                    }
                    ev.lock().unwrap().push("serve-end");
                    act.fetch_sub(1, Ordering::SeqCst);
                },
            );
        });

        // Startup Off -> no actions; then Live queues Off -> Live and Hardware without overlapping.
        tx.send(cfg_mode(OpenRgbMode::Off)).unwrap();
        tx.send(cfg_mode(OpenRgbMode::Live)).unwrap();
        drop(tx);
        worker.join().unwrap();

        assert_eq!(max_active.load(Ordering::SeqCst), 1);
        assert_eq!(*events.lock().unwrap(), vec!["serve-start", "serve-end", "serve-start", "serve-end", "handoff"]);
    }

    #[test]
    fn elevated_openrgb_ignores_unrelated_reloads() {
        let (tx, rx) = mpsc::channel();
        let mut handoffs = 0usize;
        let mut serves = 0usize;

        tx.send(cfg_mode(OpenRgbMode::Hardware)).unwrap();
        let mut hw_bright = cfg_mode(OpenRgbMode::Hardware);
        hw_bright.brightness = 0.25;
        tx.send(hw_bright).unwrap();
        tx.send(cfg_mode(OpenRgbMode::Live)).unwrap();
        let mut live_bright = cfg_mode(OpenRgbMode::Live);
        live_bright.brightness = 0.25;
        tx.send(live_bright).unwrap();
        drop(tx);

        run_elevated_openrgb(rx, |_| handoffs += 1, |_| serves += 1);
        assert_eq!((handoffs, serves), (0, 1));

        // Now step one reload at a time so each unrelated reload is checked against last_key.
        let (tx, rx) = mpsc::channel();
        let mut handoffs = 0usize;
        let mut serves = 0usize;
        let worker = thread::spawn(move || {
            run_elevated_openrgb(rx, |_| handoffs += 1, |_| serves += 1);
            (handoffs, serves)
        });
        tx.send(cfg_mode(OpenRgbMode::Hardware)).unwrap();
        thread::sleep(Duration::from_millis(20));
        let mut hw2 = cfg_mode(OpenRgbMode::Hardware);
        hw2.brightness = 0.4;
        tx.send(hw2).unwrap();
        thread::sleep(Duration::from_millis(20));
        tx.send(cfg_mode(OpenRgbMode::Live)).unwrap();
        thread::sleep(Duration::from_millis(20));
        let mut live2 = cfg_mode(OpenRgbMode::Live);
        live2.brightness = 0.4;
        tx.send(live2).unwrap();
        thread::sleep(Duration::from_millis(20));
        tx.send(cfg_mode(OpenRgbMode::Off)).unwrap();
        thread::sleep(Duration::from_millis(20));
        tx.send(cfg_mode(OpenRgbMode::Live)).unwrap();
        drop(tx);

        assert_eq!(worker.join().unwrap(), (1, 2));
    }
}
