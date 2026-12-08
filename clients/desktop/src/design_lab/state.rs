//! Persisted Design Lab configuration, page registry, and polarity-resolved
//! style composition (`SharedElements` + per-mode `ModeLook` → `LabStyles`).

use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::thread;

use workspace_rs::style::phosphor;
use workspace_rs::theme::palette_v2::Mode;

use super::kit::button::{
    ButtonStyle, CornerStyle, DangerRest, DesignElements, GhostRest, KbdStyle, PrimaryFill,
    SecondaryStyle,
};
use super::kit::color::{Accent, ThemeSeed};
use super::kit::controls::ControlStyle;
use super::kit::dnd::DndStyle;
use super::kit::elements::{
    ElevationStyle, FileIconPalette, FocusRingStyle, FolderIconStyle, GlowLift, IconActiveStyle,
    IconStyle, IconTone, MotionAttack, MotionSettle, PressFeel, RevealStyle, ScrollReveal,
    SelectionBorder, SelectionSurface, StackStagger, SurfaceStyle,
};
use super::kit::feedback::FeedbackStyle;
use super::kit::file_row::{
    ExtensionStyle, FileRowDensity, FileStyle, FolderWeight, IndentGuides, RowGap, SidebarNav,
    StickyBleed, StickyFolders, StickySeparator, StickyStacking, StickySurface, SubtitleGap,
    TreeIndent, UnfocusedSelection,
};
use super::kit::input::{FocusEntry, InputFocus, InputFrame, InputStyle, MaskGlyph};
use super::kit::overlays::OverlayStyle;
use super::kit::scroll::ScrollStyle;
use super::kit::sidebar::{
    CollapsedAccess, SidebarGround, SidebarMotion, SidebarResizeEdge, SidebarStyle,
};

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum LabPage {
    TypeAndSpace,
    Color,
    Elements,
    #[default]
    Buttons,
    Inputs,
    Files,
    Scroll,
    Controls,
    Feedback,
    Overlays,
    FileTree,
    Sidebar,
    DragDrop,
    Settings,
}

/// The pages are in reading order: a page uses only what earlier pages
/// introduced. See [`super::pages`].
impl LabPage {
    pub const FOUNDATIONS: [Self; 3] = [Self::TypeAndSpace, Self::Color, Self::Elements];
    pub const COMPONENTS: [Self; 7] = [
        Self::Buttons,
        Self::Inputs,
        Self::Files,
        Self::Scroll,
        Self::Controls,
        Self::Feedback,
        Self::Overlays,
    ];
    pub const COMPOSITIONS: [Self; 4] = [Self::FileTree, Self::Sidebar, Self::DragDrop, Self::Settings];

    /// Nav groups in order, each with its kicker.
    pub const GROUPS: [(&'static str, &'static [Self]); 3] = [
        ("FOUNDATIONS", &Self::FOUNDATIONS),
        ("COMPONENTS", &Self::COMPONENTS),
        ("COMPOSITIONS", &Self::COMPOSITIONS),
    ];

    /// Every page in reading order.
    pub fn all() -> impl Iterator<Item = Self> {
        Self::GROUPS
            .into_iter()
            .flat_map(|(_, pages)| pages.iter().copied())
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::TypeAndSpace => "Type & Space",
            Self::Color => "Color",
            Self::Elements => "Elements",
            Self::Buttons => "Buttons",
            Self::Inputs => "Inputs",
            Self::Files => "Files",
            Self::Scroll => "Scroll",
            Self::Controls => "Controls",
            Self::Feedback => "Feedback",
            Self::Overlays => "Overlays",
            Self::FileTree => "File Tree",
            Self::Sidebar => "Sidebar",
            Self::DragDrop => "Drag & Drop",
            Self::Settings => "Settings",
        }
    }

    pub const fn section(self) -> &'static str {
        match self {
            Self::TypeAndSpace | Self::Color | Self::Elements => "Foundations",
            Self::Buttons
            | Self::Inputs
            | Self::Files
            | Self::Scroll
            | Self::Controls
            | Self::Feedback
            | Self::Overlays => "Components",
            Self::FileTree | Self::Sidebar | Self::DragDrop | Self::Settings => "Compositions",
        }
    }

    pub const fn icon(self) -> &'static str {
        match self {
            Self::TypeAndSpace => phosphor::TEXT_AA,
            Self::Color => phosphor::PALETTE,
            Self::Elements => phosphor::POLYGON,
            Self::Buttons => phosphor::CURSOR,
            Self::Inputs => phosphor::TEXT_T,
            Self::Files => phosphor::FILE,
            Self::Scroll => phosphor::ARROWS_VERTICAL,
            Self::Controls => phosphor::CHECK_SQUARE,
            Self::Feedback => phosphor::INFO,
            Self::Overlays => phosphor::APP_WINDOW,
            Self::FileTree => phosphor::FOLDERS,
            Self::Sidebar => phosphor::SIDEBAR_SIMPLE,
            Self::DragDrop => phosphor::HAND,
            Self::Settings => phosphor::GEAR,
        }
    }

    /// The key that jumps to this page: 1–9, then 0 for the tenth. Later pages
    /// have none.
    pub const fn shortcut(self) -> Option<(egui::Key, &'static str)> {
        use egui::Key;
        Some(match self {
            Self::TypeAndSpace => (Key::Num1, "1"),
            Self::Color => (Key::Num2, "2"),
            Self::Elements => (Key::Num3, "3"),
            Self::Buttons => (Key::Num4, "4"),
            Self::Inputs => (Key::Num5, "5"),
            Self::Files => (Key::Num6, "6"),
            Self::Scroll => (Key::Num7, "7"),
            Self::Controls => (Key::Num8, "8"),
            Self::Feedback => (Key::Num9, "9"),
            Self::Overlays => (Key::Num0, "0"),
            Self::FileTree | Self::Sidebar | Self::DragDrop | Self::Settings => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum PersistedMode {
    Light,
    Dark,
}

impl From<Mode> for PersistedMode {
    fn from(m: Mode) -> Self {
        match m {
            Mode::Light => Self::Light,
            Mode::Dark => Self::Dark,
        }
    }
}

impl From<PersistedMode> for Mode {
    fn from(m: PersistedMode) -> Self {
        match m {
            PersistedMode::Light => Mode::Light,
            PersistedMode::Dark => Mode::Dark,
        }
    }
}

/// Shared structural file-tree tokens (polarity-invariant). Mode-specific
/// sticky surface & separator live solely on [`ModeLook`] so there is no
/// shadowed duplicate state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SharedFileElements {
    pub extension: ExtensionStyle,
    pub density: FileRowDensity,
    pub row_gap: RowGap,
    pub subtitle_gap: SubtitleGap,
    pub tree_indent: TreeIndent,
    pub indent_guides: IndentGuides,
    pub sticky_folders: StickyFolders,
    pub sticky_bleed: StickyBleed,
    pub sticky_stacking: StickyStacking,
    pub sidebar_nav: SidebarNav,
    pub folder_weight: FolderWeight,
    pub unfocused_selection: UnfocusedSelection,
}

impl SharedFileElements {
    pub fn resolve(
        self, sticky_surface: StickySurface, sticky_separator: StickySeparator,
    ) -> FileStyle {
        FileStyle {
            extension: self.extension,
            density: self.density,
            row_gap: self.row_gap,
            subtitle_gap: self.subtitle_gap,
            tree_indent: self.tree_indent,
            indent_guides: self.indent_guides,
            sticky_folders: self.sticky_folders,
            sticky_surface,
            sticky_separator,
            sticky_bleed: self.sticky_bleed,
            sticky_stacking: self.sticky_stacking,
            sidebar_nav: self.sidebar_nav,
            folder_weight: self.folder_weight,
            unfocused_selection: self.unfocused_selection,
        }
    }

    pub fn from_resolved(style: FileStyle) -> Self {
        Self {
            extension: style.extension,
            density: style.density,
            row_gap: style.row_gap,
            subtitle_gap: style.subtitle_gap,
            tree_indent: style.tree_indent,
            indent_guides: style.indent_guides,
            sticky_folders: style.sticky_folders,
            sticky_bleed: style.sticky_bleed,
            sticky_stacking: style.sticky_stacking,
            sidebar_nav: style.sidebar_nav,
            folder_weight: style.folder_weight,
            unfocused_selection: style.unfocused_selection,
        }
    }
}

/// Structural design tokens shared identically across Light and Dark modes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SharedElements {
    pub icon_style: IconStyle,
    pub icon_active: IconActiveStyle,
    pub folder_icon: FolderIconStyle,
    pub corner: CornerStyle,
    pub kbd: KbdStyle,
    pub focus_ring: FocusRingStyle,
    pub motion_attack: MotionAttack,
    pub motion_settle: MotionSettle,
    pub press_feel: PressFeel,
    pub reveal: RevealStyle,
    pub stack_stagger: StackStagger,
    pub scroll_reveal: ScrollReveal,
    pub mask_glyph: MaskGlyph,
    pub focus_entry: FocusEntry,
    pub sidebar_motion: SidebarMotion,
    pub collapsed_access: CollapsedAccess,
    pub sidebar_resize: SidebarResizeEdge,
    pub file: SharedFileElements,
    pub controls: ControlStyle,
    pub feedback: FeedbackStyle,
    pub overlays: OverlayStyle,
    pub scroll: ScrollStyle,
    pub dnd: DndStyle,
}

/// Polarity-specific optical, lighting, surface, and fill choices stored
/// independently for Light mode and Dark mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ModeLook {
    pub primary: PrimaryFill,
    pub secondary: SecondaryStyle,
    pub ghost_rest: GhostRest,
    pub danger_rest: DangerRest,
    pub icon_tone: IconTone,
    pub file_icon_palette: FileIconPalette,
    pub selection_surface: SelectionSurface,
    pub selection_border: SelectionBorder,
    pub elevation: ElevationStyle,
    pub glow_lift: GlowLift,
    pub surface: SurfaceStyle,
    pub input_frame: InputFrame,
    pub input_focus: InputFocus,
    pub sticky_surface: StickySurface,
    pub sticky_separator: StickySeparator,
    pub sidebar_ground: SidebarGround,
}

impl Default for ModeLook {
    fn default() -> Self {
        Self::default_dark()
    }
}

impl ModeLook {
    pub fn default_dark() -> Self {
        Self {
            primary: PrimaryFill::default(),
            secondary: SecondaryStyle::default(),
            ghost_rest: GhostRest::default(),
            danger_rest: DangerRest::default(),
            icon_tone: IconTone::default(),
            file_icon_palette: FileIconPalette::default(),
            selection_surface: SelectionSurface::default(),
            selection_border: SelectionBorder::default(),
            elevation: ElevationStyle::default(),
            glow_lift: GlowLift::default(),
            surface: SurfaceStyle::default_dark(),
            input_frame: InputFrame::default(),
            input_focus: InputFocus::default(),
            sticky_surface: StickySurface::Elevated,
            sticky_separator: StickySeparator::ShadowAndRule,
            sidebar_ground: SidebarGround::Tinted,
        }
    }

    pub fn default_light() -> Self {
        Self {
            primary: PrimaryFill::default(),
            secondary: SecondaryStyle::default(),
            ghost_rest: GhostRest::default(),
            danger_rest: DangerRest::default(),
            icon_tone: IconTone::default(),
            file_icon_palette: FileIconPalette::default(),
            selection_surface: SelectionSurface::default(),
            selection_border: SelectionBorder::default(),
            elevation: ElevationStyle::default(),
            glow_lift: GlowLift::default(),
            surface: SurfaceStyle::default_light(),
            input_frame: InputFrame::default(),
            input_focus: InputFocus::default(),
            sticky_surface: StickySurface::MatchGround,
            sticky_separator: StickySeparator::ContactShadow,
            sidebar_ground: SidebarGround::PureWhite,
        }
    }
}

/// Complete design-lab style configuration: shared structural tokens plus
/// independent Light and Dark polarity looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LabStyles {
    pub shared: SharedElements,
    pub dark: ModeLook,
    pub light: ModeLook,
}

impl Default for LabStyles {
    fn default() -> Self {
        Self {
            shared: SharedElements::default(),
            dark: ModeLook::default_dark(),
            light: ModeLook::default_light(),
        }
    }
}

impl LabStyles {
    pub fn resolve(&self, mode: Mode) -> ButtonStyle {
        let look = match mode {
            Mode::Dark => self.dark,
            Mode::Light => self.light,
        };
        ButtonStyle {
            primary: look.primary,
            secondary: look.secondary,
            ghost_rest: look.ghost_rest,
            danger_rest: look.danger_rest,
            elements: DesignElements {
                icon_style: self.shared.icon_style,
                icon_active: self.shared.icon_active,
                icon_tone: look.icon_tone,
                folder_icon: self.shared.folder_icon,
                file_icon_palette: look.file_icon_palette,
                selection_surface: look.selection_surface,
                selection_border: look.selection_border,
                corner: self.shared.corner,
                elevation: look.elevation,
                glow_lift: look.glow_lift,
                surface: look.surface,
                kbd: self.shared.kbd,
                focus_ring: self.shared.focus_ring,
                motion_attack: self.shared.motion_attack,
                motion_settle: self.shared.motion_settle,
                press_feel: self.shared.press_feel,
                reveal: self.shared.reveal,
                stack_stagger: self.shared.stack_stagger,
                scroll_reveal: self.shared.scroll_reveal,
                list_grouping: self.shared.controls.settings_group,
                overlay_border: self.shared.overlays.border,
                scroll: self.shared.scroll,
                scroll_under: look.sticky_separator,
            },
        }
    }

    pub fn apply(&mut self, mode: Mode, style: ButtonStyle) {
        self.shared.icon_style = style.elements.icon_style;
        self.shared.icon_active = style.elements.icon_active;
        self.shared.folder_icon = style.elements.folder_icon;
        self.shared.corner = style.elements.corner;
        self.shared.kbd = style.elements.kbd;
        self.shared.focus_ring = style.elements.focus_ring;
        self.shared.motion_attack = style.elements.motion_attack;
        self.shared.motion_settle = style.elements.motion_settle;
        self.shared.press_feel = style.elements.press_feel;
        self.shared.reveal = style.elements.reveal;
        self.shared.stack_stagger = style.elements.stack_stagger;
        self.shared.scroll_reveal = style.elements.scroll_reveal;
        self.shared.controls.settings_group = style.elements.list_grouping;
        self.shared.overlays.border = style.elements.overlay_border;

        let look = match mode {
            Mode::Dark => &mut self.dark,
            Mode::Light => &mut self.light,
        };
        look.primary = style.primary;
        look.secondary = style.secondary;
        look.ghost_rest = style.ghost_rest;
        look.danger_rest = style.danger_rest;
        look.icon_tone = style.elements.icon_tone;
        look.file_icon_palette = style.elements.file_icon_palette;
        look.selection_surface = style.elements.selection_surface;
        look.selection_border = style.elements.selection_border;
        look.elevation = style.elements.elevation;
        look.glow_lift = style.elements.glow_lift;
        look.surface = style.elements.surface;
    }

    pub fn resolve_sidebar(&self, mode: Mode) -> SidebarStyle {
        let look = match mode {
            Mode::Dark => self.dark,
            Mode::Light => self.light,
        };
        SidebarStyle {
            ground: look.sidebar_ground,
            motion: self.shared.sidebar_motion,
            collapsed_access: self.shared.collapsed_access,
            resize_edge: self.shared.sidebar_resize,
        }
    }

    pub fn apply_sidebar(&mut self, mode: Mode, style: SidebarStyle) {
        self.shared.sidebar_motion = style.motion;
        self.shared.collapsed_access = style.collapsed_access;
        self.shared.sidebar_resize = style.resize_edge;
        let look = match mode {
            Mode::Dark => &mut self.dark,
            Mode::Light => &mut self.light,
        };
        look.sidebar_ground = style.ground;
    }

    pub fn resolve_file(&self, mode: Mode) -> FileStyle {
        let look = match mode {
            Mode::Dark => self.dark,
            Mode::Light => self.light,
        };
        self.shared
            .file
            .resolve(look.sticky_surface, look.sticky_separator)
    }

    pub fn apply_file(&mut self, mode: Mode, style: FileStyle) {
        self.shared.file = SharedFileElements::from_resolved(style);
        let look = match mode {
            Mode::Dark => &mut self.dark,
            Mode::Light => &mut self.light,
        };
        look.sticky_surface = style.sticky_surface;
        look.sticky_separator = style.sticky_separator;
    }

    pub fn resolve_input(&self, mode: Mode) -> InputStyle {
        let look = match mode {
            Mode::Dark => self.dark,
            Mode::Light => self.light,
        };
        InputStyle {
            frame: look.input_frame,
            focus: look.input_focus,
            mask_glyph: self.shared.mask_glyph,
            focus_entry: self.shared.focus_entry,
        }
    }

    pub fn apply_input(&mut self, mode: Mode, style: InputStyle) {
        self.shared.mask_glyph = style.mask_glyph;
        self.shared.focus_entry = style.focus_entry;
        let look = match mode {
            Mode::Dark => &mut self.dark,
            Mode::Light => &mut self.light,
        };
        look.input_frame = style.frame;
        look.input_focus = style.focus;
    }

    pub fn resolve_controls(&self) -> ControlStyle {
        self.shared.controls
    }

    pub fn apply_controls(&mut self, style: ControlStyle) {
        self.shared.controls = style;
    }

    pub fn resolve_feedback(&self) -> FeedbackStyle {
        self.shared.feedback
    }

    pub fn apply_feedback(&mut self, style: FeedbackStyle) {
        self.shared.feedback = style;
    }

    pub fn resolve_overlays(&self) -> OverlayStyle {
        self.shared.overlays
    }

    pub fn apply_overlays(&mut self, style: OverlayStyle) {
        self.shared.overlays = style;
    }

    pub fn resolve_scroll(&self) -> ScrollStyle {
        self.shared.scroll
    }

    pub fn apply_scroll(&mut self, style: ScrollStyle) {
        self.shared.scroll = style;
    }

    pub fn resolve_dnd(&self) -> DndStyle {
        self.shared.dnd
    }

    pub fn apply_dnd(&mut self, style: DndStyle) {
        self.shared.dnd = style;
    }

    pub fn copy_to_other(&mut self, from: Mode) {
        match from {
            Mode::Dark => self.light = self.dark,
            Mode::Light => self.dark = self.light,
        }
    }
}

/// Persisted `design_lab` session preferences saved off the UI thread to
/// `{data_dir}/egui/design_lab.json`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct PersistedLabState {
    pub(crate) page: LabPage,
    pub(crate) theme_name: String,
    pub(crate) mode: Option<PersistedMode>,
    pub(crate) accent: Accent,
    pub(crate) text_font: Option<String>,
    pub(crate) styles: LabStyles,
}

impl Default for PersistedLabState {
    fn default() -> Self {
        let seed = ThemeSeed::mnemonic();
        Self {
            page: LabPage::default(),
            theme_name: seed.name.to_owned(),
            mode: None,
            accent: seed.accent,
            text_font: None,
            styles: LabStyles::default(),
        }
    }
}

pub(crate) fn state_file_path() -> Option<PathBuf> {
    crate::util::data_dir()
        .ok()
        .map(|dir| PathBuf::from(dir).join("egui").join("design_lab.json"))
}

pub(crate) fn spawn_writer(
    path: PathBuf,
) -> (Sender<PersistedLabState>, Option<thread::JoinHandle<()>>) {
    let (tx, rx) = mpsc::channel::<PersistedLabState>();
    let handle = thread::Builder::new()
        .name("design-lab-prefs".to_owned())
        .spawn(move || {
            while let Ok(mut latest) = rx.recv() {
                while let Ok(newer) = rx.try_recv() {
                    latest = newer;
                }
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if let Ok(json) = serde_json::to_string_pretty(&latest) {
                    let tmp = path.with_extension("json.tmp");
                    if std::fs::write(&tmp, json).is_ok() {
                        let _ = std::fs::rename(&tmp, &path);
                    }
                }
            }
        })
        .ok();
    (tx, handle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::design_lab::DesignLabApp;
    use crate::design_lab::kit::elements::{SurfaceBorder, SurfaceShadow};
    use crate::design_lab::kit::feedback::{
        BadgeStyle, CalloutStyle, FeedbackStyle, HealthyCue, LoadingCue,
    };
    use crate::design_lab::kit::overlays::{
        ModalFooter, OverlayStyle, ScrimStyle, ToastPosition, ToastSurface, TooltipSurface,
    };
    use crate::design_lab::kit::scroll::{ScrollChain, Scrollbar};

    #[test]
    fn persisted_lab_state_round_trips_and_tolerates_partial_json() {
        let state = PersistedLabState {
            page: LabPage::Elements,
            theme_name: "Catppuccin".to_owned(),
            mode: Some(PersistedMode::Light),
            accent: Accent::Ink,
            text_font: Some("Iowan Old Style".to_owned()),
            styles: LabStyles {
                shared: SharedElements {
                    icon_style: IconStyle::Regular,
                    icon_active: IconActiveStyle::Duotone,
                    corner: CornerStyle::Pill,
                    kbd: KbdStyle::PerKey,
                    motion_attack: MotionAttack::Instant,
                    motion_settle: MotionSettle::Lingering,
                    mask_glyph: MaskGlyph::Disc,
                    sidebar_motion: SidebarMotion::OverlayDrawer,
                    collapsed_access: CollapsedAccess::IconRail,
                    sidebar_resize: SidebarResizeEdge::PillHandle,
                    file: SharedFileElements {
                        extension: ExtensionStyle::ShowAll,
                        density: FileRowDensity::Compact,
                        row_gap: RowGap::Spaced,
                        subtitle_gap: SubtitleGap::Open,
                        tree_indent: TreeIndent::Wide,
                        indent_guides: IndentGuides::Always,
                        sticky_folders: StickyFolders::Unlimited,
                        sticky_bleed: StickyBleed::Inset,
                        sticky_stacking: StickyStacking::Layered,
                        sidebar_nav: SidebarNav::Unified,
                        folder_weight: FolderWeight::Strong,
                        unfocused_selection: UnfocusedSelection::AccentRail,
                    },
                    scroll: ScrollStyle {
                        bar: Scrollbar::Always,
                        chain: ScrollChain::Contain,
                        ..ScrollStyle::default()
                    },
                    feedback: FeedbackStyle {
                        healthy_cue: HealthyCue::AlwaysGreen,
                        badge: BadgeStyle::Outlined,
                        callout: CalloutStyle::AccentRail,
                        loading: LoadingCue::Skeleton,
                        ..FeedbackStyle::default()
                    },
                    overlays: OverlayStyle {
                        toast_surface: ToastSurface::Inverted,
                        toast_position: ToastPosition::BottomRight,
                        tooltip_surface: TooltipSurface::Matched,
                        scrim: ScrimStyle::Deep,
                        modal_footer: ModalFooter::Split,
                        ..OverlayStyle::default()
                    },
                    ..SharedElements::default()
                },
                dark: ModeLook {
                    glow_lift: GlowLift::Classic,
                    surface: SurfaceStyle {
                        border: SurfaceBorder::Hairline,
                        shadow: SurfaceShadow::None,
                    },
                    input_frame: InputFrame::Recessed,
                    input_focus: InputFocus::SoftGlow,
                    sticky_surface: StickySurface::Elevated,
                    sticky_separator: StickySeparator::Hairline,
                    sidebar_ground: SidebarGround::Tinted,
                    ..ModeLook::default_dark()
                },
                light: ModeLook {
                    primary: PrimaryFill::Accent,
                    secondary: SecondaryStyle::Outline,
                    ghost_rest: GhostRest::Primary,
                    danger_rest: DangerRest::RedInk,
                    selection_surface: SelectionSurface::NeutralStep,
                    selection_border: SelectionBorder::None,
                    glow_lift: GlowLift::Subtle,
                    surface: SurfaceStyle {
                        border: SurfaceBorder::None,
                        shadow: SurfaceShadow::Ambient,
                    },
                    input_frame: InputFrame::Outlined,
                    input_focus: InputFocus::NeutralCrisp,
                    sticky_surface: StickySurface::MatchGround,
                    sticky_separator: StickySeparator::ContactShadow,
                    sidebar_ground: SidebarGround::FloatingCard,
                    ..ModeLook::default_light()
                },
            },
        };
        let json = serde_json::to_string(&state).unwrap();
        let decoded: PersistedLabState = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, state);

        let app = DesignLabApp::from_persisted(&decoded);
        assert_eq!(app.page, LabPage::Elements);
        assert_eq!(app.seed.name, "Catppuccin");
        assert_eq!(app.seed.accent, Accent::Ink);
        assert!(app.mode_override == Some(Mode::Light));
        assert_eq!(app.text_font.as_deref(), Some("Iowan Old Style"));
        assert_eq!(app.styles, state.styles);
        assert_eq!(app.styles.resolve(Mode::Light).elements.surface.border, SurfaceBorder::None);
        assert_eq!(app.styles.resolve(Mode::Light).elements.surface.shadow, SurfaceShadow::Ambient);
        assert_eq!(app.styles.resolve(Mode::Dark).elements.surface.border, SurfaceBorder::Hairline);
        assert_eq!(app.styles.resolve(Mode::Dark).elements.surface.shadow, SurfaceShadow::None);
        assert_eq!(
            app.styles.resolve_input(Mode::Dark),
            InputStyle {
                frame: InputFrame::Recessed,
                focus: InputFocus::SoftGlow,
                mask_glyph: MaskGlyph::Disc,
                focus_entry: FocusEntry::SelectAll,
            }
        );
        assert_eq!(
            app.styles.resolve_input(Mode::Light),
            InputStyle {
                frame: InputFrame::Outlined,
                focus: InputFocus::NeutralCrisp,
                mask_glyph: MaskGlyph::Disc,
                focus_entry: FocusEntry::SelectAll,
            }
        );
        assert_eq!(app.styles.resolve_file(Mode::Dark).sticky_surface, StickySurface::Elevated);
        assert_eq!(app.styles.resolve_file(Mode::Dark).sticky_separator, StickySeparator::Hairline);
        assert_eq!(app.styles.resolve_file(Mode::Light).sticky_surface, StickySurface::MatchGround);
        assert_eq!(
            app.styles.resolve_file(Mode::Light).sticky_separator,
            StickySeparator::ContactShadow
        );
        assert_eq!(app.styles.resolve_sidebar(Mode::Dark).ground, SidebarGround::Tinted);
        assert_eq!(app.styles.resolve_sidebar(Mode::Light).ground, SidebarGround::FloatingCard);
        assert_eq!(app.styles.resolve_sidebar(Mode::Light).motion, SidebarMotion::OverlayDrawer);
        assert_eq!(
            app.styles.resolve_sidebar(Mode::Light).collapsed_access,
            CollapsedAccess::IconRail
        );

        // Partial / legacy JSON falls back cleanly and ignores shadowed legacy fields
        let partial: PersistedLabState = serde_json::from_str(
            r#"{"page":"TypeAndSpace","theme_name":"Missing","styles":{"shared":{"file":{"sticky_surface":"Frosted"}}}}"#,
        )
        .unwrap();
        // Control options that were later renamed or removed must not fail the
        // parse: a failed parse silently resets every saved lab choice.
        let legacy_controls: PersistedLabState = serde_json::from_str(
            r#"{"theme_name":"VS Code","styles":{"shared":{"corner":"Soft","controls":{"toggle":"AccentFill","segmented":"RaisedThumb","menu_icons":"Muted","menu_density":"Default","editor_format":"Both"}}}}"#,
        )
        .unwrap();
        assert_eq!(legacy_controls.styles.shared.corner, CornerStyle::Soft);
        assert_eq!(legacy_controls.styles.shared.controls, ControlStyle::default());

        let fallback_app = DesignLabApp::from_persisted(&partial);
        assert_eq!(fallback_app.page, LabPage::TypeAndSpace);
        assert_eq!(fallback_app.seed.name, ThemeSeed::mnemonic().name);
        assert_eq!(fallback_app.styles, LabStyles::default());
    }
}
