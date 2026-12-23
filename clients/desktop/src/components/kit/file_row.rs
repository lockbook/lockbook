//! File representation primitives (`FileRow`, `FileChip`, `FileCard`) and
//! file-specific design tokens built strictly out of our `4pt` [`super::space`],
//! [`super::text`], 12-step [`super::color`], [`super::elements`], and
//! [`super::file_icons`] primitives.
//!
//! Covers the intermediate layer of representing files across Lockbook Desktop
//! and Workspace — Sidebar rows, Recents, Shared, Search results, Link
//! completions, Pinned chips, Folder Home cards, and static identity headers —
//! before composing full expandable trees with sticky ancestors.

use egui::{
    Color32, CornerRadius, CursorIcon, Id, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui,
    pos2, vec2,
};
use workspace_rs::style::phosphor;
use workspace_rs::theme::palette_v2::Mode;
use workspace_rs::workspace::ThreadBadge;

use super::button::{AnimChannel, ButtonStyle, SurfaceGround, lerp_color, solid_press_fill};
use super::color::{ColorSystem, Hue};
use super::elements::{
    DesignElements, FolderIconStyle, PressFeel, SelectionBorder, SelectionSurface,
    paint_icon_centered,
};
use super::file_icons::{FileIcon, FileIconVariant, paint_file_icon, paint_thread_badge_dot};
use super::feedback::StatusTone;
use super::overlays::{OverlayStyle, show_floating_tooltip};
use super::space::Space;
use super::text::{TextRole, Weight, paint_on_baseline, prepare_custom};

/// Lightweight live collaborator entry painted in Lockbook's unified `O1` Live Ring Stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresenceAvatar<'a> {
    pub username: &'a str,
    pub editing: bool,
}

/// Deterministic OKLCH hue for `username`, matching workspace's canonical `username_color` identically.
pub fn peer_hue(username: &str) -> Hue {
    Hue::from_palette(workspace_rs::theme::palette_v2::username_color(username))
}

/// Horizontal width in points consumed by a Live Ring Stack of `count` peers at `radius`.
pub fn presence_ring_stack_width(radius: f32, count: usize) -> f32 {
    if count == 0 {
        return 0.0;
    }
    let shown = count.min(3);
    let overflow = count > 3;
    let total_circles = shown + usize::from(overflow);
    let step = radius * 1.45;
    radius * 2.0 + 3.0 + step * total_circles.saturating_sub(1) as f32
}

/// Paint a single live-ring collaborator avatar centered at `center`.
pub fn paint_presence_ring_avatar(
    ui: &Ui, cs: &ColorSystem, center: Pos2, radius: f32, peer: PresenceAvatar<'_>,
    ground: Color32,
) {
    let scale = cs.scale(peer_hue(peer.username));
    // Crisp 1.5px cutout halo in `ground` so overlapping rings separate cleanly on any surface.
    ui.painter().circle_filled(center, radius + 1.5, ground);
    ui.painter().circle_filled(center, radius, scale.ui_bg_hover());
    let ring_col = if peer.editing { scale.solid() } else { scale.border_hover() };
    ui.painter()
        .circle_stroke(center, radius, Stroke::new(1.5, ring_col));

    let initial: String = peer
        .username
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    let font_sz = (radius * 1.15).max(8.5);
    let (sh, m) = prepare_custom(
        ui.ctx(),
        &initial,
        font_sz,
        font_sz * 1.2,
        Weight::Strong,
        scale.text_high(),
        radius * 2.0,
        1,
        false,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        sh,
        m,
        center.x - m.box_rect.width() * 0.5,
        center.y + m.ascender_h * 0.5,
    );
}

/// Paint Lockbook's unified `O1` Live Ring Stack right-aligned to `right_x`, centered on `cy`.
///
/// Shows `1–3` overlapping ring avatars plus a `+N` overflow circle when more peers are active,
/// and optionally attaches a non-click-stealing hover tooltip listing every live peer's status.
/// Returns the horizontal width consumed (`0.0` when `peers` is empty).
#[allow(clippy::too_many_arguments)]
pub fn paint_presence_ring_stack(
    ui: &Ui, cs: &ColorSystem, el: DesignElements, overlays: OverlayStyle, right_x: f32, cy: f32,
    radius: f32, peers: &[PresenceAvatar<'_>], ground: Color32, tooltip_id: Option<Id>,
) -> f32 {
    if peers.is_empty() {
        return 0.0;
    }
    let width = presence_ring_stack_width(radius, peers.len());
    let step = radius * 1.45;
    let left_x = right_x - width;
    let mut cx = left_x + radius + 1.5;

    for peer in peers.iter().take(3) {
        paint_presence_ring_avatar(ui, cs, pos2(cx, cy), radius, *peer, ground);
        cx += step;
    }

    if peers.len() > 3 {
        let extra = peers.len() - 3;
        let center = pos2(cx, cy);
        ui.painter().circle_filled(center, radius + 1.5, ground);
        ui.painter()
            .circle_filled(center, radius, cs.neutral.ui_bg_hover());
        ui.painter()
            .circle_stroke(center, radius, Stroke::new(1.25, cs.neutral.border()));
        let label = format!("+{extra}");
        let font_sz = (radius * 0.95).max(8.0);
        let (sh, m) = prepare_custom(
            ui.ctx(),
            &label,
            font_sz,
            font_sz * 1.2,
            Weight::Strong,
            cs.neutral.text_low(),
            radius * 2.4,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            sh,
            m,
            center.x - m.box_rect.width() * 0.5,
            center.y + m.ascender_h * 0.5,
        );
    }

    if let Some(tip_id) = tooltip_id {
        let stack_rect =
            Rect::from_min_size(pos2(left_x, cy - radius - 2.0), vec2(width, radius * 2.0 + 4.0));
        if ui.rect_contains_pointer(stack_rect) {
            let tip = peers
                .iter()
                .map(|p| {
                    let st = if p.editing { "Editing" } else { "Viewing" };
                    format!("{} · {st}", p.username)
                })
                .collect::<Vec<_>>()
                .join("\n");
            show_floating_tooltip(ui.ctx(), cs, el, overlays, stack_rect, tip_id, &tip, None);
        }
    }

    width
}

/// How file extensions (`.md`, `.pdf`, `.rs`, `.png`) display in file names.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum ExtensionStyle {
    /// Hide `.md` / `.draw` so notes read like titles; show other extensions
    /// in muted ink (`Spec.pdf`, `Parser.rs`, `Header.png`).
    #[default]
    HideMarkdown,
    /// Strip every known extension and let the vault file icon carry type.
    HideAll,
    /// Show every extension in muted ink (`Roadmap.md`, `Spec.pdf`).
    ShowAll,
}

impl ExtensionStyle {
    pub const ALL: [Self; 3] = [Self::HideMarkdown, Self::HideAll, Self::ShowAll];

    pub const fn label(self) -> &'static str {
        match self {
            Self::HideMarkdown => "Hide .md · Muted rest",
            Self::HideAll => "Hide all · Icon tells",
            Self::ShowAll => "Show all · Muted ext",
        }
    }
}

/// Recognised file extensions eligible for extension hiding / muting so dotted
/// document titles like `"Meeting notes v1.2"` are never truncated.
const KNOWN_EXTENSIONS: &[&str] = &[
    ".md",
    ".markdown",
    ".txt",
    ".draw",
    ".thread",
    ".svg",
    ".png",
    ".jpg",
    ".jpeg",
    ".gif",
    ".webp",
    ".heic",
    ".pdf",
    ".rs",
    ".ts",
    ".tsx",
    ".js",
    ".jsx",
    ".json",
    ".toml",
    ".yaml",
    ".yml",
    ".html",
    ".css",
    ".csv",
    ".xml",
    ".sql",
    ".sh",
    ".py",
    ".go",
    ".c",
    ".h",
    ".cpp",
    ".zip",
    ".tar",
    ".gz",
    ".mp4",
    ".mov",
    ".mp3",
    ".wav",
    ".doc",
    ".docx",
    ".xls",
    ".xlsx",
    ".ppt",
    ".pptx",
];

/// Split a raw filename into `(stem, Option<extension_with_dot>)` according to
/// `style`. Folders (and files whose trailing `.segment` is not a recognised
/// extension, such as `"Meeting notes v1.2"`) always return the full name with
/// `None`.
pub fn split_display_name(
    raw: &str, is_folder: bool, style: ExtensionStyle,
) -> (&str, Option<&str>) {
    if is_folder {
        return (raw, None);
    }
    let Some(dot) = raw.rfind('.') else {
        return (raw, None);
    };
    if dot == 0 || dot + 1 >= raw.len() {
        return (raw, None);
    }
    let ext = &raw[dot..];
    if !KNOWN_EXTENSIONS.iter().any(|k| ext.eq_ignore_ascii_case(k)) {
        return (raw, None);
    }
    let stem = &raw[..dot];
    match style {
        ExtensionStyle::HideAll => (stem, None),
        ExtensionStyle::HideMarkdown => {
            if ext.eq_ignore_ascii_case(".md")
                || ext.eq_ignore_ascii_case(".draw")
                || ext.eq_ignore_ascii_case(".thread")
            {
                (stem, None)
            } else {
                (stem, Some(ext))
            }
        }
        ExtensionStyle::ShowAll => (stem, Some(ext)),
    }
}

/// Vertical density ramp for file rows (single-line / two-line with subtitle).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum FileRowDensity {
    /// 28pt single / 42pt subtitle — tight IDE / Zed density.
    Compact,
    /// 32pt single / 48pt subtitle — balanced Finder / Linear / Craft density.
    #[default]
    Default,
    /// 36pt single / 54pt subtitle — airy Bear / Notion density.
    Roomy,
}

impl FileRowDensity {
    pub const ALL: [Self; 3] = [Self::Compact, Self::Default, Self::Roomy];

    pub const fn single_height(self) -> f32 {
        match self {
            Self::Compact => 28.0,
            Self::Default => 32.0,
            Self::Roomy => 36.0,
        }
    }

    pub const fn subtitle_height(self) -> f32 {
        match self {
            Self::Compact => 42.0,
            Self::Default => 48.0,
            Self::Roomy => 54.0,
        }
    }

    pub const fn icon_size(self) -> f32 {
        match self {
            Self::Compact => 16.0,
            Self::Default => 17.5,
            Self::Roomy => 19.0,
        }
    }

    pub const fn font_size(self) -> f32 {
        match self {
            Self::Compact => 13.5,
            Self::Default => 14.0,
            Self::Roomy => 14.5,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Compact => "Compact · 28 / 42pt",
            Self::Default => "Default · 32 / 48pt",
            Self::Roomy => "Roomy · 36 / 54pt",
        }
    }
}

/// Label weight for folders relative to documents.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum FolderWeight {
    /// Same regular weight as documents — calm uniform list (Finder / VS Code).
    #[default]
    Regular,
    /// Strong weight on folder labels — instant container scan (Linear / Craft).
    Strong,
}

impl FolderWeight {
    pub const ALL: [Self; 2] = [Self::Regular, Self::Strong];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Regular => "Regular · Uniform",
            Self::Strong => "Strong · Folders",
        }
    }
}

/// How an active / selected file row reads when keyboard focus has moved to the
/// editor pane (unfocused sidebar selection).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum UnfocusedSelection {
    /// Step down to a quiet neutral wash (macOS Finder / Zed style).
    #[default]
    NeutralWash,
    /// Quiet neutral wash with a crisp 2pt accent bar on the left edge (Linear / Arc).
    AccentRail,
    /// Keep the full active `SelectionSurface` even when unfocused (Notion / Obsidian).
    KeepAccent,
}

impl UnfocusedSelection {
    pub const ALL: [Self; 3] = [Self::NeutralWash, Self::AccentRail, Self::KeepAccent];

    pub const fn label(self) -> &'static str {
        match self {
            Self::NeutralWash => "Neutral wash",
            Self::AccentRail => "Accent rail",
            Self::KeepAccent => "Keep accent",
        }
    }
}

/// Vertical gap between sibling file rows.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum RowGap {
    /// 0pt — flush list rows (Finder / VS Code).
    Flush,
    /// 2pt — subtle breathing seam between rows.
    #[default]
    Tight,
    /// 4pt — distinct floating row cadence.
    Spaced,
    /// 6pt — airy separation.
    Airy,
}

impl RowGap {
    pub const ALL: [Self; 4] = [Self::Flush, Self::Tight, Self::Spaced, Self::Airy];

    pub const fn pts(self) -> f32 {
        match self {
            Self::Flush => 0.0,
            Self::Tight => 2.0,
            Self::Spaced => 4.0,
            Self::Airy => 6.0,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Flush => "Flush · 0pt",
            Self::Tight => "Tight · 2pt",
            Self::Spaced => "Spaced · 4pt",
            Self::Airy => "Airy · 6pt",
        }
    }
}

/// Horizontal indentation per nesting level beneath a parent folder.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum TreeIndent {
    /// 12pt per level — tight for deep hierarchies.
    Compact,
    /// 16pt per level — child spine aligns directly beneath parent icon.
    #[default]
    Default,
    /// 20pt per level — clear stair-stepped nesting.
    Wide,
    /// 24pt per level — generous visual hierarchy.
    Spacious,
}

impl TreeIndent {
    pub const ALL: [Self; 4] = [Self::Compact, Self::Default, Self::Wide, Self::Spacious];

    pub const fn pts(self) -> f32 {
        match self {
            Self::Compact => 12.0,
            Self::Default => 16.0,
            Self::Wide => 20.0,
            Self::Spacious => 24.0,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Compact => "Compact · 12pt",
            Self::Default => "Default · 16pt",
            Self::Wide => "Wide · 20pt",
            Self::Spacious => "Spacious · 24pt",
        }
    }
}

/// Vertical gap between title and subtitle lines inside two-line file
/// components (`Row · Subtitle`, `Chip · Pinned`, `Header · Static`).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum SubtitleGap {
    /// 3pt baseline-to-cap gap — tight lockup for compact lists.
    Tight,
    /// 6pt baseline-to-cap gap — balanced descender clearance.
    #[default]
    Balanced,
    /// 9pt baseline-to-cap gap — open, calm separation.
    Open,
    /// 12pt baseline-to-cap gap — airy two-line cadence.
    Airy,
}

impl SubtitleGap {
    pub const ALL: [Self; 4] = [Self::Tight, Self::Balanced, Self::Open, Self::Airy];

    /// Gap in points between the title baseline and subtitle ascender top inside `FileRow`.
    pub const fn row_pts(self) -> f32 {
        match self {
            Self::Tight => 3.0,
            Self::Balanced => 6.0,
            Self::Open => 9.0,
            Self::Airy => 12.0,
        }
    }

    /// Proportionally scaled gap for compact `FileChip` two-line tiles.
    pub const fn chip_pts(self) -> f32 {
        match self {
            Self::Tight => 2.5,
            Self::Balanced => 4.5,
            Self::Open => 7.0,
            Self::Airy => 9.5,
        }
    }

    /// Extra spacing between line-boxed `Heading` + `Meta` headers.
    pub const fn header_pts(self) -> f32 {
        match self {
            Self::Tight => 0.0,
            Self::Balanced => 2.0,
            Self::Open => 5.0,
            Self::Airy => 8.0,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Tight => "Tight · 3pt",
            Self::Balanced => "Balanced · 6pt",
            Self::Open => "Open · 9pt",
            Self::Airy => "Airy · 12pt",
        }
    }
}

/// Vertical indent-guide rails drawn beneath expanded folders in a file tree.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum IndentGuides {
    /// Pure whitespace nesting — no vertical rails (Finder / Craft).
    None,
    /// Show subtle 1pt rails only while the pointer is hovering the tree (Linear / Notion).
    Hover,
    /// Highlight the vertical ancestry rail of the active branch (Zed / Obsidian).
    #[default]
    ActiveBranch,
    /// Subtle 1pt rails under every expanded folder at all times (VS Code).
    Always,
}

impl IndentGuides {
    pub const ALL: [Self; 4] = [Self::None, Self::Hover, Self::ActiveBranch, Self::Always];

    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "None · Clean",
            Self::Hover => "Hover · Quiet",
            Self::ActiveBranch => "Active branch",
            Self::Always => "Always · Subtle",
        }
    }
}

/// Whether and how deeply ancestor folders pin at the top of a scrolling file tree.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum StickyFolders {
    /// Folders scroll out of view naturally.
    Off,
    /// Pin up to 3 ancestor folders at the top of the viewport (keeps deep trees readable).
    #[default]
    #[serde(alias = "Pinned")]
    Max3,
    /// Pin every open ancestor folder with no depth cap (matches production `sticky.rs`).
    Unlimited,
}

impl StickyFolders {
    pub const ALL: [Self; 3] = [Self::Off, Self::Max3, Self::Unlimited];

    pub const fn max_slots(self) -> Option<usize> {
        match self {
            Self::Off => Some(0),
            Self::Max3 => Some(3),
            Self::Unlimited => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off · Natural",
            Self::Max3 => "Cap · Max 3",
            Self::Unlimited => "All · Unlimited",
        }
    }
}

/// Surface fill treatment for elevated sticky folder plates.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum StickySurface {
    /// Opaque match to the tree's ground (`N2` on Chrome, `N1` on Canvas).
    MatchGround,
    /// One subtle neutral step lifted above scrolling rows (Lockbook's elevated plate).
    #[default]
    Elevated,
    /// Translucent ground (~88% opacity) so scrolling rows softly glide behind the header.
    Frosted,
}

impl StickySurface {
    pub const ALL: [Self; 3] = [Self::MatchGround, Self::Elevated, Self::Frosted];

    pub const fn label(self) -> &'static str {
        match self {
            Self::MatchGround => "Match · Ground",
            Self::Elevated => "Elevated · Plate",
            Self::Frosted => "Frosted · 88%",
        }
    }
}

/// The cue under pinned sticky folders is the scroll-under cue every scroll
/// view draws beneath pinned chrome.
pub use super::scroll::ScrollUnderCue as StickySeparator;

/// Horizontal geometry of pinned sticky folder plates inside a scrolling viewport.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum StickyBleed {
    /// Plates span edge-to-edge with no side gutters (top-most nests into rounded sheets).
    #[default]
    FullBleed,
    /// Plates align with the horizontal row inset so pills match in-flow rows vertically.
    Inset,
}

impl StickyBleed {
    pub const ALL: [Self; 2] = [Self::FullBleed, Self::Inset];

    pub const fn label(self) -> &'static str {
        match self {
            Self::FullBleed => "Full-bleed · Flush",
            Self::Inset => "Inset · Row spine",
        }
    }
}

/// How multiple stacked ancestor headers visually relate when 2+ folders are pinned.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum StickyStacking {
    /// Stacked ancestors form one cohesive header block; edge cue paints once at bottom.
    #[default]
    Unified,
    /// Each pinned ancestor casts its own subtle step/seam beneath it (stacked sheets).
    Layered,
}

impl StickyStacking {
    pub const ALL: [Self; 2] = [Self::Unified, Self::Layered];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Unified => "Unified · Block",
            Self::Layered => "Layered · Sheets",
        }
    }
}

/// Sidebar navigation pattern paired with a dedicated titlebar collapse button
/// (replacing the ambiguous click-active-tab-to-close pattern).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum SidebarNav {
    /// Dedicated titlebar sidebar toggle + `Files | Recents | Shared` segmented control inside sidebar.
    #[default]
    Segmented,
    /// Dedicated titlebar sidebar toggle + collapsible `Pinned`, `Vault`, and `Shared` sections in one scroll.
    Unified,
}

impl SidebarNav {
    pub const ALL: [Self; 2] = [Self::Segmented, Self::Unified];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Segmented => "Segmented · Inside",
            Self::Unified => "Unified · Sections",
        }
    }
}

/// File-representation & tree design tokens composed alongside [`ButtonStyle`] / [`DesignElements`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct FileStyle {
    pub extension: ExtensionStyle,
    pub density: FileRowDensity,
    pub row_gap: RowGap,
    pub subtitle_gap: SubtitleGap,
    pub tree_indent: TreeIndent,
    pub indent_guides: IndentGuides,
    pub sticky_folders: StickyFolders,
    pub sticky_surface: StickySurface,
    pub sticky_separator: StickySeparator,
    pub sticky_bleed: StickyBleed,
    pub sticky_stacking: StickyStacking,
    pub sidebar_nav: SidebarNav,
    pub folder_weight: FolderWeight,
    pub unfocused_selection: UnfocusedSelection,
}

/// Right inset from a [`FileRow`]'s right edge for resting trailing indicators
/// (sync dot, presence ring stack, badges, metadata, share/pin icons), matching
/// the visual right margin of the hover-action glyph slot so nothing crowds the
/// container border or jumps abruptly on hover.
pub fn resting_trailing_right_inset(content_inset: f32) -> f32 {
    Space::S8.pts() + content_inset + Space::S4.pts()
}

/// Exact horizontal center of a [`FileRow`]'s disclosure chevron at `indent_px`,
/// used to align tree indent guides directly under each parent chevron.
pub fn chevron_center_x(row_left: f32, indent_px: f32) -> f32 {
    row_left + Space::S8.pts() + indent_px + 6.0
}

/// Visual interaction state for a [`FileRow`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FileRowState {
    #[default]
    Rest,
    /// Selected while its pane owns keyboard focus.
    SelectedFocused,
    /// Selected / active document while focus is in the editor pane.
    SelectedUnfocused,
    /// Right-click context target without stealing open document or multi-selection.
    ContextTarget,
    /// Active drag-and-drop destination folder.
    DropTarget,
    /// Non-selectable row (e.g. forbidden Move destination or delete preview doc).
    Disabled,
}

/// Paint a vault file icon (`Folder`, `Note`, `Drawing`, `Image`, `Pdf`, `Code`)
/// obeying both `DesignElements::folder_icon` (`Phosphor` vs `LayeredSvg`) and
/// `file_icon_palette` (`Accent` vs `PerType`).
pub fn paint_vault_icon(
    ui: &mut Ui, center: Pos2, size: f32, icon: FileIcon, el: DesignElements, cs: &ColorSystem,
    muted: bool, on_solid: Option<Color32>,
) {
    if let Some(ink) = on_solid {
        paint_icon_centered(
            ui.painter(),
            center,
            icon.phosphor_glyph(),
            (size - 1.0).max(12.0),
            el.icon_style,
            ink,
        );
        return;
    }

    match el.folder_icon {
        FolderIconStyle::Phosphor => {
            let col =
                if muted { cs.muted_text } else { icon.phosphor_color(cs, el.file_icon_palette) };
            paint_icon_centered(
                ui.painter(),
                center,
                icon.phosphor_glyph(),
                (size - 1.0).max(12.0),
                el.icon_style,
                col,
            );
        }
        FolderIconStyle::TwoTone => {
            let variant = if muted {
                FileIconVariant::LayeredSvgNeutral
            } else {
                FileIconVariant::LayeredSvg
            };
            paint_file_icon(ui, center, size, icon, variant, el.file_icon_palette, cs);
        }
    }
}

/// Result of showing a [`FileRow`].
pub struct FileRowResponse {
    pub resp: Response,
    pub chevron_clicked: bool,
    pub hover_action_clicked: Option<usize>,
    /// Screen rect of the clicked hover action button (for anchoring menus).
    pub hover_action_rect: Option<Rect>,
}

/// Core Lockbook file row — single-line (Sidebar, Folder Picker, Shared) or
/// two-line with subtitle (Recents, Search, Link Completions, Static header).
pub struct FileRow<'a> {
    cs: &'a ColorSystem,
    btn_style: ButtonStyle,
    file_style: FileStyle,
    ground: SurfaceGround,
    icon: FileIcon,
    /// A plain icon-font glyph drawn in place of the file-type icon, for rows
    /// that navigate to a place instead of a file.
    glyph: Option<&'static str>,
    name: &'a str,
    subtitle: Option<&'a str>,
    trailing_meta: Option<&'a str>,
    trailing_badge: Option<(&'a str, StatusTone)>,
    pinned: bool,
    shared: bool,
    sync_dot: Option<Color32>,
    thread_badge: ThreadBadge,
    presence_peers: &'a [PresenceAvatar<'a>],
    overlays: OverlayStyle,
    /// `Some(expanded)` draws an interactive disclosure chevron; `None` omits it.
    chevron: Option<bool>,
    /// Reserve horizontal chevron gutter even when `chevron` is `None`, keeping
    /// file and folder icons locked onto one vertical spine.
    reserve_chevron: bool,
    indent_px: f32,
    state: FileRowState,
    interactive: bool,
    /// Optional trailing Ghost icon actions revealed on hover (`+`, `⋯`, etc.).
    hover_actions: &'a [&'static str],
    /// Optional hover action index highlighted with an active warning/accent tint (e.g. Unpin).
    hover_action_tint: Option<(usize, Color32)>,
    /// Optional hover action index currently holding an open popup (`+`, `⋯`), keeping the
    /// row's hover action strip visible and that trigger pressed even when the pointer leaves.
    active_hover_action: Option<usize>,
    /// Allow pointer drag gestures (`Sense::click_and_drag`).
    draggable: bool,
    /// Ghost the row content (e.g. source row while dragging).
    dimmed: bool,
    /// Suppress hover highlight and inline actions (e.g. while a drag or popup is active).
    suppress_hover: bool,
    /// Flatten top/bottom corners for contiguous multi-selected rows under `RowGap::Flush`.
    join_top: bool,
    join_bottom: bool,
    /// Extra horizontal padding inside full-bleed sticky plates so icons/text stay
    /// locked to the exact vertical spine of inset in-flow rows underneath.
    content_inset: f32,
    /// Optional explicit corner radius (e.g. top-only corners on a sticky header at
    /// a rounded sheet plate's top edge, or `CornerRadius::ZERO` on full-bleed pins).
    corner_override: Option<CornerRadius>,
    id_salt: Option<Id>,
}

impl<'a> FileRow<'a> {
    pub fn new(
        cs: &'a ColorSystem, btn_style: ButtonStyle, file_style: FileStyle, icon: FileIcon,
        name: &'a str,
    ) -> Self {
        Self {
            cs,
            btn_style,
            file_style,
            ground: SurfaceGround::Chrome,
            icon,
            glyph: None,
            name,
            subtitle: None,
            trailing_meta: None,
            trailing_badge: None,
            pinned: false,
            shared: false,
            sync_dot: None,
            thread_badge: ThreadBadge::None,
            presence_peers: &[],
            overlays: OverlayStyle::default(),
            chevron: None,
            reserve_chevron: false,
            indent_px: 0.0,
            state: FileRowState::Rest,
            interactive: true,
            hover_actions: &[],
            hover_action_tint: None,
            active_hover_action: None,
            draggable: false,
            dimmed: false,
            suppress_hover: false,
            join_top: false,
            join_bottom: false,
            content_inset: 0.0,
            corner_override: None,
            id_salt: None,
        }
    }

    pub fn ground(mut self, ground: SurfaceGround) -> Self {
        self.ground = ground;
        self
    }

    pub fn subtitle(mut self, sub: &'a str) -> Self {
        self.subtitle = Some(sub);
        self
    }

    /// Draw `glyph` instead of the file-type icon (navigation rows).
    pub fn glyph(mut self, glyph: &'static str) -> Self {
        self.glyph = Some(glyph);
        self
    }

    pub fn trailing_meta(mut self, meta: &'a str) -> Self {
        self.trailing_meta = Some(meta);
        self
    }

    pub fn trailing_badge(mut self, label: &'a str, tone: StatusTone) -> Self {
        self.trailing_badge = Some((label, tone));
        self
    }

    pub fn pinned(mut self, pinned: bool) -> Self {
        self.pinned = pinned;
        self
    }

    pub fn shared(mut self, shared: bool) -> Self {
        self.shared = shared;
        self
    }

    pub fn sync_dot(mut self, dot: Option<Color32>) -> Self {
        self.sync_dot = dot;
        self
    }

    pub fn thread_badge(mut self, badge: ThreadBadge) -> Self {
        self.thread_badge = badge;
        self
    }

    pub fn presence_peers(mut self, peers: &'a [PresenceAvatar<'a>]) -> Self {
        self.presence_peers = peers;
        self
    }

    pub fn overlays(mut self, overlays: OverlayStyle) -> Self {
        self.overlays = overlays;
        self
    }

    pub fn chevron(mut self, expanded: bool) -> Self {
        self.chevron = Some(expanded);
        self
    }

    pub fn reserve_chevron(mut self, reserve: bool) -> Self {
        self.reserve_chevron = reserve;
        self
    }

    pub fn indent(mut self, px: f32) -> Self {
        self.indent_px = px;
        self
    }

    pub fn state(mut self, state: FileRowState) -> Self {
        self.state = state;
        self
    }

    pub fn interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    pub fn hover_actions(mut self, actions: &'a [&'static str]) -> Self {
        self.hover_actions = actions;
        self
    }

    pub fn hover_action_tint(mut self, idx: usize, color: Color32) -> Self {
        self.hover_action_tint = Some((idx, color));
        self
    }

    /// Pin a trailing hover action index visible & pressed while its anchored popup is open.
    pub fn active_hover_action(mut self, idx: Option<usize>) -> Self {
        self.active_hover_action = idx;
        self
    }

    pub fn draggable(mut self, draggable: bool) -> Self {
        self.draggable = draggable;
        self
    }

    pub fn dimmed(mut self, dimmed: bool) -> Self {
        self.dimmed = dimmed;
        self
    }

    pub fn suppress_hover(mut self, suppress: bool) -> Self {
        self.suppress_hover = suppress;
        self
    }

    pub fn join_corners(mut self, top: bool, bottom: bool) -> Self {
        self.join_top = top;
        self.join_bottom = bottom;
        self
    }

    pub fn content_inset(mut self, px: f32) -> Self {
        self.content_inset = px;
        self
    }

    pub fn corner_override(mut self, corners: CornerRadius) -> Self {
        self.corner_override = Some(corners);
        self
    }

    pub fn id(mut self, id: Id) -> Self {
        self.id_salt = Some(id);
        self
    }

    pub fn row_height(&self) -> f32 {
        if self.subtitle.is_some() {
            self.file_style.density.subtitle_height()
        } else {
            self.file_style.density.single_height()
        }
    }

    pub fn show(self, ui: &mut Ui, width: f32) -> FileRowResponse {
        let h = self.row_height();
        let (rect, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
        self.paint_at(ui, rect, rect)
    }

    /// Paint this row at an explicit `rect` with an independently clipped `hit_rect`
    /// (used by virtualized sticky viewports so rows scrolling under elevated sticky
    /// headers paint continuously while never stealing hover or clicks).
    pub fn paint_at(self, ui: &mut Ui, rect: Rect, hit_rect: Rect) -> FileRowResponse {
        let cs = self.cs;
        let el = self.btn_style.elements;
        let h = rect.height();
        let radius = el.corner.control_radius(h.min(32.0));
        let interactive = self.interactive && self.state != FileRowState::Disabled;

        let id = self
            .id_salt
            .unwrap_or_else(|| ui.make_persistent_id(("ds_file_row", self.name, self.icon)));

        // 1. Handle input on the clipped `hit_rect` in the same frame
        let can_hit = hit_rect.height() > 0.5 && hit_rect.width() > 0.5;
        let resp = if interactive && can_hit {
            let sense = if self.draggable { Sense::click_and_drag() } else { Sense::click() };
            ui.interact(hit_rect, id, sense)
        } else {
            ui.interact(hit_rect, id, Sense::hover())
        };

        let ptr_in_row =
            interactive && can_hit && !self.suppress_hover && ui.rect_contains_pointer(hit_rect);
        let hovered = ptr_in_row;

        // Separate chevron hit zone so clicking `›`/`⌄` expands without stealing selection
        let pad_x = Space::S8.pts() + self.content_inset;
        let chevron_w = 14.0;
        let chevron_rect = if self.chevron.is_some() {
            Some(
                Rect::from_min_size(
                    pos2(rect.left() + pad_x + self.indent_px - 2.0, rect.top()),
                    vec2(chevron_w + 4.0, h),
                )
                .intersect(hit_rect),
            )
        } else {
            None
        };
        let chevron_clicked = interactive
            && can_hit
            && chevron_rect.is_some_and(|cr| {
                resp.clicked() && resp.interact_pointer_pos().is_some_and(|p| cr.contains(p))
            });

        // Trailing hover-action hit zones (revealed only while hovered).
        // Hit box stays at the 24pt desktop floor; the visual hover pill fits cleanly inside `h`.
        let action_hit = 24.0;
        let action_vis = (h - 6.0).clamp(20.0, 22.0);
        let action_gap = 2.0;
        let show_actions = !self.hover_actions.is_empty()
            && (hovered || self.active_hover_action.is_some())
            && self.state != FileRowState::DropTarget;
        let mut hover_action_clicked = None;
        let mut hover_action_rect = None;
        let mut indexed_actions: Vec<(usize, Rect, bool)> = Vec::new();
        if show_actions {
            let mut ax = rect.right() - pad_x;
            for (idx, _) in self.hover_actions.iter().enumerate().rev() {
                ax -= action_hit;
                let center = pos2(ax + action_hit * 0.5, rect.center().y);
                let hit_r = Rect::from_center_size(center, vec2(action_hit, action_hit));
                let vis_r = Rect::from_center_size(center, vec2(action_vis, action_vis));
                // Use `click_and_drag` so press-and-move over an action button
                // never falls through to initiate a drag on the underlying row.
                let a_resp = ui.interact(hit_r, id.with(("act", idx)), Sense::click_and_drag());
                if a_resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if a_resp.clicked() {
                    hover_action_clicked = Some(idx);
                    hover_action_rect = Some(vis_r);
                }
                indexed_actions.push((idx, vis_r, a_resp.hovered()));
                ax -= action_gap;
            }
        }

        if hovered && hover_action_clicked.is_none() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        // 2. Closed-form hover & press animation channels
        let now = ui.ctx().input(|i| i.time);
        let primary_down = ui.ctx().input(|i| i.pointer.primary_down());
        let pressed = interactive
            && !self.suppress_hover
            && primary_down
            && resp.is_pointer_button_down_on()
            && !indexed_actions
                .iter()
                .any(|(_, r, _)| ui.rect_contains_pointer(*r));
        let hover_id = id.with("h_ch");
        let press_id = id.with("p_ch");
        let mut hch = ui
            .ctx()
            .data(|d| d.get_temp::<AnimChannel>(hover_id).unwrap_or_default());
        let mut pch = ui
            .ctx()
            .data(|d| d.get_temp::<AnimChannel>(press_id).unwrap_or_default());
        let h_target = if hovered || pressed { 1.0 } else { 0.0 };
        let h_dur = if h_target > 0.5 {
            el.motion_attack.duration_secs()
        } else {
            el.motion_settle.duration_secs()
        };
        let p_target = if pressed { 1.0 } else { 0.0 };
        let p_dur = if pressed {
            el.motion_attack.press_duration_secs()
        } else {
            el.motion_settle.duration_secs()
        };
        let (hover_t, mh) = hch.step(h_target, now, h_dur);
        let (press_t, mp) = pch.step(p_target, now, p_dur);
        if mh || mp {
            ui.ctx().request_repaint();
        }
        ui.ctx().data_mut(|d| {
            d.insert_temp(hover_id, hch);
            d.insert_temp(press_id, pch);
        });

        let (paint_rect, press_dy) = if press_t > 0.005 {
            match el.press_feel {
                PressFeel::ColorOnly => (rect, 0.0),
                PressFeel::Settle => (rect, 0.5 * press_t),
                PressFeel::MicroScale => (rect.shrink(0.5 * press_t), 0.0),
            }
        } else {
            (rect, 0.0)
        };
        let paint_r = (radius - (rect.height() - paint_rect.height()) * 0.5).max(1.0);
        let eng = hover_t.max(press_t);

        // 3. Resolve colors for state × ground × selection tokens
        let neu = cs.neutral;
        let acc = cs.accent();
        let (hov_neutral, act_neutral) = match self.ground {
            SurfaceGround::Canvas => match cs.mode {
                Mode::Light => (neu.subtle_bg(), neu.ui_bg()),
                Mode::Dark => (neu.ui_bg(), neu.ui_bg_hover()),
            },
            SurfaceGround::Chrome => (neu.ui_bg(), neu.ui_bg_hover()),
            SurfaceGround::Tinted => (acc.ui_bg(), acc.ui_bg_hover()),
        };

        let sel_border = |neutral: bool| match el.selection_border {
            SelectionBorder::None => Stroke::NONE,
            SelectionBorder::Subtle => Stroke::new(
                1.0,
                if neutral {
                    lerp_color(neu.border_subtle(), neu.border(), eng)
                } else {
                    lerp_color(acc.border_subtle(), acc.border(), eng)
                },
            ),
            SelectionBorder::Crisp => Stroke::new(
                1.0,
                if neutral {
                    lerp_color(neu.border(), neu.border_hover(), eng)
                } else {
                    lerp_color(acc.border(), acc.border_hover(), eng)
                },
            ),
        };

        let mut left_rail = false;
        let mut solid_icon_ink: Option<Color32> = None;

        let (fill, stroke, title_col, sub_col, meta_col) = match self.state {
            FileRowState::Disabled => {
                (Color32::TRANSPARENT, Stroke::NONE, cs.muted_text, cs.muted_text, cs.muted_text)
            }
            FileRowState::Rest => {
                let fill = if eng <= 0.001 {
                    Color32::TRANSPARENT
                } else {
                    lerp_color(hov_neutral, act_neutral, press_t).gamma_multiply(eng)
                };
                (fill, Stroke::NONE, neu.text_high(), neu.text_low(), cs.muted_text)
            }
            FileRowState::SelectedFocused => match el.selection_surface {
                SelectionSurface::AccentTint => {
                    let base = lerp_color(acc.ui_bg(), acc.ui_bg_hover(), hover_t);
                    let fill = lerp_color(base, acc.ui_bg_active(), press_t);
                    (fill, sel_border(false), acc.text_high(), acc.text_low(), acc.text_low())
                }
                SelectionSurface::NeutralStep => {
                    let rest = match self.ground {
                        SurfaceGround::Chrome => neu.ui_bg_hover(),
                        SurfaceGround::Canvas => neu.ui_bg(),
                        SurfaceGround::Tinted => acc.ui_bg_hover(),
                    };
                    let base = lerp_color(rest, neu.ui_bg_active(), hover_t * 0.6);
                    let fill = lerp_color(base, neu.ui_bg_active(), press_t);
                    (fill, sel_border(true), neu.text_high(), neu.text_low(), neu.text_low())
                }
                SelectionSurface::AccentSolid => {
                    let base = acc.solid();
                    let hov = acc.solid_hover();
                    let act = solid_press_fill(base, hov, acc.border_hover(), acc.text_low());
                    let fill = lerp_color(lerp_color(base, hov, hover_t), act, press_t);
                    solid_icon_ink = Some(acc.on_solid);
                    let sub = acc.on_solid.gamma_multiply(0.76);
                    (fill, Stroke::NONE, acc.on_solid, sub, sub)
                }
            },
            FileRowState::SelectedUnfocused => match self.file_style.unfocused_selection {
                UnfocusedSelection::NeutralWash => {
                    let rest = match self.ground {
                        SurfaceGround::Chrome => neu.ui_bg(),
                        SurfaceGround::Canvas => neu.subtle_bg(),
                        SurfaceGround::Tinted => acc.ui_bg(),
                    };
                    let fill = lerp_color(
                        lerp_color(rest, neu.ui_bg_hover(), hover_t),
                        neu.ui_bg_active(),
                        press_t,
                    );
                    (fill, sel_border(true), neu.text_high(), neu.text_low(), cs.muted_text)
                }
                UnfocusedSelection::AccentRail => {
                    left_rail = true;
                    let rest = match self.ground {
                        SurfaceGround::Chrome => neu.ui_bg(),
                        SurfaceGround::Canvas => neu.subtle_bg(),
                        SurfaceGround::Tinted => acc.ui_bg(),
                    };
                    let fill = lerp_color(
                        lerp_color(rest, neu.ui_bg_hover(), hover_t),
                        neu.ui_bg_active(),
                        press_t,
                    );
                    (fill, sel_border(true), neu.text_high(), neu.text_low(), cs.muted_text)
                }
                UnfocusedSelection::KeepAccent => match el.selection_surface {
                    SelectionSurface::AccentTint | SelectionSurface::AccentSolid => {
                        let base = lerp_color(acc.ui_bg(), acc.ui_bg_hover(), hover_t);
                        let fill = lerp_color(base, acc.ui_bg_active(), press_t);
                        (fill, sel_border(false), acc.text_high(), acc.text_low(), acc.text_low())
                    }
                    SelectionSurface::NeutralStep => {
                        let base = lerp_color(neu.ui_bg(), neu.ui_bg_hover(), hover_t);
                        let fill = lerp_color(base, neu.ui_bg_active(), press_t);
                        (fill, sel_border(true), neu.text_high(), neu.text_low(), neu.text_low())
                    }
                },
            },
            FileRowState::ContextTarget => {
                let fill = if eng <= 0.001 {
                    Color32::TRANSPARENT
                } else {
                    hov_neutral.gamma_multiply(eng)
                };
                (
                    fill,
                    Stroke::new(1.5, acc.border_hover()),
                    neu.text_high(),
                    neu.text_low(),
                    cs.muted_text,
                )
            }
            FileRowState::DropTarget => (
                acc.ui_bg(),
                Stroke::new(1.5, acc.border_hover()),
                acc.text_high(),
                acc.text_low(),
                acc.text_low(),
            ),
        };

        // 4. Paint row background, border, and optional unfocused accent rail
        let (title_col, sub_col, meta_col) = if self.dimmed {
            (
                title_col.gamma_multiply(0.45),
                sub_col.gamma_multiply(0.45),
                meta_col.gamma_multiply(0.45),
            )
        } else {
            (title_col, sub_col, meta_col)
        };
        let r_u8 = paint_r.round().clamp(0.0, 255.0) as u8;
        let corners = self.corner_override.unwrap_or(CornerRadius {
            nw: if self.join_top { 0 } else { r_u8 },
            ne: if self.join_top { 0 } else { r_u8 },
            sw: if self.join_bottom { 0 } else { r_u8 },
            se: if self.join_bottom { 0 } else { r_u8 },
        });
        if fill != Color32::TRANSPARENT {
            let draw_fill = if self.dimmed { fill.gamma_multiply(0.45) } else { fill };
            ui.painter().rect_filled(paint_rect, corners, draw_fill);
        }
        if stroke != Stroke::NONE {
            ui.painter()
                .rect_stroke(paint_rect, corners, stroke, StrokeKind::Inside);
        }
        if left_rail {
            let rail = Rect::from_min_max(
                pos2(paint_rect.left() + 2.0, paint_rect.top() + 5.0),
                pos2(paint_rect.left() + 4.5, paint_rect.bottom() - 5.0),
            );
            ui.painter().rect_filled(rail, 1.5, acc.solid());
        }

        // 5. Paint left spine: chevron + vault file icon, vertically centered across the whole row
        let mut x = paint_rect.left() + pad_x + self.indent_px;
        let cy = paint_rect.center().y + press_dy;

        if let Some(expanded) = self.chevron {
            let glyph = if expanded { phosphor::CARET_DOWN } else { phosphor::CARET_RIGHT };
            paint_icon_centered(
                ui.painter(),
                pos2(x + chevron_w * 0.5 - 1.0, cy),
                glyph,
                12.0,
                el.icon_style,
                meta_col,
            );
            x += chevron_w + 2.0;
        } else if self.reserve_chevron {
            x += chevron_w + 2.0;
        }

        let icon_sz = if self.subtitle.is_some() && self.glyph.is_none() {
            (self.file_style.density.icon_size() + 6.0).min(24.0)
        } else {
            self.file_style.density.icon_size()
        };
        if let Some(glyph) = self.glyph {
            let selected = matches!(
                self.state,
                FileRowState::SelectedFocused | FileRowState::SelectedUnfocused
            );
            paint_icon_centered(
                ui.painter(),
                pos2(x + icon_sz * 0.5, cy),
                glyph,
                icon_sz - 1.5,
                el.icon_active.resolve(el.icon_style, selected),
                solid_icon_ink.unwrap_or(if selected { title_col } else { meta_col }),
            );
        } else {
            let icon_center = pos2(x + icon_sz * 0.5, cy);
            paint_vault_icon(
                ui,
                icon_center,
                icon_sz,
                self.icon.with_open(self.chevron == Some(true)),
                el,
                cs,
                self.state == FileRowState::Disabled || self.dimmed,
                solid_icon_ink,
            );
            if self.thread_badge != ThreadBadge::None {
                let base_ground = match self.ground {
                    SurfaceGround::Canvas => neu.app_bg(),
                    SurfaceGround::Chrome => neu.subtle_bg(),
                    SurfaceGround::Tinted => acc.subtle_bg(),
                };
                let icon_ground = match self.state {
                    FileRowState::Rest if eng > 0.001 => {
                        base_ground.lerp_to_gamma(lerp_color(hov_neutral, act_neutral, press_t), eng)
                    }
                    FileRowState::ContextTarget if eng > 0.001 => {
                        base_ground.lerp_to_gamma(hov_neutral, eng)
                    }
                    FileRowState::SelectedFocused
                    | FileRowState::SelectedUnfocused
                    | FileRowState::DropTarget
                        if fill != Color32::TRANSPARENT =>
                    {
                        fill
                    }
                    _ => base_ground,
                };
                paint_thread_badge_dot(ui, icon_center, icon_sz, self.thread_badge, icon_ground, cs);
            }
        }
        x += icon_sz + Space::S8.pts();

        // 6. Paint trailing chrome (hover actions OR share mark + meta) and compute text budget
        let mut right_edge = paint_rect.right() - pad_x;
        if show_actions {
            for (idx, ar, a_hov) in &indexed_actions {
                let is_active = self.active_hover_action == Some(*idx);
                if *a_hov || is_active {
                    let hov_fill = match self.state {
                        FileRowState::SelectedFocused
                            if el.selection_surface == SelectionSurface::AccentSolid =>
                        {
                            acc.on_solid.gamma_multiply(0.18)
                        }
                        FileRowState::SelectedFocused | FileRowState::DropTarget => {
                            acc.ui_bg_active()
                        }
                        _ => neu.ui_bg_active(),
                    };
                    ui.painter()
                        .rect_filled(*ar, el.corner.control_radius(action_vis), hov_fill);
                }
                let glyph = self.hover_actions[*idx];
                let is_tinted = matches!(self.hover_action_tint, Some((ti, _)) if ti == *idx);
                let action_ink = match self.hover_action_tint {
                    Some((ti, col)) if ti == *idx => col,
                    _ if *a_hov || is_active => title_col,
                    _ => meta_col,
                };
                paint_icon_centered(
                    ui.painter(),
                    ar.center(),
                    glyph,
                    14.0,
                    el.icon_active.resolve(el.icon_style, is_tinted),
                    action_ink,
                );
                right_edge = right_edge.min(ar.left() - 6.0);
            }
        } else {
            // Align resting trailing chrome with the hover-action glyph slot inset
            // (`pad_x + 4pt`) so icons, presence rings, badges, and metadata breathe
            // cleanly off the container's right edge and don't crowd the border.
            right_edge = paint_rect.right() - resting_trailing_right_inset(self.content_inset);
            let base_ground = match self.ground {
                SurfaceGround::Canvas => neu.app_bg(),
                SurfaceGround::Chrome => neu.subtle_bg(),
                SurfaceGround::Tinted => acc.subtle_bg(),
            };
            let row_ground = match self.state {
                FileRowState::Rest if eng > 0.001 => {
                    base_ground.lerp_to_gamma(lerp_color(hov_neutral, act_neutral, press_t), eng)
                }
                FileRowState::ContextTarget if eng > 0.001 => {
                    base_ground.lerp_to_gamma(hov_neutral, eng)
                }
                FileRowState::SelectedFocused
                | FileRowState::SelectedUnfocused
                | FileRowState::DropTarget
                    if fill != Color32::TRANSPARENT =>
                {
                    fill
                }
                _ => base_ground,
            };
            if let Some(dot_col) = self.sync_dot {
                ui.painter()
                    .circle_filled(pos2(right_edge - 4.0, cy), 2.75, dot_col);
                right_edge -= 12.0;
            }
            if !self.presence_peers.is_empty() {
                let pw = paint_presence_ring_stack(
                    ui,
                    cs,
                    el,
                    self.overlays,
                    right_edge,
                    cy,
                    7.0,
                    self.presence_peers,
                    row_ground,
                    Some(id.with("presence_tip")),
                );
                right_edge -= pw + Space::S8.pts();
            }
            if let Some((badge_txt, badge_tone)) = self.trailing_badge {
                let (b_sh, b_m) = prepare_custom(
                    ui.ctx(),
                    badge_txt,
                    TextRole::Kicker.size(),
                    TextRole::Kicker.line_height(),
                    Weight::Strong,
                    badge_tone.ink(cs),
                    64.0,
                    1,
                    true,
                    false,
                );
                let ph = 17.0;
                let pw = (b_m.box_rect.width() + 11.0).max(ph);
                let pr = Rect::from_min_size(pos2(right_edge - pw, cy - ph * 0.5), vec2(pw, ph));
                ui.painter().rect_filled(pr, ph * 0.5, badge_tone.tint_bg(cs));
                paint_on_baseline(
                    ui.painter(),
                    b_sh,
                    b_m,
                    pr.center().x - b_m.box_rect.width() * 0.5,
                    cy + b_m.ascender_h * 0.5,
                );
                right_edge -= pw + Space::S8.pts();
            }
            if let Some(meta) = self.trailing_meta {
                let (m_sh, m_m) = prepare_custom(
                    ui.ctx(),
                    meta,
                    TextRole::Kicker.size(),
                    TextRole::Kicker.line_height(),
                    Weight::Regular,
                    meta_col,
                    96.0,
                    1,
                    false,
                    false,
                );
                let mw = m_m.box_rect.width();
                paint_on_baseline(
                    ui.painter(),
                    m_sh,
                    m_m,
                    right_edge - mw,
                    cy + m_m.ascender_h * 0.5,
                );
                right_edge -= mw + Space::S8.pts();
            }
            if self.shared && self.presence_peers.is_empty() {
                let sh_x = right_edge - 7.5;
                paint_icon_centered(
                    ui.painter(),
                    pos2(sh_x, cy),
                    phosphor::USERS,
                    14.0,
                    el.icon_style,
                    meta_col,
                );
                right_edge -= 20.0;
            }
            if self.pinned {
                let pin_x = right_edge - 7.0;
                paint_icon_centered(
                    ui.painter(),
                    pos2(pin_x, cy),
                    phosphor::PUSH_PIN,
                    13.0,
                    el.icon_active.resolve(el.icon_style, true),
                    meta_col,
                );
                right_edge -= 18.0;
            }
        }

        // 7. Paint filename (stem + optional muted extension) & optional subtitle
        let text_w = (right_edge - x).max(24.0);
        let is_folder = self.icon.is_folder();
        let (stem, ext) = split_display_name(self.name, is_folder, self.file_style.extension);
        let name_weight = if is_folder && self.file_style.folder_weight == FolderWeight::Strong {
            Weight::Strong
        } else {
            Weight::Regular
        };
        let font_sz = self.file_style.density.font_size();
        let line_h = (font_sz + 5.0).round();

        let ext_measured = ext.map(|e| {
            prepare_custom(
                ui.ctx(),
                e,
                font_sz,
                line_h,
                Weight::Regular,
                meta_col,
                72.0,
                1,
                false,
                false,
            )
        });
        let ext_w = ext_measured
            .as_ref()
            .map_or(0.0, |(_, m)| m.box_rect.width());
        let stem_budget = (text_w - ext_w).max(18.0);
        let (stem_sh, stem_m) = prepare_custom(
            ui.ctx(),
            stem,
            font_sz,
            line_h,
            name_weight,
            title_col,
            stem_budget,
            1,
            false,
            false,
        );
        let sub_prepared = self.subtitle.map(|sub| {
            prepare_custom(
                ui.ctx(),
                sub,
                TextRole::Caption.size(),
                TextRole::Caption.line_height(),
                Weight::Regular,
                sub_col,
                text_w,
                1,
                false,
                false,
            )
        });

        let (name_base_y, sub_base_y) = if let Some((_, s_m)) = &sub_prepared {
            // Center the two-line optical stack around `cy` so it balances the centered icon.
            let line_gap = self.file_style.subtitle_gap.row_pts();
            let stack_h = stem_m.ascender_h + line_gap + s_m.ascender_h;
            let top = cy - stack_h * 0.5;
            let nb = top + stem_m.ascender_h;
            (nb, nb + line_gap + s_m.ascender_h)
        } else {
            (cy + stem_m.ascender_h * 0.5, 0.0)
        };

        let placed_stem = paint_on_baseline(ui.painter(), stem_sh, stem_m, x, name_base_y);
        if let Some((e_sh, e_m)) = ext_measured {
            paint_on_baseline(ui.painter(), e_sh, e_m, placed_stem.box_rect.right(), name_base_y);
        }

        if let Some((s_sh, s_m)) = sub_prepared {
            paint_on_baseline(ui.painter(), s_sh, s_m, x, sub_base_y);
        }

        FileRowResponse { resp, chevron_clicked, hover_action_clicked, hover_action_rect }
    }
}

/// Compact Pinned file chip (2-column sidebar pin strip, matching `pins.rs`).
pub struct FileChip<'a> {
    cs: &'a ColorSystem,
    btn_style: ButtonStyle,
    file_style: FileStyle,
    icon: FileIcon,
    name: &'a str,
    folder: Option<&'a str>,
    selected: bool,
    id_salt: Option<Id>,
}

impl<'a> FileChip<'a> {
    pub fn new(
        cs: &'a ColorSystem, btn_style: ButtonStyle, file_style: FileStyle, icon: FileIcon,
        name: &'a str,
    ) -> Self {
        Self { cs, btn_style, file_style, icon, name, folder: None, selected: false, id_salt: None }
    }

    pub fn folder(mut self, folder: &'a str) -> Self {
        self.folder = Some(folder);
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn id(mut self, id: Id) -> Self {
        self.id_salt = Some(id);
        self
    }

    pub fn show(self, ui: &mut Ui, width: f32) -> Response {
        let cs = self.cs;
        let el = self.btn_style.elements;
        let h: f32 = if self.folder.is_some() { 44.0 } else { 34.0 };
        let radius = el.corner.control_radius(h.min(34.0));
        let id = self
            .id_salt
            .unwrap_or_else(|| ui.make_persistent_id(("ds_file_chip", self.name, self.icon)));

        let (rect, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
        let resp = ui.interact(rect, id, Sense::click());
        let hovered = ui.rect_contains_pointer(rect);
        let pressed = resp.is_pointer_button_down_on();
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        let now = ui.ctx().input(|i| i.time);
        let mut hch = ui
            .ctx()
            .data(|d| d.get_temp::<AnimChannel>(id.with("h")).unwrap_or_default());
        let mut pch = ui
            .ctx()
            .data(|d| d.get_temp::<AnimChannel>(id.with("p")).unwrap_or_default());
        let (hover_t, mh) = hch.step(
            if hovered || pressed { 1.0 } else { 0.0 },
            now,
            if hovered || pressed {
                el.motion_attack.duration_secs()
            } else {
                el.motion_settle.duration_secs()
            },
        );
        let (press_t, mp) = pch.step(
            if pressed { 1.0 } else { 0.0 },
            now,
            if pressed {
                el.motion_attack.press_duration_secs()
            } else {
                el.motion_settle.duration_secs()
            },
        );
        ui.ctx().data_mut(|d| {
            d.insert_temp(id.with("h"), hch);
            d.insert_temp(id.with("p"), pch);
        });
        if mh || mp {
            ui.ctx().request_repaint();
        }

        let (paint_rect, press_dy) = if press_t > 0.005 {
            match el.press_feel {
                PressFeel::ColorOnly => (rect, 0.0),
                PressFeel::Settle => (rect, 0.5 * press_t),
                PressFeel::MicroScale => (rect.shrink(0.5 * press_t), 0.0),
            }
        } else {
            (rect, 0.0)
        };
        let paint_r = (radius - (rect.height() - paint_rect.height()) * 0.5).max(1.0);
        let eng = hover_t.max(press_t);

        el.surface
            .paint_shadow(ui.painter(), paint_rect, paint_r, cs);

        let neu = cs.neutral;
        let acc = cs.accent();
        let mut solid_icon_ink = None;
        let (fill, stroke, title_col, sub_col) = if self.selected {
            match el.selection_surface {
                SelectionSurface::AccentTint => (
                    lerp_color(
                        lerp_color(acc.ui_bg(), acc.ui_bg_hover(), hover_t),
                        acc.ui_bg_active(),
                        press_t,
                    ),
                    match el.selection_border {
                        SelectionBorder::None => Stroke::NONE,
                        SelectionBorder::Subtle => Stroke::new(1.0, acc.border_subtle()),
                        SelectionBorder::Crisp => Stroke::new(1.0, acc.border()),
                    },
                    acc.text_high(),
                    acc.text_low(),
                ),
                SelectionSurface::NeutralStep => (
                    lerp_color(
                        lerp_color(neu.ui_bg_hover(), neu.ui_bg_active(), hover_t * 0.6),
                        neu.ui_bg_active(),
                        press_t,
                    ),
                    match el.selection_border {
                        SelectionBorder::None => Stroke::NONE,
                        SelectionBorder::Subtle => Stroke::new(1.0, neu.border_subtle()),
                        SelectionBorder::Crisp => Stroke::new(1.0, neu.border()),
                    },
                    neu.text_high(),
                    neu.text_low(),
                ),
                SelectionSurface::AccentSolid => {
                    let base = acc.solid();
                    let hov = acc.solid_hover();
                    let act = solid_press_fill(base, hov, acc.border_hover(), acc.text_low());
                    solid_icon_ink = Some(acc.on_solid);
                    (
                        lerp_color(lerp_color(base, hov, hover_t), act, press_t),
                        Stroke::NONE,
                        acc.on_solid,
                        acc.on_solid.gamma_multiply(0.76),
                    )
                }
            }
        } else {
            let rest = match cs.mode {
                Mode::Light => neu.app_bg(),
                Mode::Dark => neu.ui_bg(),
            };
            let hov = match cs.mode {
                Mode::Light => neu.subtle_bg(),
                Mode::Dark => neu.ui_bg_hover(),
            };
            let act = match cs.mode {
                Mode::Light => neu.ui_bg(),
                Mode::Dark => neu.ui_bg_active(),
            };
            let fill = lerp_color(lerp_color(rest, hov, hover_t), act, press_t);
            let bdr = lerp_color(neu.border_subtle(), neu.border(), eng);
            (fill, el.surface.stroke(bdr), neu.text_high(), cs.muted_text)
        };

        ui.painter().rect_filled(paint_rect, paint_r, fill);
        if stroke != Stroke::NONE {
            ui.painter()
                .rect_stroke(paint_rect, paint_r, stroke, StrokeKind::Inside);
        }

        let mut x = paint_rect.left() + Space::S8.pts();
        let cy = paint_rect.center().y + press_dy;
        let icon_sz = 16.5;
        paint_vault_icon(
            ui,
            pos2(x + icon_sz * 0.5, cy),
            icon_sz,
            self.icon,
            el,
            cs,
            false,
            solid_icon_ink,
        );
        x += icon_sz + 7.0;

        let text_w = (paint_rect.right() - Space::S8.pts() - x).max(20.0);
        let is_folder = self.icon.is_folder();
        let (stem, ext) = split_display_name(self.name, is_folder, self.file_style.extension);
        let w = if is_folder && self.file_style.folder_weight == FolderWeight::Strong {
            Weight::Strong
        } else {
            Weight::Regular
        };
        let ext_m = ext.map(|e| {
            prepare_custom(ui.ctx(), e, 13.0, 18.0, Weight::Regular, sub_col, 48.0, 1, false, false)
        });
        let ext_w = ext_m.as_ref().map_or(0.0, |(_, m)| m.box_rect.width());
        let (sh, m) = prepare_custom(
            ui.ctx(),
            stem,
            13.0,
            18.0,
            w,
            title_col,
            (text_w - ext_w).max(16.0),
            1,
            false,
            false,
        );
        let folder_prepared = self.folder.map(|folder| {
            prepare_custom(
                ui.ctx(),
                folder,
                TextRole::Kicker.size(),
                TextRole::Kicker.line_height(),
                Weight::Regular,
                sub_col,
                text_w,
                1,
                false,
                false,
            )
        });
        let (base_y, folder_base_y) = if let Some((_, f_m)) = &folder_prepared {
            let line_gap = self.file_style.subtitle_gap.chip_pts();
            let stack_h = m.ascender_h + line_gap + f_m.ascender_h;
            let top = cy - stack_h * 0.5;
            let nb = top + m.ascender_h;
            (nb, nb + line_gap + f_m.ascender_h)
        } else {
            (cy + m.ascender_h * 0.5, 0.0)
        };
        let placed = paint_on_baseline(ui.painter(), sh, m, x, base_y);
        if let Some((e_sh, e_m)) = ext_m {
            paint_on_baseline(ui.painter(), e_sh, e_m, placed.box_rect.right(), base_y);
        }
        if let Some((f_sh, f_m)) = folder_prepared {
            paint_on_baseline(ui.painter(), f_sh, f_m, x, folder_base_y);
        }

        resp
    }
}

/// Folder Home / Embedded file card representation on Canvas ground.
pub struct FileCard<'a> {
    cs: &'a ColorSystem,
    btn_style: ButtonStyle,
    file_style: FileStyle,
    icon: FileIcon,
    name: &'a str,
    excerpt: &'a str,
    footer_meta: &'a str,
    shared: bool,
    selected: bool,
    id_salt: Option<Id>,
}

impl<'a> FileCard<'a> {
    pub fn new(
        cs: &'a ColorSystem, btn_style: ButtonStyle, file_style: FileStyle, icon: FileIcon,
        name: &'a str, excerpt: &'a str, footer_meta: &'a str,
    ) -> Self {
        Self {
            cs,
            btn_style,
            file_style,
            icon,
            name,
            excerpt,
            footer_meta,
            shared: false,
            selected: false,
            id_salt: None,
        }
    }

    pub fn shared(mut self, shared: bool) -> Self {
        self.shared = shared;
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn id(mut self, id: Id) -> Self {
        self.id_salt = Some(id);
        self
    }

    pub fn show(self, ui: &mut Ui, width: f32, height: f32) -> Response {
        let cs = self.cs;
        let el = self.btn_style.elements;
        let radius = el.corner.surface_radius();
        let id = self
            .id_salt
            .unwrap_or_else(|| ui.make_persistent_id(("ds_file_card", self.name, self.icon)));

        let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        let resp = ui.interact(rect, id, Sense::click());
        let hovered = ui.rect_contains_pointer(rect);
        let pressed = resp.is_pointer_button_down_on();
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        let now = ui.ctx().input(|i| i.time);
        let mut hch = ui
            .ctx()
            .data(|d| d.get_temp::<AnimChannel>(id.with("h")).unwrap_or_default());
        let mut pch = ui
            .ctx()
            .data(|d| d.get_temp::<AnimChannel>(id.with("p")).unwrap_or_default());
        let (hover_t, mh) = hch.step(
            if hovered || pressed { 1.0 } else { 0.0 },
            now,
            if hovered || pressed {
                el.motion_attack.duration_secs()
            } else {
                el.motion_settle.duration_secs()
            },
        );
        let (press_t, mp) = pch.step(
            if pressed { 1.0 } else { 0.0 },
            now,
            if pressed {
                el.motion_attack.press_duration_secs()
            } else {
                el.motion_settle.duration_secs()
            },
        );
        ui.ctx().data_mut(|d| {
            d.insert_temp(id.with("h"), hch);
            d.insert_temp(id.with("p"), pch);
        });
        if mh || mp {
            ui.ctx().request_repaint();
        }

        let (paint_rect, press_dy) = if press_t > 0.005 {
            match el.press_feel {
                PressFeel::ColorOnly => (rect, 0.0),
                PressFeel::Settle => (rect, 0.5 * press_t),
                PressFeel::MicroScale => (rect.shrink(0.6 * press_t), 0.0),
            }
        } else {
            (rect, 0.0)
        };
        let paint_r = (radius - (rect.height() - paint_rect.height()) * 0.5).max(1.0);
        let eng = hover_t.max(press_t);

        el.surface
            .paint_shadow(ui.painter(), paint_rect, paint_r, cs);

        let neu = cs.neutral;
        let acc = cs.accent();
        let rest_fill = el.surface.card_fill(cs);
        let hov_fill = el.surface.card_hover_fill(cs);
        let act_fill = match cs.mode {
            Mode::Light => neu.ui_bg(),
            Mode::Dark => neu.ui_bg_hover(),
        };
        let fill = if self.selected {
            match el.selection_surface {
                SelectionSurface::AccentTint | SelectionSurface::AccentSolid => lerp_color(
                    lerp_color(acc.subtle_bg(), acc.ui_bg(), hover_t),
                    acc.ui_bg_hover(),
                    press_t,
                ),
                SelectionSurface::NeutralStep => lerp_color(
                    lerp_color(neu.ui_bg(), neu.ui_bg_hover(), hover_t),
                    neu.ui_bg_active(),
                    press_t,
                ),
            }
        } else {
            lerp_color(lerp_color(rest_fill, hov_fill, hover_t), act_fill, press_t)
        };

        let stroke = if self.selected {
            match el.selection_border {
                SelectionBorder::None => Stroke::NONE,
                SelectionBorder::Subtle => Stroke::new(1.0, acc.border_subtle()),
                SelectionBorder::Crisp => Stroke::new(1.0, acc.border()),
            }
        } else {
            el.surface
                .stroke(lerp_color(neu.border_subtle(), neu.border(), eng))
        };

        ui.painter().rect_filled(paint_rect, paint_r, fill);
        if stroke != Stroke::NONE {
            ui.painter()
                .rect_stroke(paint_rect, paint_r, stroke, StrokeKind::Inside);
        }

        let pad = Space::S12.pts();
        let inner_w = (paint_rect.width() - pad * 2.0).max(40.0);
        let x0 = paint_rect.left() + pad;
        let top_cy = paint_rect.top() + pad + 9.0 + press_dy;

        // Top header: icon + formatted name
        let icon_sz = 18.0;
        paint_vault_icon(
            ui,
            pos2(x0 + icon_sz * 0.5, top_cy),
            icon_sz,
            self.icon,
            el,
            cs,
            false,
            None,
        );
        let tx = x0 + icon_sz + Space::S8.pts();
        let tw = (paint_rect.right() - pad - tx).max(20.0);
        let is_folder = self.icon.is_folder();
        let (stem, ext) = split_display_name(self.name, is_folder, self.file_style.extension);
        let ext_m = ext.map(|e| {
            prepare_custom(
                ui.ctx(),
                e,
                TextRole::Ui.size(),
                18.0,
                Weight::Regular,
                cs.muted_text,
                56.0,
                1,
                false,
                false,
            )
        });
        let ext_w = ext_m.as_ref().map_or(0.0, |(_, m)| m.box_rect.width());
        let (sh, m) = prepare_custom(
            ui.ctx(),
            stem,
            TextRole::Ui.size(),
            18.0,
            Weight::Strong,
            neu.text_high(),
            (tw - ext_w).max(16.0),
            1,
            false,
            false,
        );
        let base_y = top_cy + m.ascender_h * 0.5;
        let placed = paint_on_baseline(ui.painter(), sh, m, tx, base_y);
        if let Some((e_sh, e_m)) = ext_m {
            paint_on_baseline(ui.painter(), e_sh, e_m, placed.box_rect.right(), base_y);
        }

        // Excerpt / body preview (up to 2 lines)
        let (ex_sh, ex_m) = prepare_custom(
            ui.ctx(),
            self.excerpt,
            13.0,
            18.0,
            Weight::Regular,
            neu.text_low(),
            inner_w,
            2,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            ex_sh,
            ex_m,
            x0,
            top_cy + 14.0 + ex_m.first_baseline_offset,
        );

        // Footer metadata + optional share mark
        let foot_y = paint_rect.bottom() - pad + press_dy;
        let (f_sh, f_m) = prepare_custom(
            ui.ctx(),
            self.footer_meta,
            TextRole::Kicker.size(),
            TextRole::Kicker.line_height(),
            Weight::Regular,
            cs.muted_text,
            inner_w - 18.0,
            1,
            true,
            false,
        );
        paint_on_baseline(ui.painter(), f_sh, f_m, x0, foot_y);
        if self.shared {
            paint_icon_centered(
                ui.painter(),
                pos2(paint_rect.right() - pad - 6.0, foot_y - 4.0),
                phosphor::USERS,
                13.5,
                el.icon_style,
                cs.muted_text,
            );
        }

        resp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_display_rules_format_notes_files_and_folders() {
        assert_eq!(
            split_display_name("Roadmap.md", false, ExtensionStyle::HideMarkdown),
            ("Roadmap", None)
        );
        assert_eq!(
            split_display_name("Spec.pdf", false, ExtensionStyle::HideMarkdown),
            ("Spec", Some(".pdf"))
        );
        assert_eq!(split_display_name("Spec.pdf", false, ExtensionStyle::HideAll), ("Spec", None));
        assert_eq!(
            split_display_name("Roadmap.md", false, ExtensionStyle::ShowAll),
            ("Roadmap", Some(".md"))
        );
        // Folders and non-extension versioned filenames keep dots untouched
        assert_eq!(
            split_display_name("v2.0 Release", true, ExtensionStyle::HideAll),
            ("v2.0 Release", None)
        );
        assert_eq!(
            split_display_name("Meeting notes v1.2", false, ExtensionStyle::HideAll),
            ("Meeting notes v1.2", None)
        );
        assert_eq!(
            split_display_name("Meeting notes v1.2", false, ExtensionStyle::ShowAll),
            ("Meeting notes v1.2", None)
        );
    }

    #[test]
    fn resting_trailing_inset_matches_hover_action_visual_margin() {
        // Hover action button (`24×24`, `12.5pt` glyph) centers its glyph at `pad_x + 12 = 20pt`
        // from the row right edge (glyph right edge `13.75pt`). Resting trailing chrome uses
        // `pad_x + 4 = 12pt`, placing the rightmost icon center at `19.5pt` (within `0.5pt`)
        // instead of crowding the `8pt` row edge.
        let base = resting_trailing_right_inset(0.0);
        assert_eq!(base, Space::S8.pts() + Space::S4.pts());
        let hover_glyph_center_from_right = Space::S8.pts() + 12.0;
        let resting_share_icon_center_from_right = base + 7.5;
        assert!((hover_glyph_center_from_right - resting_share_icon_center_from_right).abs() <= 0.5);
        assert_eq!(resting_trailing_right_inset(8.0), base + 8.0);
    }
}
