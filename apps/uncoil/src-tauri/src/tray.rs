//! The tray icon: apply pinned scenes, switch the desk effect or brightness, see engine status and
//! cached wireless battery readings, open the window, or quit cleanly. Changes edit config.json the same
//! way the window does (the engine hot-reloads it) and tell the window to reload its copy.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use uncoil_core::color::Rgb;
use uncoil_core::config::{Config, LightingScene};
use uncoil_core::effect::{Effect, MeterBackground, MeterOrigin, MeterPalette};

const TRAY_ID: &str = "main";
const OPEN: &str = "open";
const QUIT: &str = "quit";
const SCENE_PREFIX: &str = "scene:";
const EFFECT_PREFIX: &str = "effect:";
const BRIGHTNESS_100: &str = "brightness:100";
const BRIGHTNESS_50: &str = "brightness:50";
const BRIGHTNESS_25: &str = "brightness:25";
const BRIGHTNESS_0: &str = "brightness:0";
const BRIGHTNESS_RESTORE: &str = "brightness:restore";
const FLOAT_EPS: f64 = 1e-4;

/// The effects the menu offers, with the names the window uses (src/lib/effects.ts), plus Studio.
pub const EFFECTS: &[(&str, &str)] = &[
    ("wave", "Wave"),
    ("spectrum", "Spectrum"),
    ("breathing", "Breathing"),
    ("static", "Static"),
    ("starlight", "Starlight"),
    ("fire", "Fire"),
    ("wheel", "Wheel"),
    ("reactive", "Reactive"),
    ("ripple", "Ripple"),
    ("audio_meter", "Audio meter"),
    ("off", "Off"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct TraySignature {
    current_effect: String,
    studio_item: bool,
    brightness_pct: u8,
    restore_pct: Option<u8>,
    pinned_scenes: Vec<(String, String, bool)>,
    engine_running: bool,
    batteries: Vec<(String, String)>,
}

/// What the tray remembers this session: each effect's last settings and previous non-zero brightness.
#[derive(Default)]
pub struct TrayState {
    remembered: Mutex<HashMap<String, Effect>>,
    prev_brightness: Mutex<Option<f32>>,
    shown: Mutex<Option<TraySignature>>,
}

impl TrayState {
    /// Remember an effect the user is leaving.
    pub fn remember(&self, effect: &Effect) {
        if let (Some(kind), Ok(mut r)) = (kind_of(effect), self.remembered.lock()) {
            r.insert(kind, effect.clone());
        }
    }

    /// Remember a non-zero brightness so "Restore brightness" returns to it after switching to 0%.
    pub fn remember_brightness(&self, brightness: f32) {
        if brightness.is_finite() && brightness > 0.005 {
            if let Ok(mut prev) = self.prev_brightness.lock() {
                *prev = Some(brightness.clamp(0.0, 1.0));
            }
        }
    }

    /// The non-zero brightness to restore to (defaults to 100%).
    pub fn restore_target(&self) -> f32 {
        self.prev_brightness.lock().ok().and_then(|p| *p).filter(|b| b.is_finite() && *b > 0.005).unwrap_or(1.0)
    }
}

/// `"wave"`, `"studio"`, …: the effect's serde tag.
pub fn kind_of(effect: &Effect) -> Option<String> {
    serde_json::to_value(effect).ok()?.get("kind")?.as_str().map(String::from)
}

/// An effect with the exact defaults the window uses (`apps/uncoil/src/lib/effects.ts`).
/// Studio has no default (it is only offered when active or remembered).
pub fn default_effect(kind: &str) -> Option<Effect> {
    match kind {
        "wave" => Some(Effect::Wave { angle_deg: 35.0, period_s: 14.0, wavelength: 26.0, reverse: false }),
        "spectrum" => Some(Effect::Spectrum { period_s: 14.0 }),
        "breathing" => Some(Effect::Breathing { colors: vec![Rgb(224, 163, 62)], period_s: 6.0 }),
        "static" => Some(Effect::Static { color: Rgb(224, 163, 62) }),
        "starlight" => Some(Effect::Starlight { colors: Vec::new(), density: 0.15, twinkle_s: 1.6 }),
        "fire" => Some(Effect::Fire { speed: 1.0, height: 0.6 }),
        "wheel" => Some(Effect::Wheel { period_s: 6.0, reverse: false, center: None }),
        "reactive" => Some(Effect::Reactive { color: None, fade_s: 1.0 }),
        "ripple" => Some(Effect::Ripple { color: None, speed: 14.0, width: 2.0, fade_s: 1.5 }),
        "audio_meter" => Some(Effect::AudioMeter {
            sensitivity: 1.0,
            origin: MeterOrigin::Left,
            palette: MeterPalette::Meter,
            color: None,
            background: MeterBackground::Transparent,
            background_color: None,
        }),
        "off" => Some(Effect::Off),
        _ => None,
    }
}

fn json_approx_eq(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            matches!((x.as_f64(), y.as_f64()), (Some(xf), Some(yf)) if (xf - yf).abs() <= FLOAT_EPS)
        }
        (Value::Array(xs), Value::Array(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| json_approx_eq(x, y))
        }
        (Value::Object(xm), Value::Object(ym)) => {
            xm.len() == ym.len() && xm.iter().all(|(k, xv)| ym.get(k).is_some_and(|yv| json_approx_eq(xv, yv)))
        }
        _ => a == b,
    }
}

/// True when `scene` matches `config`'s effect, brightness and saturation (within f32 rounding).
pub fn scene_matches_config(scene: &LightingScene, config: &Config) -> bool {
    if (f64::from(scene.brightness.clamp(0.0, 1.0)) - f64::from(config.brightness.clamp(0.0, 1.0))).abs() > FLOAT_EPS {
        return false;
    }
    if (f64::from(scene.saturation.clamp(0.0, 1.0)) - f64::from(config.saturation.clamp(0.0, 1.0))).abs() > FLOAT_EPS {
        return false;
    }
    match (serde_json::to_value(&scene.effect), serde_json::to_value(&config.effect)) {
        (Ok(a), Ok(b)) => json_approx_eq(&a, &b),
        _ => false,
    }
}

fn format_battery_row(reading: &crate::battery::BatteryReading) -> Option<(String, String)> {
    let pct = reading.battery_pct?;
    let name = crate::battery::short_name(&reading.name);
    let label =
        if reading.charging == Some(true) { format!("{name}: {pct}% (charging)") } else { format!("{name}: {pct}%") };
    Some((reading.id.clone(), label))
}

fn brightness_pct(brightness: f32) -> u8 {
    (brightness.clamp(0.0, 1.0) * 100.0).round() as u8
}

fn snapshot_signature(
    config: &Config,
    state: &TrayState,
    engine_running: bool,
    batteries: &[crate::battery::BatteryReading],
) -> TraySignature {
    let current_effect = kind_of(&config.effect).unwrap_or_default();
    let studio_item = current_effect == "studio" || state.remembered.lock().is_ok_and(|r| r.contains_key("studio"));
    let pct = brightness_pct(config.brightness);
    let restore_pct = if pct == 0 { Some(brightness_pct(state.restore_target()).max(1)) } else { None };
    let mut seen_ids = HashSet::new();
    let pinned_scenes = config
        .scenes
        .iter()
        .filter(|s| s.pinned_to_tray && seen_ids.insert(s.id.as_str()))
        .map(|s| (s.id.clone(), s.name.clone(), scene_matches_config(s, config)))
        .collect();
    let batteries = batteries.iter().filter_map(format_battery_row).collect();
    TraySignature {
        current_effect,
        studio_item,
        brightness_pct: pct,
        restore_pct,
        pinned_scenes,
        engine_running,
        batteries,
    }
}

fn build_menu<R: Runtime>(app: &AppHandle<R>, sig: &TraySignature) -> tauri::Result<Menu<R>> {
    let menu = Menu::new(app)?;

    if !sig.pinned_scenes.is_empty() {
        for (id, name, active) in &sig.pinned_scenes {
            let escaped = name.replace('&', "&&");
            let item =
                CheckMenuItem::with_id(app, format!("{SCENE_PREFIX}{id}"), escaped, true, *active, None::<&str>)?;
            menu.append(&item)?;
        }
        menu.append(&PredefinedMenuItem::separator(app)?)?;
    }

    let effects_sub = Submenu::with_id(app, "submenu:effects", "Effects", true)?;
    let mut list: Vec<(&str, &str)> = EFFECTS.to_vec();
    if sig.studio_item {
        list.push(("studio", "Studio"));
    }
    for (kind, label) in list {
        let item = CheckMenuItem::with_id(
            app,
            format!("{EFFECT_PREFIX}{kind}"),
            label,
            true,
            kind == sig.current_effect,
            None::<&str>,
        )?;
        effects_sub.append(&item)?;
    }
    menu.append(&effects_sub)?;

    let brightness_sub = Submenu::with_id(app, "submenu:brightness", "Brightness", true)?;
    for (id, label, pct) in [
        (BRIGHTNESS_100, "100%", 100u8),
        (BRIGHTNESS_50, "50%", 50u8),
        (BRIGHTNESS_25, "25%", 25u8),
        (BRIGHTNESS_0, "Off (0%)", 0u8),
    ] {
        let item = CheckMenuItem::with_id(app, id, label, true, sig.brightness_pct == pct, None::<&str>)?;
        brightness_sub.append(&item)?;
    }
    if let Some(restore_pct) = sig.restore_pct {
        brightness_sub.append(&PredefinedMenuItem::separator(app)?)?;
        brightness_sub.append(&MenuItem::with_id(
            app,
            BRIGHTNESS_RESTORE,
            format!("Restore brightness ({restore_pct}%)"),
            true,
            None::<&str>,
        )?)?;
    }
    menu.append(&brightness_sub)?;

    menu.append(&PredefinedMenuItem::separator(app)?)?;
    let engine_label = if sig.engine_running { "Engine: Running" } else { "Engine: Not running" };
    menu.append(&MenuItem::with_id(app, "info:engine", engine_label, false, None::<&str>)?)?;
    for (id, label) in &sig.batteries {
        menu.append(&MenuItem::with_id(app, format!("info:battery:{id}"), label, false, None::<&str>)?)?;
    }

    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(app, OPEN, "Open uncoil", true, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, QUIT, "Quit app (lighting keeps running)", true, None::<&str>)?)?;
    Ok(menu)
}

/// Rebuild the menu on the main thread without holding `shown` across native menu calls (prevents AB-BA deadlock).
fn refresh_on_main<R: Runtime>(app: &AppHandle<R>, force: bool) {
    let config = Config::load_reporting().0;
    let state = app.state::<TrayState>();
    state.remember_brightness(config.brightness);
    let running = crate::status_running();
    let batteries = if running { app.state::<crate::battery::BatteryCache>().list() } else { Vec::new() };
    let sig = snapshot_signature(&config, &state, running, &batteries);
    if !force && state.shown.lock().is_ok_and(|shown| shown.as_ref() == Some(&sig)) {
        return;
    }
    let Some(tray) = app.tray_by_id(TRAY_ID) else { return };
    let Ok(menu) = build_menu(app, &sig) else { return };
    if tray.set_menu(Some(menu)).is_ok() {
        if let Ok(mut shown) = state.shown.lock() {
            *shown = Some(sig);
        }
    }
}

/// Rebuild the menu if scenes, effect, brightness, engine status or cached battery readings changed.
pub fn refresh<R: Runtime>(app: &AppHandle<R>) {
    let h = app.clone();
    let _ = app.run_on_main_thread(move || refresh_on_main(&h, false));
}

/// Force-rebuild the menu after clicking a check item so native checkmarks cannot drift on no-ops or failed saves.
fn refresh_forced<R: Runtime>(app: &AppHandle<R>) {
    let h = app.clone();
    let _ = app.run_on_main_thread(move || refresh_on_main(&h, true));
}

/// Refresh only when the engine running/stopped state differs from the currently shown tray menu.
pub fn sync_engine_status<R: Runtime>(app: &AppHandle<R>, running: bool) {
    let changed = app
        .state::<TrayState>()
        .shown
        .lock()
        .is_ok_and(|shown| shown.as_ref().is_some_and(|s| s.engine_running != running));
    if changed {
        refresh(app);
    }
}

/// Switch the desk effect from the menu. A config.json that can't be read is left alone rather than
/// replaced with defaults.
fn switch_effect<R: Runtime>(app: &AppHandle<R>, kind: &str) {
    let (mut config, problem) = Config::load_reporting();
    if problem.is_some() || kind_of(&config.effect).as_deref() == Some(kind) {
        refresh_forced(app);
        return;
    }
    let state = app.state::<TrayState>();
    state.remember(&config.effect);
    let next = state.remembered.lock().ok().and_then(|r| r.get(kind).cloned()).or_else(|| default_effect(kind));
    let Some(next) = next else { return };
    config.effect = next;
    if config.save().is_ok() {
        let _ = app.emit("config-changed", ());
    }
    refresh_forced(app);
}

/// Apply a saved scene from the menu.
fn apply_scene<R: Runtime>(app: &AppHandle<R>, scene_id: &str) {
    let (mut config, problem) = Config::load_reporting();
    if problem.is_some() {
        refresh_forced(app);
        return;
    }
    let Some(scene) = config.scenes.iter().find(|s| s.id == scene_id).cloned() else {
        refresh_forced(app);
        return;
    };
    if scene_matches_config(&scene, &config) {
        refresh_forced(app);
        return;
    }
    let state = app.state::<TrayState>();
    state.remember(&config.effect);
    state.remember_brightness(config.brightness);
    config.effect = scene.effect;
    config.brightness = scene.brightness.clamp(0.0, 1.0);
    config.saturation = scene.saturation.clamp(0.0, 1.0);
    if config.save().is_ok() {
        let _ = app.emit("config-changed", ());
    }
    refresh_forced(app);
}

/// Set whole-desk brightness from the menu, remembering the previous non-zero level for Restore.
fn set_brightness<R: Runtime>(app: &AppHandle<R>, level: f32) {
    let level = level.clamp(0.0, 1.0);
    let (mut config, problem) = Config::load_reporting();
    if problem.is_some() || (f64::from(config.brightness) - f64::from(level)).abs() <= FLOAT_EPS {
        refresh_forced(app);
        return;
    }
    app.state::<TrayState>().remember_brightness(config.brightness);
    config.brightness = level;
    if config.save().is_ok() {
        let _ = app.emit("config-changed", ());
    }
    refresh_forced(app);
}

fn restore_brightness<R: Runtime>(app: &AppHandle<R>) {
    let target = app.state::<TrayState>().restore_target();
    set_brightness(app, target);
}

/// Show the main window (sizing it first if it never opened) and bring it forward.
pub fn open_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window("main") {
        crate::show_window(&window);
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

#[cfg(any(target_os = "macos", test))]
const TEMPLATE_ICON_SIZE: u32 = 32;

#[cfg(any(target_os = "macos", test))]
struct Arc270 {
    cx: f32,
    cy: f32,
    r: f32,
    ex_x: f32,
    ex_y: f32,
    p1: (f32, f32),
    p2: (f32, f32),
}

#[cfg(any(target_os = "macos", test))]
fn arc_distance(px: f32, py: f32, arc: &Arc270) -> f32 {
    let dx = px - arc.cx;
    let dy = py - arc.cy;
    if dx * arc.ex_x > 0.0 && dy * arc.ex_y > 0.0 {
        (px - arc.p1.0).hypot(py - arc.p1.1).min((px - arc.p2.0).hypot(py - arc.p2.1))
    } else {
        (dx.hypot(dy) - arc.r).abs()
    }
}

/// Monochrome black+alpha template icon matching the brand spiral mark
/// (`M12 12 a2 2 0 1 1 2-2 a4 4 0 1 1 -4-4 a6 6 0 1 1 -6 6 a8 8 0 1 1 8 8`).
#[cfg(any(target_os = "macos", test))]
fn macos_template_icon() -> tauri::image::Image<'static> {
    const ARCS: [Arc270; 4] = [
        Arc270 { cx: 12.0, cy: 10.0, r: 2.0, ex_x: 1.0, ex_y: 1.0, p1: (12.0, 12.0), p2: (14.0, 10.0) },
        Arc270 { cx: 10.0, cy: 10.0, r: 4.0, ex_x: 1.0, ex_y: -1.0, p1: (14.0, 10.0), p2: (10.0, 6.0) },
        Arc270 { cx: 10.0, cy: 12.0, r: 6.0, ex_x: -1.0, ex_y: -1.0, p1: (10.0, 6.0), p2: (4.0, 12.0) },
        Arc270 { cx: 12.0, cy: 12.0, r: 8.0, ex_x: -1.0, ex_y: 1.0, p1: (4.0, 12.0), p2: (12.0, 20.0) },
    ];
    let size = TEMPLATE_ICON_SIZE as usize;
    let mut rgba = Vec::with_capacity(size * size * 4);
    let view_min = 2.0_f32;
    let view_span = 20.0_f32;
    let step = view_span / TEMPLATE_ICON_SIZE as f32;
    let half_w = 0.95_f32;

    for y in 0..size {
        let py = view_min + (y as f32 + 0.5) * step;
        for x in 0..size {
            let px = view_min + (x as f32 + 0.5) * step;
            let dist = ARCS.iter().map(|arc| arc_distance(px, py, arc)).fold(f32::INFINITY, f32::min);
            let alpha = (((half_w + 0.5 * step) - dist) / step).clamp(0.0, 1.0);
            rgba.extend_from_slice(&[0, 0, 0, (alpha * 255.0).round() as u8]);
        }
    }
    tauri::image::Image::new_owned(rgba, TEMPLATE_ICON_SIZE, TEMPLATE_ICON_SIZE)
}

pub fn create<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let config = Config::load_reporting().0;
    let state = app.state::<TrayState>();
    state.remember_brightness(config.brightness);
    let running = crate::status_running();
    let batteries = if running { app.state::<crate::battery::BatteryCache>().list() } else { Vec::new() };
    let sig = snapshot_signature(&config, &state, running, &batteries);
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("uncoil")
        .menu(&build_menu(app, &sig)?)
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(|app, event| match event.id().as_ref() {
            OPEN => open_window(app),
            QUIT => crate::request_quit(app),
            BRIGHTNESS_100 => set_brightness(app, 1.0),
            BRIGHTNESS_50 => set_brightness(app, 0.5),
            BRIGHTNESS_25 => set_brightness(app, 0.25),
            BRIGHTNESS_0 => set_brightness(app, 0.0),
            BRIGHTNESS_RESTORE => restore_brightness(app),
            id => {
                if let Some(scene_id) = id.strip_prefix(SCENE_PREFIX) {
                    apply_scene(app, scene_id);
                } else if let Some(kind) = id.strip_prefix(EFFECT_PREFIX) {
                    switch_effect(app, kind);
                }
            }
        })
        .on_tray_icon_event(|tray, event| match event {
            TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } => {
                if !cfg!(target_os = "macos") {
                    open_window(tray.app_handle());
                }
            }
            TrayIconEvent::Enter { .. } => refresh(tray.app_handle()),
            _ => {}
        });
    #[cfg(target_os = "macos")]
    {
        builder = builder.icon_templated(macos_template_icon());
    }
    #[cfg(not(target_os = "macos"))]
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    if let Ok(mut shown) = state.shown.lock() {
        *shown = Some(sig);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Convert a simple TypeScript object literal (single quotes, unquoted ASCII keys) into JSON.
    fn ts_object_to_json(src: &str) -> String {
        let mut out = String::with_capacity(src.len() + 16);
        let chars: Vec<char> = src.chars().collect();
        let mut i = 0;
        let mut in_str = false;
        while i < chars.len() {
            let c = chars[i];
            if in_str {
                if c == '\'' {
                    out.push('"');
                    in_str = false;
                } else {
                    out.push(c);
                }
                i += 1;
                continue;
            }
            if c == '\'' {
                out.push('"');
                in_str = true;
                i += 1;
                continue;
            }
            if c.is_ascii_alphabetic() || c == '_' {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                let mut look = i;
                while look < chars.len() && chars[look].is_whitespace() {
                    look += 1;
                }
                if look < chars.len() && chars[look] == ':' {
                    out.push('"');
                    out.push_str(&word);
                    out.push('"');
                } else {
                    out.push_str(&word);
                }
                continue;
            }
            out.push(c);
            i += 1;
        }
        out
    }

    #[test]
    fn every_menu_effect_has_a_default_and_round_trips_its_kind() {
        for (kind, _) in EFFECTS {
            let e = default_effect(kind).unwrap_or_else(|| panic!("{kind} has no default"));
            assert_eq!(kind_of(&e).as_deref(), Some(*kind));
        }
        assert!(default_effect("studio").is_none());
    }

    /// The menu names match the window's effect cards (src/lib/effects.ts).
    #[test]
    fn menu_names_match_the_window() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/lib/effects.ts");
        let ts = std::fs::read_to_string(path).unwrap();
        for (kind, label) in EFFECTS {
            assert!(
                ts.contains(&format!("kind: '{kind}', label: '{label}'")),
                "effects.ts has no {kind} named {label}"
            );
        }
        assert_eq!(ts.matches("label: '").count(), EFFECTS.len(), "effects.ts and the tray list different effects");
    }

    /// Default effect parameters in the tray match src/lib/effects.ts exactly.
    #[test]
    fn default_effects_match_the_window() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/lib/effects.ts");
        let ts = std::fs::read_to_string(path).unwrap();
        let mut seen = 0usize;
        for line in ts.lines() {
            let Some((_, after)) = line.split_once("make: () => (") else { continue };
            let obj = after.split(") }").next().unwrap_or_else(|| panic!("malformed make() line: {line}")).trim();
            let json = ts_object_to_json(obj);
            let parsed: Effect =
                serde_json::from_str(&json).unwrap_or_else(|e| panic!("failed to parse {json} from {line}: {e}"));
            let kind = kind_of(&parsed).expect("effect has kind");
            let tray_default = default_effect(&kind).unwrap_or_else(|| panic!("tray has no default for {kind}"));
            assert_eq!(tray_default, parsed, "default for {kind} differs from effects.ts");
            seen += 1;
        }
        assert_eq!(seen, EFFECTS.len(), "parsed {seen} defaults from effects.ts, expected {}", EFFECTS.len());
    }

    #[test]
    fn remembered_settings_come_back() {
        let state = TrayState::default();
        let custom: Effect = serde_json::from_str(r#"{"kind":"static","color":[1,2,3]}"#).unwrap();
        state.remember(&custom);
        assert_eq!(state.remembered.lock().unwrap().get("static"), Some(&custom));
    }

    #[test]
    fn scene_matches_config_tolerates_f32_rounding_and_detects_diffs() {
        let config = Config {
            effect: default_effect("static").unwrap(),
            brightness: 0.75,
            saturation: 0.9,
            ..Config::default()
        };
        let matching = LightingScene {
            id: "s1".into(),
            name: "Warm".into(),
            effect: default_effect("static").unwrap(),
            brightness: 0.75005,
            saturation: 0.89995,
            pinned_to_tray: true,
        };
        assert!(scene_matches_config(&matching, &config));
        let diff_brightness = LightingScene { brightness: 0.5, ..matching.clone() };
        assert!(!scene_matches_config(&diff_brightness, &config));
        let diff_effect = LightingScene { effect: default_effect("off").unwrap(), ..matching };
        assert!(!scene_matches_config(&diff_effect, &config));
    }

    #[test]
    fn tray_state_remembers_nonzero_brightness_and_defaults_to_full() {
        let state = TrayState::default();
        assert!((state.restore_target() - 1.0).abs() < 1e-6);
        state.remember_brightness(0.42);
        assert!((state.restore_target() - 0.42).abs() < 1e-6);
        state.remember_brightness(0.0);
        assert!((state.restore_target() - 0.42).abs() < 1e-6);
    }

    #[test]
    fn macos_template_icon_is_monochrome_and_non_empty() {
        let icon = macos_template_icon();
        let size = TEMPLATE_ICON_SIZE as usize;
        assert_eq!(icon.width(), TEMPLATE_ICON_SIZE);
        assert_eq!(icon.height(), TEMPLATE_ICON_SIZE);
        let px = icon.rgba();
        assert_eq!(px.len(), size * size * 4);
        assert!((0..px.len()).step_by(4).all(|i| px[i] == 0 && px[i + 1] == 0 && px[i + 2] == 0));
        let alpha_at = |x: usize, y: usize| px[(y * size + x) * 4 + 3];
        assert_eq!(alpha_at(0, 0), 0);
        assert_eq!(alpha_at(size - 1, 0), 0);
        assert_eq!(alpha_at(0, size - 1), 0);
        assert_eq!(alpha_at(size - 1, size - 1), 0);
        assert!((0..px.len()).step_by(4).any(|i| px[i + 3] == 255));
    }
}
