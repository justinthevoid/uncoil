//! Looks: named copies of the desk's lighting (effect, brightness, saturation), kept in `config.json` as
//! `looks`. Using one copies it into the config. The daemon also shows a look by itself while one of its
//! programs is in front, without touching the file. A look travels as a small JSON file ([`Look::to_file`]).

use crate::config::Config;
use crate::effect::Effect;
use serde::{Deserialize, Serialize};

/// The longest name a look keeps, in characters.
pub const MAX_NAME: usize = 60;
/// The largest look file read, in bytes: a look that paints every light of a full desk is far smaller.
pub const MAX_FILE: usize = 1024 * 1024;
/// The most Studio layers a look file may bring in; every layer costs time on every frame.
const MAX_LAYERS: usize = 64;
/// `uncoil_look` in a look file: the format's version.
const FILE_VERSION: u32 = 1;

/// `looks[]` in `config.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Look {
    pub name: String,
    pub effect: Effect,
    /// 0..1
    #[serde(default = "full")]
    pub brightness: f32,
    /// 0..1
    #[serde(default = "full")]
    pub saturation: f32,
    /// Programs that switch the desk to this look while one of them is in front, as executable names
    /// (`"witcher3.exe"`; case and `.exe` don't matter). Windows only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub programs: Vec<String>,
}

fn full() -> f32 {
    1.0
}

/// A look as a file to share. Its programs stay behind: they say what is installed on this PC.
#[derive(Serialize)]
struct FileOut<'a> {
    uncoil_look: u32,
    name: &'a str,
    effect: &'a Effect,
    brightness: f32,
    saturation: f32,
}

#[derive(Deserialize)]
struct FileVersion {
    uncoil_look: u32,
}

impl Look {
    /// Does this look switch on for this program?
    pub fn is_for(&self, program: &str) -> bool {
        let p = program_key(program);
        !p.is_empty() && self.programs.iter().any(|q| program_key(q) == p)
    }

    /// The JSON to share this look with.
    pub fn to_file(&self) -> String {
        let out = FileOut {
            uncoil_look: FILE_VERSION,
            name: &self.name,
            effect: &self.effect,
            brightness: self.brightness,
            saturation: self.saturation,
        };
        serde_json::to_string_pretty(&out).expect("a look serialises") + "\n"
    }

    /// Read a shared look, or say in plain words why it can't be used. The file comes from someone else, so
    /// its name and numbers are brought into range and any programs in it are dropped.
    pub fn from_file(text: &str) -> Result<Look, String> {
        const NOT_A_LOOK: &str = "This file isn't an uncoil look.";
        if text.len() > MAX_FILE {
            return Err(NOT_A_LOOK.into());
        }
        let text = text.trim_start_matches('\u{feff}');
        let version: FileVersion = serde_json::from_str(text).map_err(|_| NOT_A_LOOK.to_string())?;
        if version.uncoil_look != FILE_VERSION {
            return Err("This look was made by a newer uncoil. Update uncoil to use it.".into());
        }
        let look: Look = serde_json::from_str(text)
            .map_err(|e| format!("This look is damaged, or uses an effect this uncoil doesn't have ({e})."))?;
        if matches!(&look.effect, Effect::Studio { layers } if layers.len() > MAX_LAYERS) {
            return Err(format!("This look has more than {MAX_LAYERS} layers, which is too many to run."));
        }
        Ok(Look {
            name: clean_name(&look.name).unwrap_or_else(|| "Shared look".into()),
            effect: look.effect,
            brightness: look.brightness.clamp(0.0, 1.0),
            saturation: look.saturation.clamp(0.0, 1.0),
            programs: Vec::new(),
        })
    }

    /// A file name for sharing it: the name without what Windows doesn't allow, plus `.look.json`.
    pub fn file_name(&self) -> String {
        let safe: String =
            self.name.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '-' } else { c }).collect();
        let safe = safe.trim_matches([' ', '.']);
        // the prefix keeps clear of Windows' device names (`con`, `nul`)
        format!("uncoil {}.look.json", if safe.is_empty() { "look" } else { safe })
    }
}

/// A name as looks keep it: one line, no outer spaces, at most [`MAX_NAME`] characters. `None` if nothing is left.
pub fn clean_name(name: &str) -> Option<String> {
    let line: String = name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let short: String = line.trim().chars().take(MAX_NAME).collect();
    let short = short.trim_end();
    (!short.is_empty()).then(|| short.to_string())
}

/// What two spellings of a program share: the file name in lower case, without its folder and `.exe`.
fn program_key(program: &str) -> String {
    let file = program.rsplit(['\\', '/']).next().unwrap_or_default().trim().to_lowercase();
    file.strip_suffix(".exe").map(String::from).unwrap_or(file)
}

impl Config {
    /// Put a look on the desk: its effect, brightness and saturation become the config's.
    pub fn use_look(&mut self, look: &Look) {
        self.effect = look.effect.clone();
        self.brightness = look.brightness;
        self.saturation = look.saturation;
    }

    /// Is the desk's lighting this look, unchanged?
    pub fn shows(&self, look: &Look) -> bool {
        self.effect == look.effect && self.brightness == look.brightness && self.saturation == look.saturation
    }

    /// The look for the program in front, if one has it (the first in the list wins).
    pub fn look_for(&self, program: &str) -> Option<&Look> {
        self.looks.iter().find(|l| l.is_for(program))
    }

    /// What the desk shows while `program` is in front: this config, with the program's look over it if it has
    /// one (then also that look's name).
    pub fn shown_with(&self, program: Option<&str>) -> (Config, Option<String>) {
        let mut shown = self.clone();
        let look = program.and_then(|p| self.look_for(p));
        if let Some(l) = look {
            shown.use_look(l);
        }
        (shown, look.map(|l| l.name.clone()))
    }

    /// Does any look wait for a program?
    pub fn looks_follow_programs(&self) -> bool {
        self.looks.iter().any(|l| !l.programs.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgb;

    fn look(name: &str, programs: &[&str]) -> Look {
        Look {
            name: name.into(),
            effect: Effect::Static { color: Rgb(1, 2, 3) },
            brightness: 0.4,
            saturation: 0.9,
            programs: programs.iter().map(|p| p.to_string()).collect(),
        }
    }

    #[test]
    fn using_a_look_changes_only_the_lighting() {
        let mut c = Config { fps: 45, looks: vec![look("Night", &[])], ..Config::default() };
        let night = c.looks[0].clone();
        assert!(!c.shows(&night));
        c.use_look(&night);
        assert!(c.shows(&night));
        assert_eq!((c.fps, c.looks.len()), (45, 1));
        c.brightness = 0.5;
        assert!(!c.shows(&night), "a change makes it something else");
    }

    #[test]
    fn programs_match_by_file_name() {
        let c =
            Config { looks: vec![look("A", &["Witcher3.exe"]), look("B", &["witcher3", "doom"])], ..Config::default() };
        assert_eq!(c.look_for(r"C:\Games\WITCHER3.EXE").unwrap().name, "A", "the first look wins");
        assert_eq!(c.look_for("doom.exe").unwrap().name, "B");
        assert!(c.look_for("doom64.exe").is_none());
        assert!(c.look_for("").is_none() && !look("C", &["", ".exe"]).is_for(".exe"), "nothing matches nothing");
        assert!(c.looks_follow_programs() && !Config::default().looks_follow_programs());
    }

    #[test]
    fn a_program_in_front_borrows_the_desk() {
        let c = Config { fps: 45, looks: vec![look("Game", &["doom.exe"])], ..Config::default() };
        let (shown, name) = c.shown_with(Some("DOOM.exe"));
        assert_eq!(name.as_deref(), Some("Game"));
        assert!(shown.shows(&c.looks[0]) && shown.fps == 45);
        // any other program, or none: exactly the config, which was never changed
        assert_eq!(c.shown_with(Some("explorer.exe")), (c.clone(), None));
        assert_eq!(c.shown_with(None), (c.clone(), None));
    }

    #[test]
    fn a_config_without_looks_stays_as_it_was() {
        assert!(serde_json::to_value(Config::default()).unwrap().get("looks").is_none());
        let c: Config = serde_json::from_str(r#"{"looks": [{"name": "Fire", "effect": {"kind": "fire"}}]}"#).unwrap();
        assert_eq!((c.looks[0].brightness, c.looks[0].saturation), (1.0, 1.0));
        let back: Config = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn a_shared_look_comes_back_without_its_programs() {
        let mine = look("Night", &["secret-project.exe"]);
        let file = mine.to_file();
        assert!(!file.contains("secret-project"));
        assert_eq!(Look::from_file(&format!("\u{feff}{file}")), Ok(Look { programs: vec![], ..mine }));
    }

    #[test]
    fn files_from_elsewhere_are_checked() {
        for not in ["", "[]", "not json", r#"{"effect": {"kind": "fire"}}"#] {
            assert_eq!(Look::from_file(not).unwrap_err(), "This file isn't an uncoil look.", "{not}");
        }
        assert!(Look::from_file(r#"{"uncoil_look": 2, "future": 1}"#).unwrap_err().contains("newer uncoil"));
        let unknown = r#"{"uncoil_look": 1, "name": "x", "effect": {"kind": "laser"}}"#;
        assert!(Look::from_file(unknown).unwrap_err().contains("doesn't have"));
        let odd = r#"{"uncoil_look": 1, "name": " \n ", "effect": {"kind": "fire"}, "brightness": 9,
            "saturation": -1, "programs": ["explorer.exe"]}"#;
        let l = Look::from_file(odd).unwrap();
        assert_eq!((l.name.as_str(), l.brightness, l.saturation), ("Shared look", 1.0, 0.0));
        assert!(l.programs.is_empty());
        let layer = r#"{"name":"","enabled":true,"opacity":1,"effect":{"kind":"off"},"mask":{"kind":"all"}}"#;
        let many = vec![layer; MAX_LAYERS + 1].join(",");
        let many = format!(r#"{{"uncoil_look":1,"name":"x","effect":{{"kind":"studio","layers":[{many}]}}}}"#);
        assert!(Look::from_file(&many).unwrap_err().contains("too many"));
    }

    #[test]
    fn names_and_file_names_are_tidy() {
        assert_eq!(clean_name("  Late\tnight \n").as_deref(), Some("Late night"));
        assert_eq!(clean_name(" \u{7} "), None);
        assert_eq!(clean_name(&"é".repeat(80)).unwrap().chars().count(), MAX_NAME);
        assert_eq!(look("CS: GO / night?", &[]).file_name(), "uncoil CS- GO - night-.look.json");
        assert_eq!(look("..", &[]).file_name(), "uncoil look.look.json");
    }
}
