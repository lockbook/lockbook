use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::{fs, io, path::PathBuf};

use crate::components::{ModePreference, ThemeFamily};
use crate::shell::commands::{CommandId, KeyChord};
use crate::util::data_dir;
use workspace_rs::theme::palette_v2::Palette;

/// Resting chrome when the sidebar is collapsed (`⌘\`). Both modes reveal the
/// real sidebar flush-left on hover.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollapsedSidebarStyle {
    #[default]
    IconRail,
    Hidden,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme_mode: ModePreference,
    #[serde(rename = "theme_name")]
    pub theme_family: ThemeFamily,
    /// Overrides the theme's accent; cleared when the theme changes.
    pub theme_accent: Option<Palette>,
    pub sidebar_usage: bool,
    pub collapsed_sidebar: CollapsedSidebarStyle,
    /// Persisted `Aa` formatting bar toggle (off by default for quiet prose canvas).
    pub show_formatting_bar: bool,
    /// Desktop-pinned folder ids (merged with `lb-rs`'s document pins in the sidebar).
    pub pinned_folders: Vec<lb::Uuid>,
    /// Local archive fallback for legacy v1/v2 metas (v3 metas persist `is_archived` natively).
    pub local_archived: BTreeSet<lb::Uuid>,
    /// Local color fallback for legacy v1/v2 metas (v3 metas persist `color` natively).
    pub local_file_colors: BTreeMap<lb::Uuid, lb::model::file::FileColor>,
    /// Companion attachment folder map (`folder_id -> owner_doc_id`), synced with `dev_sidecar`
    /// while `lb-rs` keeps `ATTACHMENTS_FOLDERS = false` against `api.prod.lockbook.net`.
    #[serde(default)]
    pub local_attachment_folders: HashMap<lb::Uuid, lb::Uuid>,
    /// User keyboard shortcut overrides (`None` unbinds a default).
    pub keymap: BTreeMap<CommandId, Option<KeyChord>>,
    pub zen_mode: bool, // hide side panel and maximize the content workspace
    /// installed family names; unset draws in the platform's
    pub text_font: Option<String>,
    pub code_font: Option<String>,
    /// Optional dev sidecar URL for live presence & temporary meta overlay sync
    /// (e.g. `http://pop-os:8787`). Overridden by `LB_DEV_SIDECAR_URL` when set.
    pub dev_sidecar_url: Option<String>,
    #[cfg(target_os = "linux")]
    pub allow_wayland: bool,
    #[serde(skip_serializing, skip_deserializing)]
    path: String,
}

impl Settings {
    pub fn write_zen_mode(&mut self, new_value: bool) -> io::Result<()> {
        if self.zen_mode == new_value {
            return Ok(());
        }

        self.zen_mode = new_value;
        self.to_file()
    }

    pub fn read_from_file() -> Result<Self, Box<dyn std::error::Error>> {
        let path = format!("{}/egui/settings.json", data_dir()?);
        let mut s: Self = match fs::File::open(&path) {
            Ok(f) => serde_json::from_reader(f)?,
            Err(err) => match err.kind() {
                io::ErrorKind::NotFound => Self::default(),
                _ => return Err(Box::new(err)),
            },
        };
        s.path = path;
        Ok(s)
    }

    /// Load from disk, or defaults with a writable path when the file is missing
    /// / unreadable (shell always keeps a live [`Settings`]).
    pub fn load() -> Self {
        match Self::read_from_file() {
            Ok(s) => s,
            Err(_) => {
                let mut s = Self::default();
                if let Ok(dir) = data_dir() {
                    let egui_dir = format!("{dir}/egui");
                    let _ = fs::create_dir_all(&egui_dir);
                    s.path = format!("{egui_dir}/settings.json");
                }
                s
            }
        }
    }

    pub fn to_file(&self) -> io::Result<()> {
        if self.path.is_empty() {
            return Ok(());
        }
        if let Some(parent) = PathBuf::from(&self.path).parent() {
            let _ = fs::create_dir_all(parent);
        }
        let content = serde_json::to_string(self).ok().unwrap();
        fs::write(&self.path, content)
    }

    /// Non-empty `LB_DEV_SIDECAR_URL` environment variable override, if configured.
    pub fn dev_sidecar_url_from_env() -> Option<String> {
        std::env::var("LB_DEV_SIDECAR_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
    }

    /// Effective dev sidecar URL: `LB_DEV_SIDECAR_URL` env var wins over persisted setting.
    pub fn effective_dev_sidecar_url(&self) -> Option<String> {
        Self::dev_sidecar_url_from_env().or_else(|| {
            self.dev_sidecar_url
                .as_deref()
                .map(|s| s.trim().trim_end_matches('/').to_string())
                .filter(|s| !s.is_empty())
        })
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme_mode: ModePreference::System,
            theme_family: ThemeFamily::default(),
            theme_accent: None,
            sidebar_usage: true,
            collapsed_sidebar: CollapsedSidebarStyle::default(),
            show_formatting_bar: false,
            pinned_folders: Vec::new(),
            local_archived: BTreeSet::new(),
            local_file_colors: BTreeMap::new(),
            local_attachment_folders: HashMap::new(),
            keymap: BTreeMap::new(),
            path: "".to_string(),
            zen_mode: false,
            text_font: None,
            code_font: None,
            dev_sidecar_url: None,
            #[cfg(target_os = "linux")]
            allow_wayland: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_family_round_trips_and_unknown_names_save_as_the_default() {
        for family in ThemeFamily::ALL {
            let saved = Settings { theme_family: family, ..Default::default() };
            let json = serde_json::to_string(&saved).unwrap();
            let loaded: Settings = serde_json::from_str(&json).unwrap();
            assert_eq!(loaded.theme_family, family, "{json}");
        }

        let old: Settings = serde_json::from_str(r#"{"theme_name":"default"}"#).unwrap();
        assert_eq!(old.theme_family, ThemeFamily::default());
        let resaved = serde_json::to_string(&old).unwrap();
        assert!(resaved.contains(r#""theme_name":"mnemonic""#), "{resaved}");
    }

    #[test]
    fn collapsed_sidebar_style_defaults_to_icon_rail_and_round_trips() {
        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.collapsed_sidebar, CollapsedSidebarStyle::IconRail);

        let hidden = Settings {
            collapsed_sidebar: CollapsedSidebarStyle::Hidden,
            ..Default::default()
        };
        let json = serde_json::to_string(&hidden).unwrap();
        let loaded: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.collapsed_sidebar, CollapsedSidebarStyle::Hidden);
    }

    #[test]
    fn formatting_bar_pinned_folders_and_keymap_default_and_round_trip() {
        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert!(!legacy.show_formatting_bar);
        assert!(legacy.pinned_folders.is_empty());
        assert!(legacy.keymap.is_empty());

        let folder_id = lb::Uuid::new_v4();
        let mut keymap = BTreeMap::new();
        keymap.insert(CommandId::NavCommandPalette, Some(KeyChord::cmd_shift("P")));
        keymap.insert(CommandId::ViewToggleFormattingBar, None);

        let saved = Settings {
            show_formatting_bar: true,
            pinned_folders: vec![folder_id],
            keymap: keymap.clone(),
            ..Default::default()
        };
        let json = serde_json::to_string(&saved).unwrap();
        let loaded: Settings = serde_json::from_str(&json).unwrap();
        assert!(loaded.show_formatting_bar);
        assert_eq!(loaded.pinned_folders, vec![folder_id]);
        assert_eq!(loaded.keymap, keymap);
    }

    #[test]
    fn local_file_colors_default_empty_and_round_trip() {
        use lb::model::file::FileColor;

        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert!(legacy.local_file_colors.is_empty());

        let eng = lb::Uuid::new_v4();
        let secrets = lb::Uuid::new_v4();
        let mono = lb::Uuid::new_v4();
        let mut colors = BTreeMap::new();
        colors.insert(eng, FileColor::Cyan);
        colors.insert(secrets, FileColor::Red);
        colors.insert(mono, FileColor::Mono);

        let saved = Settings { local_file_colors: colors.clone(), ..Default::default() };
        let json = serde_json::to_string(&saved).unwrap();
        let loaded: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.local_file_colors, colors);
    }

    #[test]
    fn dev_sidecar_url_defaults_none_and_round_trips() {
        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.dev_sidecar_url, None);

        let saved = Settings {
            dev_sidecar_url: Some("http://pop-os:8787".to_string()),
            ..Default::default()
        };
        let json = serde_json::to_string(&saved).unwrap();
        let loaded: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.dev_sidecar_url.as_deref(), Some("http://pop-os:8787"));
    }

    #[test]
    fn local_attachment_folders_default_empty_and_round_trip() {
        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert!(legacy.local_attachment_folders.is_empty());

        let folder = lb::Uuid::new_v4();
        let doc = lb::Uuid::new_v4();
        let mut map = HashMap::new();
        map.insert(folder, doc);

        let saved = Settings { local_attachment_folders: map.clone(), ..Default::default() };
        let json = serde_json::to_string(&saved).unwrap();
        let loaded: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.local_attachment_folders, map);
    }
}
