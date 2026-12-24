use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{OnceLock, mpsc};
use std::{fs, io, path::PathBuf, thread};

enum DiskWriteJob {
    Write {
        path: PathBuf,
        bytes: Vec<u8>,
    },
    #[cfg(test)]
    Flush(mpsc::Sender<()>),
}

fn disk_writer_tx() -> &'static mpsc::Sender<DiskWriteJob> {
    static TX: OnceLock<mpsc::Sender<DiskWriteJob>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<DiskWriteJob>();
        let _ = thread::Builder::new()
            .name("desktop-disk-writer".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    match job {
                        DiskWriteJob::Write { path, bytes } => {
                            if let Some(parent) = path.parent() {
                                let _ = fs::create_dir_all(parent);
                            }
                            let _ = fs::write(&path, bytes);
                        }
                        #[cfg(test)]
                        DiskWriteJob::Flush(done) => {
                            let _ = done.send(());
                        }
                    }
                }
            });
        tx
    })
}

/// Enqueue a serialized background disk write so UI-thread settings/nudge saves never
/// block on filesystem flushes while preserving strict FIFO write ordering.
pub(crate) fn write_file_async(path: PathBuf, bytes: Vec<u8>) {
    let _ = disk_writer_tx().send(DiskWriteJob::Write { path, bytes });
}

#[cfg(test)]
pub(crate) fn flush_async_writes() {
    let (tx, rx) = mpsc::channel();
    if disk_writer_tx().send(DiskWriteJob::Flush(tx)).is_ok() {
        let _ = rx.recv();
    }
}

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

/// Persisted logical window size and position across launches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WindowGeometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub maximized: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme_mode: ModePreference,
    #[serde(rename = "theme_name")]
    pub theme_family: ThemeFamily,
    /// Overrides the theme's accent; cleared when the theme changes.
    pub theme_accent: Option<Palette>,
    /// Follow the OS system accent color (macOS `NSColor.controlAccentColor`).
    pub use_system_accent: bool,
    /// Visual contrast tier (`Standard` = borderless tonal plates; `High` = OLED poles + `1pt` borders).
    #[serde(default)]
    pub contrast: crate::components::kit::color::Contrast,
    pub sidebar_usage: bool,
    pub collapsed_sidebar: CollapsedSidebarStyle,
    /// Open local file links in threads inside Lockbook tabs instead of handing off to the OS.
    pub prefer_in_app_local_files: bool,
    /// Thread composer send shortcut: `false` = plain Enter sends (`Shift+Enter` newline);
    /// `true` = `Cmd+Enter` / `Ctrl+Enter` sends (plain `Enter` newline).
    #[serde(default)]
    pub composer_send_with_cmd_enter: bool,
    /// Desktop-pinned folder ids (merged with `lb-rs`'s document pins in the sidebar).
    pub pinned_folders: Vec<lb::Uuid>,
    /// Local archive fallback for legacy v1/v2 metas (v3 metas persist `is_archived` natively).
    pub local_archived: BTreeSet<lb::Uuid>,
    /// Local color fallback for legacy v1/v2 metas (v3 metas persist `color` natively).
    pub local_file_colors: BTreeMap<lb::Uuid, lb::model::meta::FileColor>,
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
    /// Last logical window bounds, restored on launch if still on a connected display.
    pub window_geometry: Option<WindowGeometry>,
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
        let content = serde_json::to_string(self).map_err(io::Error::other)?;
        write_file_async(PathBuf::from(&self.path), content.into_bytes());
        Ok(())
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme_mode: ModePreference::System,
            theme_family: ThemeFamily::default(),
            theme_accent: None,
            use_system_accent: false,
            contrast: crate::components::kit::color::Contrast::Standard,
            sidebar_usage: true,
            collapsed_sidebar: CollapsedSidebarStyle::default(),
            prefer_in_app_local_files: false,
            composer_send_with_cmd_enter: false,
            pinned_folders: Vec::new(),
            local_archived: BTreeSet::new(),
            local_file_colors: BTreeMap::new(),
            local_attachment_folders: HashMap::new(),
            keymap: BTreeMap::new(),
            path: "".to_string(),
            zen_mode: false,
            text_font: None,
            code_font: None,
            window_geometry: None,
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
    fn pinned_folders_and_keymap_default_and_round_trip() {
        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert!(legacy.pinned_folders.is_empty());
        assert!(legacy.keymap.is_empty());

        let folder_id = lb::Uuid::new_v4();
        let mut keymap = BTreeMap::new();
        keymap.insert(CommandId::NavCommandPalette, Some(KeyChord::cmd_shift("P")));
        keymap.insert(CommandId::ViewToggleOutline, None);

        let saved = Settings {
            pinned_folders: vec![folder_id],
            keymap: keymap.clone(),
            ..Default::default()
        };
        let json = serde_json::to_string(&saved).unwrap();
        let loaded: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.pinned_folders, vec![folder_id]);
        assert_eq!(loaded.keymap, keymap);
    }

    #[test]
    fn local_file_colors_default_empty_and_round_trip() {
        use lb::model::meta::FileColor;

        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert!(legacy.local_file_colors.is_empty());

        let eng = lb::Uuid::new_v4();
        let secrets = lb::Uuid::new_v4();
        let mono = lb::Uuid::new_v4();
        let mut colors = BTreeMap::new();
        colors.insert(eng, FileColor::Cyan);
        colors.insert(secrets, FileColor::Red);
        colors.insert(mono, FileColor::Foreground);

        let saved = Settings { local_file_colors: colors.clone(), ..Default::default() };
        let json = serde_json::to_string(&saved).unwrap();
        let loaded: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.local_file_colors, colors);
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

    #[test]
    fn prefer_in_app_local_files_defaults_false_and_round_trips() {
        assert!(!Settings::default().prefer_in_app_local_files);

        // Legacy settings JSON without `prefer_in_app_local_files` defaults cleanly to `false`.
        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert!(!legacy.prefer_in_app_local_files);

        let enabled = Settings { prefer_in_app_local_files: true, ..Default::default() };
        let json = serde_json::to_string(&enabled).unwrap();
        let loaded: Settings = serde_json::from_str(&json).unwrap();
        assert!(loaded.prefer_in_app_local_files);
    }

    #[test]
    fn composer_send_with_cmd_enter_defaults_false_and_round_trips() {
        assert!(!Settings::default().composer_send_with_cmd_enter);

        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert!(!legacy.composer_send_with_cmd_enter);

        let enabled = Settings { composer_send_with_cmd_enter: true, ..Default::default() };
        let json = serde_json::to_string(&enabled).unwrap();
        let loaded: Settings = serde_json::from_str(&json).unwrap();
        assert!(loaded.composer_send_with_cmd_enter);
    }

    #[test]
    fn window_geometry_defaults_none_and_round_trips() {
        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.window_geometry, None);
        assert!(!legacy.use_system_accent);

        let geom = WindowGeometry { x: 120, y: 80, width: 1440, height: 900, maximized: false };
        let saved = Settings {
            window_geometry: Some(geom),
            use_system_accent: true,
            ..Default::default()
        };
        let json = serde_json::to_string(&saved).unwrap();
        let loaded: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.window_geometry, Some(geom));
        assert!(loaded.use_system_accent);
    }
}
