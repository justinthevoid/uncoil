//! User configuration, shared by the daemon (reads, hot-reloads) and the GUI (reads, writes).
//! Stored as JSON at `%APPDATA%\uncoil\config.json`.

use crate::effect::Effect;
use crate::layout::Placement;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

/// A saved lighting preset (effect, brightness and saturation), stored in `config.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LightingScene {
    pub id: String,
    pub name: String,
    pub effect: Effect,
    pub brightness: f32,
    pub saturation: f32,
    #[serde(default)]
    pub pinned_to_tray: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub effect: Effect,
    /// 0..1
    pub brightness: f32,
    /// 0..1
    pub saturation: f32,
    pub fps: u32,
    pub display: DisplayPolicy,
    /// Desk position per device id; missing devices use `layout::default_placement`.
    pub desk: HashMap<String, Placement>,
    /// Older configs' switch for the hardware hand-off: `true` means `openrgb.mode = "hardware"` when
    /// `openrgb.mode` is not set. Use [`Config::openrgb_mode`]; `openrgb.mode` wins when both are there.
    pub openrgb_hardware_rainbow: bool,
    /// What uncoil does with OpenRGB (motherboard, GPU, RAM). Off by default, with no built-in device list.
    pub openrgb: OpenRgb,
    /// Named lighting presets the GUI and tray can save and switch between.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scenes: Vec<LightingScene>,
}

/// How uncoil uses OpenRGB for the PC's other lighting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpenRgbMode {
    #[default]
    Off,
    /// Once at logon, OpenRGB puts each device in `openrgb.devices` on its own hardware mode and exits.
    Hardware,
    /// OpenRGB runs as a local SDK server and the daemon sends it the desk effect, frame by frame.
    Live,
}

/// `openrgb` in `config.json`. Both modes need OpenRGB installed and the elevated `uncoil-openrgb` task
/// (`scripts\install-task.ps1 -OpenRgb`): RAM and many boards sit on the SMBus, which needs administrator
/// rights.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenRgb {
    /// Not set: "off", or "hardware" for an older config with `openrgb_hardware_rainbow: true`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<OpenRgbMode>,
    /// Hardware mode: the devices and the hardware mode for each.
    pub devices: Vec<OpenRgbDevice>,
    /// Live mode settings; defaults when not set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live: Option<OpenRgbLive>,
}

/// `openrgb.live`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenRgbLive {
    /// The SDK server's port on 127.0.0.1 (1024-65535). uncoil's task starts OpenRGB on it; the daemon
    /// connects to it.
    pub port: u16,
    /// OpenRGB devices to leave alone: any whose name contains one of these (ignoring case).
    pub exclude: Vec<String>,
    /// Who lights a device, overriding `uncoil_core::owners`: the first pin whose `match` is in the device's
    /// name decides. Without one, a program in the owners table that claims the device and runs has it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<OpenRgbPin>,
}

impl Default for OpenRgbLive {
    fn default() -> Self {
        OpenRgbLive { port: 6742, exclude: Vec::new(), pins: Vec::new() }
    }
}

/// `openrgb.live.pins[]`, e.g. `{"match": "ASUS ROG STRIX", "to": "Corsair iCUE"}` (iCUE lights the board
/// through its plugin, which the owners table can't know).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenRgbPin {
    /// Part of the device name as OpenRGB lists it, any case.
    #[serde(rename = "match")]
    pub name: String,
    /// [`PIN_UNCOIL`]: uncoil lights it even while a program that claims it runs. A program's name from the
    /// owners table ("Corsair iCUE"): that program has it while it runs, uncoil the rest of the time.
    pub to: String,
}

/// `to` for a device uncoil always lights.
pub const PIN_UNCOIL: &str = "uncoil";

impl OpenRgbLive {
    /// The port, if it is one OpenRGB accepts (1024-65535).
    pub fn valid_port(&self) -> Option<u16> {
        (self.port >= 1024).then_some(self.port)
    }

    /// Is this OpenRGB device excluded by name?
    pub fn excludes(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        self.exclude.iter().map(|e| e.trim().to_lowercase()).any(|e| !e.is_empty() && name.contains(&e))
    }
}

/// One OpenRGB device and the hardware mode to put it in, e.g.
/// `{"match": "GeForce", "mode": "wave"}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenRgbDevice {
    /// Part of the device name as OpenRGB lists it (passed to `OpenRGB.exe -d`).
    #[serde(rename = "match")]
    pub name: String,
    /// OpenRGB mode name (passed to `-m`).
    pub mode: String,
    /// RAM on the SMBus: skipped while a program that lights RAM runs (`uncoil_core::owners`; iCUE writes
    /// the same bus).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ram: bool,
}

impl OpenRgbDevice {
    /// Why this entry may not be passed to OpenRGB, if it may not. The hand-off runs elevated and this
    /// comes from a user-writable file, so both strings are plain names: 1 to 64 letters, digits, spaces
    /// and `-_.()+#&:/`, not starting with `-` (an OpenRGB option) or a space.
    pub fn problem(&self) -> Option<String> {
        for (what, s) in [("match", &self.name), ("mode", &self.mode)] {
            let ok_char = |c: char| c.is_ascii_alphanumeric() || " -_.()+#&:/".contains(c);
            if s.is_empty() || s.len() > 64 || s.starts_with(['-', ' ']) || s.ends_with(' ') || !s.chars().all(ok_char)
            {
                return Some(format!("openrgb.devices: {what} {s:?} is not a plain name"));
            }
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DisplayPolicy {
    /// Fade lighting out when Windows turns the display off.
    pub off_when_display_off: bool,
    /// Brightness multiplier while Windows has dimmed the display.
    pub dim_level: f32,
    pub fade_s: f32,
}

impl Default for DisplayPolicy {
    fn default() -> Self {
        DisplayPolicy { off_when_display_off: true, dim_level: 0.35, fade_s: 1.2 }
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            effect: Effect::default(),
            brightness: 1.0,
            saturation: 1.0,
            fps: 30,
            display: DisplayPolicy::default(),
            desk: HashMap::new(),
            openrgb_hardware_rainbow: false,
            openrgb: OpenRgb::default(),
            scenes: Vec::new(),
        }
    }
}

fn effect_is_finite(effect: &Effect) -> bool {
    match effect {
        Effect::Wave { angle_deg, period_s, wavelength, .. } => {
            angle_deg.is_finite() && period_s.is_finite() && wavelength.is_finite()
        }
        Effect::Spectrum { period_s } => period_s.is_finite(),
        Effect::Static { .. } | Effect::Off => true,
        Effect::Breathing { period_s, .. } => period_s.is_finite(),
        Effect::Starlight { density, twinkle_s, .. } => density.is_finite() && twinkle_s.is_finite(),
        Effect::Fire { speed, height } => speed.is_finite() && height.is_finite(),
        Effect::Wheel { period_s, center, .. } => {
            period_s.is_finite() && center.is_none_or(|[x, y]| x.is_finite() && y.is_finite())
        }
        Effect::Reactive { fade_s, .. } => fade_s.is_finite(),
        Effect::Ripple { speed, width, fade_s, .. } => speed.is_finite() && width.is_finite() && fade_s.is_finite(),
        Effect::AudioMeter { sensitivity, .. } => sensitivity.is_finite(),
        Effect::Studio { layers } => layers.iter().all(|l| l.opacity.is_finite() && effect_is_finite(&l.effect)),
    }
}

impl Config {
    /// Reject NaN/Infinity `f32` values so `config.json` is never written with `null` where a float is expected.
    pub fn validate_finite(&self) -> Result<(), String> {
        if !self.brightness.is_finite() || !self.saturation.is_finite() {
            return Err("brightness and saturation must be finite numbers".into());
        }
        if !self.display.dim_level.is_finite() || !self.display.fade_s.is_finite() {
            return Err("display settings must be finite numbers".into());
        }
        if self.desk.values().any(|p| !p.x.is_finite() || !p.y.is_finite()) {
            return Err("desk positions must be finite numbers".into());
        }
        if !effect_is_finite(&self.effect) {
            return Err("effect parameters must be finite numbers".into());
        }
        for s in &self.scenes {
            if !s.brightness.is_finite() || !s.saturation.is_finite() || !effect_is_finite(&s.effect) {
                return Err(format!("scene {:?} contains a non-finite number", s.name));
            }
        }
        Ok(())
    }

    /// True when every runtime setting matches (ignoring saved `scenes` metadata).
    pub fn runtime_eq(&self, other: &Config) -> bool {
        self.effect == other.effect
            && self.brightness == other.brightness
            && self.saturation == other.saturation
            && self.fps == other.fps
            && self.display == other.display
            && self.desk == other.desk
            && self.openrgb_hardware_rainbow == other.openrgb_hardware_rainbow
            && self.openrgb == other.openrgb
    }

    /// What uncoil does with OpenRGB: `openrgb.mode`, else the older `openrgb_hardware_rainbow` switch.
    pub fn openrgb_mode(&self) -> OpenRgbMode {
        match self.openrgb.mode {
            Some(m) => m,
            None if self.openrgb_hardware_rainbow => OpenRgbMode::Hardware,
            None => OpenRgbMode::Off,
        }
    }

    /// `openrgb.live`, or its defaults.
    pub fn openrgb_live(&self) -> OpenRgbLive {
        self.openrgb.live.clone().unwrap_or_default()
    }

    pub fn dir() -> PathBuf {
        #[cfg(windows)]
        {
            let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
            base.join("uncoil")
        }
        #[cfg(target_os = "macos")]
        {
            let base = std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|h| h.join("Library").join("Application Support"))
                .unwrap_or_else(|| PathBuf::from("."));
            base.join("uncoil")
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let base = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
                .unwrap_or_else(|| PathBuf::from("."));
            base.join("uncoil")
        }
    }

    pub fn state_dir() -> PathBuf {
        #[cfg(windows)]
        {
            let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
            base.join("uncoil")
        }
        #[cfg(target_os = "macos")]
        {
            let base = std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|h| h.join("Library").join("Application Support"))
                .unwrap_or_else(|| PathBuf::from("."));
            base.join("uncoil")
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let base = std::env::var_os("XDG_STATE_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("state")))
                .unwrap_or_else(|| PathBuf::from("."));
            base.join("uncoil")
        }
    }

    pub fn path() -> PathBuf {
        Self::dir().join("config.json")
    }

    /// Load, falling back to defaults when there is no file. A file that cannot be read or parsed also falls
    /// back to defaults, and the second value says why (the daemon logs it).
    pub fn load_reporting() -> (Config, Option<String>) {
        Self::load_from(&Self::path())
    }

    /// [`Config::load_reporting`], with any problem printed to stderr.
    pub fn load() -> Config {
        let (config, problem) = Self::load_reporting();
        if let Some(p) = problem {
            eprintln!("uncoil: {p}");
        }
        config
    }

    /// Load again after the file changed. A file that cannot be read or parsed is an error saying why, and
    /// the caller keeps the settings it has (a half-saved or mistyped file must not reset the effect, desk
    /// and OpenRGB mode). No file: defaults.
    pub fn reload() -> Result<Config, String> {
        Self::read_from(&Self::path()).map_err(|why| format!("{why}; keeping the previous settings"))
    }

    fn load_from(path: &std::path::Path) -> (Config, Option<String>) {
        match Self::read_from(path) {
            Ok(c) => (c, None),
            Err(why) => (Config::default(), Some(format!("{why}; using defaults"))),
        }
    }

    fn read_from(path: &std::path::Path) -> Result<Config, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
            Err(e) => return Err(format!("{} not read ({e})", path.display())),
        };
        serde_json::from_str(&text).map_err(|e| format!("{} is not valid ({e})", path.display()))
    }

    pub fn save(&self) -> std::io::Result<()> {
        self.validate_finite().map_err(|msg| std::io::Error::new(std::io::ErrorKind::InvalidInput, msg))?;
        std::fs::create_dir_all(Self::dir())?;
        let tmp = Self::path().with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self).expect("config serialises"))?;
        std::fs::rename(tmp, Self::path())
    }
}

/// Daemon status, written by uncoild to `%LOCALAPPDATA%\uncoil\status.json` for the GUI.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Status {
    pub pid: u32,
    pub version: String,
    pub started_unix: u64,
    pub updated_unix: u64,
    pub display: String,
    pub level: f32,
    pub devices: Vec<DeviceStatus>,
    /// The daemon's own footprint, measured by itself: private memory, CPU as % of one core
    /// (averaged over the last status interval), and the size of its executable.
    #[serde(default)]
    pub memory_bytes: u64,
    #[serde(default)]
    pub cpu_percent: f32,
    #[serde(default)]
    pub exe_bytes: u64,
    /// Razer devices (vendor 0x1532) on the bus that no device definition knows.
    #[serde(default)]
    pub unknown_devices: Vec<UnknownDevice>,
    /// Other programs running that drive the same devices (known program names only).
    #[serde(default)]
    pub conflicts: Vec<crate::ipc::Conflict>,
    /// The live OpenRGB client.
    #[serde(default)]
    pub openrgb: crate::ipc::OpenRgbStatus,
}

/// A Razer device uncoil has no definition for: its product id and the HID interface numbers it shows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnknownDevice {
    pub product_id: u16,
    pub interfaces: Vec<u8>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DeviceStatus {
    pub id: String,
    pub name: String,
    pub product_id: u16,
    pub connection: String,
    pub fps: f32,
    pub busy_retries: u64,
    pub errors: u64,
}

impl Status {
    pub fn path() -> PathBuf {
        Config::state_dir().join("status.json")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_config_falls_back_to_defaults_and_says_why() {
        let dir = std::env::temp_dir().join(format!("uncoil-test-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let _ = std::fs::remove_file(&path);
        assert_eq!(Config::load_from(&path), (Config::default(), None), "no file: defaults, nothing to say");
        std::fs::write(&path, r#"{"fps": 45}"#).unwrap();
        assert_eq!(Config::load_from(&path), (Config { fps: 45, ..Config::default() }, None));
        std::fs::write(&path, r#"{"fps": "fast"}"#).unwrap();
        let (c, problem) = Config::load_from(&path);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(c, Config::default());
        let p = problem.unwrap();
        assert!(p.contains("config.json is not valid") && p.ends_with("using defaults"), "{p}");
    }

    #[test]
    fn a_broken_config_on_reload_is_an_error_not_defaults() {
        let dir = std::env::temp_dir().join(format!("uncoil-test-reload-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(&path, r#"{"fps": 45}"#).unwrap();
        assert_eq!(Config::read_from(&path), Ok(Config { fps: 45, ..Config::default() }));
        std::fs::write(&path, r#"{"fps": 45,"#).unwrap();
        let why = Config::read_from(&path).unwrap_err();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(why.contains("config.json is not valid"), "{why}");
        assert_eq!(Config::read_from(&path), Ok(Config::default()), "a removed file means defaults");
    }

    #[test]
    fn openrgb_is_off_with_no_built_in_devices() {
        let c = Config::default();
        assert!(!c.openrgb_hardware_rainbow);
        assert!(c.openrgb.devices.is_empty());
        // configs written before the device list existed still load (the old flag alone does nothing)
        let old: Config = serde_json::from_str(r#"{"openrgb_hardware_rainbow": true}"#).unwrap();
        assert!(old.openrgb_hardware_rainbow && old.openrgb.devices.is_empty());
        let new: Config = serde_json::from_str(
            r#"{"openrgb_hardware_rainbow": true, "openrgb": {"devices": [
                {"match": "GeForce", "mode": "wave"}, {"match": "Vengeance", "mode": "rainbow wave", "ram": true}]}}"#,
        )
        .unwrap();
        assert_eq!(
            new.openrgb.devices[1],
            OpenRgbDevice { name: "Vengeance".into(), mode: "rainbow wave".into(), ram: true }
        );
        let back = serde_json::to_string(&new.openrgb.devices[0]).unwrap();
        assert_eq!(back, r#"{"match":"GeForce","mode":"wave"}"#);
    }

    #[test]
    fn openrgb_mode_reads_old_and_new_configs() {
        let mode = |json: &str| serde_json::from_str::<Config>(json).unwrap().openrgb_mode();
        assert_eq!(Config::default().openrgb_mode(), OpenRgbMode::Off);
        assert_eq!(mode(r#"{"openrgb_hardware_rainbow": true}"#), OpenRgbMode::Hardware);
        assert_eq!(mode(r#"{"openrgb": {"mode": "live"}}"#), OpenRgbMode::Live);
        // an explicit mode wins over the old switch, both ways
        assert_eq!(mode(r#"{"openrgb_hardware_rainbow": true, "openrgb": {"mode": "off"}}"#), OpenRgbMode::Off);
        assert_eq!(
            mode(r#"{"openrgb_hardware_rainbow": false, "openrgb": {"mode": "hardware"}}"#),
            OpenRgbMode::Hardware
        );
        assert!(serde_json::from_str::<Config>(r#"{"openrgb": {"mode": "loud"}}"#).is_err());
        // the default config writes nothing new (the app's mock mirrors it)
        let json = serde_json::to_value(Config::default()).unwrap();
        assert_eq!(json["openrgb"], serde_json::json!({"devices": []}));
        // live settings: defaults, port check, exclusions by part of the name
        let c: Config =
            serde_json::from_str(r#"{"openrgb": {"mode": "live", "live": {"exclude": ["vengeance", " "]}}}"#).unwrap();
        let live = c.openrgb_live();
        assert_eq!(live.port, 6742);
        assert!(live.excludes("Corsair Vengeance Pro RGB"));
        assert!(!live.excludes("ASUS ROG STRIX B550-F GAMING (WI-FI)"));
        assert_eq!(OpenRgbLive { port: 80, ..OpenRgbLive::default() }.valid_port(), None);
        assert_eq!(Config::default().openrgb_live(), OpenRgbLive::default());
    }

    #[test]
    fn openrgb_names_cannot_become_options() {
        let d = |name: &str, mode: &str| OpenRgbDevice { name: name.into(), mode: mode.into(), ram: false };
        assert_eq!(d("ASUS ROG STRIX B550-F GAMING (WI-FI)", "Rainbow Wave").problem(), None);
        assert_eq!(d("GeForce", "wave").problem(), None);
        let long = "x".repeat(65);
        for (n, m) in [
            ("--server", "wave"),
            ("GeForce", "-p"),
            ("", "wave"),
            (" GeForce", "wave"),
            ("GeForce\" --config x", "wave"),
            ("GeForce\n", "wave"),
            ("GeForce", long.as_str()),
        ] {
            assert!(d(n, m).problem().is_some(), "{n:?} / {m:?}");
        }
    }

    #[test]
    fn default_config_omits_scenes() {
        let c = Config::default();
        assert!(c.scenes.is_empty());
        let json = serde_json::to_value(&c).unwrap();
        assert!(json.get("scenes").is_none());
    }

    #[test]
    fn scenes_round_trip_and_default_pinned_to_tray() {
        let src = r#"{
            "scenes": [
                {
                    "id": "amber-desk-a1b2c3d4",
                    "name": "Amber desk",
                    "effect": { "kind": "static", "color": [224, 163, 62] },
                    "brightness": 0.75,
                    "saturation": 1.0,
                    "pinned_to_tray": true
                },
                {
                    "id": "night-studio-e5f60718",
                    "name": "Night studio",
                    "effect": {
                        "kind": "studio",
                        "layers": [
                            {
                                "name": "Base",
                                "enabled": true,
                                "opacity": 1.0,
                                "effect": { "kind": "off" },
                                "mask": { "kind": "all" }
                            }
                        ]
                    },
                    "brightness": 0.4,
                    "saturation": 0.8
                }
            ]
        }"#;
        let parsed: Config = serde_json::from_str(src).unwrap();
        assert_eq!(parsed.scenes.len(), 2);
        assert!(parsed.scenes[0].pinned_to_tray);
        assert!(!parsed.scenes[1].pinned_to_tray);
        let serialized = serde_json::to_string(&parsed).unwrap();
        let reparsed: Config = serde_json::from_str(&serialized).unwrap();
        assert_eq!(reparsed, parsed);
    }

    #[test]
    fn save_rejects_nonfinite_floats_and_runtime_eq_ignores_scenes() {
        let mut bad = Config::default();
        bad.scenes.push(LightingScene {
            id: "bad-1".into(),
            name: "Bad".into(),
            effect: Effect::Spectrum { period_s: f32::INFINITY },
            brightness: 1.0,
            saturation: 1.0,
            pinned_to_tray: false,
        });
        assert!(bad.validate_finite().is_err());

        let mut with_scene = Config::default();
        with_scene.scenes.push(LightingScene {
            id: "ok-1".into(),
            name: "Ok".into(),
            effect: Effect::Off,
            brightness: 0.5,
            saturation: 1.0,
            pinned_to_tray: true,
        });
        assert!(Config::default().runtime_eq(&with_scene));
        let mut diff_fps = with_scene.clone();
        diff_fps.fps = 60;
        assert!(!Config::default().runtime_eq(&diff_fps));
    }
}
