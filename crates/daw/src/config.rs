//! User config in `~/.config/daw/config.json` (or `$XDG_CONFIG_HOME/daw`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Zero for files written before the H/J/K/L tiling shortcuts.
    #[serde(default)]
    keymap_version: u8,
    /// Key chords per action id, e.g. `"focus-left": ["cmd+left"]`.
    pub keys: BTreeMap<String, Vec<String>>,
    pub autosave_minutes: u64,
    pub midi_input: Option<String>,
    /// Percentage of the default interface size.
    pub ui_scale: u16,
    /// Show the line at the bottom of the window that says what the mouse does.
    pub hints: bool,
    /// Scroll the playlist, piano roll, and automation editor with the playhead.
    pub follow_playhead: bool,
}

impl Default for Config {
    fn default() -> Self { Self { keymap_version: 1, keys: BTreeMap::new(), autosave_minutes: 2, midi_input: None, ui_scale: 100, hints: true, follow_playhead: true } }
}

impl Config {
    // Settings used to save every default alongside the user's changes. Let
    // only exact old defaults inherit the new bindings, once per saved file.
    fn upgrade_tiling_keys(&mut self) {
        let primary = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
        let mut inherit = |id: &str, key: &str| {
            if self.keys.get(id).is_some_and(|keys| keys.as_slice() == [format!("{primary}+{key}")]) {
                self.keys.remove(id);
            }
        };
        for (direction, letter) in [("left", "h"), ("down", "j"), ("up", "k"), ("right", "l")] {
            inherit(&format!("focus-{direction}"), direction);
            inherit(&format!("swap-{direction}"), &format!("shift+{direction}"));
            inherit(&format!("resize-{direction}"), &format!("shift+{letter}"));
        }
        inherit("palette", "k");
        self.keymap_version = 1;
    }
}

pub fn path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| dirs::home_dir().map(|home| home.join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("daw").join("config.json")
}

/// Read the config. A missing file gives the defaults; an unreadable one
/// gives the defaults and an error to show.
pub fn load(path: &Path) -> (Config, Option<String>) {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return (Config::default(), None),
        Err(error) => return (Config::default(), Some(format!("could not read {}: {error}", path.display()))),
    };
    match serde_json::from_str(&text) {
        Ok(config) => {
            let mut config: Config = config;
            if config.keymap_version == 0 {
                config.upgrade_tiling_keys();
            }
            if !UI_SCALES.contains(&config.ui_scale) {
                return (Config { ui_scale: 100, ..config }, Some("UI scale must be 75, 100, 125, 150, or 200 percent".into()));
            }
            (config, None)
        }
        Err(error) => (Config::default(), Some(format!("could not parse {}: {error}", path.display()))),
    }
}

pub const UI_SCALES: &[u16] = &[75, 100, 125, 150, 200];

/// Write through a temporary file so a crash never leaves half a config.
pub fn save(path: &Path, config: &Config) -> Result<(), String> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, text + "\n").map_err(|e| e.to_string())?;
    std::fs::rename(&temp, path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_configs_default_to_full_size_and_invalid_scales_keep_other_settings() {
        let dir = std::env::temp_dir().join(format!("daw-scale-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(&path, r#"{"autosave_minutes":5}"#).unwrap();
        let (config, error) = load(&path);
        assert_eq!(config.ui_scale, 100);
        assert_eq!(config.autosave_minutes, 5);
        assert!(error.is_none());
        std::fs::write(&path, r#"{"ui_scale":0,"autosave_minutes":5}"#).unwrap();
        let (config, error) = load(&path);
        assert_eq!(config.ui_scale, 100);
        assert_eq!(config.autosave_minutes, 5);
        assert!(error.unwrap().contains("UI scale"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn old_tiling_defaults_upgrade_once_and_custom_keys_win() {
        use crate::keys::{Chord, Keymap};
        let dir = std::env::temp_dir().join(format!("daw-tiling-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let primary = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
        let old = r#"{"keys":{"focus-left":["cmd+left"],"swap-left":["cmd+shift+left"],
            "resize-left":["cmd+shift+h"],"palette":["cmd+k"],"zoom":["cmd+j"],
            "focus-up":[],"swap-right":["alt+l"]}}"#;
        std::fs::write(&path, old.replace("cmd", primary)).unwrap();
        let (mut config, error) = load(&path);
        assert!(error.is_none());
        let (mut keymap, warnings) = Keymap::from_config(&config.keys);
        assert!(warnings.is_empty());
        for id in ["focus-left", "swap-left", "resize-left", "palette"] {
            assert!(keymap.is_default(id), "{id}");
        }
        let chord = |key| Chord::parse(&format!("{primary}+{key}")).unwrap();
        assert_eq!(keymap.chords("focus-down"), &[chord("down")]);
        assert_eq!(keymap.chords("zoom"), &[chord("j")]);
        assert!(keymap.chords("focus-up").is_empty());
        assert_eq!(keymap.chords("swap-right"), &[Chord::parse("alt+l").unwrap()]);
        keymap.remove("focus-left", chord("h"));
        config.keys = keymap.to_config();
        save(&path, &config).unwrap();
        assert_eq!(load(&path), (config, None));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_file_is_default_and_save_round_trips() {
        let dir = std::env::temp_dir().join(format!("daw-config-test-{}", std::process::id()));
        let path = dir.join("nested").join("config.json");
        assert_eq!(load(&path), (Config::default(), None));
        let mut config = Config::default();
        config.keys.insert("zoom".into(), vec!["alt+z".into()]);
        config.ui_scale = 125;
        save(&path, &config).unwrap();
        assert_eq!(load(&path), (config, None));
        std::fs::write(&path, "{ not json").unwrap();
        let (loaded, error) = load(&path);
        assert_eq!(loaded, Config::default());
        assert!(error.is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
