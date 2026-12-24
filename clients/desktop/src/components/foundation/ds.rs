//! Product bridge to the Lockbook Design System (`crate::components::kit`).
//!
//! Resolves a cached 12-step OKLCH [`ColorSystem`] and Lockbook's locked
//! component style tokens from the active desktop [`ThemeFamily`], accent, and
//! light/dark [`Mode`], plus shared product helpers for `Paper`-motion popup
//! menus, matched tooltips, vault file icons, and sidebar section kickers.

use std::collections::BTreeMap;

use egui::{Area, Color32, Context, Id, Key, Order, Pos2, Rect, Response, Sense, Ui, pos2, vec2};
use lb::Uuid;
use lb::model::file::File;
use lb::model::meta::FileColor;
use workspace_rs::file_cache::FilesExt;
use workspace_rs::show::DocType;
use workspace_rs::theme::palette_v2::{Mode, Palette};

pub use crate::components::kit;

use kit::button::{ButtonStyle, CornerStyle, KbdStyle, PrimaryFill, SecondaryStyle, SurfaceGround};
use kit::color::{Accent, ColorSystem, Contrast, Hue, ThemeSeed};
use kit::controls::{
    ControlStyle, Ctl, MenuEntry, MenuIconStyle, MenuMotion, MenuSwatch, SettingsGroup, SwatchCue,
    SwatchLayout, SwatchShape, ValueInk, measure_menu_height, menu_width, normalize_menu_entries,
    paint_menu_at,
};
use kit::dnd::{DndStyle, DragGlowStyle};
use kit::elements::{
    DesignElements, FileIconPalette, FocusRingStyle, GlowLift, MotionAttack, PressFeel,
    SelectionBorder, StackStagger, SurfaceBorder, SurfaceShadow, SurfaceStyle,
};
use kit::feedback::{CalloutStyle, FeedbackStyle, ProgressShape};
use kit::file_icons::FileIcon;
use kit::file_row::{
    FileStyle, IndentGuides, PresenceAvatar, StickySeparator, StickySurface, SubtitleGap,
    paint_presence_ring_avatar as kit_paint_presence_ring_avatar,
    paint_presence_ring_stack as kit_paint_presence_ring_stack, peer_hue as kit_peer_hue,
    presence_ring_stack_width as kit_presence_ring_stack_width,
};
use kit::input::{FocusEntry, InputFocus, InputFrame, InputStyle, MaskGlyph};
use kit::overlays::{
    ModalFooter, OverlayStyle, ScrimStyle, TooltipPlacement, TooltipSurface,
    show_floating_tooltip_placed,
};
use kit::scroll::{ScrollStyle, Scrollbar};
use kit::sidebar::{CollapsedAccess, SidebarGround, SidebarStyle};
use kit::space::Space;
use kit::text::{TextRole, Weight, paint_on_baseline, prepare_custom};

use super::style::{
    ThemeFamily, resolved_mode, system_accent_colors, theme_accent, theme_contrast, theme_family,
    use_system_accent,
};

/// Resolved Lockbook Design System snapshot for one frame.
///
/// The expensive OKLCH/APCA derivation in [`ColorSystem`] is cached per
/// `(ThemeFamily, Option<Palette>, Mode)` in `ctx` temp data so per-frame
/// lookup is a cheap copy.
#[derive(Clone, Copy)]
pub struct DesktopDs {
    pub cs: ColorSystem,
    pub btn: ButtonStyle,
    pub input: InputStyle,
    pub file: FileStyle,
    pub sidebar: SidebarStyle,
    pub controls: ControlStyle,
    pub feedback: FeedbackStyle,
    pub overlays: OverlayStyle,
    pub scroll: ScrollStyle,
    pub dnd: DndStyle,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ColorCacheKey {
    family: ThemeFamily,
    accent: Option<Palette>,
    system_accent: Option<Color32>,
    mode: Mode,
    contrast: Contrast,
}

#[derive(Clone, Copy)]
struct CachedColorSystem {
    key: ColorCacheKey,
    cs: ColorSystem,
}

impl DesktopDs {
    /// Resolve the active [`ColorSystem`] and locked Design System tokens for
    /// this frame.
    pub fn resolve(ctx: &Context) -> Self {
        let family = theme_family(ctx);
        let accent = theme_accent(ctx);
        let mode = resolved_mode(ctx);
        let contrast = theme_contrast(ctx);
        let system_accent = if use_system_accent(ctx) {
            system_accent_colors(ctx).map(|(light, dark)| match mode {
                Mode::Light => light,
                Mode::Dark => dark,
            })
        } else {
            None
        };
        let key = ColorCacheKey { family, accent, system_accent, mode, contrast };

        let cache_id = Id::unique("desktop_ds_color_cache");
        let cs = if let Some(cached) = ctx
            .data(|d| d.get_temp::<CachedColorSystem>(cache_id))
            .filter(|c| c.key == key)
        {
            cached.cs
        } else {
            let mut seed = seed_for_family(family);
            if let Some(p) = accent {
                seed.accent = accent_from_palette(p);
            }
            let mut derived = ColorSystem::derive_with_contrast(seed, mode, contrast);
            if let Some(rgb) = system_accent {
                derived = derived.with_custom_accent(rgb);
            }
            ctx.data_mut(|d| {
                d.insert_temp(cache_id, CachedColorSystem { key, cs: derived });
            });
            derived
        };

        Self::from_color_system(cs)
    }

    /// Build a [`DesktopDs`] with Lockbook's locked production design tokens
    /// over a resolved [`ColorSystem`].
    pub fn from_color_system(cs: ColorSystem) -> Self {
        let mode = cs.mode;
        let is_dark = mode == Mode::Dark;

        let sidebar_ground = if is_dark { SidebarGround::Tinted } else { SidebarGround::PureWhite };
        let sticky_surface =
            if is_dark { StickySurface::Elevated } else { StickySurface::MatchGround };
        let sticky_separator = StickySeparator::ShadowAndRule;

        let controls = ControlStyle {
            value_ink: ValueInk::Accent,
            settings_group: SettingsGroup::Tiles,
            swatch_layout: SwatchLayout::Row,
            swatch_shape: SwatchShape::Dot,
            swatch_cue: SwatchCue::Plate,
            // Intentional product override over lab's older `Muted`: every context
            // menu item receives a consistent icon so menus never look half-iconed.
            menu_icons: MenuIconStyle::Full,
            menu_check: kit::controls::MenuCheck::Row,
            menu_motion: MenuMotion::Paper,
            ..ControlStyle::default()
        };

        let feedback = FeedbackStyle {
            progress_shape: ProgressShape::Medium,
            callout: CalloutStyle::AccentRail,
            ..FeedbackStyle::default()
        };

        let overlays = OverlayStyle {
            tooltip_surface: TooltipSurface::Matched,
            scrim: ScrimStyle::Quiet,
            modal_footer: ModalFooter::Split,
            ..OverlayStyle::default()
        };

        let scroll = ScrollStyle { bar: Scrollbar::OnHover, ..ScrollStyle::default() };
        let dnd = DndStyle { glow: DragGlowStyle::AmbientShadow, ..DndStyle::default() };

        let high_contrast = cs.contrast == Contrast::High;
        let surface_border =
            if high_contrast { SurfaceBorder::Hairline } else { SurfaceBorder::None };
        let secondary_style =
            if high_contrast { SecondaryStyle::Bordered } else { SecondaryStyle::Plate };
        let selection_border =
            if high_contrast { SelectionBorder::Crisp } else { SelectionBorder::None };

        let elements = DesignElements {
            corner: CornerStyle::Soft,
            kbd: KbdStyle::Inline,
            focus_ring: FocusRingStyle::Halo,
            motion_attack: MotionAttack::Smooth,
            press_feel: PressFeel::ColorOnly,
            stack_stagger: StackStagger::Relaxed,
            file_icon_palette: FileIconPalette::Accent,
            selection_border,
            glow_lift: GlowLift::Classic,
            surface: SurfaceStyle { border: surface_border, shadow: SurfaceShadow::Contact },
            list_grouping: controls.settings_group,
            overlay_border: overlays.border,
            scroll,
            scroll_under: sticky_separator,
            ..DesignElements::default()
        };

        let btn = ButtonStyle {
            primary: PrimaryFill::Restrained,
            secondary: secondary_style,
            elements,
            ..ButtonStyle::default()
        };

        let file = FileStyle {
            subtitle_gap: SubtitleGap::Open,
            indent_guides: IndentGuides::Hover,
            sticky_surface,
            sticky_separator,
            ..FileStyle::default()
        };

        let sidebar = SidebarStyle {
            ground: sidebar_ground,
            collapsed_access: CollapsedAccess::IconRail,
            ..SidebarStyle::default()
        };

        let input = InputStyle {
            frame: InputFrame::Outlined,
            focus: InputFocus::SoftGlow,
            mask_glyph: MaskGlyph::Asterisk,
            focus_entry: FocusEntry::SelectAll,
        };
        Self { cs, btn, input, file, sidebar, controls, feedback, overlays, scroll, dnd }
    }

    pub const fn el(&self) -> DesignElements {
        self.btn.elements
    }

    pub fn ctl(&self) -> Ctl<'_> {
        Ctl::new(&self.cs, self.btn, self.input, self.controls).on(self.sidebar_ground())
    }

    pub fn sidebar_fill(&self) -> Color32 {
        self.sidebar.ground.sidebar_fill(&self.cs)
    }

    pub const fn sidebar_ground(&self) -> SurfaceGround {
        self.sidebar.ground.surface_ground()
    }

    /// Zero-cost copy with the active accent overridden.
    pub fn with_accent(&self, accent: Accent) -> Self {
        let mut out = *self;
        out.cs = self.cs.with_accent(accent);
        out
    }

    /// Copy with the active accent overridden by `color` when `Some`.
    pub fn with_file_color(&self, color: Option<FileColor>) -> Self {
        match color {
            Some(c) => self.with_accent(accent_from_file_color(c)),
            None => *self,
        }
    }
}

/// Ordered palette of all 7 user-selectable file/folder colors.
pub const ALL_FILE_COLORS: [FileColor; 7] = [
    FileColor::Foreground,
    FileColor::Red,
    FileColor::Green,
    FileColor::Yellow,
    FileColor::Blue,
    FileColor::Magenta,
    FileColor::Cyan,
];

pub const fn file_color_name(color: FileColor) -> &'static str {
    match color {
        FileColor::Foreground => "Mono",
        FileColor::Red => "Red",
        FileColor::Green => "Green",
        FileColor::Yellow => "Yellow",
        FileColor::Blue => "Blue",
        FileColor::Magenta => "Magenta",
        FileColor::Cyan => "Cyan",
    }
}

pub const fn accent_from_file_color(color: FileColor) -> Accent {
    match color {
        FileColor::Foreground => Accent::Ink,
        FileColor::Red => Accent::Red,
        FileColor::Green => Accent::Green,
        FileColor::Yellow => Accent::Yellow,
        FileColor::Blue => Accent::Blue,
        FileColor::Magenta => Accent::Magenta,
        FileColor::Cyan => Accent::Cyan,
    }
}

pub const fn palette_from_file_color(color: FileColor) -> Palette {
    match color {
        FileColor::Foreground => Palette::Black,
        FileColor::Red => Palette::Red,
        FileColor::Green => Palette::Green,
        FileColor::Yellow => Palette::Yellow,
        FileColor::Blue => Palette::Blue,
        FileColor::Magenta => Palette::Magenta,
        FileColor::Cyan => Palette::Cyan,
    }
}

/// Deterministic per-user OKLCH hue shared across every presence surface.
pub fn peer_hue(username: &str) -> Hue {
    kit_peer_hue(username)
}

/// Horizontal width in points for a Live Ring Stack of `count` peers at `radius`.
#[allow(dead_code)]
pub fn presence_ring_stack_width(radius: f32, count: usize) -> f32 {
    kit_presence_ring_stack_width(radius, count)
}

/// Paint a single live-ring collaborator avatar centered at `center`.
#[allow(dead_code)]
pub fn paint_presence_ring_avatar(
    ui: &Ui, ds: &DesktopDs, center: Pos2, radius: f32, peer: PresenceAvatar<'_>, ground: Color32,
) {
    kit_paint_presence_ring_avatar(ui, &ds.cs, center, radius, peer, ground);
}

/// Paint Lockbook's unified `O1` Live Ring Stack right-aligned to `right_x` on `cy`.
#[allow(dead_code, clippy::too_many_arguments)]
pub fn paint_presence_ring_stack(
    ui: &Ui, ds: &DesktopDs, right_x: f32, cy: f32, radius: f32, peers: &[PresenceAvatar<'_>],
    ground: Color32, tooltip_id: Option<Id>,
) -> f32 {
    kit_paint_presence_ring_stack(
        ui,
        &ds.cs,
        ds.el(),
        ds.overlays,
        right_x,
        cy,
        radius,
        peers,
        ground,
        tooltip_id,
    )
}

/// Effective color resolved for a file/folder together with the id that sets it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedFileColor {
    pub color: FileColor,
    /// The item itself or its nearest colored ancestor.
    pub source_id: Uuid,
}

/// Explicit color set directly on `file` (stored in local desktop settings).
pub fn own_file_color(file: &File, local: &BTreeMap<Uuid, FileColor>) -> Option<FileColor> {
    local.get(&file.id).copied()
}

/// Walk `id -> parent -> ... -> root` and return the nearest explicitly colored
/// item (self or ancestor), or `None` when uncolored all the way to root.
pub fn resolve_file_color(
    files: &impl FilesExt, local: &BTreeMap<Uuid, FileColor>, id: Uuid,
) -> Option<ResolvedFileColor> {
    let mut cur = id;
    for _ in 0..256 {
        let f = files.get_by_id(cur)?;
        if let Some(color) = own_file_color(f, local) {
            return Some(ResolvedFileColor { color, source_id: f.id });
        }
        if f.parent == f.id {
            break;
        }
        cur = f.parent;
    }
    None
}

/// Effective hierarchical color for `id` (nearest colored ancestor wins; `None`
/// falls back to the user's global theme accent).
pub fn effective_file_color(
    files: &impl FilesExt, local: &BTreeMap<Uuid, FileColor>, id: Uuid,
) -> Option<FileColor> {
    resolve_file_color(files, local, id).map(|r| r.color)
}

/// Display name of the nearest colored strict ancestor of `id`, if any (used for
/// reset/inherit tooltips and Info Popover provenance).
pub fn inherited_color_source_name(
    files: &impl FilesExt, local: &BTreeMap<Uuid, FileColor>, id: Uuid,
) -> Option<String> {
    let f = files.get_by_id(id)?;
    if f.parent == f.id {
        return None;
    }
    let resolved = resolve_file_color(files, local, f.parent)?;
    let src = files.get_by_id(resolved.source_id)?;
    Some(if src.is_root() { "Home".to_string() } else { src.name.clone() })
}

pub const MENU_COLOR_MONO: &str = "file_color.mono";
pub const MENU_COLOR_RED: &str = "file_color.red";
pub const MENU_COLOR_GREEN: &str = "file_color.green";
pub const MENU_COLOR_YELLOW: &str = "file_color.yellow";
pub const MENU_COLOR_BLUE: &str = "file_color.blue";
pub const MENU_COLOR_MAGENTA: &str = "file_color.magenta";
pub const MENU_COLOR_CYAN: &str = "file_color.cyan";
pub const MENU_COLOR_CLEAR: &str = "file_color.clear";

const fn menu_color_id(color: FileColor) -> &'static str {
    match color {
        FileColor::Foreground => MENU_COLOR_MONO,
        FileColor::Red => MENU_COLOR_RED,
        FileColor::Green => MENU_COLOR_GREEN,
        FileColor::Yellow => MENU_COLOR_YELLOW,
        FileColor::Blue => MENU_COLOR_BLUE,
        FileColor::Magenta => MENU_COLOR_MAGENTA,
        FileColor::Cyan => MENU_COLOR_CYAN,
    }
}

/// Build the compact single-row color swatch strip for context menus (no label header).
pub fn file_color_menu_entry(
    cs: &ColorSystem, explicit: Option<FileColor>, can_clear: bool, inherited_from: Option<&str>,
) -> MenuEntry {
    let swatches = ALL_FILE_COLORS
        .into_iter()
        .map(|c| MenuSwatch {
            id: menu_color_id(c),
            color: cs.accent_scale(accent_from_file_color(c)).solid(),
            label: file_color_name(c).to_string(),
            selected: explicit == Some(c),
        })
        .collect();
    let reset_tip = match (can_clear, inherited_from) {
        (true, Some(parent)) => format!("Inherit from {parent}"),
        (true, None) => "Reset to default".to_string(),
        (false, Some(parent)) => format!("Inheriting from {parent}"),
        (false, None) => "Default".to_string(),
    };
    MenuEntry::ColorSwatches { swatches, reset: Some((MENU_COLOR_CLEAR, reset_tip, can_clear)) }
}

/// Parse a `file_color.*` menu command id into `Some(Option<FileColor>)`
/// (`Some(Some(c))` = set explicit color, `Some(None)` = clear/inherit, `None` = not a color cmd).
pub fn parse_file_color_menu_cmd(cmd: &str) -> Option<Option<FileColor>> {
    match cmd {
        MENU_COLOR_MONO => Some(Some(FileColor::Foreground)),
        MENU_COLOR_RED => Some(Some(FileColor::Red)),
        MENU_COLOR_GREEN => Some(Some(FileColor::Green)),
        MENU_COLOR_YELLOW => Some(Some(FileColor::Yellow)),
        MENU_COLOR_BLUE => Some(Some(FileColor::Blue)),
        MENU_COLOR_MAGENTA => Some(Some(FileColor::Magenta)),
        MENU_COLOR_CYAN => Some(Some(FileColor::Cyan)),
        MENU_COLOR_CLEAR => Some(None),
        _ => None,
    }
}

/// Insert a separator-bounded [`MenuEntry::ColorSwatches`] row into `entries`
/// right before the first matching item id (e.g. `"file.share"`), or at the end
/// if none is found.
pub fn insert_color_swatches_before(
    entries: &mut Vec<MenuEntry>, before_id: &str, swatch_entry: MenuEntry,
) {
    let pos = entries
        .iter()
        .position(|e| matches!(e, MenuEntry::Item { id, .. } if *id == before_id))
        .unwrap_or(entries.len());
    entries.insert(pos, MenuEntry::Separator);
    entries.insert(pos, swatch_entry);
    entries.insert(pos, MenuEntry::Separator);
}

fn seed_for_family(family: ThemeFamily) -> ThemeSeed {
    match family {
        ThemeFamily::Mnemonic => ThemeSeed::mnemonic(),
        other => ThemeSeed::from_lb_theme(other.label(), &other.build(Mode::Dark)),
    }
}

fn accent_from_palette(p: Palette) -> Accent {
    match p {
        Palette::Black | Palette::White => Accent::Ink,
        other => Accent::from_hue(Hue::from_palette(other)),
    }
}

/// Map a Lockbook vault filename + folder state to its canonical Design System
/// [`FileIcon`] (`TwoTone` SVG folder / `PerType` document icon).
pub fn file_icon_for(name: &str, is_folder: bool, expanded: bool) -> FileIcon {
    if is_folder {
        return FileIcon::Folder.with_open(expanded);
    }
    if name.to_ascii_lowercase().ends_with(".pdf") {
        return FileIcon::Pdf;
    }
    match DocType::from_name(name) {
        DocType::SVG => FileIcon::Drawing,
        DocType::Image | DocType::ImageUnsupported => FileIcon::Image,
        DocType::Code => FileIcon::Code,
        DocType::Thread => FileIcon::Thread,
        _ => FileIcon::Note,
    }
}

/// Paint Lockbook's layered isometric vault mark (`FileIcon::Lockbook`) centered
/// at `center`, resolved from the active Design System theme and accent.
/// Used for the Root vault folder row, Root breadcrumbs, Root tabs, Folder Home
/// header, and collapsed sidebar rail.
pub fn paint_lockbook_mark(ui: &Ui, ds: &DesktopDs, center: Pos2, size: f32, muted: bool) {
    let s = size.max(10.0);
    let variant = if muted {
        kit::file_icons::FileIconVariant::LayeredSvgNeutral
    } else {
        kit::file_icons::FileIconVariant::LayeredSvg
    };
    kit::file_icons::paint_file_icon(
        ui,
        center,
        s,
        FileIcon::Lockbook,
        variant,
        ds.el().file_icon_palette,
        &ds.cs,
    );
}

/// Paint a quiet tracked uppercase sidebar section kicker (`PINNED`, `FILES`)
/// aligned with [`kit::file_row::FileRow`]'s left spine.
pub fn paint_section_kicker(ui: &mut Ui, ds: &DesktopDs, h_pad: f32, title: &str) {
    let w = ui.available_width().max(1.0);
    let h = 22.0;
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let upper = title.to_ascii_uppercase();
    let (sh, m) = prepare_custom(
        ui.ctx(),
        &upper,
        TextRole::Kicker.size(),
        TextRole::Kicker.line_height(),
        Weight::Strong,
        ds.cs.muted_text,
        (w - h_pad * 2.0).max(16.0),
        1,
        false,
        false,
    );
    let x = rect.left() + h_pad + Space::S8.pts();
    let baseline_y = rect.center().y + m.ascender_h * 0.5;
    paint_on_baseline(ui.painter(), sh, m, x, baseline_y);
}

/// Platform-appropriate primary command shortcut label (`"⌘N"` on macOS, `"Ctrl+N"` elsewhere).
pub fn cmd_shortcut(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("⌘{key}")
    } else {
        format!("Ctrl+{key}")
    }
}

fn is_open_popover_layer(ctx: &Context, layer: egui::LayerId) -> bool {
    if layer.order != Order::Foreground {
        return false;
    }
    let id = layer.id;
    (crate::components::domain::attachments::is_any_popover_open(ctx)
        && id == Id::unique("shell_attachments_popover_area"))
        || (crate::components::domain::object_bar::is_any_info_popover_open(ctx)
            && id == Id::unique("shell_object_info_popover_area"))
        || (ctx
            .data(|d| d.get_temp::<bool>(sync_popover_open_key()).unwrap_or(false))
            && id == Id::unique("shell_sync_popover"))
}

fn should_show_tooltip_for_layer(ctx: &Context, layer: egui::LayerId) -> bool {
    // Always suppress tooltips while a kit dropdown/context menu is open.
    if ctx.data(|d| d.get_temp::<ActivePopup>(active_popup_key()).is_some()) {
        return false;
    }
    // When a popover (Attachments / Info / Sync) is open, allow tooltips for
    // controls inside that open popover while keeping background chrome quiet.
    if is_any_popup_open(ctx) {
        return is_open_popover_layer(ctx, layer);
    }
    true
}

/// Show a Design System matched floating tooltip while `resp` is hovered
/// (suppressed behind open popups/menus, but enabled for controls inside open popovers).
pub fn show_tooltip(
    ctx: &Context, ds: &DesktopDs, resp: &Response, text: &str, shortcut: Option<&str>,
) {
    if resp.hovered() && should_show_tooltip_for_layer(ctx, resp.layer_id) {
        show_floating_tooltip_placed(
            ctx,
            &ds.cs,
            ds.el(),
            ds.overlays,
            resp.rect,
            resp.id.with("ds_tip"),
            text,
            shortcut,
            TooltipPlacement::AutoVertical,
        );
    }
}

/// Show a Design System matched floating tooltip anchored to the right of `resp`
/// (used for the collapsed `46pt` Icon Rail so tooltips never cover neighboring rail icons or the titlebar).
pub fn show_tooltip_right(
    ctx: &Context, ds: &DesktopDs, resp: &Response, text: &str, shortcut: Option<&str>,
) {
    if resp.hovered() && should_show_tooltip_for_layer(ctx, resp.layer_id) {
        show_floating_tooltip_placed(
            ctx,
            &ds.cs,
            ds.el(),
            ds.overlays,
            resp.rect,
            resp.id.with("ds_tip"),
            text,
            shortcut,
            TooltipPlacement::Right,
        );
    }
}

/// Show a Design System matched floating tooltip anchored below `resp.rect`
/// (e.g. below a scrubber track so controls directly above it stay unobstructed).
pub fn show_tooltip_below(
    ctx: &Context, ds: &DesktopDs, resp: &Response, text: &str, shortcut: Option<&str>,
) {
    if resp.hovered() && should_show_tooltip_for_layer(ctx, resp.layer_id) {
        show_floating_tooltip_placed(
            ctx,
            &ds.cs,
            ds.el(),
            ds.overlays,
            resp.rect,
            resp.id.with("ds_tip"),
            text,
            shortcut,
            TooltipPlacement::PreferBelow,
        );
    }
}

// ---------------------------------------------------------------------------
// Unified Design-System Popup Menu Host (`MenuMotion::Paper` + `paint_menu_at`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct ActivePopup {
    id: Id,
    anchor: Pos2,
    trigger_rect: Option<Rect>,
    measured_w: f32,
    opened_at: f64,
    opened_pass: u64,
    last_rendered_pass: u64,
    kb_selected: Option<usize>,
}

impl Default for ActivePopup {
    fn default() -> Self {
        Self {
            id: Id::NULL,
            anchor: Pos2::ZERO,
            trigger_rect: None,
            measured_w: 0.0,
            opened_at: 0.0,
            opened_pass: 0,
            last_rendered_pass: 0,
            kb_selected: None,
        }
    }
}

fn active_popup_key() -> Id {
    Id::unique("desktop_ds_active_popup")
}

fn sync_popover_open_key() -> Id {
    Id::unique("desktop_ds_sync_popover_open")
}

/// Mirror whether the Sync & Storage popover is open into egui temp data so
/// [`is_any_popup_open`] suppresses tooltips and background row hover behind it.
pub fn set_sync_popover_open(ctx: &Context, open: bool) {
    ctx.data_mut(|d| {
        if open {
            d.insert_temp(sync_popover_open_key(), true);
        } else {
            d.remove_temp::<bool>(sync_popover_open_key());
        }
    });
}

/// Open (or reposition) a popup menu keyed by `id` at screen coordinate `anchor`.
pub fn open_popup(ctx: &Context, id: Id, anchor: Pos2) {
    open_popup_with_trigger(ctx, id, anchor, None);
}

fn open_popup_with_trigger(ctx: &Context, id: Id, anchor: Pos2, trigger_rect: Option<Rect>) {
    let now = ctx.input(|i| i.time);
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| {
        d.insert_temp(
            active_popup_key(),
            ActivePopup {
                id,
                anchor,
                trigger_rect,
                measured_w: 0.0,
                opened_at: now,
                opened_pass: pass,
                last_rendered_pass: pass,
                kb_selected: None,
            },
        );
    });
    ctx.request_repaint();
}

/// Toggle a popup menu keyed by `id`, exempting `trigger_rect` from outside-press
/// dismissal so clicking the trigger cleanly closes its own open menu.
pub fn toggle_popup(ctx: &Context, id: Id, anchor: Pos2, trigger_rect: Rect) {
    if is_popup_open(ctx, id) {
        close_popup(ctx);
    } else {
        open_popup_with_trigger(ctx, id, anchor, Some(trigger_rect));
    }
}

pub fn close_popup(ctx: &Context) {
    ctx.data_mut(|d| {
        d.remove_temp::<ActivePopup>(active_popup_key());
    });
}

/// Clear any popup whose owning row/widget was not rendered this pass (e.g.
/// scrolled out of view, sidebar collapsed, or file deleted) so orphaned state
/// never suppresses row hover or latches the hover drawer.
pub fn sweep_stale_popup(ctx: &Context) {
    if !ctx.input(|i| i.focused) {
        close_popup(ctx);
        egui::Popup::close_all(ctx);
        return;
    }
    let pass = ctx.cumulative_pass_nr();
    let stale = ctx
        .data(|d| d.get_temp::<ActivePopup>(active_popup_key()))
        .is_some_and(|p| p.last_rendered_pass < pass && p.opened_pass < pass);
    if stale {
        close_popup(ctx);
    }
}

pub fn is_popup_open(ctx: &Context, id: Id) -> bool {
    ctx.data(|d| d.get_temp::<ActivePopup>(active_popup_key()))
        .is_some_and(|p| p.id == id)
}

pub fn is_any_popup_open(ctx: &Context) -> bool {
    ctx.data(|d| {
        d.get_temp::<ActivePopup>(active_popup_key()).is_some()
            || d.get_temp::<bool>(sync_popover_open_key()).unwrap_or(false)
    }) || crate::components::domain::object_bar::is_any_info_popover_open(ctx)
        || crate::components::domain::attachments::is_any_popover_open(ctx)
}

/// Compute the screen-clamped top-left origin for a popup menu so that:
/// 1. When it does not fit below `anchor.y`, it shifts up only as far as needed
///    (`(bounds.bottom() - est_h).max(bounds.top())`) rather than blindly flipping
///    to `anchor.y - est_h`.
/// 2. Whenever shifting up puts `anchor.y` (or `trigger_rect`) inside the menu's
///    vertical span, X nudges just outside the pointer/trigger horizontally so
///    destructive rows (`Archive` / `Delete`) never land directly under the pointer.
fn compute_popup_origin(
    anchor: Pos2, trigger_rect: Option<Rect>, est_w: f32, est_h: f32, bounds: Rect,
) -> Pos2 {
    const POINTER_CLEARANCE: f32 = 6.0;
    let mut clamped_x = anchor
        .x
        .min(bounds.right() - est_w)
        .max(bounds.left());
    let clamped_y = if anchor.y + est_h <= bounds.bottom() {
        anchor.y.max(bounds.top())
    } else {
        (bounds.bottom() - est_h).max(bounds.top())
    };

    let overlaps_y = if let Some(tr) = trigger_rect {
        clamped_y < tr.bottom() && clamped_y + est_h > tr.top()
    } else {
        clamped_y <= anchor.y && anchor.y <= clamped_y + est_h
    };
    if overlaps_y && clamped_y < anchor.y {
        let (avoid_l, avoid_r) = match trigger_rect {
            Some(tr) => (tr.left(), tr.right()),
            None => (anchor.x, anchor.x),
        };
        let overlaps_x = clamped_x <= avoid_r && clamped_x + est_w >= avoid_l;
        if overlaps_x {
            let right_x = avoid_r + POINTER_CLEARANCE;
            let left_x = avoid_l - est_w - POINTER_CLEARANCE;
            if right_x + est_w <= bounds.right() {
                clamped_x = right_x;
            } else if left_x >= bounds.left() {
                clamped_x = left_x;
            }
        }
    }
    pos2(clamped_x, clamped_y)
}

/// Render the popup menu for `id` if it is the currently active popup, returning
/// the clicked [`MenuEntry`] id if an item was chosen this frame.
pub fn show_popup_menu(
    ctx: &Context, ds: &DesktopDs, id: Id, min_width: f32, entries: &[MenuEntry],
) -> Option<&'static str> {
    let mut active = ctx
        .data(|d| d.get_temp::<ActivePopup>(active_popup_key()))
        .filter(|p| p.id == id)?;

    let pass = ctx.cumulative_pass_nr();
    let bounds = ctx.content_rect().shrink(6.0);
    let ctl = ds.ctl();
    let norm = normalize_menu_entries(entries);
    if norm.is_empty() {
        close_popup(ctx);
        return None;
    }

    // Keyboard navigation (`ArrowDown` / `ArrowUp` / `Enter`) over clickable items.
    let nav_indices: Vec<usize> = norm
        .iter()
        .enumerate()
        .filter_map(|(i, e)| matches!(e, MenuEntry::Item { .. }).then_some(i))
        .collect();
    if let Some(cur) = active.kb_selected {
        if !nav_indices.contains(&cur) {
            active.kb_selected = None;
        }
    }
    if ctx.input(|i| i.pointer.delta().length_sq() > 0.01) {
        active.kb_selected = None;
    }
    let mut kb_clicked: Option<&'static str> = None;
    if !nav_indices.is_empty() {
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)) {
            let next = match active
                .kb_selected
                .and_then(|cur| nav_indices.iter().position(|&idx| idx == cur))
            {
                Some(pos) => nav_indices[(pos + 1) % nav_indices.len()],
                None => nav_indices[0],
            };
            active.kb_selected = Some(next);
        } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) {
            let prev = match active
                .kb_selected
                .and_then(|cur| nav_indices.iter().position(|&idx| idx == cur))
            {
                Some(pos) => nav_indices[(pos + nav_indices.len() - 1) % nav_indices.len()],
                None => *nav_indices.last().unwrap(),
            };
            active.kb_selected = Some(prev);
        } else if let Some(sel_idx) = active.kb_selected {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter)) {
                if let Some(MenuEntry::Item { id: item_id, .. }) = norm.get(sel_idx) {
                    kb_clicked = Some(*item_id);
                }
            }
        }
    }

    let now = ctx.input(|i| i.time);
    let motion = ds.controls.menu_motion;
    let dur = motion.duration_secs(ds.el());
    let u = if dur <= 0.001 {
        1.0
    } else {
        (((now - active.opened_at) as f32) / dur).clamp(0.0, 1.0)
    };
    if u < 1.0 {
        ctx.request_repaint();
    }
    let (alpha, dy) = motion.enter_sample(u);

    let est_h = measure_menu_height(&norm, ds.controls.menu_density);
    let est_w = active.measured_w.max(min_width);
    let base_origin = compute_popup_origin(active.anchor, active.trigger_rect, est_w, est_h, bounds);
    let origin = pos2(base_origin.x, base_origin.y + dy);

    let mut clicked = kb_clicked;
    let mut root_rect = Rect::NOTHING;
    let mut sub_rect: Option<Rect> = None;

    Area::new(id.with("ds_popup_area"))
        .order(Order::Foreground)
        .fixed_pos(origin)
        .fade_in(false)
        .show(ctx, |ui| {
            let actual_w = menu_width(ui, &ctl, &norm, min_width);
            if (actual_w - active.measured_w).abs() > 0.5 {
                active.measured_w = actual_w;
                ctx.request_repaint();
            }
            // Allocate click-and-drag-sensing background rect for the menu card
            // so padding, separators, and section headers block click-through and
            // register the popup layer as topmost under the pointer.
            let bg_rect = Rect::from_min_size(origin, vec2(actual_w, est_h));
            ui.allocate_rect(bg_rect, Sense::click_and_drag());

            if alpha < 0.999 {
                ui.multiply_opacity(alpha);
            }
            let out = paint_menu_at(ui, &ctl, id, origin, min_width, &norm, bounds, active.kb_selected);
            if let Some(sr) = out.submenu_rect {
                ui.allocate_rect(sr, Sense::click_and_drag());
            }
            if clicked.is_none() {
                clicked = out.clicked_id;
            }
            root_rect = out.root_rect;
            sub_rect = out.submenu_rect;
        });

    // Absorb wheel scroll while pointer hovers the menu so the list underneath stays put.
    if let Some(ptr) = ctx.pointer_hover_pos() {
        if root_rect.contains(ptr) || sub_rect.is_some_and(|sr| sr.contains(ptr)) {
            ctx.input_mut(|i| {
                i.smooth_scroll_delta = egui::Vec2::ZERO;
            });
        }
    }

    active.last_rendered_pass = pass;
    ctx.data_mut(|d| d.insert_temp(active_popup_key(), active));

    let same_pass = active.opened_pass == pass;
    let esc = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
    let lost_focus = !ctx.input(|i| i.focused);
    let outside_press = !same_pass
        && ctx.input(|i| i.pointer.any_pressed())
        && ctx.pointer_interact_pos().is_some_and(|p| {
            !root_rect.contains(p)
                && !sub_rect.is_some_and(|sr| sr.contains(p))
                && !active.trigger_rect.is_some_and(|tr| tr.contains(p))
        });

    if clicked.is_some() || esc || lost_focus || outside_press {
        close_popup(ctx);
    }

    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_icon_maps_folders_and_file_types() {
        assert_eq!(file_icon_for("Notes", true, false), FileIcon::Folder);
        assert_eq!(file_icon_for("Notes", true, true), FileIcon::FolderOpen);
        assert_eq!(file_icon_for("Spec.pdf", false, false), FileIcon::Pdf);
        assert_eq!(file_icon_for("Wireframe.svg", false, false), FileIcon::Drawing);
        assert_eq!(file_icon_for("Hero.png", false, false), FileIcon::Image);
        assert_eq!(file_icon_for("main.rs", false, false), FileIcon::Code);
        assert_eq!(file_icon_for("claims.thread", false, false), FileIcon::Thread);
        assert_eq!(file_icon_for("Roadmap.md", false, false), FileIcon::Note);
    }

    #[test]
    fn desktop_ds_resolves_polarity_surfaces() {
        let dark = DesktopDs::from_color_system(ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Dark));
        let light = DesktopDs::from_color_system(ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Light));
        assert_eq!(dark.sidebar.ground, SidebarGround::Tinted);
        assert_eq!(light.sidebar.ground, SidebarGround::PureWhite);
        assert_eq!(dark.file.sticky_surface, StickySurface::Elevated);
        assert_eq!(light.file.sticky_surface, StickySurface::MatchGround);
        assert_eq!(dark.file.sticky_separator, StickySeparator::ShadowAndRule);
        assert_eq!(light.file.sticky_separator, StickySeparator::ShadowAndRule);
        assert_eq!(dark.btn.secondary, SecondaryStyle::Plate);
        assert_eq!(light.btn.secondary, SecondaryStyle::Plate);
        assert_eq!(dark.el().selection_border, SelectionBorder::None);
        assert_eq!(dark.el().motion_attack, MotionAttack::Smooth);
        assert_eq!(dark.el().stack_stagger, StackStagger::Relaxed);
        assert_eq!(dark.controls.value_ink, ValueInk::Accent);
        assert_eq!(dark.scroll.bar, Scrollbar::OnHover);
        assert_eq!(dark.dnd.glow, DragGlowStyle::AmbientShadow);
        assert_eq!(dark.el().file_icon_palette, FileIconPalette::Accent);
        assert_eq!(light.el().file_icon_palette, FileIconPalette::Accent);
    }

    #[test]
    fn nearest_colored_ancestor_wins_and_clears_cleanly() {
        use lb::model::file_metadata::FileType;
        use workspace_rs::file_cache::FileCache;

        let mk = |id: Uuid, parent: Uuid, name: &str, ft: FileType| File {
            id,
            parent,
            name: name.into(),
            file_type: ft,
            last_modified: 0,
            last_modified_by: "me".into(),
            owner: "me".into(),
            shares: Vec::new(),
            size_bytes: 0,
        };

        let root_id = Uuid::new_v4();
        let eng_id = Uuid::new_v4();
        let secrets_id = Uuid::new_v4();
        let drafts_id = Uuid::new_v4();
        let spec_id = Uuid::new_v4();
        let key_id = Uuid::new_v4();
        let scratch_id = Uuid::new_v4();
        let root_note_id = Uuid::new_v4();

        let root = mk(root_id, root_id, "me", FileType::Folder);
        let cache = FileCache::from_owned_and_shared(
            root.clone(),
            [
                root,
                mk(eng_id, root_id, "Engineering", FileType::Folder),
                mk(secrets_id, eng_id, "Secrets", FileType::Folder),
                mk(drafts_id, eng_id, "Drafts", FileType::Folder),
                mk(spec_id, eng_id, "Spec.md", FileType::Document),
                mk(key_id, secrets_id, "Keys.md", FileType::Document),
                mk(scratch_id, drafts_id, "Scratch.md", FileType::Document),
                mk(root_note_id, root_id, "Inbox.md", FileType::Document),
            ],
            [],
        );
        let mut local = BTreeMap::new();
        local.insert(eng_id, FileColor::Cyan);
        local.insert(secrets_id, FileColor::Red);
        local.insert(drafts_id, FileColor::Foreground);

        // Uncolored root and root-level note fall back to None (user's global accent).
        assert_eq!(effective_file_color(&cache, &local, root_id), None);
        assert_eq!(effective_file_color(&cache, &local, root_note_id), None);

        // Outer folder Cyan propagates to its uncolored descendant.
        assert_eq!(
            resolve_file_color(&cache, &local, spec_id),
            Some(ResolvedFileColor { color: FileColor::Cyan, source_id: eng_id })
        );
        assert_eq!(
            inherited_color_source_name(&cache, &local, spec_id).as_deref(),
            Some("Engineering")
        );

        // Nested inner Red folder overrides outer Cyan for itself and its children.
        assert_eq!(
            resolve_file_color(&cache, &local, secrets_id),
            Some(ResolvedFileColor { color: FileColor::Red, source_id: secrets_id })
        );
        assert_eq!(
            resolve_file_color(&cache, &local, key_id),
            Some(ResolvedFileColor { color: FileColor::Red, source_id: secrets_id })
        );

        // Nested explicit Mono overrides outer Cyan to Mono (Accent::Ink).
        assert_eq!(
            resolve_file_color(&cache, &local, drafts_id),
            Some(ResolvedFileColor { color: FileColor::Foreground, source_id: drafts_id })
        );
        assert_eq!(
            resolve_file_color(&cache, &local, scratch_id),
            Some(ResolvedFileColor { color: FileColor::Foreground, source_id: drafts_id })
        );

        // Clearing Drafts' explicit color resumes inheriting Cyan from Engineering.
        local.remove(&drafts_id);
        assert_eq!(
            resolve_file_color(&cache, &local, drafts_id),
            Some(ResolvedFileColor { color: FileColor::Cyan, source_id: eng_id })
        );
        assert_eq!(
            resolve_file_color(&cache, &local, scratch_id),
            Some(ResolvedFileColor { color: FileColor::Cyan, source_id: eng_id })
        );

        // Explicit color on root note sets and clears cleanly.
        local.insert(root_note_id, FileColor::Green);
        assert_eq!(
            resolve_file_color(&cache, &local, root_note_id),
            Some(ResolvedFileColor { color: FileColor::Green, source_id: root_note_id })
        );
        local.remove(&root_note_id);
        assert_eq!(effective_file_color(&cache, &local, root_note_id), None);
    }

    #[test]
    fn tooltip_and_popup_do_not_collide_with_host_widget_ids() {
        use kit::button::{Button, ButtonSize};

        let ctx = Context::default();
        crate::components::install(&ctx);
        let _ = workspace_rs::register_font_system(&ctx);
        let ds = DesktopDs::from_color_system(ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Dark));

        let mut btn_rect = Rect::NOTHING;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))),
            time: Some(0.0),
            ..Default::default()
        };
        // Frame 1: real Design System Button inside nested Panel::left -> Panel::top -> horizontal.
        let mut out = ctx.run_ui(raw.clone(), |ui| {
            egui::Panel::left("test_sb").show(ui, |ui| {
                egui::Panel::top("test_head").show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let resp = Button::secondary(&ds.cs, "Search")
                            .style(ds.btn)
                            .size(ButtonSize::Compact)
                            .ground(ds.sidebar_ground())
                            .shortcut("⌘O")
                            .spread(true)
                            .min_width(140.0)
                            .id(ui.make_persistent_id("n4_search_btn"))
                            .show(ui);
                        btn_rect = resp.rect;
                    });
                });
            });
        });
        out.textures_delta.clear();

        // Frame 2: hover over the button center so tooltip gate arms.
        raw.events.push(egui::Event::PointerMoved(btn_rect.center()));
        raw.time = Some(0.1);
        let mut hovered = false;
        let mut out = ctx.run_ui(raw.clone(), |ui| {
            egui::Panel::left("test_sb").show(ui, |ui| {
                egui::Panel::top("test_head").show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let resp = Button::secondary(&ds.cs, "Search")
                            .style(ds.btn)
                            .size(ButtonSize::Compact)
                            .ground(ds.sidebar_ground())
                            .shortcut("⌘O")
                            .spread(true)
                            .min_width(140.0)
                            .id(ui.make_persistent_id("n4_search_btn"))
                            .show(ui);
                        hovered = resp.hovered();
                        show_tooltip(ui.ctx(), &ds, &resp, "Search vault", Some("⌘O"));
                    });
                });
            });
        });
        out.textures_delta.clear();
        assert!(hovered, "pointer at button center must hover the button");

        // Frame 3 (past tooltip delay): tooltip Area mounts cleanly without colliding with button Id.
        raw.time = Some(1.5);
        let mut out = ctx.run_ui(raw.clone(), |ui| {
            egui::Panel::left("test_sb").show(ui, |ui| {
                egui::Panel::top("test_head").show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let resp = Button::secondary(&ds.cs, "Search")
                            .style(ds.btn)
                            .size(ButtonSize::Compact)
                            .ground(ds.sidebar_ground())
                            .shortcut("⌘O")
                            .spread(true)
                            .min_width(140.0)
                            .id(ui.make_persistent_id("n4_search_btn"))
                            .show(ui);
                        assert!(resp.hovered());
                        show_tooltip(ui.ctx(), &ds, &resp, "Search vault", Some("⌘O"));
                    });
                });
            });
        });
        out.textures_delta.clear();

        // Frame 4: popup menu mounts cleanly alongside the button (and suppresses tooltip).
        raw.time = Some(1.6);
        let menu_id = Id::unique("test_popup_menu");
        open_popup(&ctx, menu_id, pos2(40.0, 70.0));
        let mut out = ctx.run_ui(raw, |ui| {
            egui::Panel::left("test_sb").show(ui, |ui| {
                egui::Panel::top("test_head").show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let resp = Button::secondary(&ds.cs, "Search")
                            .style(ds.btn)
                            .size(ButtonSize::Compact)
                            .ground(ds.sidebar_ground())
                            .shortcut("⌘O")
                            .spread(true)
                            .min_width(140.0)
                            .id(ui.make_persistent_id("n4_search_btn"))
                            .show(ui);
                        show_tooltip(ui.ctx(), &ds, &resp, "Search vault", Some("⌘O"));
                    });
                    let entries = [MenuEntry::item("new", None, true, "New Note", Some("⌘N"))];
                    let _ = show_popup_menu(ui.ctx(), &ds, menu_id, 160.0, &entries);
                });
            });
        });
        out.textures_delta.clear();
    }

    #[test]
    fn popup_trigger_exempt_from_outside_press_and_stale_sweeps() {
        let ctx = Context::default();
        crate::components::install(&ctx);
        let _ = workspace_rs::register_font_system(&ctx);
        let ds = DesktopDs::from_color_system(ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Dark));
        let menu_id = Id::unique("test_toggle_menu");
        let trigger = Rect::from_min_size(pos2(10.0, 10.0), vec2(28.0, 28.0));
        let entries = [MenuEntry::item("a", None, true, "Alpha", None)];

        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))),
            time: Some(0.0),
            ..Default::default()
        };

        // Frame 1: open popup via toggle_popup from trigger rect.
        let mut out = ctx.run_ui(raw.clone(), |ui| {
            toggle_popup(ui.ctx(), menu_id, pos2(10.0, 42.0), trigger);
            let _ = show_popup_menu(ui.ctx(), &ds, menu_id, 160.0, &entries);
            sweep_stale_popup(ui.ctx());
        });
        out.textures_delta.clear();
        assert!(is_popup_open(&ctx, menu_id));

        // Frame 2: pressing inside `trigger` does NOT dismiss on press so release can toggle-close.
        raw.time = Some(0.1);
        raw.events.push(egui::Event::PointerMoved(trigger.center()));
        raw.events.push(egui::Event::PointerButton {
            pos: trigger.center(),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        let mut out = ctx.run_ui(raw.clone(), |ui| {
            let _ = show_popup_menu(ui.ctx(), &ds, menu_id, 160.0, &entries);
            sweep_stale_popup(ui.ctx());
        });
        out.textures_delta.clear();
        assert!(is_popup_open(&ctx, menu_id), "press inside trigger must not pre-dismiss popup");

        // Frame 3: owner stops rendering (e.g., scrolled off / collapsed) -> sweep clears popup.
        raw.time = Some(0.2);
        raw.events.clear();
        let mut out = ctx.run_ui(raw, |ui| {
            sweep_stale_popup(ui.ctx());
        });
        out.textures_delta.clear();
        assert!(!is_any_popup_open(&ctx), "unrendered popup must be swept at end of pass");
    }

    #[test]
    fn popup_dismisses_when_window_loses_focus() {
        let ctx = Context::default();
        crate::components::install(&ctx);
        let _ = workspace_rs::register_font_system(&ctx);
        let ds = DesktopDs::from_color_system(ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Dark));
        let menu_id = Id::unique("test_focus_menu");
        let entries = [MenuEntry::item("a", None, true, "Alpha", None)];

        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))),
            time: Some(0.0),
            focused: true,
            ..Default::default()
        };
        ctx.run_ui(raw.clone(), |ui| {
            open_popup(ui.ctx(), menu_id, pos2(10.0, 42.0));
            let _ = show_popup_menu(ui.ctx(), &ds, menu_id, 160.0, &entries);
            sweep_stale_popup(ui.ctx());
        })
        .textures_delta
        .clear();
        assert!(is_popup_open(&ctx, menu_id));

        raw.time = Some(0.1);
        raw.focused = false;
        ctx.run_ui(raw, |ui| {
            let _ = show_popup_menu(ui.ctx(), &ds, menu_id, 160.0, &entries);
            sweep_stale_popup(ui.ctx());
        })
        .textures_delta
        .clear();
        assert!(!is_any_popup_open(&ctx), "popup must dismiss when window loses focus");
    }

    #[test]
    fn peer_hue_matches_canonical_username_color() {
        for name in ["travis", "parth", "smail", "adam", "alice", "bob", "", "日本語", "user-42"] {
            let expected = Hue::from_palette(workspace_rs::theme::palette_v2::username_color(name));
            assert_eq!(peer_hue(name), expected, "ds::peer_hue must match username_color for {name:?}");
            assert_eq!(
                kit::file_row::peer_hue(name),
                expected,
                "kit::file_row::peer_hue must match username_color for {name:?}"
            );
        }
    }

    #[test]
    fn is_any_popup_open_includes_info_attachments_and_sync_popovers() {
        let ctx = Context::default();
        let file_id = Uuid::new_v4();
        assert!(!is_any_popup_open(&ctx));

        // Info popover (`object_bar`)
        crate::components::domain::object_bar::toggle_info_popover(&ctx, file_id);
        assert!(
            is_any_popup_open(&ctx),
            "is_any_popup_open must be true while Object Bar Info popover is open"
        );
        crate::components::domain::object_bar::close_info_popover(&ctx);
        assert!(!is_any_popup_open(&ctx));

        // Attachments popover (`attachments`)
        crate::components::domain::attachments::toggle_popover(&ctx, file_id);
        assert!(
            is_any_popup_open(&ctx),
            "is_any_popup_open must be true while Attachments popover is open"
        );
        crate::components::domain::attachments::close_popover(&ctx);
        assert!(!is_any_popup_open(&ctx));

        // Sync popover (`footer`)
        set_sync_popover_open(&ctx, true);
        assert!(
            is_any_popup_open(&ctx),
            "is_any_popup_open must be true while Sync popover is open"
        );
        set_sync_popover_open(&ctx, false);
        assert!(!is_any_popup_open(&ctx));
    }

    #[test]
    fn popup_origin_shifts_up_only_as_needed_and_avoids_pointer() {
        let bounds = Rect::from_min_max(pos2(6.0, 6.0), pos2(1274.0, 754.0));
        let est_w = 220.0;
        let est_h = 462.0;

        // Mid-screen right-click that overflows bottom: shifts up just to bounds.bottom() - est_h
        // and nudges X right of the pointer so Archive/Delete never land under the cursor.
        let ptr = pos2(400.0, 420.0);
        let origin = compute_popup_origin(ptr, None, est_w, est_h, bounds);
        assert_eq!(origin.y, bounds.bottom() - est_h);
        let menu_rect = Rect::from_min_size(origin, vec2(est_w, est_h));
        assert!(
            !menu_rect.contains(ptr),
            "shifted context menu {menu_rect:?} must not cover pointer {ptr:?}"
        );

        // Near right edge: nudges left of the pointer instead of going off-screen.
        let right_ptr = pos2(1180.0, 420.0);
        let origin_r = compute_popup_origin(right_ptr, None, est_w, est_h, bounds);
        let menu_rect_r = Rect::from_min_size(origin_r, vec2(est_w, est_h));
        assert!(menu_rect_r.right() <= bounds.right());
        assert!(!menu_rect_r.contains(right_ptr));

        // Plenty of room below: opens directly at anchor.
        let top_ptr = pos2(300.0, 120.0);
        let origin_top = compute_popup_origin(top_ptr, None, est_w, 200.0, bounds);
        assert_eq!(origin_top, top_ptr);
    }

    #[test]
    fn tooltips_allowed_inside_open_popover_but_suppressed_behind() {
        let ctx = Context::default();
        let file_id = Uuid::new_v4();
        let bg_layer = egui::LayerId::new(Order::Background, Id::unique("bg"));
        let titlebar_fg = egui::LayerId::new(Order::Foreground, Id::unique("titlebar_fg"));
        let attach_layer =
            egui::LayerId::new(Order::Foreground, Id::unique("shell_attachments_popover_area"));
        let info_layer =
            egui::LayerId::new(Order::Foreground, Id::unique("shell_object_info_popover_area"));
        let sync_layer = egui::LayerId::new(Order::Foreground, Id::unique("shell_sync_popover"));

        assert!(should_show_tooltip_for_layer(&ctx, bg_layer));

        // Attachments popover open: tooltips allowed inside it, suppressed behind and on titlebar.
        crate::components::domain::attachments::toggle_popover(&ctx, file_id);
        assert!(should_show_tooltip_for_layer(&ctx, attach_layer));
        assert!(!should_show_tooltip_for_layer(&ctx, bg_layer));
        assert!(!should_show_tooltip_for_layer(&ctx, titlebar_fg));
        assert!(!should_show_tooltip_for_layer(&ctx, info_layer));

        // Opening a kit popup menu suppresses tooltips everywhere, even inside the popover.
        open_popup(&ctx, Id::unique("test_menu"), pos2(10.0, 10.0));
        assert!(!should_show_tooltip_for_layer(&ctx, attach_layer));
        close_popup(&ctx);
        crate::components::domain::attachments::close_popover(&ctx);

        // Info popover open.
        crate::components::domain::object_bar::toggle_info_popover(&ctx, file_id);
        assert!(should_show_tooltip_for_layer(&ctx, info_layer));
        assert!(!should_show_tooltip_for_layer(&ctx, bg_layer));
        crate::components::domain::object_bar::close_info_popover(&ctx);

        // Sync popover open.
        set_sync_popover_open(&ctx, true);
        assert!(should_show_tooltip_for_layer(&ctx, sync_layer));
        assert!(!should_show_tooltip_for_layer(&ctx, bg_layer));
        set_sync_popover_open(&ctx, false);
    }

    #[test]
    fn contrast_high_switches_secondary_buttons_to_bordered_and_poles_to_pure() {
        let ctx = Context::default();

        crate::components::foundation::style::set_theme_contrast(&ctx, Contrast::Standard);
        let std_ds = DesktopDs::resolve(&ctx);
        assert_eq!(std_ds.cs.contrast, Contrast::Standard);
        assert_eq!(std_ds.btn.secondary, SecondaryStyle::Plate);
        assert_eq!(std_ds.el().surface.border, SurfaceBorder::None);

        crate::components::foundation::style::set_theme_contrast(&ctx, Contrast::High);
        let hc_ds = DesktopDs::resolve(&ctx);
        assert_eq!(hc_ds.cs.contrast, Contrast::High);
        assert_eq!(hc_ds.btn.secondary, SecondaryStyle::Bordered);
        assert_eq!(hc_ds.el().surface.border, SurfaceBorder::Hairline);

        let hc_dark = DesktopDs::from_color_system(ColorSystem::derive_with_contrast(
            ThemeSeed::mnemonic(),
            Mode::Dark,
            Contrast::High,
        ));
        assert_eq!(hc_dark.cs.neutral.app_bg(), Color32::BLACK);
        assert_eq!(hc_dark.btn.secondary, SecondaryStyle::Bordered);
        assert_eq!(hc_dark.el().surface.border, SurfaceBorder::Hairline);

        let hc_light = DesktopDs::from_color_system(ColorSystem::derive_with_contrast(
            ThemeSeed::mnemonic(),
            Mode::Light,
            Contrast::High,
        ));
        assert_eq!(hc_light.cs.neutral.app_bg(), Color32::WHITE);
        assert_eq!(hc_light.btn.secondary, SecondaryStyle::Bordered);
        assert_eq!(hc_light.el().surface.border, SurfaceBorder::Hairline);
    }

    #[test]
    fn popup_menu_keyboard_arrow_navigation_and_enter_activation() {
        let ctx = Context::default();
        crate::components::install(&ctx);
        let _ = workspace_rs::register_font_system(&ctx);
        let ds = DesktopDs::from_color_system(ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Dark));
        let menu_id = Id::unique("test_kb_popup_menu");
        let entries = [
            MenuEntry::item("note", None, true, "New Note", None),
            MenuEntry::item("folder", None, true, "New Folder", None),
            MenuEntry::Separator,
            MenuEntry::item("import", None, true, "Import…", None),
        ];

        let mut time = 0.0;
        let mut run = |events: Vec<egui::Event>| -> Option<&'static str> {
            time += 0.05;
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))),
                time: Some(time),
                focused: true,
                events,
                ..Default::default()
            };
            let mut chosen = None;
            let mut out = ctx.run_ui(raw, |ui| {
                chosen = show_popup_menu(ui.ctx(), &ds, menu_id, 160.0, &entries);
            });
            out.textures_delta.clear();
            chosen
        };

        open_popup(&ctx, menu_id, pos2(40.0, 40.0));
        assert_eq!(run(vec![]), None);
        assert!(is_popup_open(&ctx, menu_id));

        let key = |k: Key| egui::Event::Key {
            key: k,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };

        // ArrowDown -> selects "note" (idx 0)
        assert_eq!(run(vec![key(Key::ArrowDown)]), None);
        // ArrowDown -> selects "folder" (idx 1)
        assert_eq!(run(vec![key(Key::ArrowDown)]), None);
        // ArrowDown -> skips Separator, selects "import" (idx 3)
        assert_eq!(run(vec![key(Key::ArrowDown)]), None);
        // ArrowUp -> steps back to "folder" (idx 1)
        assert_eq!(run(vec![key(Key::ArrowUp)]), None);
        // Enter -> activates "folder" and closes menu
        assert_eq!(run(vec![key(Key::Enter)]), Some("folder"));
        assert!(!is_popup_open(&ctx, menu_id));
    }
}
