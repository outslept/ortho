//! Configuration loading, default generation, and lazy `(mtime, size)` hot-reloading.
//!
//! Configuration is stored at `%APPDATA%\ortho\config.json`. If the file does not exist
//! on startup, [`ConfigManager`] creates the directory and writes the default configuration.
//! On each hotkey press, [`ConfigManager::reload_if_changed`] checks the file's modification
//! timestamp and byte size `(mtime, size)` and re-parses the JSON only when the metadata changes.
//! If the user saves malformed JSON, the error is logged, the stamp is not advanced, and the
//! last known-good [`Config`] remains active.
//!
//! Keys that [`Config`] does not know, such as a misspelled hotkey name, are ignored but
//! logged once each time the file changes.
//!
//! When `APPDATA` is not set there is no file at all: the defaults stay active, nothing is
//! written and nothing is reloaded.

use std::env;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Minimum allowed logical gap in pixels (`0` enables edge-to-edge tiling).
const MIN_GAP: i32 = 0;

/// Maximum allowed logical gap in pixels at 96 DPI, preventing hand-edited configs
/// from consuming the entire work area and inverting window dimensions on small displays.
const MAX_GAP: i32 = 128;

/// Default logical gap in pixels at 96 DPI.
const DEFAULT_GAP: i32 = 8;

/// File modification time and byte size of `config.json`.
type Stamp = (SystemTime, u64);

/// Top-level user configuration persisted in `%APPDATA%\ortho\config.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Logical gap in pixels (at 96 DPI) around screen edges and between adjacent tiled windows.
    pub gap: i32,
    /// Global keyboard shortcuts for all window tiling and monitor actions.
    pub hotkeys: HotkeysConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self { gap: DEFAULT_GAP, hotkeys: HotkeysConfig::default() }
    }
}

impl Config {
    /// Clamps numeric fields to safe bounds (`0..=128`) so hand-edited configs cannot
    /// invert window dimensions.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.gap = self.gap.clamp(MIN_GAP, MAX_GAP);
        self
    }
}

/// Keybinding strings for all supported tiling, restore, and multi-monitor commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeysConfig {
    pub left: String,
    pub right: String,
    pub top: String,
    pub bottom: String,
    pub top_left: String,
    pub top_right: String,
    pub bottom_left: String,
    pub bottom_right: String,
    pub almost: String,
    pub maximize: String,
    pub center: String,
    pub restore: String,
    pub prev_monitor: String,
    pub next_monitor: String,
}

impl Default for HotkeysConfig {
    fn default() -> Self {
        Self {
            left: String::from("ctrl+alt+left"),
            right: String::from("ctrl+alt+right"),
            top: String::from("ctrl+alt+up"),
            bottom: String::from("ctrl+alt+down"),
            top_left: String::from("ctrl+alt+u"),
            top_right: String::from("ctrl+alt+i"),
            bottom_left: String::from("ctrl+alt+j"),
            bottom_right: String::from("ctrl+alt+k"),
            almost: String::from("ctrl+alt+enter"),
            maximize: String::from("ctrl+alt+m"),
            center: String::from("ctrl+alt+c"),
            restore: String::from("ctrl+alt+backspace"),
            prev_monitor: String::from("ctrl+alt+win+left"),
            next_monitor: String::from("ctrl+alt+win+right"),
        }
    }
}

/// Why `config.json` could not be turned into a [`Config`].
#[derive(Debug)]
enum ConfigError {
    /// The file could not be read.
    Read(std::io::Error),
    /// The file is not valid JSON for [`Config`].
    Parse(serde_json::Error),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(e) => write!(f, "cannot read file: {e}"),
            Self::Parse(e) => write!(f, "invalid JSON: {e}"),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read(e) => Some(e),
            Self::Parse(e) => Some(e),
        }
    }
}

/// Manages `%APPDATA%\ortho\config.json` and performs zero-allocation `(mtime, size)` checks.
#[derive(Debug)]
pub struct ConfigManager {
    /// `None` when there is no place to keep a file: the defaults are then final.
    path: Option<PathBuf>,
    /// Stamp of the file contents that produced `config`.
    last_stamp: Option<Stamp>,
    /// Stamp of the last malformed file that was written to the log.
    reported_stamp: Option<Stamp>,
    config: Config,
}

impl ConfigManager {
    /// Loads the configuration from `%APPDATA%\ortho\config.json`, creating the default
    /// file on disk if it does not yet exist.
    ///
    /// Without `APPDATA` the defaults are used and no file is read, written or reloaded.
    #[must_use]
    pub fn load() -> Self {
        match default_config_path() {
            Some(path) => Self::load_from(path),
            None => {
                crate::log::line("APPDATA is not set; using the default configuration");
                Self::without_file()
            }
        }
    }

    /// Loads the configuration from an explicit `path`, creating the default file if missing.
    ///
    /// A file that cannot be read or parsed is logged and the defaults stay active until the
    /// file changes.
    #[must_use]
    pub fn load_from(path: PathBuf) -> Self {
        if !path.exists() {
            write_default_config(&path);
        }
        let mut manager = Self { path: Some(path), ..Self::without_file() };
        manager.reload();
        manager
    }

    /// A manager that holds the default configuration and has no file behind it.
    fn without_file() -> Self {
        Self { path: None, last_stamp: None, reported_stamp: None, config: Config::default() }
    }

    /// Checks whether `config.json` has a different `(mtime, size)` stamp than the last
    /// successfully loaded configuration.
    ///
    /// Returns `true` if the file was modified, parsed cleanly, and produced a configuration
    /// different from the currently active one. If the file contains invalid JSON, retains
    /// the existing valid configuration and does not advance `last_stamp` so a subsequent fix
    /// with the same timestamp or size still reloads.
    pub fn reload_if_changed(&mut self) -> bool {
        self.reload()
    }

    /// Returns a reference to the currently active configuration.
    #[must_use]
    pub const fn config(&self) -> &Config {
        &self.config
    }

    /// Returns the filesystem path to `config.json`, or `None` when there is no file.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Re-reads the file when its stamp differs from the last applied one.
    ///
    /// Returns `true` when the active configuration changed.
    fn reload(&mut self) -> bool {
        let Some(path) = self.path.as_deref() else {
            return false;
        };
        let Some(stamp) = file_stamp(path) else {
            return false;
        };
        if self.last_stamp == Some(stamp) {
            return false;
        }
        let (new_config, unknown) = match read_and_parse(path) {
            Ok(loaded) => loaded,
            Err(e) => {
                // Do NOT advance `last_stamp`: a later fix with the same mtime/size must
                // still reload. Report each bad stamp once so hotkey presses do not flood
                // the log.
                if self.reported_stamp != Some(stamp) {
                    self.reported_stamp = Some(stamp);
                    crate::log::line(&format!("config.json: {e}; keeping the active config"));
                }
                return false;
            }
        };
        self.last_stamp = Some(stamp);
        self.reported_stamp = None;
        if !unknown.is_empty() {
            let keys = unknown.join(", ");
            crate::log::line(&format!("config.json: ignoring unknown keys: {keys}"));
        }
        if new_config == self.config {
            return false;
        }
        crate::log::line("config.json: loaded");
        self.config = new_config;
        true
    }
}

/// Resolves `%APPDATA%\ortho\config.json`, or `None` if `APPDATA` is unset or empty.
fn default_config_path() -> Option<PathBuf> {
    config_path_in(env::var_os("APPDATA"))
}

/// Places `config.json` below the given `APPDATA` value; an empty value names no directory.
fn config_path_in(appdata: Option<OsString>) -> Option<PathBuf> {
    appdata
        .filter(|dir| !dir.is_empty())
        .map(|dir| PathBuf::from(dir).join("ortho").join("config.json"))
}

/// Writes the pretty-printed default configuration to `path`, creating parent directories
/// as needed.
fn write_default_config(path: &Path) {
    if let Some(parent) = path.parent()
        && let Err(e) = fs::create_dir_all(parent)
    {
        crate::log::line(&format!("create config dir failed: {e}"));
        return;
    }
    match serde_json::to_string_pretty(&Config::default()) {
        Ok(json) => {
            if let Err(e) = fs::write(path, json) {
                crate::log::line(&format!("write default config failed: {e}"));
            }
        }
        Err(e) => crate::log::line(&format!("serialize default config failed: {e}")),
    }
}

/// Reads and deserializes [`Config`] from `path`, clamping `gap` to valid bounds.
///
/// Also returns the keys of the file that [`Config`] does not know.
fn read_and_parse(path: &Path) -> Result<(Config, Vec<String>), ConfigError> {
    let raw = fs::read_to_string(path).map_err(ConfigError::Read)?;
    let parsed: Config = serde_json::from_str(&raw).map_err(ConfigError::Parse)?;
    Ok((parsed.sanitized(), unknown_in(&raw)))
}

/// Lists the keys of the JSON text `raw` that the default [`Config`] has no counterpart for.
///
/// The known keys come from serializing the defaults, so the list of fields is not repeated.
fn unknown_in(raw: &str) -> Vec<String> {
    let (Ok(actual), Ok(known)) =
        (serde_json::from_str::<Value>(raw), serde_json::to_value(Config::default()))
    else {
        return Vec::new();
    };
    let mut found = Vec::new();
    collect_unknown(&actual, &known, "", &mut found);
    found.sort_unstable();
    found
}

/// Appends the dotted path of every key of `actual` that `known` lacks to `found`.
fn collect_unknown(actual: &Value, known: &Value, prefix: &str, found: &mut Vec<String>) {
    let (Value::Object(actual), Value::Object(known)) = (actual, known) else {
        return;
    };
    for (key, value) in actual {
        let path = if prefix.is_empty() { key.clone() } else { format!("{prefix}.{key}") };
        match known.get(key) {
            Some(known_value) => collect_unknown(value, known_value, &path, found),
            None => found.push(path),
        }
    }
}

/// Returns `(mtime, size)` so timestamp-preserving or same-second edits are noticed.
fn file_stamp(path: &Path) -> Option<Stamp> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_json_falls_back_to_ortho_defaults() {
        let raw = r#"{ "gap": 14 }"#;
        let parsed = serde_json::from_str::<Config>(raw).unwrap_or_default().sanitized();
        assert_eq!(parsed.gap, 14);
        assert_eq!(parsed.hotkeys.left, "ctrl+alt+left");
        assert_eq!(parsed.hotkeys.almost, "ctrl+alt+enter");
        assert_eq!(parsed.hotkeys.next_monitor, "ctrl+alt+win+right");
    }

    #[test]
    fn negative_or_excessive_gap_is_clamped() {
        let neg = Config { gap: -50, hotkeys: HotkeysConfig::default() }.sanitized();
        let huge = Config { gap: 9999, hotkeys: HotkeysConfig::default() }.sanitized();
        assert_eq!(neg.gap, MIN_GAP);
        assert_eq!(huge.gap, MAX_GAP);
    }

    #[test]
    fn reload_if_changed_recovers_after_bad_json_even_with_identical_stamp() {
        let path = env::temp_dir().join(format!("ortho_test_cfg_{}.json", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut mgr = ConfigManager::load_from(path.clone());
        assert_eq!(mgr.config().gap, DEFAULT_GAP);
        assert!(!mgr.reload_if_changed());

        // 1. Valid edit reloads cleanly (12 bytes, distinct from the 13-byte payloads below).
        fs::write(&path, r#"{ "gap": 7 }"#).unwrap();
        assert!(mgr.reload_if_changed());
        assert_eq!(mgr.config().gap, 7);

        // 2. Save malformed JSON of exact length 13 (`{ "gap": xx }`) and capture its stamp.
        let bad_payload = r#"{ "gap": xx }"#;
        fs::write(&path, bad_payload).unwrap();
        let bad_mtime = fs::metadata(&path).unwrap().modified().unwrap();
        assert!(!mgr.reload_if_changed());
        assert_eq!(mgr.config().gap, 7);

        // 3. Fix the JSON using the exact same byte length (13 bytes) and force the exact
        // same `mtime` as the broken write: because `last_stamp` was not consumed on error,
        // `reload_if_changed` still detects and applies the fix.
        let fixed_payload = r#"{ "gap": 32 }"#;
        assert_eq!(bad_payload.len(), fixed_payload.len());
        fs::write(&path, fixed_payload).unwrap();
        if let Ok(file) = fs::OpenOptions::new().write(true).open(&path) {
            let _ = file.set_modified(bad_mtime);
        }
        assert!(mgr.reload_if_changed());
        assert_eq!(mgr.config().gap, 32);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn invalid_config_at_startup_recovers_when_fixed() {
        let path =
            env::temp_dir().join(format!("ortho_test_cfg_startup_{}.json", std::process::id()));
        let bad_payload = r#"{ "gap": xx }"#;
        let fixed_payload = r#"{ "gap": 32 }"#;
        assert_eq!(bad_payload.len(), fixed_payload.len());
        // The file is already malformed when the manager starts.
        fs::write(&path, bad_payload).unwrap();
        let bad_mtime = fs::metadata(&path).unwrap().modified().unwrap();
        let mut mgr = ConfigManager::load_from(path.clone());
        assert_eq!(mgr.config().gap, DEFAULT_GAP);

        // Fix it with the same byte length and the same mtime: the stamp is identical to
        // the one seen at startup, so only a manager that did not consume it will reload.
        fs::write(&path, fixed_payload).unwrap();
        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(bad_mtime).unwrap();
        drop(file);
        assert!(mgr.reload_if_changed());
        assert_eq!(mgr.config().gap, 32);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn config_path_needs_a_non_empty_appdata() {
        assert_eq!(config_path_in(None), None);
        assert_eq!(config_path_in(Some(OsString::new())), None);
        let appdata = "C:\\Users\\someone\\AppData\\Roaming";
        let expected = PathBuf::from(appdata).join("ortho").join("config.json");
        assert_eq!(config_path_in(Some(OsString::from(appdata))), Some(expected));
    }

    #[test]
    fn manager_without_a_file_keeps_defaults_and_never_reloads() {
        let mut mgr = ConfigManager::without_file();
        assert_eq!(mgr.path(), None);
        assert_eq!(mgr.config(), &Config::default());
        assert!(!mgr.reload_if_changed());
    }

    #[test]
    fn unknown_keys_are_reported_by_dotted_path() {
        let raw = r#"{ "gap": 4, "gapp": 1, "extra": { "x": 1 },
                      "hotkeys": { "left": "a", "lefft": "b" } }"#;
        assert_eq!(unknown_in(raw), ["extra", "gapp", "hotkeys.lefft"]);
    }

    #[test]
    fn default_config_and_malformed_text_have_no_unknown_keys() {
        let defaults = serde_json::to_string(&Config::default()).unwrap();
        assert!(unknown_in(&defaults).is_empty());
        assert!(unknown_in("{ \"gap\": xx }").is_empty());
        assert!(unknown_in("[1, 2]").is_empty());
    }
}
