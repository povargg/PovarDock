//! TOML config in `%APPDATA%\wisp\config.toml`.

use std::path::PathBuf;
use std::time::SystemTime;

use serde::Deserialize;

use crate::portfolio::{GLASS_CONTROLS, PortfolioPalette};
use crate::util;

#[path = "config_write.rs"]
mod write;

/// wisp-settings includes the same file, so both apps create the same config.
const DEFAULT_CONFIG: &str = include_str!("default-config.toml");
/// Values for missing keys that differ from the default config, shared with wisp-settings.
const MISSING_KEYS: &str = include_str!("config-0.3.toml");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    System,
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backdrop {
    Acrylic,
    Mica,
    Solid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Position {
    #[serde(alias = "top")]
    Center,
    /// The query box sits at the bottom of the screen, where the dock is.
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileResultPosition {
    Auto,
    Above,
    Below,
}

impl FileResultPosition {
    /// Bottom-aligned launcher rows are displayed in reverse screen order.
    pub fn files_first(self, bottom: bool) -> bool {
        match self {
            Self::Auto => false,
            Self::Above => !bottom,
            Self::Below => bottom,
        }
    }
}

/// When hovering an app shows its window list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum WindowListMode {
    Multiple,
    #[default]
    Always,
    Off,
}

/// Keys missing from the user's file take their value from `config-0.3.toml`,
/// then from the default config, as in wisp-settings, so both apps agree on
/// what an old config means.
#[derive(Debug, Deserialize)]
pub struct Config {
    pub check_for_updates: bool,
    pub windows_taskbar_only: bool,
    pub hide_taskbar: bool,
    pub dock: bool,
    pub dock_autohide: bool,
    pub dock_search_button: bool,
    pub dock_icon_size: usize,
    pub dock_corner_radius: usize,
    pub dock_order: Vec<String>,
    pub dock_status_group: Vec<String>,
    pub dock_status_icons: Vec<String>,
    /// `#RRGGBB` or `#RRGGBBAA`, or empty for the theme's colors.
    pub dock_color: String,
    /// `"pointer"`, `"main"`, or a screen's ID from Settings.
    pub dock_screen: String,
    pub hotkey: String,
    pub desktop_shortcut: String,
    pub win_key: bool,
    pub max_results: usize,
    pub theme: Theme,
    pub palette: PortfolioPalette,
    pub glass_live: bool,
    #[serde(skip)]
    pub glass: [u8; GLASS_CONTROLS.len()],
    pub backdrop: Backdrop,
    pub position: Position,
    pub show_recent: bool,
    pub search_url: String,
    pub file_search: bool,
    pub file_result_position: FileResultPosition,
    pub file_search_exclude: Vec<String>,
    pub file_search_everything: bool,
    pub window_list: WindowListMode,
}

impl Default for Config {
    fn default() -> Self {
        Self::parse(DEFAULT_CONFIG).expect("valid default config")
    }
}

impl Config {
    pub fn dock_enabled(&self) -> bool {
        self.dock && !self.windows_taskbar_only
    }

    pub fn taskbar_hiding_enabled(&self) -> bool {
        self.hide_taskbar && !self.windows_taskbar_only
    }

    pub fn win_key_enabled(&self) -> bool {
        self.win_key && !self.windows_taskbar_only
    }

    /// The dock's color, or `None` for the theme's colors.
    pub fn dock_tint(&self) -> Option<crate::theme::Tint> {
        crate::theme::Tint::parse(&self.dock_color)
    }

    pub fn path() -> PathBuf {
        util::data_dir().join("config.toml")
    }

    pub fn modified() -> Option<SystemTime> {
        std::fs::metadata(Self::path()).and_then(|m| m.modified()).ok()
    }

    /// Creates the default config on first run. Returns defaults and an error
    /// if the file cannot be read or parsed.
    pub fn load() -> (Config, Option<String>) {
        Self::read().unwrap_or_else(|error| (Config::default(), Some(error)))
    }

    /// Reads the config, creating the default one on first run. `Err` means
    /// the file cannot be read or parsed. A warning comes with a config that
    /// is usable, where one value fell back to its default.
    pub fn read() -> Result<(Config, Option<String>), String> {
        let path = Self::path();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let _ = std::fs::write(&path, DEFAULT_CONFIG);
                DEFAULT_CONFIG.to_string()
            }
            // Preserve unreadable files, including locked files and invalid UTF-8.
            Err(e) => return Err(format!("config.toml: {e}")),
        };
        let mut config = Self::parse(&text).map_err(|e| format!("config.toml: {}", e.message()))?;
        config.max_results = config.max_results.clamp(1, 20);
        config.dock_icon_size = config.dock_icon_size.clamp(24, 40);
        config.dock_corner_radius = config.dock_corner_radius.min(32);
        let warning = config.drop_unusable_color();
        Ok((config, warning))
    }

    /// Clears a `dock_color` that is not a color, which returns the dock to
    /// the theme's colors, and says what was wrong with it.
    fn drop_unusable_color(&mut self) -> Option<String> {
        if self.dock_color.trim().is_empty() || self.dock_tint().is_some() {
            return None;
        }
        let warning = format!(
            "config.toml: dock_color \"{}\" must look like #1E3A8A or #1E3A8AC0. Using the theme's colors.",
            self.dock_color
        );
        self.dock_color.clear();
        Some(warning)
    }

    /// Reads a config, taking each missing key from `config-0.3.toml` or the
    /// default config.
    fn parse(text: &str) -> Result<Config, toml::de::Error> {
        let mut table: toml::Table = toml::from_str(DEFAULT_CONFIG)?;
        table.extend(toml::from_str::<toml::Table>(MISSING_KEYS)?);
        table.extend(toml::from_str::<toml::Table>(text)?);
        let glass = GLASS_CONTROLS.map(|(key, _, max, default)| {
            table
                .get(key)
                .and_then(toml::Value::as_integer)
                .unwrap_or(default)
                .clamp(0, max) as u8
        });
        let names = table
            .get("dock_order")
            .and_then(toml::Value::as_array)
            .map(|values| values.iter().filter_map(toml::Value::as_str).collect::<Vec<_>>())
            .unwrap_or_default();
        let order = crate::dock::logic::section_order(names);
        table.insert(
            "dock_order".into(),
            toml::Value::Array(
                order
                    .iter()
                    .map(|section| toml::Value::String(section.name().into()))
                    .collect(),
            ),
        );
        let mut config: Config = table.try_into()?;
        config.glass = glass;
        let placement = crate::dock::logic::StatusPlacement::new(&config.dock_status_group, &config.dock_status_icons);
        config.dock_status_group = placement.names(true);
        config.dock_status_icons = placement.names(false);
        Ok(config)
    }

    /// Rereads the user's file and edits only the row order, preserving comments.
    pub fn save_order(names: &[&str]) -> Result<(), String> {
        Self::write_order(&Self::path(), names)
    }

    fn write_order(path: &std::path::Path, names: &[&str]) -> Result<(), String> {
        let _lock = write::edit_lock(path)?;
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => DEFAULT_CONFIG.into(),
            Err(error) => return Err(format!("Cannot read config.toml: {error}")),
        };
        Self::parse(&text).map_err(|error| error.to_string())?;
        let mut doc: toml_edit::DocumentMut = text.parse().map_err(|error: toml_edit::TomlError| error.to_string())?;
        let order = crate::dock::logic::section_order(names.iter().copied());
        let array: toml_edit::Array = order.iter().map(|section| section.name()).collect();
        write::replace(&mut doc, "dock_order", array.into());
        write::save(path, &doc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_result_position_matches_both_launcher_orientations() {
        let auto = Config::parse("").unwrap().file_result_position;
        assert_eq!(auto, FileResultPosition::Auto);
        assert!(!auto.files_first(false));
        assert!(!auto.files_first(true));

        let above = Config::parse("file_result_position = 'above'")
            .unwrap()
            .file_result_position;
        assert!(above.files_first(false));
        assert!(!above.files_first(true));

        let below = Config::parse("file_result_position = 'below'")
            .unwrap()
            .file_result_position;
        assert!(!below.files_first(false));
        assert!(below.files_first(true));
    }

    #[test]
    fn portfolio_themes_load_in_both_modes_with_the_original_config_defaults() {
        let original = Config::parse("hotkey = 'Ctrl+Space'\ntheme = 'light'\ndock = true").unwrap();
        assert_eq!(original.palette, PortfolioPalette::Windows);
        assert_eq!(original.glass, [100, 100, 100, 100, 30, 55]);
        assert!(!original.glass_live);
        let live_glass = Config::parse("glass_live = true\nglass_blur = 77").unwrap();
        assert!(live_glass.glass_live);
        assert_eq!(live_glass.glass[5], 77);
        for (palette, name, _) in PortfolioPalette::CHOICES {
            let text = format!("palette = '{name}'\nglass_edge = 500\nglass_distortion = -10");
            let config = Config::parse(&text).unwrap();
            assert_eq!(config.palette, palette);
            assert_eq!(config.glass, [100, 100, 0, 100, 100, 55]);
            if palette != PortfolioPalette::Windows {
                assert_ne!(
                    palette.colors(true).unwrap().surface,
                    palette.colors(false).unwrap().surface
                );
            }
        }
    }

    #[test]
    fn order_defaults_normalizes_and_preserves_other_config_edits() {
        let default = Config::default().dock_order;
        assert_eq!(Config::parse("").unwrap().dock_order, default);
        assert_eq!(
            Config::parse("dock_order = ['clock', 'unknown', 'clock', 'apps']")
                .unwrap()
                .dock_order,
            [
                "launcher",
                "clock",
                "apps",
                "tray",
                "status",
                "sound",
                "battery",
                "wifi",
                "bluetooth"
            ]
        );
        assert_eq!(Config::parse("dock_order = 3").unwrap().dock_order, default);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let text = "# My config\nhotkey = 'Ctrl+Space' # Keep me\ndock_order = ['clock', 'apps'] # My row\n[extra]\nvalue = 42\n";
        std::fs::write(&path, text).unwrap();
        Config::write_order(&path, &["status", "clock"]).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("hotkey = 'Ctrl+Space' # Keep me"));
        assert!(saved.contains("# My row"));
        assert!(saved.contains("[extra]\nvalue = 42"));
        assert_eq!(
            Config::parse(&saved).unwrap().dock_order,
            [
                "launcher",
                "apps",
                "tray",
                "status",
                "sound",
                "battery",
                "wifi",
                "bluetooth",
                "clock"
            ]
        );
        std::fs::write(&path, "hotkey = [").unwrap();
        assert!(Config::write_order(&path, &["apps"]).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hotkey = [");
    }

    #[test]
    fn legacy_pins_are_ignored() {
        let config = Config::parse("dock = true\ndock_apps = ['old.app']").unwrap();
        assert!(config.dock);
    }

    #[test]
    fn window_list_defaults_to_always() {
        assert_eq!(super::WindowListMode::default(), super::WindowListMode::Always);
        assert_eq!(Config::default().window_list, super::WindowListMode::Always);
        assert_eq!(
            Config::parse("dock = true").unwrap().window_list,
            super::WindowListMode::Always
        );
    }

    #[test]
    fn window_list_modes_deserialize() {
        for (value, expected) in [
            ("multiple", super::WindowListMode::Multiple),
            ("always", super::WindowListMode::Always),
            ("off", super::WindowListMode::Off),
        ] {
            let config = Config::parse(&format!("window_list = '{value}'")).unwrap();
            assert_eq!(config.window_list, expected);
        }
    }

    #[test]
    fn missing_keys_keep_a_config_from_before_the_dock() {
        // A Wisp 0.3 config has none of the dock's keys and keeps the taskbar.
        let config = Config::parse("hotkey = \"Ctrl+Space\"").unwrap();
        assert_eq!((config.hotkey.as_str(), config.max_results), ("Ctrl+Space", 8));
        assert!(!config.dock_enabled() && !config.taskbar_hiding_enabled());
        assert!(!config.win_key);
        assert_eq!(config.position, Position::Center);
        // A new config has them all.
        let default = Config::default();
        assert!(default.dock_enabled() && default.taskbar_hiding_enabled());
        assert_eq!(default.dock_icon_size, 32);
        assert_eq!(config.dock_corner_radius, 8);
        assert_eq!(default.dock_corner_radius, 8);
        assert_eq!(default.dock_tint(), None);
        assert_eq!(config.dock_color, "");
        assert_eq!(default.position, Position::Bottom);
        assert!(Config::parse("dock = \"yes\"").is_err());
    }

    #[test]
    fn windows_taskbar_mode_overrides_dock_settings_without_changing_shortcuts() {
        for dock in [false, true] {
            for hide_taskbar in [false, true] {
                let mut config = Config::parse(&format!(
                    "windows_taskbar_only = true\ndock = {dock}\nhide_taskbar = {hide_taskbar}\nwin_key = true\ndesktop_shortcut = 'Win'"
                ))
                .unwrap();
                assert!(!config.dock_enabled() && !config.taskbar_hiding_enabled());
                assert!(!config.win_key_enabled());
                assert_eq!(config.desktop_shortcut, "Win");
                config.windows_taskbar_only = false;
                assert_eq!(config.dock_enabled(), dock);
                assert_eq!(config.taskbar_hiding_enabled(), hide_taskbar);
                assert!(config.win_key_enabled());
            }
        }
    }

    #[test]
    fn win_key_is_opt_in_and_requires_a_boolean() {
        assert!(!Config::default().win_key);
        assert!(Config::parse("win_key = true").unwrap().win_key);
        assert!(Config::parse("win_key = 'true'").is_err());
    }

    #[test]
    fn an_unusable_dock_color_falls_back_to_the_theme() {
        for bad in ["#12345", "blue"] {
            let mut config = Config::parse(&format!("dock_color = '{bad}'\nmax_results = 5")).unwrap();
            assert!(config.drop_unusable_color().unwrap().contains(bad));
            // The rest of the config still applies.
            assert_eq!((config.dock_tint(), config.max_results), (None, 5));
        }
        let mut config = Config::parse("dock_color = '#1E3A8AC0'").unwrap();
        assert_eq!(config.drop_unusable_color(), None);
        assert!(config.dock_tint().is_some());
    }
}
