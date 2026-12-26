//! uncoil desktop GUI. The window is a thin view over `uncoil-core`: it edits the shared config (which
//! the daemon hot-reloads), previews the effect with the exact engine code, and reads the daemon's status.
//! A tray icon switches the effect, and a background thread sends battery notifications (tray.rs, battery.rs);
//! the app's own preferences live in settings.rs.

// No console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod battery;
mod settings;
mod tray;

use serde::Serialize;
use settings::AppSettings;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use uncoil_core::config::{Config, Status};
use uncoil_core::device::{self, DeviceDef, Kind};
use uncoil_core::effect::Press;
use uncoil_core::ipc::{self, Client, Command, OpenRgbDeviceStatus};
use uncoil_core::layout::{self, Desk, PlacedDevice, Placement};

/// The daemon rewrites status.json continuously; older than this means it is not running.
const STATUS_STALE_S: u64 = 10;

/// The same devices the daemon loads: built-ins plus the user's device folder (tests: built-ins only).
fn defs() -> &'static [DeviceDef] {
    static DEFS: OnceLock<Vec<DeviceDef>> = OnceLock::new();
    DEFS.get_or_init(|| if cfg!(test) { device::builtin() } else { device::load_installed().0 })
}

/// The desk the daemon renders: the `connected` devices (ids from the daemon's `devices`), at their
/// saved `config.desk` place or auto-placed next to their kind, and the live OpenRGB devices the daemon
/// drives (`external`: `status.openrgb.devices`, whose zones give their LEDs).
fn desk(config: &Config, connected: &[String], external: &[OpenRgbDeviceStatus]) -> Desk {
    let external: Vec<DeviceDef> = external.iter().filter(|d| layout::is_external(&d.id)).map(|d| d.def()).collect();
    Desk::new(defs().iter().chain(&external), &config.desk, |id| connected.iter().any(|c| c == id))
}

/// A placed device plus its kind, so the preview can draw a mat differently from a mouse, and where it sits
/// (`at`: its origin as `config.desk` places it), so dragging it on the desk can write its new place.
#[derive(Serialize)]
struct DeskDevice {
    kind: Kind,
    at: Placement,
    #[serde(flatten)]
    placed: PlacedDevice,
}

/// config.json as the window last loaded or saved it, so a save never overwrites a change made outside the
/// window (a hand edit, the CLI, the tray). `None` until the window first loads it.
#[derive(Default)]
struct ConfigSeen(Mutex<Option<Option<String>>>);

fn config_text() -> Option<String> {
    std::fs::read_to_string(Config::path()).ok()
}

/// The config, or why it can't be used: a config.json that doesn't parse is reported, not replaced with
/// defaults the next save would write over the user's file.
#[tauri::command]
fn get_config(seen: tauri::State<ConfigSeen>) -> Result<Config, String> {
    let text = config_text();
    let (config, problem) = Config::load_reporting();
    if let Some(p) = problem {
        return Err(format!("{p}. Fix the file (or delete it to start over), then reopen the window."));
    }
    if let Ok(mut s) = seen.0.lock() {
        *s = Some(text);
    }
    Ok(config)
}

#[derive(Default)]
struct CloseTracker {
    closing: bool,
    acked: bool,
    exit_app: bool,
    allow_exit: bool,
    epoch: u64,
}

#[derive(Default)]
struct CloseState(Mutex<CloseTracker>);

fn request_close_or_quit<R: tauri::Runtime>(app: &tauri::AppHandle<R>, exit_app: bool) {
    use tauri::{Emitter, Manager};
    let Some(window) = app.get_webview_window("main") else {
        if exit_app {
            let state = app.state::<CloseState>();
            if let Ok(mut s) = state.0.lock() {
                s.allow_exit = true;
            }
            app.exit(0);
        }
        return;
    };
    let mut show_existing = false;
    let epoch = {
        let state = app.state::<CloseState>();
        let Ok(mut s) = state.0.lock() else { return };
        if s.closing {
            if !s.exit_app && exit_app {
                s.exit_app = true;
                s.acked = false;
                s.epoch = s.epoch.wrapping_add(1);
                s.epoch
            } else {
                show_existing = exit_app && s.exit_app;
                drop(s);
                if show_existing {
                    tray::open_window(app);
                }
                return;
            }
        } else {
            s.closing = true;
            s.acked = false;
            s.exit_app = exit_app;
            s.epoch = s.epoch.wrapping_add(1);
            s.epoch
        }
    };
    let _ = show_existing;
    if window.emit("flush-save", ()).is_err() {
        if exit_app {
            let state = app.state::<CloseState>();
            if let Ok(mut s) = state.0.lock() {
                s.allow_exit = true;
            };
        }
        let _ = window.destroy();
        if exit_app {
            app.exit(0);
        }
        return;
    }
    let app_handle = app.clone();
    let win = window.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let (destroy_now, exit_now) = app_handle
            .state::<CloseState>()
            .0
            .lock()
            .map(|mut s| {
                // Once the frontend acknowledges flush-save, let finish_close decide so slow saves are never discarded.
                let unacked = s.closing && s.epoch == epoch && !s.acked;
                let exit_now = unacked && s.exit_app;
                if exit_now {
                    s.allow_exit = true;
                }
                (unacked, exit_now)
            })
            .unwrap_or((false, false));
        if destroy_now {
            let _ = win.destroy();
            if exit_now {
                app_handle.exit(0);
            }
        }
    });
}

/// Request a graceful app quit from the tray, running the same `flush-save` handshake as closing the window.
pub fn request_quit<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    request_close_or_quit(app, true);
}

#[tauri::command]
fn ack_close(close: tauri::State<CloseState>) {
    if let Ok(mut s) = close.0.lock() {
        s.acked = true;
    }
}

#[tauri::command]
fn finish_close(window: tauri::WebviewWindow, close: tauri::State<CloseState>, allow: Option<bool>) {
    use tauri::Manager;
    let (should_exit, was_quit) = {
        let Ok(mut s) = close.0.lock() else { return };
        s.acked = true;
        let was_quit = s.exit_app;
        if allow == Some(false) {
            s.closing = false;
            s.exit_app = false;
            (false, was_quit)
        } else {
            s.closing = true;
            s.exit_app = false;
            s.allow_exit = true;
            (was_quit, was_quit)
        }
    };
    if allow == Some(false) {
        if was_quit {
            tray::open_window(window.app_handle());
        }
        return;
    }
    let app = window.app_handle().clone();
    let _ = window.destroy();
    if should_exit {
        app.exit(0);
    }
}

#[tauri::command]
fn save_config(
    app: tauri::AppHandle,
    seen: tauri::State<ConfigSeen>,
    config: Config,
    force: Option<bool>,
) -> Result<(), String> {
    use tauri::Manager;
    let mut seen = seen.0.lock().map_err(|_| "settings are locked; try again".to_string())?;
    let now = config_text();
    if force != Some(true) && seen.as_ref().is_some_and(|s| *s != now) {
        return Err("config.json was changed outside the app. Keep your changes or reload the file.".into());
    }
    config.validate_finite().map_err(|e| format!("invalid config: {e}"))?;
    // The tray remembers the effect and non-zero brightness being left, so its menu can restore them.
    let old = Config::load_reporting().0;
    let tray_state = app.state::<tray::TrayState>();
    if tray::kind_of(&old.effect) != tray::kind_of(&config.effect) {
        tray_state.remember(&old.effect);
    }
    tray_state.remember_brightness(old.brightness);
    config.save().map_err(|e| format!("could not save {}: {e}", Config::path().display()))?;
    *seen = Some(config_text());
    drop(seen);
    tray::refresh(&app);
    Ok(())
}

/// App-wide state the tray, the window and the battery thread share.
pub struct AppState {
    pub settings: Mutex<AppSettings>,
}

#[tauri::command]
fn get_app_settings(state: tauri::State<AppState>) -> AppSettings {
    state.settings.lock().map(|s| s.clone()).unwrap_or_default()
}

fn tauri_theme(theme: settings::Theme) -> Option<tauri::Theme> {
    match theme {
        settings::Theme::System => None,
        settings::Theme::Light => Some(tauri::Theme::Light),
        settings::Theme::Dark => Some(tauri::Theme::Dark),
    }
}

/// Save the app's preferences, and add or remove the start-at-login entry to match.
#[tauri::command]
fn save_app_settings(
    app: tauri::AppHandle,
    state: tauri::State<AppState>,
    settings: AppSettings,
) -> Result<(), String> {
    use tauri::Manager;
    use tauri_plugin_autostart::ManagerExt;
    let settings = settings.sanitized();
    // the entry first, so app.json never claims a start-at-login entry that isn't there
    let autostart = app.autolaunch();
    if autostart.is_enabled().ok() != Some(settings.start_in_tray) {
        let r = if settings.start_in_tray { autostart.enable() } else { autostart.disable() };
        r.map_err(|e| format!("could not change the start-at-login entry: {e}"))?;
    }
    settings.save().map_err(|e| format!("could not save {}: {e}", AppSettings::path().display()))?;
    let theme = settings.theme;
    if let Ok(mut s) = state.settings.lock() {
        *s = settings;
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_theme(tauri_theme(theme));
    }
    Ok(())
}

/// `connected` (optional): ids of connected devices; only connected devices and live external OpenRGB
/// devices appear on the desk.
/// `external` (optional): `status.openrgb.devices`, so the PC's OpenRGB devices join it too.
#[tauri::command]
fn get_desk(
    config: Config,
    connected: Option<Vec<String>>,
    external: Option<Vec<OpenRgbDeviceStatus>>,
) -> Vec<DeskDevice> {
    let desk = desk(&config, &connected.unwrap_or_default(), &external.unwrap_or_default());
    let at = |id: &str| desk.placement_of(id).unwrap_or(Placement { x: 0.0, y: 0.0 });
    desk.devices
        .iter()
        .map(|(kind, placed)| DeskDevice { kind: *kind, at: at(&placed.id), placed: placed.clone() })
        .collect()
}

/// Hex colour of every shape of every device (same order as `get_desk`) at time `t`, computed by the
/// same effect code the daemon runs. `presses` simulate key presses (desk position + time on the same clock
/// as `t`) for reactive and ripple; `audio` simulates the audio level 0..1 for the audio meter.
#[tauri::command]
fn preview_frame(
    config: Config,
    t: f32,
    presses: Option<Vec<Press>>,
    audio: Option<f32>,
    connected: Option<Vec<String>>,
    external: Option<Vec<OpenRgbDeviceStatus>>,
) -> Vec<Vec<String>> {
    let desk = desk(&config, &connected.unwrap_or_default(), &external.unwrap_or_default());
    let presses = presses.unwrap_or_default();
    let frame =
        config.effect.at_with(t, config.saturation, config.brightness, &desk.inputs(&presses, audio.unwrap_or(0.0)));
    desk.devices
        .iter()
        .map(|(_, dev)| dev.shapes.iter().map(|s| frame.color_led(&dev.id, &s.name, s.x, s.y).to_hex()).collect())
        .collect()
}

fn read_status() -> Option<Status> {
    let text = std::fs::read_to_string(Status::path()).ok()?;
    let status: Status = serde_json::from_str(&text).ok()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    (now.saturating_sub(status.updated_unix) <= STATUS_STALE_S).then_some(status)
}

/// True when the daemon's status file exists and is fresh.
pub fn status_running() -> bool {
    read_status().is_some()
}

#[tauri::command]
fn get_status(app: tauri::AppHandle) -> Option<Status> {
    let status = read_status();
    tray::sync_engine_status(&app, status.is_some());
    status
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct EngineLog {
    exists: bool,
    lines: Vec<String>,
    truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EngineAction {
    Start,
    Restart,
}

fn validate_engine_action(action: &str) -> Result<EngineAction, String> {
    match action {
        "start" => Ok(EngineAction::Start),
        "restart" => Ok(EngineAction::Restart),
        _ => Err("Invalid engine action. Only \"start\" or \"restart\" is allowed.".into()),
    }
}

fn is_home_boundary_prev(s: &str, byte_idx: usize) -> bool {
    byte_idx == 0 || s[..byte_idx].chars().next_back().is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'))
}

fn is_home_boundary_next(s: &str, byte_idx: usize) -> bool {
    match s[byte_idx..].chars().next() {
        None | Some('/') | Some('\\') => true,
        Some(c) => !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')),
    }
}

fn is_generic_name_stop_for(c: char, open_quote: Option<char>) -> bool {
    c == '/'
        || c == '\\'
        || c.is_whitespace()
        || matches!(c, '"' | ',' | ';' | ')' | ']' | '}')
        || (c == '\'' && open_quote == Some('\''))
}

fn is_extended_name_disallowed_for(c: char, open_quote: Option<char>) -> bool {
    is_generic_name_stop_for(c, open_quote) || matches!(c, '(' | '[' | '{' | ':' | '=' | '<' | '>' | '|')
}

fn is_standard_home_root(cand: &str) -> bool {
    let bytes = cand.as_bytes();
    let rest = if cand.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("/users/")) {
        &cand[7..]
    } else if cand.get(..6).is_some_and(|s| s.eq_ignore_ascii_case("/home/")) {
        &cand[6..]
    } else if bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(1) == Some(&b':')
        && matches!(bytes.get(2), Some(b'\\') | Some(b'/'))
        && cand.get(3..8).is_some_and(|s| s.eq_ignore_ascii_case("users"))
        && matches!(bytes.get(8), Some(b'\\') | Some(b'/'))
    {
        &cand[9..]
    } else {
        return false;
    };
    !rest.is_empty() && !rest.contains(['/', '\\'])
}

fn scan_extended_home_name(
    s: &str,
    name_start: usize,
    from: usize,
    is_windows: bool,
    open_quote: Option<char>,
) -> Option<usize> {
    let mut peek = from;
    let mut last_was_space = false;
    while peek < s.len() && peek - name_start <= 64 {
        let ch = s[peek..].chars().next().expect("valid char boundary");
        if ch == ' ' {
            last_was_space = true;
            peek += 1;
            continue;
        }
        let is_sep = ch == '/' || (is_windows && ch == '\\');
        let is_close_quote = open_quote.is_some_and(|q| ch == q);
        if (is_sep || is_close_quote) && !last_was_space {
            return Some(peek);
        }
        if is_extended_name_disallowed_for(ch, open_quote) {
            break;
        }
        last_was_space = false;
        peek += ch.len_utf8();
    }
    None
}

fn match_repeated_sep(s: &str, idx: usize, allow_backslash: bool) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut end = idx;
    while let Some(&b) = bytes.get(end) {
        if b == b'/' || (allow_backslash && b == b'\\') {
            end += 1;
        } else {
            break;
        }
    }
    (end > idx).then_some(end)
}

fn sanitize_log_text_with_homes(input: &str, homes: &[&str]) -> String {
    let mut candidates: Vec<String> = Vec::new();
    for raw in homes {
        let trimmed = raw.trim_end_matches(['/', '\\']);
        if trimmed.len() <= 1 {
            continue;
        }
        // Skip bare Windows drive roots like "C:".
        if trimmed.len() == 2 && trimmed.as_bytes()[0].is_ascii_alphabetic() && trimmed.as_bytes()[1] == b':' {
            continue;
        }
        candidates.push(trimmed.to_string());
        let flipped: String = trimmed
            .chars()
            .map(|c| {
                if c == '\\' {
                    '/'
                } else if c == '/' {
                    '\\'
                } else {
                    c
                }
            })
            .collect();
        if flipped != trimmed {
            candidates.push(flipped);
        }
    }
    candidates.sort_by_key(|a| std::cmp::Reverse(a.len()));
    candidates.dedup();

    // Pass 1: redact explicit HOME / USERPROFILE prefixes (handles usernames containing spaces).
    let mut stage = String::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let mut matched = false;
        let prev_ch = if i == 0 { None } else { input[..i].chars().next_back() };
        let open_quote = match prev_ch {
            Some('"') => Some('"'),
            Some('\'') => Some('\''),
            _ => None,
        };
        if is_home_boundary_prev(input, i) {
            for cand in &candidates {
                let end = i + cand.len();
                let is_windows = cand.contains('\\') || cand.as_bytes().get(1) == Some(&b':');
                let continues_spaced_name = is_standard_home_root(cand)
                    && input.as_bytes().get(end) == Some(&b' ')
                    && scan_extended_home_name(input, end, end, is_windows, open_quote).is_some();
                if input.get(i..end).is_some_and(|slice| slice.eq_ignore_ascii_case(cand))
                    && is_home_boundary_next(input, end)
                    && !continues_spaced_name
                {
                    let next_byte = input.as_bytes().get(end).copied();
                    if matches!(next_byte, Some(b'/') | Some(b'\\')) {
                        stage.push_str("~/");
                        i = end + 1;
                    } else {
                        stage.push('~');
                        i = end;
                    }
                    matched = true;
                    break;
                }
            }
        }
        if !matched {
            let ch = input[i..].chars().next().expect("valid char boundary");
            stage.push(ch);
            i += ch.len_utf8();
        }
    }

    // Pass 2: redact generic macOS, Linux, and Windows user home directories.
    let mut out = String::with_capacity(stage.len());
    let bytes = stage.as_bytes();
    let mut j = 0;
    while j < stage.len() {
        let prev_ch = if j == 0 { None } else { stage[..j].chars().next_back() };
        let prev_ok = prev_ch.is_none_or(|c| !c.is_ascii_alphanumeric());
        let prefix = if prev_ok {
            if bytes.get(j).is_some_and(u8::is_ascii_alphabetic) && bytes.get(j + 1) == Some(&b':') {
                if let Some(after_s1) = match_repeated_sep(&stage, j + 2, true) {
                    if stage.get(after_s1..after_s1 + 5).is_some_and(|s| s.eq_ignore_ascii_case("users")) {
                        match_repeated_sep(&stage, after_s1 + 5, true).map(|end| (end - j, true))
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else if let Some(after_s1) = match_repeated_sep(&stage, j, false) {
                if stage.get(after_s1..after_s1 + 5).is_some_and(|s| s.eq_ignore_ascii_case("users")) {
                    match_repeated_sep(&stage, after_s1 + 5, false).map(|end| (end - j, false))
                } else if stage.get(after_s1..after_s1 + 4).is_some_and(|s| s.eq_ignore_ascii_case("home")) {
                    match_repeated_sep(&stage, after_s1 + 4, false).map(|end| (end - j, false))
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        if let Some((plen, is_windows)) = prefix {
            let open_quote = match prev_ch {
                Some('"') => Some('"'),
                Some('\'') => Some('\''),
                _ => None,
            };
            let name_start = j + plen;
            let mut name_end = name_start;
            while name_end < stage.len() {
                let ch = stage[name_end..].chars().next().expect("valid char boundary");
                if is_generic_name_stop_for(ch, open_quote) {
                    break;
                }
                name_end += ch.len_utf8();
            }
            if name_end > name_start && bytes.get(name_end) == Some(&b' ') {
                if let Some(ext_end) = scan_extended_home_name(&stage, name_start, name_end, is_windows, open_quote) {
                    name_end = ext_end;
                }
            }
            if name_end > name_start {
                if let Some(sep_end) = match_repeated_sep(&stage, name_end, is_windows) {
                    out.push_str("~/");
                    j = sep_end;
                } else {
                    out.push('~');
                    j = name_end;
                }
                continue;
            }
        }

        let ch = stage[j..].chars().next().expect("valid char boundary");
        out.push(ch);
        j += ch.len_utf8();
    }
    out
}

fn sanitize_log_text(input: &str) -> String {
    let home = std::env::var("HOME").ok();
    let userprofile = std::env::var("USERPROFILE").ok();
    let mut homes: Vec<&str> = Vec::new();
    if let Some(h) = home.as_deref() {
        homes.push(h);
    }
    if let Some(u) = userprofile.as_deref() {
        homes.push(u);
    }
    sanitize_log_text_with_homes(input, &homes)
}

#[tauri::command]
fn open_config_dir(app: tauri::AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let dir = Config::dir();
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("could not prepare config folder: {}", sanitize_log_text(&e.to_string())))?;
    app.opener()
        .open_path(dir.to_string_lossy().into_owned(), None::<&str>)
        .map_err(|e| format!("could not open config folder: {}", sanitize_log_text(&e.to_string())))
}

const MAX_LOG_READ_BYTES: u64 = 512 * 1024;

#[tauri::command]
fn read_engine_log(max_lines: Option<usize>) -> Result<EngineLog, String> {
    use std::io::{Read, Seek, SeekFrom};
    let limit = max_lines.unwrap_or(200).clamp(1, 500);
    let path = Config::state_dir().join("uncoild.log");
    let mut file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(EngineLog { exists: false, lines: Vec::new(), truncated: false });
        }
        Err(e) => return Err(format!("could not read engine log: {}", sanitize_log_text(&e.to_string()))),
    };
    let len = file
        .metadata()
        .map_err(|e| format!("could not inspect engine log: {}", sanitize_log_text(&e.to_string())))?
        .len();
    let truncated_bytes = len > MAX_LOG_READ_BYTES;
    if truncated_bytes {
        file.seek(SeekFrom::Start(len - MAX_LOG_READ_BYTES))
            .map_err(|e| format!("could not read engine log: {}", sanitize_log_text(&e.to_string())))?;
    }
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)
        .map_err(|e| format!("could not read engine log: {}", sanitize_log_text(&e.to_string())))?;
    let text = String::from_utf8_lossy(&buf);
    let all_lines: Vec<&str> = if truncated_bytes { text.lines().skip(1).collect() } else { text.lines().collect() };
    let truncated = truncated_bytes || all_lines.len() > limit;
    let start = all_lines.len().saturating_sub(limit);
    let lines = all_lines[start..].iter().map(|line| sanitize_log_text(line)).collect();
    Ok(EngineLog { exists: true, lines, truncated })
}

#[cfg(target_os = "macos")]
fn run_engine_control(action: EngineAction) -> Result<(), String> {
    const LAUNCHAGENT_LABEL: &str = "io.github.justinthevoid.uncoil.daemon";
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| "Could not determine your home folder to locate the LaunchAgent.".to_string())?;
    let plist = home.join("Library").join("LaunchAgents").join(format!("{LAUNCHAGENT_LABEL}.plist"));
    if !plist.is_file() {
        return Err("The uncoil LaunchAgent is not installed. Run scripts/install-launchagent.sh first.".into());
    }
    let id_out = std::process::Command::new("/usr/bin/id")
        .arg("-u")
        .output()
        .map_err(|e| format!("Could not determine user id: {}", sanitize_log_text(&e.to_string())))?;
    if !id_out.status.success() {
        return Err("Could not determine user id for launchctl.".into());
    }
    let uid = String::from_utf8_lossy(&id_out.stdout).trim().to_string();
    if uid.is_empty() || !uid.chars().all(|c| c.is_ascii_digit()) {
        return Err("Could not determine a valid numeric user id for launchctl.".into());
    }
    let domain = format!("gui/{uid}");
    let service = format!("{domain}/{LAUNCHAGENT_LABEL}");
    let loaded = std::process::Command::new("/bin/launchctl")
        .args(["print", &service])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    let out = if loaded {
        let args: &[&str] = match action {
            EngineAction::Restart => &["kickstart", "-k", &service],
            EngineAction::Start => &["kickstart", &service],
        };
        std::process::Command::new("/bin/launchctl").args(args).output()
    } else {
        let plist_str = plist.to_string_lossy().into_owned();
        std::process::Command::new("/bin/launchctl").args(["bootstrap", &domain, &plist_str]).output()
    }
    .map_err(|e| format!("Could not run launchctl: {}", sanitize_log_text(&e.to_string())))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let detail = if !stderr.trim().is_empty() { stderr.trim() } else { stdout.trim() };
        let msg = if detail.is_empty() {
            format!("launchctl exited with status {}.", out.status)
        } else {
            format!("launchctl failed: {}", sanitize_log_text(detail))
        };
        return Err(msg);
    }
    Ok(())
}

#[cfg(windows)]
fn run_engine_control(action: EngineAction) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let schtasks =
        |args: &[&str]| std::process::Command::new("schtasks.exe").args(args).creation_flags(CREATE_NO_WINDOW).output();
    if action == EngineAction::Restart {
        // Ignore errors such as the task not currently running.
        let _ = schtasks(&["/End", "/TN", "uncoil"]);
    }
    let out = schtasks(&["/Run", "/TN", "uncoil"])
        .map_err(|e| format!("Could not run schtasks.exe: {}", sanitize_log_text(&e.to_string())))?;
    if !out.status.success() {
        let installed = schtasks(&["/Query", "/TN", "uncoil"]).map(|o| o.status.success()).unwrap_or(false);
        if !installed {
            return Err("The uncoil scheduled task is not installed. Run scripts\\install-task.ps1 first.".into());
        }
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let detail = if !stderr.trim().is_empty() { stderr.trim() } else { stdout.trim() };
        let msg = if detail.is_empty() {
            format!("schtasks.exe exited with status {}.", out.status)
        } else {
            format!("Could not start scheduled task: {}", sanitize_log_text(detail))
        };
        return Err(msg);
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn run_engine_control(action: EngineAction) -> Result<(), String> {
    let _ = action;
    Err("Starting or restarting the engine from the app is only supported on Windows and macOS.".into())
}

#[tauri::command]
async fn control_engine(action: String) -> Result<(), String> {
    let action = validate_engine_action(&action)?;
    tauri::async_runtime::spawn_blocking(move || run_engine_control(action))
        .await
        .map_err(|e| format!("engine action failed: {}", sanitize_log_text(&e.to_string())))?
}

#[tauri::command]
fn get_battery_readings(cache: tauri::State<battery::BatteryCache>) -> Vec<battery::BatteryReading> {
    cache.list()
}

/// A failed `daemon` call, as the UI gets it: plain words, the daemon's code if it gave one
/// (`check_failed`, `left_click_guard`, `not_supported`), and whether uncoild could not be reached at all.
#[derive(Debug, Serialize, PartialEq)]
struct DaemonFailure {
    message: String,
    code: Option<&'static str>,
    unreachable: bool,
}

impl DaemonFailure {
    fn new(e: anyhow::Error, unreachable: bool) -> DaemonFailure {
        let code = e.downcast_ref::<ipc::CodedError>().map(|c| c.code);
        DaemonFailure { message: format!("{e:#}"), code, unreachable }
    }
}

/// The control pipe / socket: `UNCOIL_PIPE` points the app at another daemon, e.g. `uncoild --fake` while developing.
pub fn pipe_name() -> String {
    std::env::var("UNCOIL_PIPE").unwrap_or_else(|_| ipc::default_pipe_name())
}

/// Forward one typed command to uncoild's control pipe (the same surface the `uncoil` CLI uses).
/// `UNCOIL_PIPE` points the app at another daemon, e.g. `uncoild --fake` while developing.
#[tauri::command]
async fn daemon(
    device: Option<String>,
    cmd: String,
    args: Option<serde_json::Value>,
) -> Result<serde_json::Value, DaemonFailure> {
    tauri::async_runtime::spawn_blocking(move || {
        let args = args.map(|a| a.to_string());
        let command = Command::from_parts(&cmd, args.as_deref()).map_err(|e| DaemonFailure::new(e, false))?;
        let mut client = Client::connect_to(&pipe_name()).map_err(|e| DaemonFailure::new(e, true))?;
        let response = client.call(device.as_deref(), &command).map_err(|e| DaemonFailure::new(e, true))?;
        response.into_result::<serde_json::Value>().map_err(|e| DaemonFailure::new(e, false))
    })
    .await
    .map_err(|e| DaemonFailure::new(e.into(), false))?
}

/// Show the window, sized to its monitor the first time (it may start hidden in the tray).
pub fn show_window<R: tauri::Runtime>(window: &tauri::WebviewWindow<R>) {
    static SIZED: AtomicBool = AtomicBool::new(false);
    if SIZED.swap(true, Ordering::Relaxed) {
        let _ = window.show();
    } else {
        size_to_monitor(window);
    }
}

/// Target logical window size for a monitor of `(screen_w, screen_h)` logical pixels:
/// at least 1280x800 when the monitor fits, scaling up to 56.25% x 62.5% (1440x900 on 1440p)
/// and capped at 1600x1000, while respecting the 1024x680 minimum and leaving taskbar/menu room.
fn window_size_for_screen(screen_w: f64, screen_h: f64) -> (f64, f64) {
    let width = (screen_w * 0.5625).max(1280.0).clamp(1024.0, 1600.0).min(screen_w);
    let max_h = (screen_h - 48.0).max(680.0).min(screen_h);
    let height = (screen_h * 0.625).max(800.0).clamp(680.0, 1000.0).min(max_h);
    (width.round(), height.round())
}

/// Size the window to the monitor it opens on (at least 1280x800 when it fits, 1440x900 on a
/// 2560x1440 screen, capped at 1600x1000), then centre and show it. The window starts hidden so
/// it never flashes at the config's fallback size.
fn size_to_monitor<R: tauri::Runtime>(window: &tauri::WebviewWindow<R>) {
    if let Ok(Some(monitor)) = window.current_monitor() {
        let scale = monitor.scale_factor();
        let screen = monitor.size().to_logical::<f64>(scale);
        let (width, height) = window_size_for_screen(screen.width, screen.height);
        let _ = window.set_size(tauri::LogicalSize::new(width, height));
        let _ = window.center();
    }
    let _ = window.show();
}

/// Build a macOS app menu whose Quit item (`Cmd+Q`) routes through `request_quit` so the
/// `flush-save` handshake runs instead of Tauri's default `PredefinedMenuItem::quit` (`terminate:`).
#[cfg(target_os = "macos")]
fn install_macos_menu(app: &tauri::AppHandle) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
    let app_quit = MenuItem::with_id(app, "app-quit", "Quit uncoil", true, Some("CmdOrCtrl+Q"))?;
    let app_menu = Submenu::with_items(
        app,
        "uncoil",
        true,
        &[
            &PredefinedMenuItem::about(app, None, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::services(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, None)?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::show_all(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &app_quit,
        ],
    )?;
    let edit_menu = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?;
    let view_menu = Submenu::with_items(app, "View", true, &[&PredefinedMenuItem::fullscreen(app, None)?])?;
    let window_menu = Submenu::with_items(
        app,
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(app, None)?,
            &PredefinedMenuItem::maximize(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::close_window(app, None)?,
        ],
    )?;
    let menu = Menu::with_items(app, &[&app_menu, &edit_menu, &view_menu, &window_menu])?;
    app.set_menu(menu)?;
    Ok(())
}

/// The start-with-Windows entry launches the app with this, to start hidden in the tray.
const TRAY_ARG: &str = "--tray";

fn main() {
    tauri::Builder::default()
        // First, so a second launch (e.g. the start-menu entry while autostart already runs it in the tray)
        // shows the running window instead of starting another copy.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| tray::open_window(app)))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec![TRAY_ARG])))
        .manage(AppState { settings: Mutex::new(AppSettings::load()) })
        .manage(battery::BatteryCache::default())
        .manage(tray::TrayState::default())
        .manage(ConfigSeen::default())
        .manage(CloseState::default())
        .setup(|app| {
            use tauri::Manager;
            #[cfg(target_os = "macos")]
            install_macos_menu(app.handle())?;
            tray::create(app.handle())?;
            battery::spawn(app.handle().clone());
            let theme = app.state::<AppState>().settings.lock().map(|s| s.theme).unwrap_or_default();
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_theme(tauri_theme(theme));
                if !std::env::args().any(|a| a == TRAY_ARG) {
                    show_window(&window);
                }
            }
            Ok(())
        })
        .on_menu_event(|app, event| {
            if event.id().as_ref() == "app-quit" {
                request_quit(app);
            }
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                use tauri::Manager;
                let hide = window.app_handle().state::<AppState>().settings.lock().is_ok_and(|s| s.hide_on_close());
                api.prevent_close();
                if hide {
                    let _ = window.hide();
                    return;
                }
                request_close_or_quit(window.app_handle(), false);
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_config,
            save_config,
            get_desk,
            preview_frame,
            get_status,
            get_battery_readings,
            daemon,
            get_app_settings,
            save_app_settings,
            open_config_dir,
            read_engine_log,
            control_engine,
            ack_close,
            finish_close
        ])
        .build(tauri::generate_context!())
        .expect("error while building uncoil")
        .run(|app, event| match event {
            tauri::RunEvent::ExitRequested { api, .. } => {
                use tauri::Manager;
                let allow_now = app.state::<CloseState>().0.lock().map(|s| s.allow_exit).unwrap_or(true);
                if !allow_now && app.get_webview_window("main").is_some() {
                    api.prevent_exit();
                    request_close_or_quit(app, true);
                }
            }
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { has_visible_windows: false, .. } => {
                tray::open_window(app);
            }
            _ => {}
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference_connected() -> Option<Vec<String>> {
        Some(vec![
            "razer-blackwidow-v4-pro-75".into(),
            "razer-basilisk-v3-pro".into(),
            "razer-goliathus-chroma-extended".into(),
        ])
    }

    /// The browser-only mock (`src/lib/mock/desk.json`, used by `bun run dev` outside Tauri) must match the
    /// real default desk. Regenerate with `UNCOIL_UPDATE_MOCK=1 cargo test -p uncoil-gui`.
    #[test]
    fn mock_desk_matches_default_desk() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/lib/mock/desk.json");
        let real =
            serde_json::to_string_pretty(&get_desk(Config::default(), reference_connected(), None)).unwrap() + "\n";
        if std::env::var_os("UNCOIL_UPDATE_MOCK").is_some() {
            std::fs::write(&path, &real).unwrap();
        }
        let mock = std::fs::read_to_string(&path).unwrap_or_default().replace("\r\n", "\n");
        assert!(mock == real, "{} is stale; rerun with UNCOIL_UPDATE_MOCK=1", path.display());
    }

    #[test]
    fn window_size_fits_common_monitors() {
        assert_eq!(window_size_for_screen(1920.0, 1080.0), (1280.0, 800.0));
        assert_eq!(window_size_for_screen(2560.0, 1440.0), (1440.0, 900.0));
        assert_eq!(window_size_for_screen(1440.0, 900.0), (1280.0, 800.0));
        assert_eq!(window_size_for_screen(1024.0, 720.0), (1024.0, 680.0));
        assert_eq!(window_size_for_screen(3840.0, 2160.0), (1600.0, 1000.0));
    }

    #[test]
    fn disconnected_desk_is_empty() {
        assert!(get_desk(Config::default(), None, None).is_empty());
        assert!(preview_frame(Config::default(), 0.0, None, None, None, None).is_empty());
    }

    /// End to end through the control pipe. Needs `uncoild --fake` (built with `--features fake`) running:
    /// `UNCOIL_PIPE=\\.\pipe\uncoil-fake cargo test -p uncoil-gui -- --ignored`
    #[test]
    #[ignore]
    fn daemon_bridge_against_fake_daemon() {
        let run = |device: Option<&str>, cmd: &str, args: Option<serde_json::Value>| {
            tauri::async_runtime::block_on(daemon(device.map(String::from), cmd.into(), args))
        };
        let devices = run(None, "devices", None).unwrap();
        assert!(devices.as_array().is_some_and(|d| !d.is_empty()), "{devices}");
        let key =
            run(Some("blackwidow"), "keymap.get", Some(serde_json::json!({ "key": "P", "layer": "fn" }))).unwrap();
        assert_eq!(key["name"], "P");
        let refused =
            run(Some("blackwidow"), "keymap.set", Some(serde_json::json!({ "key": "P", "function": "key F5" })));
        assert!(refused.unwrap_err().message.contains("write=true"), "onboard writes need write=true");
        let guard = run(
            Some("basilisk"),
            "keymap.set",
            Some(serde_json::json!({ "key": "LEFT_CLICK", "function": "button 2", "write": true })),
        );
        assert_eq!(guard.unwrap_err().code, Some(ipc::codes::LEFT_CLICK_GUARD));
        assert!(!run(None, "no.such.command", None).unwrap_err().unreachable);
    }

    #[test]
    fn failures_keep_their_code() {
        let e = DaemonFailure::new(ipc::coded(ipc::codes::LEFT_CLICK_GUARD, "This would leave no button."), false);
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"message":"This would leave no button.","code":"left_click_guard","unreachable":false}"#
        );
        let e = DaemonFailure::new(anyhow::anyhow!("cannot reach uncoild"), true);
        assert_eq!(e, DaemonFailure { message: "cannot reach uncoild".into(), code: None, unreachable: true });
    }

    #[test]
    fn connected_experimental_devices_join_the_desk() {
        // any experimental device with a layout from devices/experimental/
        let extra = defs()
            .iter()
            .find(|d| d.is_experimental() && d.lit().is_some())
            .expect("devices/experimental/ has a device with a layout");
        let base_ids = reference_connected().unwrap();
        let base = get_desk(Config::default(), Some(base_ids.clone()), None);
        assert!(!base.iter().any(|d| d.placed.id == extra.id));
        let mut with_ids = base_ids;
        with_ids.push(extra.id.clone());
        let with = get_desk(Config::default(), Some(with_ids), None);
        assert_eq!(with.len(), base.len() + 1);
        for (a, b) in base.iter().zip(with.iter().filter(|d| d.placed.id != extra.id)) {
            assert_eq!((a.placed.x, a.placed.y), (b.placed.x, b.placed.y), "{} moved", a.placed.id);
        }
    }

    #[test]
    fn openrgb_devices_from_status_join_the_desk() {
        use uncoil_core::layout::{ExternalZone, ZoneKind};
        let ram = OpenRgbDeviceStatus {
            id: "openrgb:corsair-vengeance-pro-rgb".into(),
            name: "Corsair Vengeance Pro RGB".into(),
            leds: 10,
            zones: vec![ExternalZone { name: "DRAM".into(), kind: ZoneKind::Linear, leds: 10, matrix: None }],
        };
        let not_external = OpenRgbDeviceStatus { id: "razer-blackwidow-v4-pro-75".into(), ..ram.clone() };
        let base = get_desk(Config::default(), reference_connected(), None);
        let with = get_desk(Config::default(), reference_connected(), Some(vec![ram.clone(), not_external.clone()]));
        assert_eq!(with.len(), base.len() + 1, "only openrgb: ids are added");
        let dev = with.iter().find(|d| d.placed.id == ram.id).unwrap();
        assert_eq!((dev.kind, dev.placed.shapes.len()), (Kind::Other, 10));
        let config = with_effect(r#"{"kind":"static","color":[255,0,0]}"#);
        let frame = preview_frame(config, 0.0, None, None, reference_connected(), Some(vec![ram, not_external]));
        assert_eq!(frame.len(), with.len());
        assert_eq!(shape_color(&frame, &with, "openrgb:corsair-vengeance-pro-rgb", "DRAM 1"), "#ff0000");
    }

    #[test]
    fn preview_frame_matches_desk_shape() {
        let config = Config::default();
        let desk = get_desk(config.clone(), reference_connected(), None);
        let frame = preview_frame(config, 1.5, None, None, reference_connected(), None);
        assert_eq!(frame.len(), desk.len());
        for (colors, dev) in frame.iter().zip(&desk) {
            assert_eq!(colors.len(), dev.placed.shapes.len());
            assert!(colors.iter().all(|c| c.len() == 7 && c.starts_with('#')));
        }
    }

    fn with_effect(json: &str) -> Config {
        Config { effect: serde_json::from_str(json).unwrap(), ..Config::default() }
    }

    /// Colour of one named shape of one device in a preview.
    fn shape_color(frame: &[Vec<String>], desk: &[DeskDevice], device: &str, shape: &str) -> String {
        let (i, dev) = desk.iter().enumerate().find(|(_, d)| d.placed.id == device).unwrap();
        let j = dev.placed.shapes.iter().position(|s| s.name == shape).unwrap();
        frame[i][j].clone()
    }

    #[test]
    fn preview_applies_studio_masks_per_device_and_key() {
        let config = with_effect(
            r#"{"kind":"studio","layers":[
                {"name":"base","enabled":true,"opacity":1,"effect":{"kind":"static","color":[0,0,255]},"mask":{"kind":"all"}},
                {"name":"mouse","enabled":true,"opacity":1,"effect":{"kind":"static","color":[255,0,0]},
                 "mask":{"kind":"devices","ids":["razer-basilisk-v3-pro"]}},
                {"name":"wasd","enabled":true,"opacity":1,"effect":{"kind":"static","color":[0,255,0]},
                 "mask":{"kind":"keys","device":"razer-blackwidow-v4-pro-75","shapes":["W","Left Shift"]}}
            ]}"#,
        );
        let desk = get_desk(config.clone(), reference_connected(), None);
        let frame = preview_frame(config, 0.0, None, None, reference_connected(), None);
        let kb = "razer-blackwidow-v4-pro-75";
        assert_eq!(shape_color(&frame, &desk, kb, "W"), "#00ff00");
        assert_eq!(shape_color(&frame, &desk, kb, "Left Shift"), "#00ff00");
        assert_eq!(shape_color(&frame, &desk, kb, "Q"), "#0000ff");
        assert_eq!(shape_color(&frame, &desk, "razer-basilisk-v3-pro", "Logo"), "#ff0000");
        assert_eq!(shape_color(&frame, &desk, "razer-goliathus-chroma-extended", "Edge"), "#0000ff");
    }

    #[test]
    fn preview_uses_presses_and_audio() {
        let config = with_effect(r#"{"kind":"reactive","color":[255,255,255],"fade_s":1}"#);
        let desk = get_desk(config.clone(), reference_connected(), None);
        let kb = "razer-blackwidow-v4-pro-75";
        let keyboard = desk.iter().find(|d| d.placed.id == kb).unwrap();
        let w = keyboard.placed.shapes.iter().find(|s| s.name == "W").unwrap();
        let press = vec![Press { x: w.x, y: w.y, t: 2.0 }];
        let lit = preview_frame(config.clone(), 2.0, Some(press), None, reference_connected(), None);
        assert_eq!(shape_color(&lit, &desk, kb, "W"), "#ffffff");
        assert_eq!(shape_color(&lit, &desk, kb, "Q"), "#000000");
        let idle = preview_frame(config, 2.0, None, None, reference_connected(), None);
        assert_eq!(shape_color(&idle, &desk, kb, "W"), "#000000");

        let meter = with_effect(r#"{"kind":"audio_meter","sensitivity":1}"#);
        let loud = preview_frame(meter.clone(), 0.0, None, Some(1.0), reference_connected(), None);
        let quiet = preview_frame(meter, 0.0, None, Some(0.0), reference_connected(), None);
        assert_ne!(shape_color(&loud, &desk, kb, "Escape"), "#000000");
        assert_eq!(shape_color(&quiet, &desk, kb, "Escape"), "#000000");
    }

    #[test]
    fn sanitize_log_text_redacts_home_paths() {
        let s = |text: &str, homes: &[&str]| sanitize_log_text_with_homes(text, homes);
        assert_eq!(
            s("loaded /Users/example/Library/Application Support/uncoil/config.json", &[]),
            "loaded ~/Library/Application Support/uncoil/config.json"
        );
        assert_eq!(s("reading /home/alice/.config/uncoil/config.json", &[]), "reading ~/.config/uncoil/config.json");
        assert_eq!(
            s(r"config at C:\Users\Bob\AppData\Roaming\uncoil\config.json", &[]),
            r"config at ~/AppData\Roaming\uncoil\config.json"
        );
        assert_eq!(s(r"path c:\users\bob\file.txt", &[]), "path ~/file.txt");
        assert_eq!(s("alt D:/Users/Carol/uncoil/config.json", &[]), "alt ~/uncoil/config.json");
        assert_eq!(
            s("spaced /Users/Jane Doe/Library/Application Support/uncoil", &["/Users/Jane Doe"]),
            "spaced ~/Library/Application Support/uncoil"
        );
        assert_eq!(
            s(r"win C:\Users\Jane Doe\AppData\Local\uncoil\uncoild.log", &[r"C:\Users\Jane Doe\"]),
            r"win ~/AppData\Local\uncoil\uncoild.log"
        );
        assert_eq!(s("prefix /Users/alice/foo", &["/Users/al"]), "prefix ~/foo");
        assert_eq!(s("plain /Users/alice", &["/Users/alice"]), "plain ~");
        assert_eq!(s("quoted \"/home/dev\"", &[]), "quoted \"~\"");
        assert_eq!(
            s("/Users/Jane Doe/Library/Application Support/uncoil/config.json", &[]),
            "~/Library/Application Support/uncoil/config.json"
        );
        assert_eq!(s(r"C:\\Users\\Bob\\AppData\\file.txt", &[]), r"~/AppData\\file.txt");
        assert_eq!(s(r"C:\\Users\\Jane Doe\\AppData\\file.txt", &[]), r"~/AppData\\file.txt");
        assert_eq!(s("quoted \"/Users/Jane Doe\"", &[]), "quoted \"~\"");
        assert_eq!(s("see /Users/alice and /tmp/foo", &[]), "see ~ and /tmp/foo");
        assert_eq!(s("loaded /Users/alice (read/write)", &[]), "loaded ~ (read/write)");
        assert_eq!(s("/Users/Jane Doe/Library/x", &["/Users/Jane"]), "~/Library/x");
        assert_eq!(s("loaded /Volumes/Data/jane with a/b", &["/Volumes/Data/jane"]), "loaded ~ with a/b");
        assert_eq!(s("/home/corp/jane is read/write", &["/home/corp/jane"]), "~ is read/write");
        assert_eq!(s("err /home/ömer/config.json", &["/home/ömer"]), "err ~/config.json");
        assert_eq!(s("err /mnt/é/u/config.json", &["/mnt/é/u"]), "err ~/config.json");
        assert_eq!(s("/Users/Sean O'Brien/Library/x", &[]), "~/Library/x");
        assert_eq!(s("'/home/dev'", &[]), "'~'");
        assert_eq!(s("/Users/Jane  Doe/Library/x", &[]), "~/Library/x");
        assert_eq!(s("café — opened Razer Test (00AA, wired) ✓", &[]), "café — opened Razer Test (00AA, wired) ✓");
    }

    #[test]
    fn validate_engine_action_accepts_only_start_and_restart() {
        assert_eq!(validate_engine_action("start"), Ok(EngineAction::Start));
        assert_eq!(validate_engine_action("restart"), Ok(EngineAction::Restart));
        for bad in ["", "stop", "kill", "Start", "restart && echo hi", "bootstrap"] {
            assert!(validate_engine_action(bad).is_err(), "expected {bad:?} to be rejected");
        }
    }
}
