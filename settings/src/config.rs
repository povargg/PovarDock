//! Read the latest config before each edit, then replace it atomically.

use std::{io::Write, path::PathBuf};

use toml_edit::{DocumentMut, Value};

#[allow(dead_code)]
#[path = "../../src/dock/status_options.rs"]
pub mod status_options;
#[path = "../../src/config_write.rs"]
mod write;
use status_options::StatusPlacement;
#[path = "../../src/dock/order.rs"]
pub mod order;
use crate::portfolio::{GLASS_CONTROLS, PortfolioPalette};

/// The launcher creates its config from the same file.
pub const DEFAULT_CONFIG: &str = include_str!("../../src/default-config.toml");
/// Values for missing keys that differ from the default config. The launcher
/// reads the same file.
const MISSING_KEYS: &str = include_str!("../../src/config-0.3.toml");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub hotkey: String,
    pub desktop_shortcut: String,
    pub win_key: bool,
    pub max_results: i64,
    pub theme: String,
    pub palette: PortfolioPalette,
    pub glass_live: bool,
    pub glass: [i64; GLASS_CONTROLS.len()],
    pub backdrop: String,
    pub check_for_updates: bool,
    pub show_recent: bool,
    pub search_url: String,
    pub file_search: bool,
    pub file_result_position: String,
    pub file_search_exclude: Vec<String>,
    pub file_search_everything: bool,
    pub position: String,
    pub windows_taskbar_only: bool,
    pub dock: bool,
    pub dock_autohide: bool,
    pub dock_search_button: bool,
    pub dock_icon_size: i64,
    pub dock_corner_radius: i64,
    pub dock_order: [order::Section; 9],
    /// `#RRGGBB` or `#RRGGBBAA`, or empty for the theme's colors.
    pub dock_color: String,
    /// `"pointer"`, `"main"`, or a screen's ID.
    pub dock_screen: String,
    pub hide_taskbar: bool,
    pub window_list: String,
    pub dock_status_group: Vec<String>,
    pub dock_status_icons: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self::from_document(&DEFAULT_CONFIG.parse().expect("valid default config")).expect("valid default values")
    }
}

impl Config {
    fn from_document(doc: &DocumentMut) -> Result<Self, String> {
        let defaults: DocumentMut = DEFAULT_CONFIG.parse().expect("valid default config");
        let missing: DocumentMut = MISSING_KEYS.parse().expect("valid missing keys");
        let get = |key: &str| doc.get(key).or_else(|| missing.get(key)).unwrap_or(&defaults[key]);
        let string = |key: &str| {
            get(key)
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{key} must be a string."))
        };
        let boolean = |key: &str| {
            get(key)
                .as_bool()
                .ok_or_else(|| format!("{key} must be true or false."))
        };
        let theme = string("theme")?;
        choice(&theme, &["system", "dark", "light"], "theme")?;
        let palette_key = string("palette")?;
        let palette = PortfolioPalette::CHOICES
            .iter()
            .find_map(|&(palette, key, _)| (key == palette_key).then_some(palette))
            .ok_or("Unknown color palette.")?;
        let glass_live = boolean("glass_live")?;
        let glass = GLASS_CONTROLS.map(|(key, _, max, default)| get(key).as_integer().unwrap_or(default).clamp(0, max));
        let backdrop = string("backdrop")?;
        choice(&backdrop, &["acrylic", "mica", "solid"], "backdrop")?;
        let position = match string("position")?.as_str() {
            "top" => "center".to_string(),
            other => other.to_owned(),
        };
        choice(&position, &["center", "bottom"], "position")?;
        let window_list = string("window_list")?;
        choice(&window_list, &["always", "multiple", "off"], "window_list")?;
        let file_result_position = string("file_result_position")?;
        choice(
            &file_result_position,
            &["auto", "above", "below"],
            "file_result_position",
        )?;
        let dock_icon_size = get("dock_icon_size")
            .as_integer()
            .filter(|value| *value >= 0)
            .ok_or("dock_icon_size must be a positive whole number of DIP.")?
            .clamp(24, 40);
        let dock_corner_radius = get("dock_corner_radius")
            .as_integer()
            .filter(|value| *value >= 0)
            .ok_or("dock_corner_radius must be a nonnegative whole number of DIP.")?
            .min(32);
        let dock_color = string("dock_color")?;
        validate_color(&dock_color)?;
        let max_results = get("max_results")
            .as_integer()
            .filter(|value| *value >= 0)
            .ok_or("max_results must be a positive whole number.")?
            .clamp(1, 20);
        let file_search_exclude = get("file_search_exclude")
            .as_array()
            .ok_or("file_search_exclude must be a list of folder names.")?
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| "Each excluded folder name must be a string.".into())
            })
            .collect::<Result<Vec<_>, String>>()?;
        let list = |key: &str| -> Result<Vec<String>, String> {
            get(key)
                .as_array()
                .ok_or_else(|| format!("{key} must be a list of status names."))?
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| format!("{key} entries must be strings."))
                })
                .collect()
        };
        let placement = StatusPlacement::new(&list("dock_status_group")?, &list("dock_status_icons")?);
        Ok(Self {
            hotkey: string("hotkey")?,
            desktop_shortcut: string("desktop_shortcut")?,
            win_key: boolean("win_key")?,
            max_results,
            theme,
            palette,
            glass_live,
            glass,
            backdrop,
            check_for_updates: boolean("check_for_updates")?,
            show_recent: boolean("show_recent")?,
            search_url: string("search_url")?,
            file_search: boolean("file_search")?,
            file_result_position,
            file_search_exclude,
            file_search_everything: boolean("file_search_everything")?,
            position,
            windows_taskbar_only: boolean("windows_taskbar_only")?,
            dock: boolean("dock")?,
            dock_autohide: boolean("dock_autohide")?,
            dock_search_button: boolean("dock_search_button")?,
            dock_icon_size,
            dock_corner_radius,
            dock_order: order::section_order(
                get("dock_order")
                    .as_array()
                    .into_iter()
                    .flat_map(|array| array.iter().filter_map(Value::as_str)),
            ),
            dock_color,
            dock_screen: string("dock_screen")?,
            hide_taskbar: boolean("hide_taskbar")?,
            window_list,
            dock_status_group: placement.names(true),
            dock_status_icons: placement.names(false),
        })
    }
}

fn choice(value: &str, choices: &[&str], key: &str) -> Result<(), String> {
    if choices.contains(&value) {
        Ok(())
    } else {
        Err(format!("{key} must be {}.", choices.join(", ")))
    }
}

/// Accepts an empty color (the theme's) or `#RRGGBB` / `#RRGGBBAA`, as the launcher reads it.
pub fn validate_color(value: &str) -> Result<(), String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(());
    }
    match value.strip_prefix('#') {
        Some(hex) if matches!(hex.len(), 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit()) => Ok(()),
        _ => Err("Use a color like #1E3A8A, or #1E3A8AC0 to set its opacity.".into()),
    }
}

/// Splits a valid, non-empty color into `0xRRGGBB` and its opacity byte.
pub fn color_parts(value: &str) -> Option<(u32, u8)> {
    validate_color(value).ok()?;
    let hex = value.trim().strip_prefix('#')?;
    let rgb = u32::from_str_radix(&hex[..6], 16).ok()?;
    let alpha = if hex.len() == 8 {
        u8::from_str_radix(&hex[6..], 16).ok()?
    } else {
        // The launcher's strength for a color without one.
        0xBF
    };
    Some((rgb, alpha))
}

pub fn validate_url(value: &str) -> Result<(), String> {
    if value.contains("{query}") {
        Ok(())
    } else {
        Err("Add {query} where the search text should go.".into())
    }
}

pub fn path() -> Result<PathBuf, String> {
    std::env::var_os("APPDATA")
        .map(|root| PathBuf::from(root).join(crate::channel::DATA_DIR).join("config.toml"))
        .ok_or_else(|| "Windows did not provide the AppData folder.".into())
}

pub struct Store {
    pub path: PathBuf,
}

impl Store {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn document(&self) -> Result<DocumentMut, String> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => DEFAULT_CONFIG.to_owned(),
            Err(error) => return Err(format!("Cannot read config.toml: {error}")),
        };
        text.parse()
            .map_err(|error| format!("Cannot parse config.toml: {error}"))
    }

    pub fn load(&self) -> Result<Config, String> {
        Config::from_document(&self.document()?)
    }

    /// Create the default file only when no config exists.
    pub fn ensure_exists(&self) -> Result<(), String> {
        if self.path.exists() {
            return Ok(());
        }
        let parent = self.path.parent().ok_or("The config path has no folder.")?;
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
        file.write_all(DEFAULT_CONFIG.as_bytes())
            .and_then(|()| file.as_file().sync_all())
            .map_err(|error| error.to_string())?;
        match file.persist_noclobber(&self.path) {
            Ok(_) => Ok(()),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(format!("Cannot create config.toml: {}", error.error)),
        }
    }

    pub fn set(&self, key: &str, value: Value) -> Result<Config, String> {
        validate_edit(key, &value)?;
        let _lock = write::edit_lock(&self.path)?;
        let mut doc = self.document()?;
        // Refuse to replace a config whose existing fields have invalid types.
        Config::from_document(&doc)?;
        if matches!(key, "dock_status_group" | "dock_status_icons") {
            let current = Config::from_document(&doc)?;
            let other_key = if key == "dock_status_group" {
                "dock_status_icons"
            } else {
                "dock_status_group"
            };
            let other = if key == "dock_status_group" {
                current.dock_status_icons
            } else {
                current.dock_status_group
            };
            let next = value.as_array().expect("validated list");
            let remaining: toml_edit::Array = other
                .iter()
                .filter(|name| !next.iter().any(|v| v.as_str() == Some(name.as_str())))
                .map(String::as_str)
                .collect();
            write::replace(&mut doc, other_key, remaining.into());
        }
        write::replace(&mut doc, key, value);
        let config = Config::from_document(&doc)?;
        write::save(&self.path, &doc)?;
        Ok(config)
    }
}

fn validate_edit(key: &str, value: &Value) -> Result<(), String> {
    if let Some((_, label, max, _)) = GLASS_CONTROLS.iter().find(|(name, _, _, _)| *name == key) {
        return value
            .as_integer()
            .filter(|value| (0..=*max).contains(value))
            .map(|_| ())
            .ok_or_else(|| format!("Choose {label} between 0% and {max}%."));
    }
    match key {
        "dock_order"
            if value.as_array().is_some_and(|array| {
                array.len() == order::DEFAULT_ORDER.len()
                    && order::DEFAULT_ORDER
                        .into_iter()
                        .all(|section| array.iter().any(|v| v.as_str() == Some(section.name())))
            }) => {}
        "dock_status_group" | "dock_status_icons" => {
            let values = value.as_array().ok_or("Choose a list of status names.")?;
            let mut seen = Vec::new();
            for value in values {
                let name = value.as_str().ok_or("Status names must be text.")?;
                choice(name, &["sound", "battery", "wifi", "bluetooth"], key)?;
                if seen.contains(&name) {
                    return Err("Each status name must appear only once.".into());
                }
                seen.push(name);
            }
        }
        "desktop_shortcut" => {
            crate::desktop_modifiers(value.as_str().ok_or("Desktop shortcut must be text.")?)?;
        }
        "hotkey" => {
            crate::hotkey::parse(value.as_str().ok_or("Shortcut must be text.")?)?;
        }
        "win_key" | "check_for_updates" | "glass_live" | "windows_taskbar_only" if !value.is_bool() => {
            return Err(format!("{key} must be true or false."));
        }
        "win_key" | "check_for_updates" | "glass_live" | "windows_taskbar_only" => {}
        "search_url" => validate_url(value.as_str().ok_or("Search URL must be text.")?)?,
        "file_result_position" => choice(
            value.as_str().ok_or("File result position must be text.")?,
            &["auto", "above", "below"],
            key,
        )?,
        "max_results" if !value.as_integer().is_some_and(|value| (1..=20).contains(&value)) => {
            return Err("Choose between 1 and 20 results.".into());
        }
        "position" if !matches!(value.as_str(), Some("center" | "bottom")) => {
            return Err("position must be center or bottom.".into());
        }
        "dock_color" => validate_color(value.as_str().ok_or("Dock color must be text.")?)?,
        "dock_screen" if !value.is_str() => return Err("dock_screen must be text.".into()),
        "dock_icon_size" if !value.as_integer().is_some_and(|size| (24..=40).contains(&size)) => {
            return Err("Choose an app icon size between 24 and 40 DIP.".into());
        }
        "dock_corner_radius" if !value.as_integer().is_some_and(|radius| (0..=32).contains(&radius)) => {
            return Err("Choose a dock corner radius between 0 and 32 DIP.".into());
        }
        "theme"
        | "palette"
        | "backdrop"
        | "max_results"
        | "show_recent"
        | "file_search"
        | "file_search_exclude"
        | "file_search_everything"
        | "position"
        | "dock"
        | "dock_autohide"
        | "dock_search_button"
        | "dock_icon_size"
        | "dock_corner_radius"
        | "dock_screen"
        | "hide_taskbar" => {}
        "window_list" if !matches!(value.as_str(), Some("always" | "multiple" | "off")) => {
            return Err("window_list must be always, multiple or off.".into());
        }
        "window_list" => {}
        _ => return Err(format!("Unknown setting: {key}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_every_default_key_using_the_settings_editor() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        let defaults: DocumentMut = DEFAULT_CONFIG.parse().unwrap();
        for (key, item) in defaults.iter() {
            store
                .set(key, item.as_value().unwrap().clone())
                .unwrap_or_else(|error| panic!("{key}: {error}"));
        }
        assert!(!store.set("check_for_updates", false.into()).unwrap().check_for_updates);
        assert_eq!(
            store.set("palette", "liquid-glass".into()).unwrap().palette,
            PortfolioPalette::LiquidGlass
        );
        assert!(store.set("glass_edge", 101.into()).is_err());
        assert_eq!(store.set("glass_dispersion", 175.into()).unwrap().glass[3], 175);
    }

    #[test]
    fn glass_capture_and_blur_options_validate_independently() {
        assert!(validate_edit("glass_live", &true.into()).is_ok());
        assert!(validate_edit("glass_live", &"true".into()).is_err());
        assert!(validate_edit("glass_blur", &0.into()).is_ok());
        assert!(validate_edit("glass_blur", &100.into()).is_ok());
        assert!(validate_edit("glass_blur", &101.into()).is_err());
    }

    #[test]
    fn older_configs_default_to_native_glass_and_new_values_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        std::fs::write(&store.path, "palette = 'liquid-glass'\n").unwrap();

        let migrated = store.load().unwrap();
        assert!(!migrated.glass_live);
        assert_eq!(migrated.glass[5], 55);

        assert!(store.set("glass_live", true.into()).unwrap().glass_live);
        assert_eq!(store.set("glass_blur", 72.into()).unwrap().glass[5], 72);
        let reloaded = store.load().unwrap();
        assert!(reloaded.glass_live);
        assert_eq!(reloaded.glass[5], 72);
    }

    #[test]
    fn status_lists_validate_normalize_and_move_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        std::fs::write(&store.path, "# keep me\ndock_status_group = ['wifi', 'sound', 'sound', 'bad']\ndock_status_icons = ['wifi', 'battery']\n").unwrap();
        let config = store.load().unwrap();
        assert_eq!(config.dock_status_group, ["sound", "wifi"]);
        assert_eq!(config.dock_status_icons, ["battery"]);
        for invalid in [
            Value::from(3),
            Value::Array(["bad"].into_iter().collect()),
            Value::Array(["sound", "sound"].into_iter().collect()),
            Value::Array([Value::from(3)].into_iter().collect()),
        ] {
            assert!(store.set("dock_status_icons", invalid).is_err());
        }
        let config = store
            .set(
                "dock_status_icons",
                Value::Array(["sound", "battery"].into_iter().collect()),
            )
            .unwrap();
        assert_eq!(config.dock_status_group, ["wifi"]);
        assert_eq!(config.dock_status_icons, ["sound", "battery"]);
        let config = store
            .set(
                "dock_status_group",
                Value::Array(["sound", "battery", "wifi"].into_iter().collect()),
            )
            .unwrap();
        assert!(config.dock_status_icons.is_empty());
        assert_eq!(config.dock_status_group, ["sound", "battery", "wifi"]);
        assert!(std::fs::read_to_string(&store.path).unwrap().contains("# keep me"));
        let old = Config::from_document(&"".parse().unwrap()).unwrap();
        assert_eq!(old.dock_status_group, ["sound", "battery", "wifi", "bluetooth"]);
        assert!(old.dock_status_icons.is_empty());
    }

    #[test]
    fn defaults_match_launcher() {
        let config = Config::default();
        assert_eq!(config.hotkey, "Alt+Space");
        assert_eq!(config.max_results, 8);
        assert_eq!(config.theme, "system");
        assert_eq!(config.backdrop, "acrylic");
        assert!(config.show_recent && config.file_search);
        assert_eq!(config.file_search_exclude.len(), 14);
        assert_eq!(config.position, "bottom");
        assert!(!config.windows_taskbar_only);
        assert!(config.dock && config.dock_autohide && config.hide_taskbar);
        assert!(config.dock_search_button);
        assert_eq!(config.dock_icon_size, 32);
        // A config from Wisp 0.3 has no dock keys and keeps the taskbar, as in the launcher.
        let old = Config::from_document(&"hotkey = 'Alt+Space'".parse().unwrap()).unwrap();
        assert!(!old.dock && !old.hide_taskbar);
        assert_eq!(old.position, "center");
        assert_eq!(old.max_results, config.max_results);
        assert_eq!(config.window_list, "always");
        assert_eq!(old.window_list, "always");
        assert_eq!(Config::from_document(&DEFAULT_CONFIG.parse().unwrap()).unwrap(), config);
    }

    #[test]
    fn saves_windows_taskbar_mode_as_a_single_setting() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        let original = store.load().unwrap();
        let mut enabled = original.clone();
        enabled.windows_taskbar_only = true;
        store.set("windows_taskbar_only", true.into()).unwrap();
        assert_eq!(store.load().unwrap(), enabled);
        store.set("windows_taskbar_only", false.into()).unwrap();
        assert_eq!(store.load().unwrap(), original);
    }

    #[test]
    fn preserves_comments_unknown_keys_and_latest_external_changes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        std::fs::write(
            &store.path,
            "# User note\nhotkey = 'Alt+Space' # Keep this\ncustom = 42\n",
        )
        .unwrap();
        store.set("hotkey", "Ctrl+F12".into()).unwrap();
        let saved = std::fs::read_to_string(&store.path).unwrap();
        assert!(saved.contains("# User note"));
        assert!(saved.contains("# Keep this"));
        assert!(saved.contains("custom = 42"));
        std::fs::write(&store.path, saved.replace("custom = 42", "custom = 99")).unwrap();
        store.set("show_recent", false.into()).unwrap();
        assert!(std::fs::read_to_string(&store.path).unwrap().contains("custom = 99"));
        assert!(!store.load().unwrap().show_recent);
        let mut files: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        files.sort();
        assert_eq!(files, ["config.lock", "config.toml"]);
    }

    #[test]
    fn never_overwrites_broken_or_unreadable_config() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        for text in [
            "theme = [",
            "show_recent = 'yes'",
            "theme = 'blue'",
            "file_search_exclude = [42]",
        ] {
            std::fs::write(&store.path, text).unwrap();
            assert!(store.load().is_err());
            assert!(store.set("hotkey", "Ctrl+Space".into()).is_err());
            assert_eq!(std::fs::read_to_string(&store.path).unwrap(), text);
        }
        std::fs::write(&store.path, [0xff, 0xfe]).unwrap();
        assert!(store.set("hotkey", "Ctrl+Space".into()).is_err());
        assert_eq!(std::fs::read(&store.path).unwrap(), [0xff, 0xfe]);
    }

    #[test]
    fn keeps_comments_inside_folder_arrays() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        std::fs::write(
            &store.path,
            "file_search_exclude = [\n  # Keep generated files out\n  'target',\n  # Keep this note too\n]\n",
        )
        .unwrap();
        let array: toml_edit::Array = ["target", "build"].into_iter().collect();
        store.set("file_search_exclude", Value::Array(array)).unwrap();
        let saved = std::fs::read_to_string(&store.path).unwrap();
        assert!(saved.contains("# Keep generated files out"));
        assert!(saved.contains("'target'"));
        assert!(saved.contains("# Keep this note too"));
        assert_eq!(store.load().unwrap().file_search_exclude, ["target", "build"]);
    }

    #[test]
    fn creates_defaults_without_replacing_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("nested/config.toml"));
        store.ensure_exists().unwrap();
        assert_eq!(std::fs::read_to_string(&store.path).unwrap(), DEFAULT_CONFIG);
        std::fs::write(&store.path, "# Keep my file").unwrap();
        store.ensure_exists().unwrap();
        assert_eq!(std::fs::read_to_string(&store.path).unwrap(), "# Keep my file");
    }

    #[test]
    fn validates_edits_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        for (key, value) in [
            ("hotkey", Value::from("Ctrl")),
            ("search_url", "https://example.com".into()),
            ("max_results", 0.into()),
            ("max_results", 21.into()),
            ("theme", "blue".into()),
            ("window_list", "sometimes".into()),
            ("dock_icon_size", 23.into()),
            ("dock_icon_size", 41.into()),
            ("dock_color", "blue".into()),
            ("dock_color", "#12345".into()),
            ("unknown", true.into()),
        ] {
            assert!(store.set(key, value).is_err(), "{key}");
        }
        assert!(!store.path.exists());
        assert!(validate_url("https://example.com/?q={query}").is_ok());
        assert!(validate_url("https://example.com/?q={QUERY}").is_err());
        assert_eq!(store.set("max_results", 20.into()).unwrap().max_results, 20);
        assert_eq!(store.set("dock_icon_size", 40.into()).unwrap().dock_icon_size, 40);
        assert_eq!(
            store.set("dock_color", "#1E3A8AC0".into()).unwrap().dock_color,
            "#1E3A8AC0"
        );
        assert_eq!(store.set("dock_color", "".into()).unwrap().dock_color, "");
        assert_eq!(color_parts("#1E3A8A"), Some((0x1E3A8A, 0xBF)));
        assert_eq!(color_parts("#1E3A8A40"), Some((0x1E3A8A, 0x40)));
        assert_eq!(color_parts(""), None);
    }

    #[test]
    fn matches_launcher_result_clamping_and_rejects_negative_numbers() {
        for (value, expected) in [(0, 1), (30, 20), (5, 5)] {
            let doc = format!("max_results = {value}").parse().unwrap();
            assert_eq!(Config::from_document(&doc).unwrap().max_results, expected);
        }
        assert!(Config::from_document(&"max_results = -1".parse().unwrap()).is_err());
        // The launcher reads the size as unsigned, so Settings rejects a negative one too.
        assert!(Config::from_document(&"dock_icon_size = -1".parse().unwrap()).is_err());
    }

    #[test]
    fn saves_dock_corner_radius_at_both_ends_of_the_range() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        assert!(store.set("dock_corner_radius", (-1).into()).is_err());
        assert!(store.set("dock_corner_radius", 33.into()).is_err());
        std::fs::write(&store.path, "dock = true\n").unwrap();
        assert_eq!(store.load().unwrap().dock_corner_radius, 8);
        for value in [0, 32] {
            assert_eq!(
                store
                    .set("dock_corner_radius", value.into())
                    .unwrap()
                    .dock_corner_radius,
                value
            );
            assert_eq!(store.load().unwrap().dock_corner_radius, value);
        }
    }

    #[test]
    fn clamps_app_icon_size_to_supported_range() {
        for (value, expected) in [(0, 24), (24, 24), (32, 32), (40, 40), (100, 40)] {
            let doc = format!("dock_icon_size = {value}").parse().unwrap();
            assert_eq!(Config::from_document(&doc).unwrap().dock_icon_size, expected);
        }
    }

    #[test]
    fn win_key_round_trips_without_changing_the_shortcut() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        std::fs::write(&store.path, "# keep me\nhotkey = 'Ctrl+F12'\n").unwrap();
        assert!(!store.load().unwrap().win_key);
        let enabled = store.set("win_key", true.into()).unwrap();
        assert!(enabled.win_key);
        assert_eq!(enabled.hotkey, "Ctrl+F12");
        assert!(!store.set("win_key", false.into()).unwrap().win_key);
        assert!(store.set("win_key", "true".into()).is_err());
        assert!(std::fs::read_to_string(&store.path).unwrap().contains("# keep me"));
    }

    #[test]
    fn file_result_position_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        std::fs::write(&store.path, "# Keep my comment\nshow_recent = false\n").unwrap();
        assert_eq!(store.load().unwrap().file_result_position, "auto");
        for value in ["above", "below", "auto"] {
            store.set("file_result_position", value.into()).unwrap();
            let config = store.load().unwrap();
            assert_eq!(config.file_result_position, value);
            assert!(!config.show_recent);
        }
        assert!(store.set("file_result_position", "left".into()).is_err());
        assert!(
            std::fs::read_to_string(&store.path)
                .unwrap()
                .contains("# Keep my comment")
        );
    }

    #[test]
    fn dock_search_button_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        std::fs::write(
            &store.path,
            "# keep me
hotkey = 'Ctrl+F12'
",
        )
        .unwrap();
        assert!(store.load().unwrap().dock_search_button);
        assert!(
            !store
                .set("dock_search_button", false.into())
                .unwrap()
                .dock_search_button
        );
        assert!(store.set("dock_search_button", true.into()).unwrap().dock_search_button);
        assert!(std::fs::read_to_string(&store.path).unwrap().contains("# keep me"));
    }
}
