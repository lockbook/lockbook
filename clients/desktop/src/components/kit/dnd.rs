//! Typed cross-view Drag & Drop engine and visual tokens for Lockbook Desktop.
//!
//! Designed around a single app-wide drag session so any surface (File Tree,
//! Pinned rail, Tab bar, Folder View, Workspace canvas, or formatting toolbar)
//! can initiate a typed [`DragPayload`] and any other surface can advertise
//! semantic drop affordances without blinding the pointer's aim point.
//!
//! Shares Lockbook's physical `z`-height [`paint_glow_shadow`] model so lifted
//! payloads rise into a luminous glow layer above popovers and settle back to
//! `z = 0` on drop or cancel.

use std::f32::consts::TAU;

use egui::{
    Area, Color32, CornerRadius, CursorIcon, Id, Key, Modifiers, Order, Painter, Pos2, Rect,
    Shadow, Shape, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use workspace_rs::style::phosphor;
use workspace_rs::theme::palette_v2::Mode;

use lb_ui::tokens::{ColorSystem, Weight, lerp_color};

use crate::components::foundation::text_paint::{paint_on_baseline, prepare_custom};

use super::elements::{DesignElements, MotionAttack, RevealStyle, paint_icon_centered};
use super::file_icons::FileIcon;
use super::file_row::paint_vault_icon;

/// Pointer movement required before a press promotes to an active drag.
pub const DRAG_DEADZONE_PTS: f32 = 5.0;
/// Continuous hover duration over a collapsed folder before spring-loading it open.
pub const SPRING_FOLDER_DELAY_SECS: f32 = 0.58;
/// Duration of a return-to-origin cancel flight.
const RETURN_FLIGHT_SECS: f32 = 0.19;
/// Duration of the lift transition from `z = 0` to `z_drag`.
const LIFT_SECS: f32 = 0.14;

// ---------------------------------------------------------------------------
// 1. Style tokens
// ---------------------------------------------------------------------------

/// How the carried drag preview travels with the pointer while keeping the
/// exact drop target underneath unobstructed.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum DragPreviewStyle {
    /// Compact pill offset slightly down-right from the pointer tip so the
    /// aim point stays 100% clear (`icon + title + count deck + action badge`).
    #[default]
    CompactPill,
    /// Wider miniature card echoing the grabbed item, smoothly springing toward
    /// the pointer on lift.
    LiftedCard,
    /// Ultra-tight icon + short chip for maximum drop-zone visibility.
    MinimalChip,
}

impl DragPreviewStyle {
    pub const ALL: [Self; 3] = [Self::CompactPill, Self::LiftedCard, Self::MinimalChip];

    pub const fn label(self) -> &'static str {
        match self {
            Self::CompactPill => "Compact pill",
            Self::LiftedCard => "Lifted card",
            Self::MinimalChip => "Minimal chip",
        }
    }
}

/// Luminous elevation & target-highlight treatment during an active drag.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum DragGlowStyle {
    /// Carried item floats on Lockbook's physical `z`-height Hover Glow (tinting
    /// cleanly to accent on valid target lock or danger on invalid refusal).
    #[default]
    HoverGlow,
    /// Pure neutral ambient shadow without colored luminous glow.
    AmbientShadow,
    /// Luminous Hover Glow on the carried item PLUS quiet ambient perimeter
    /// spotlights on eligible cross-view drop zones while dragging.
    GlowAndSpotlight,
}

impl DragGlowStyle {
    pub const ALL: [Self; 3] = [Self::HoverGlow, Self::AmbientShadow, Self::GlowAndSpotlight];

    pub const fn label(self) -> &'static str {
        match self {
            Self::HoverGlow => "Hover glow",
            Self::AmbientShadow => "Ambient shadow",
            Self::GlowAndSpotlight => "Glow + spotlights",
        }
    }

    pub const fn uses_glow(self) -> bool {
        matches!(self, Self::HoverGlow | Self::GlowAndSpotlight)
    }

    pub const fn spotlights_eligible_zones(self) -> bool {
        matches!(self, Self::GlowAndSpotlight)
    }
}

/// What remains behind in the item's source slot while it is being dragged.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum OriginSlotStyle {
    /// Quiet dimmed ghost preserving spatial memory of where the item came from.
    #[default]
    Ghost,
    /// Recessed dashed well marking the vacated slot.
    DashedWell,
    /// Original item stays at full opacity (clean for pin/open/style drags).
    KeepFull,
}

impl OriginSlotStyle {
    pub const ALL: [Self; 3] = [Self::Ghost, Self::DashedWell, Self::KeepFull];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Ghost => "Quiet ghost",
            Self::DashedWell => "Dashed well",
            Self::KeepFull => "Keep full",
        }
    }
}

/// How an invalid or `Esc`-cancelled drag resolves visually.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum CancelMotion {
    /// Glides back to its origin rect while lowering `z → 0` (190ms).
    #[default]
    ReturnFlight,
    /// Fades out while lowering downward in place using the physical Paper exit.
    PaperDrop,
}

impl CancelMotion {
    pub const ALL: [Self; 2] = [Self::ReturnFlight, Self::PaperDrop];

    pub const fn label(self) -> &'static str {
        match self {
            Self::ReturnFlight => "Return flight",
            Self::PaperDrop => "Paper drop-out",
        }
    }
}

/// How a hovered drop target indicates it is ready to receive the dragged item
/// (always grounded flat on the desk — never glowing like the lifted payload).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum DropTargetStyle {
    /// Crisp 1.5pt accent outline + whisper-soft tint wash (classic Finder / Linear).
    #[default]
    AccentRing,
    /// Calm borderless semantic tint fill — zero extra border noise.
    TintWash,
    /// Subtle recessed tray with a 1pt inner top shadow, depressing to catch the sheet.
    InsetWell,
    /// Precision L-shaped corner brackets around the target with a whisper wash.
    CornerBrackets,
}

impl DropTargetStyle {
    pub const ALL: [Self; 4] = [
        Self::AccentRing,
        Self::TintWash,
        Self::InsetWell,
        Self::CornerBrackets,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::AccentRing => "Accent ring",
            Self::TintWash => "Tint wash",
            Self::InsetWell => "Inset well",
            Self::CornerBrackets => "Corner brackets",
        }
    }
}

/// Persisted style tokens for Drag & Drop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct DndStyle {
    pub preview: DragPreviewStyle,
    pub glow: DragGlowStyle,
    pub target: DropTargetStyle,
    pub origin: OriginSlotStyle,
    pub cancel: CancelMotion,
}

// ---------------------------------------------------------------------------
// 2. Typed payloads, drop targets, and hit-test geometry
// ---------------------------------------------------------------------------

/// Inline formatting styles that can be dragged from a toolbar onto a word.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WordStyleKind {
    Bold,
    Highlight,
    Accent,
    Code,
    Strike,
}

impl WordStyleKind {
    pub const ALL: [Self; 5] = [Self::Bold, Self::Highlight, Self::Accent, Self::Code, Self::Strike];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Bold => "Bold",
            Self::Highlight => "Highlight",
            Self::Accent => "Accent",
            Self::Code => "Code",
            Self::Strike => "Strike",
        }
    }

    pub const fn icon(self) -> &'static str {
        match self {
            Self::Bold => phosphor::TEXT_B,
            Self::Highlight => phosphor::HIGHLIGHTER,
            Self::Accent => phosphor::PAINT_BRUSH,
            Self::Code => phosphor::CODE,
            Self::Strike => phosphor::MINUS,
        }
    }

    pub fn glow_hue(self, cs: &ColorSystem) -> Color32 {
        match self {
            Self::Bold => cs.accent().solid,
            Self::Highlight => cs.warning().solid,
            Self::Accent => cs.accent().solid,
            Self::Code => cs.success().solid,
            Self::Strike => cs.danger().solid,
        }
    }
}

/// Typed payload carried across views during a single drag session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DragPayload {
    Files {
        ids: Vec<u32>,
        primary_name: String,
        primary_icon: FileIcon,
    },
    Tab {
        file_id: u32,
        name: String,
        icon: FileIcon,
    },
    Pin {
        file_id: u32,
        name: String,
        icon: FileIcon,
    },
    StyleChip {
        kind: WordStyleKind,
    },
}

impl DragPayload {
    pub fn count(&self) -> usize {
        match self {
            Self::Files { ids, .. } => ids.len().max(1),
            Self::Tab { .. } | Self::Pin { .. } | Self::StyleChip { .. } => 1,
        }
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Files { primary_name, .. } => primary_name.as_str(),
            Self::Tab { name, .. } | Self::Pin { name, .. } => name.as_str(),
            Self::StyleChip { kind } => kind.label(),
        }
    }

    pub fn primary_file_id(&self) -> Option<u32> {
        match self {
            Self::Files { ids, .. } => ids.first().copied(),
            Self::Tab { file_id, .. } | Self::Pin { file_id, .. } => Some(*file_id),
            Self::StyleChip { .. } => None,
        }
    }

    pub fn contains_file(&self, id: u32) -> bool {
        match self {
            Self::Files { ids, .. } => ids.contains(&id),
            Self::Tab { file_id, .. } | Self::Pin { file_id, .. } => *file_id == id,
            Self::StyleChip { .. } => false,
        }
    }
}

/// Semantic intent communicated by the currently hovered drop target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropAction {
    MoveInto(String),
    Reorder,
    Pin,
    OpenTab,
    ApplyStyle(&'static str),
    Forbidden(&'static str),
}

impl DropAction {
    pub fn is_valid(&self) -> bool {
        !matches!(self, Self::Forbidden(_))
    }

    pub fn badge_text(&self) -> String {
        match self {
            Self::MoveInto(folder) => format!("Move to {folder}"),
            Self::Reorder => "Reorder".into(),
            Self::Pin => "Pin".into(),
            Self::OpenTab => "Open".into(),
            Self::ApplyStyle(name) => format!("Apply {name}"),
            Self::Forbidden(reason) => (*reason).into(),
        }
    }
}

/// Vertical hit zone on a tree row: folders accept *into* in the middle 50%
/// and *above/below* in the outer 25% bands; files split 50/50.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropZoneHit {
    Above,
    Into,
    Below,
}

pub fn row_drop_zone(rect: Rect, pointer_y: f32, is_folder: bool) -> DropZoneHit {
    let frac = ((pointer_y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0);
    if is_folder {
        if frac < 0.25 {
            DropZoneHit::Above
        } else if frac > 0.75 {
            DropZoneHit::Below
        } else {
            DropZoneHit::Into
        }
    } else if frac < 0.5 {
        DropZoneHit::Above
    } else {
        DropZoneHit::Below
    }
}

/// Whether the pointer has travelled past the drag disambiguation deadzone.
pub fn past_drag_deadzone(origin: Pos2, current: Pos2) -> bool {
    origin.distance(current) >= DRAG_DEADZONE_PTS
}

// ---------------------------------------------------------------------------
// 3. Spring-loaded folder hover timer
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
pub struct SpringFolderTimer {
    target: Option<u32>,
    since: f64,
}

impl SpringFolderTimer {
    /// Update with the currently hovered collapsed folder during a drag.
    /// Returns `(should_open_now, progress_0_to_1)`.
    pub fn step(&mut self, folder: Option<u32>, now: f64) -> (bool, f32) {
        match (self.target, folder) {
            (_, None) => {
                self.target = None;
                (false, 0.0)
            }
            (Some(prev), Some(cur)) if prev == cur => {
                let elapsed = (now - self.since).max(0.0) as f32;
                let frac = (elapsed / SPRING_FOLDER_DELAY_SECS).clamp(0.0, 1.0);
                if frac >= 1.0 {
                    self.target = None;
                    (true, 1.0)
                } else {
                    (false, frac)
                }
            }
            (_, Some(cur)) => {
                self.target = Some(cur);
                self.since = now;
                (false, 0.0)
            }
        }
    }

    pub fn clear(&mut self) {
        self.target = None;
    }
}

// ---------------------------------------------------------------------------
// 4. Drag lifecycle state machine
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct PendingDrag {
    pub origin_pos: Pos2,
    pub origin_rect: Rect,
    pub payload: DragPayload,
}

#[derive(Clone, Debug)]
pub struct ActiveDrag {
    pub origin_rect: Rect,
    pub started_at: f64,
    pub pointer_pos: Pos2,
    pub payload: DragPayload,
    pub hovered_action: Option<DropAction>,
}

#[derive(Clone, Debug)]
pub struct CancelFlight {
    pub from_pos: Pos2,
    pub origin_rect: Rect,
    pub started_at: f64,
    pub payload: DragPayload,
    pub style: CancelMotion,
}

#[derive(Clone, Debug, Default)]
pub struct DragController {
    pub pending: Option<PendingDrag>,
    pub active: Option<ActiveDrag>,
    pub cancel_flight: Option<CancelFlight>,
    pub spring_folder: SpringFolderTimer,
}

impl DragController {
    /// Begin disambiguating a potential drag from `origin_rect`.
    pub fn arm(&mut self, origin_pos: Pos2, origin_rect: Rect, payload: DragPayload) {
        self.pending = Some(PendingDrag { origin_pos, origin_rect, payload });
    }

    /// Update pointer position, promote pending → active past the deadzone, and
    /// handle `Escape` cancellation. Call once at the start of the frame.
    pub fn begin_frame(&mut self, ctx: &egui::Context, style: DndStyle) {
        let now = ctx.input(|i| i.time);
        let pointer = ctx.input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos()));
        let primary_down = ctx.input(|i| i.pointer.primary_down());

        // Clear stale hover action each frame so drop zones re-register cleanly
        if let Some(active) = &mut self.active {
            active.hovered_action = None;
            if let Some(p) = pointer {
                active.pointer_pos = p;
            }
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                let cancelled = self.active.take().unwrap();
                self.spring_folder.clear();
                self.cancel_flight = Some(CancelFlight {
                    from_pos: cancelled.pointer_pos,
                    origin_rect: cancelled.origin_rect,
                    started_at: now,
                    payload: cancelled.payload,
                    style: style.cancel,
                });
                ctx.request_repaint();
            }
        }

        if let Some(pending) = &self.pending {
            if !primary_down {
                self.pending = None;
            } else if let Some(p) = pointer {
                if past_drag_deadzone(pending.origin_pos, p) {
                    let pending = self.pending.take().unwrap();
                    self.cancel_flight = None;
                    self.active = Some(ActiveDrag {
                        origin_rect: pending.origin_rect,
                        started_at: now,
                        pointer_pos: p,
                        payload: pending.payload,
                        hovered_action: None,
                    });
                    ctx.request_repaint();
                }
            }
        }
    }

    /// True if an active drag is currently in flight.
    pub fn is_dragging(&self) -> bool {
        self.active.is_some()
    }

    /// True if the pointer was just released while dragging.
    pub fn released_this_frame(&self, ctx: &egui::Context) -> bool {
        self.active.is_some() && !ctx.input(|i| i.pointer.primary_down())
    }

    /// Register the currently hovered semantic action for the floating preview pill.
    pub fn set_hovered_action(&mut self, action: DropAction) {
        if let Some(active) = &mut self.active {
            active.hovered_action = Some(action);
        }
    }

    /// Finish a drag on pointer release: returns `Some(payload)` if `committed`,
    /// otherwise launches the configured cancel animation cleanly.
    pub fn finish_release(
        &mut self, ctx: &egui::Context, style: DndStyle, committed: bool,
    ) -> Option<DragPayload> {
        let active = self.active.take()?;
        self.spring_folder.clear();
        if committed {
            ctx.request_repaint();
            Some(active.payload)
        } else {
            let now = ctx.input(|i| i.time);
            self.cancel_flight = Some(CancelFlight {
                from_pos: active.pointer_pos,
                origin_rect: active.origin_rect,
                started_at: now,
                payload: active.payload,
                style: style.cancel,
            });
            ctx.request_repaint();
            None
        }
    }

    /// Paint the floating drag preview (or in-flight cancel animation) above all UI.
    pub fn paint_overlay(
        &mut self, ctx: &egui::Context, cs: &ColorSystem, el: DesignElements, style: DndStyle,
    ) {
        let now = ctx.input(|i| i.time);
        let instant = matches!(el.motion_attack, MotionAttack::Instant);

        if let Some(active) = &self.active {
            // Update cursor icon to reflect drop validity
            let cursor = match &active.hovered_action {
                Some(DropAction::Forbidden(_)) => CursorIcon::NotAllowed,
                _ => CursorIcon::Grabbing,
            };
            ctx.set_cursor_icon(cursor);

            let lift_u = if instant {
                1.0
            } else {
                ((now - active.started_at) as f32 / LIFT_SECS).clamp(0.0, 1.0)
            };
            if lift_u < 1.0 {
                ctx.request_repaint();
            }
            let lift_e = 1.0 - (1.0 - lift_u).powi(4);
            let anchor = preview_anchor(active.pointer_pos, active.origin_rect, style.preview, lift_e);
            paint_drag_preview_area(
                ctx,
                cs,
                el,
                style,
                &active.payload,
                active.hovered_action.as_ref(),
                anchor,
                lift_e,
                1.0,
            );
            return;
        }

        if let Some(flight) = &self.cancel_flight {
            let dur = if instant {
                0.0
            } else {
                match flight.style {
                    CancelMotion::ReturnFlight => RETURN_FLIGHT_SECS,
                    CancelMotion::PaperDrop => RevealStyle::Paper.exit_secs(el).max(0.12),
                }
            };
            let u = if dur <= 0.001 {
                1.0
            } else {
                ((now - flight.started_at) as f32 / dur).clamp(0.0, 1.0)
            };
            if u >= 1.0 {
                self.cancel_flight = None;
                return;
            }
            ctx.request_repaint();

            let start_anchor = preview_anchor(flight.from_pos, flight.origin_rect, style.preview, 1.0);
            let (anchor, z_frac, alpha) = match flight.style {
                CancelMotion::ReturnFlight => {
                    let e = 1.0 - (1.0 - u).powi(4);
                    let target = pos2(flight.origin_rect.left() + 6.0, flight.origin_rect.top() + 2.0);
                    let p = pos2(
                        start_anchor.x + (target.x - start_anchor.x) * e,
                        start_anchor.y + (target.y - start_anchor.y) * e,
                    );
                    (p, 1.0 - e, 1.0 - 0.55 * e)
                }
                CancelMotion::PaperDrop => {
                    let (a, dy) = RevealStyle::Paper.exit_sample(u, 14.0);
                    (pos2(start_anchor.x, start_anchor.y + dy), a, a)
                }
            };
            paint_drag_preview_area(
                ctx,
                cs,
                el,
                style,
                &flight.payload,
                None,
                anchor,
                z_frac,
                alpha,
            );
        }
    }
}

fn preview_anchor(
    pointer: Pos2, origin_rect: Rect, preview: DragPreviewStyle, lift_e: f32,
) -> Pos2 {
    let target = match preview {
        DragPreviewStyle::CompactPill => pointer + vec2(14.0, 14.0),
        DragPreviewStyle::LiftedCard => pointer + vec2(12.0, 12.0),
        DragPreviewStyle::MinimalChip => pointer + vec2(12.0, 12.0),
    };
    if preview == DragPreviewStyle::LiftedCard && lift_e < 0.999 {
        let start = origin_rect.min + vec2(8.0, 2.0);
        pos2(start.x + (target.x - start.x) * lift_e, start.y + (target.y - start.y) * lift_e)
    } else {
        target
    }
}

// ---------------------------------------------------------------------------
// 5. Visual primitives: drag preview, Hover Glow, insertion rail, drop ring
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn paint_drag_preview_area(
    ctx: &egui::Context, cs: &ColorSystem, el: DesignElements, style: DndStyle,
    payload: &DragPayload, action: Option<&DropAction>, anchor: Pos2, z_frac: f32, alpha: f32,
) {
    let id = Id::unique("design_lab_dnd_floating_preview");
    Area::new(id)
        .order(Order::Tooltip)
        .interactable(false)
        .fade_in(false)
        .fixed_pos(anchor)
        .show(ctx, |ui| {
            if alpha < 0.999 {
                ui.multiply_opacity(alpha);
            }
            paint_drag_preview_card(ui, cs, el, style, payload, action, z_frac, alpha);
        });
}

/// Paint the floating drag preview pill/card (also usable inline inside option cards).
#[allow(clippy::too_many_arguments)]
pub fn paint_drag_preview_card(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, style: DndStyle, payload: &DragPayload,
    action: Option<&DropAction>, z_frac: f32, alpha: f32,
) -> Rect {
    let count = payload.count();
    let (h, pad_x, max_label_w, show_action) = match style.preview {
        DragPreviewStyle::CompactPill => (30.0, 10.0, 150.0, true),
        DragPreviewStyle::LiftedCard => (36.0, 12.0, 178.0, true),
        DragPreviewStyle::MinimalChip => (26.0, 8.0, 96.0, false),
    };
    let radius = match style.preview {
        DragPreviewStyle::MinimalChip => h * 0.5,
        DragPreviewStyle::CompactPill => el.corner.control_radius(h).clamp(6.0, 15.0),
        DragPreviewStyle::LiftedCard => el.corner.surface_radius().min(10.0),
    };

    let title_sh = prepare_custom(
        ui.ctx(),
        payload.label(),
        if style.preview == DragPreviewStyle::MinimalChip { 12.0 } else { 13.0 },
        16.0,
        Weight::Strong,
        max_label_w,
        1,
        false,
    );
    let title_col = cs.neutral.text_primary.gamma_multiply(alpha);

    let count_text = if count > 1 { Some(format!("{count}")) } else { None };
    let count_shaped = count_text.as_ref().map(|t| {
        prepare_custom(ui.ctx(), t, 11.0, 14.0, Weight::Strong, 36.0, 1, true)
    });
    let count_w = count_shaped
        .as_ref()
        .map(|s| 8.0 + (s.width() + 10.0).max(18.0))
        .unwrap_or(0.0);

    let action_badge = if show_action {
        action.map(|a| {
            let txt = a.badge_text();
            let (bg, fg) = match a {
                DropAction::Forbidden(_) => (cs.danger().tint_fill, cs.danger().ink),
                DropAction::Pin => (cs.warning().tint_fill, cs.warning().ink),
                _ => (cs.accent().tint_fill, cs.accent().ink),
            };
            let shaped =
                prepare_custom(ui.ctx(), &txt, 11.0, 14.0, Weight::Strong, 140.0, 1, false);
            (bg, fg.gamma_multiply(alpha), shaped)
        })
    } else {
        None
    };
    let action_w = action_badge
        .as_ref()
        .map(|(_, _, s)| 8.0 + s.width() + 12.0)
        .unwrap_or(0.0);

    let icon_w = 18.0;
    let w = (pad_x * 2.0 + icon_w + 6.0 + title_sh.width() + count_w + action_w).ceil();
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), egui::Sense::hover());

    // Resolve luminous Hover Glow hue from payload & target lock state
    let glow_hue = match action {
        Some(DropAction::Forbidden(_)) => cs.danger().solid,
        Some(DropAction::Pin) => cs.warning().solid,
        Some(_) => cs.accent().solid,
        None => match payload {
            DragPayload::StyleChip { kind } => kind.glow_hue(cs),
            _ => cs.accent().solid,
        },
    };
    let (_, z_hover) = el.glow_lift.z_heights();
    let z_drag = (z_hover + if action.is_some() { 0.85 } else { 0.25 }).min(5.0) * z_frac;

    // 1. Stacked deck back-card when dragging multiple items
    if count > 1 {
        let back = rect.translate(vec2(4.0, 4.0));
        ui.painter()
            .rect_filled(back, radius, el.surface.card_fill(cs).gamma_multiply(0.75 * alpha));
        let stroke = el.overlay_stroke_with(cs.neutral.border.gamma_multiply(0.7 * alpha));
        if stroke != Stroke::NONE {
            ui.painter().rect_stroke(back, radius, stroke, StrokeKind::Inside);
        }
    }

    // 2. Elevation: Lockbook's z-height Hover Glow OR pure neutral ambient shadow
    if style.glow.uses_glow() && z_drag > 0.05 {
        paint_glow_shadow(ui.painter(), rect, radius, z_drag, glow_hue, cs.mode);
    } else {
        ui.painter()
            .add(el.surface.overlay_shadow_shape(rect, radius, cs));
    }

    // 3. Surface fill + semantic rim
    ui.painter()
        .rect_filled(rect, radius, el.surface.card_fill(cs).gamma_multiply(alpha));
    let rim_col = match action {
        Some(DropAction::Forbidden(_)) => Some(cs.danger().border),
        Some(DropAction::Pin) => Some(cs.warning().border),
        Some(_) => Some(cs.accent().border),
        None if style.glow.uses_glow() => Some(lerp_color(cs.neutral.border, glow_hue, 0.35)),
        None => None,
    };
    let stroke = match rim_col {
        Some(c) => Stroke::new(1.0, c.gamma_multiply(alpha)),
        None => el.overlay_stroke_with(cs.neutral.border.gamma_multiply(alpha)),
    };
    if stroke != Stroke::NONE {
        ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    }

    // 4. Leading icon
    let icon_cx = rect.left() + pad_x + icon_w * 0.5;
    let cy = rect.center().y;
    match payload {
        DragPayload::Files { primary_icon, .. }
        | DragPayload::Tab { icon: primary_icon, .. }
        | DragPayload::Pin { icon: primary_icon, .. } => {
            paint_vault_icon(ui, pos2(icon_cx, cy), 15.0, *primary_icon, el, cs, false, None);
        }
        DragPayload::StyleChip { kind } => {
            paint_icon_centered(
                ui.painter(),
                pos2(icon_cx, cy),
                kind.icon(),
                14.0,
                el.icon_style,
                kind.glow_hue(cs).gamma_multiply(alpha),
            );
        }
    }

    // 5. Title
    let mut x = rect.left() + pad_x + icon_w + 6.0;
    paint_on_baseline(ui.painter(), &title_sh, x, cy + title_sh.metrics.ascender_h * 0.5, title_col);
    x += title_sh.width();

    // 6. Multi-select count badge
    if let Some(c_sh) = count_shaped {
        x += 8.0;
        let bw = (c_sh.width() + 10.0).max(18.0);
        let br = Rect::from_center_size(pos2(x + bw * 0.5, cy), vec2(bw, 18.0));
        ui.painter()
            .rect_filled(br, CornerRadius::same(9), cs.accent().solid.gamma_multiply(alpha));
        paint_on_baseline(
            ui.painter(),
            &c_sh,
            br.center().x - c_sh.width() * 0.5,
            cy + c_sh.metrics.ascender_h * 0.5,
            cs.accent().on_solid.gamma_multiply(alpha),
        );
        x += bw;
    }

    // 7. Semantic target action pill (`Move to …`, `Pin`, `Open`, `Can't move here`)
    if let Some((bg, fg, a_sh)) = action_badge {
        x += 8.0;
        let aw = a_sh.width() + 12.0;
        let ar = Rect::from_center_size(pos2(x + aw * 0.5, cy), vec2(aw, 18.0));
        ui.painter().rect_filled(ar, CornerRadius::same(5), bg.gamma_multiply(alpha));
        paint_on_baseline(
            ui.painter(),
            &a_sh,
            ar.center().x - a_sh.width() * 0.5,
            cy + a_sh.metrics.ascender_h * 0.5,
            fg,
        );
    }

    rect
}

/// Paint a crisp 2pt accent insertion rail with a small leading anchor dot.
pub fn paint_insertion_rail(painter: &Painter, x_start: f32, x_end: f32, y: f32, cs: &ColorSystem) {
    let col = cs.accent().solid;
    let dot_r = 3.25;
    let line_x0 = (x_start + dot_r * 2.0).min(x_end);
    painter.circle_filled(pos2(x_start + dot_r, y), dot_r, col);
    painter.circle_filled(pos2(x_start + dot_r, y), 1.4, cs.neutral.canvas);
    painter.hline(line_x0..=x_end, y, Stroke::new(2.0, col));
}

/// Paint a drop-target container highlight (folder row, folder card, Pinned rail,
/// or Workspace drop surface). Drop targets stay grounded on the desk and never
/// cast a hover glow — only the lifted drag preview floats in `z`.
#[allow(clippy::too_many_arguments)]
pub fn paint_drop_container(
    painter: &Painter, rect: Rect, radius: f32, cs: &ColorSystem, _el: DesignElements,
    style: DndStyle, dragging_eligible: bool, hovered: bool, valid: bool,
) {
    if hovered {
        let (soft, wash, border, strong) = if valid {
            (
                cs.accent().tint_bg,
                cs.accent().tint_fill,
                cs.accent().border,
                cs.accent().solid,
            )
        } else {
            (
                cs.danger().tint_bg,
                cs.danger().tint_fill,
                cs.danger().border,
                cs.danger().solid,
            )
        };
        match style.target {
            DropTargetStyle::AccentRing => {
                painter.rect_filled(rect, radius, soft.gamma_multiply(0.55));
                painter.rect_stroke(rect, radius, Stroke::new(1.5, strong), StrokeKind::Inside);
            }
            DropTargetStyle::TintWash => {
                painter.rect_filled(rect, radius, wash.gamma_multiply(0.75));
            }
            DropTargetStyle::InsetWell => {
                let well = rect.shrink(0.5);
                painter.rect_filled(well, radius, wash.gamma_multiply(0.55));
                // Subtle top inner shade so the target reads as recessed into the desk
                let top_shade = match cs.mode {
                    workspace_rs::theme::palette_v2::Mode::Light => {
                        Color32::from_black_alpha(18)
                    }
                    workspace_rs::theme::palette_v2::Mode::Dark => Color32::from_black_alpha(72),
                };
                painter.hline(
                    (well.left() + radius * 0.5)..=(well.right() - radius * 0.5),
                    well.top() + 1.5,
                    Stroke::new(1.5, top_shade),
                );
                painter.rect_stroke(well, radius, Stroke::new(1.0, border), StrokeKind::Inside);
            }
            DropTargetStyle::CornerBrackets => {
                painter.rect_filled(rect, radius, soft.gamma_multiply(0.32));
                paint_corner_brackets(painter, rect.shrink(1.0), 7.0, Stroke::new(1.75, strong));
            }
        }
    } else if dragging_eligible && style.glow.spotlights_eligible_zones() {
        paint_dashed_rect(painter, rect, radius, Stroke::new(1.0, cs.accent().border));
    }
}

/// Paint four crisp L-shaped corner viewfinder brackets around `rect`.
fn paint_corner_brackets(painter: &Painter, rect: Rect, arm: f32, stroke: Stroke) {
    let arm_x = arm.min(rect.width() * 0.35);
    let arm_y = arm.min(rect.height() * 0.35);
    let corners = [
        (rect.left_top(), vec2(arm_x, 0.0), vec2(0.0, arm_y)),
        (rect.right_top(), vec2(-arm_x, 0.0), vec2(0.0, arm_y)),
        (rect.right_bottom(), vec2(-arm_x, 0.0), vec2(0.0, -arm_y)),
        (rect.left_bottom(), vec2(arm_x, 0.0), vec2(0.0, -arm_y)),
    ];
    for (p, dx, dy) in corners {
        painter.add(Shape::line(vec![p + dy, p, p + dx], stroke));
    }
}

/// Paint the origin placeholder left behind in the slot the dragged item vacated.
pub fn paint_origin_slot(
    painter: &Painter, rect: Rect, radius: f32, cs: &ColorSystem, style: OriginSlotStyle,
) {
    match style {
        OriginSlotStyle::Ghost => {
            painter.rect_filled(rect, radius, cs.neutral.fill.gamma_multiply(0.55));
        }
        OriginSlotStyle::DashedWell => {
            painter.rect_filled(rect, radius, cs.neutral.subtle.gamma_multiply(0.7));
            paint_dashed_rect(painter, rect, radius, Stroke::new(1.0, cs.neutral.border));
        }
        OriginSlotStyle::KeepFull => {}
    }
}

/// Crisp dashed rounded-corner rectangle helper (zero external dependencies).
pub fn paint_dashed_rect(painter: &Painter, rect: Rect, radius: f32, stroke: Stroke) {
    let r = radius.min(rect.width() * 0.5).min(rect.height() * 0.5);
    let dash = 5.0;
    let gap = 4.0;
    let draw_seg = |a: Pos2, b: Pos2| {
        let v = b - a;
        let len = v.length();
        if len <= 0.5 {
            return;
        }
        let dir = v / len;
        let mut t = 0.0;
        while t < len {
            let end = (t + dash).min(len);
            painter.line_segment([a + dir * t, a + dir * end], stroke);
            t += dash + gap;
        }
    };
    let ins = rect.shrink(0.5);
    draw_seg(pos2(ins.left() + r, ins.top()), pos2(ins.right() - r, ins.top()));
    draw_seg(pos2(ins.left() + r, ins.bottom()), pos2(ins.right() - r, ins.bottom()));
    draw_seg(pos2(ins.left(), ins.top() + r), pos2(ins.left(), ins.bottom() - r));
    draw_seg(pos2(ins.right(), ins.top() + r), pos2(ins.right(), ins.bottom() - r));
    // Subtle corner ticks
    for (cx, cy, dx, dy) in [
        (ins.left() + r, ins.top() + r, -1.0_f32, -1.0_f32),
        (ins.right() - r, ins.top() + r, 1.0, -1.0),
        (ins.right() - r, ins.bottom() - r, 1.0, 1.0),
        (ins.left() + r, ins.bottom() - r, -1.0, 1.0),
    ] {
        if r >= 2.0 {
            let pts = [
                pos2(cx + dx * r, cy),
                pos2(cx + dx * r * 0.72, cy + dy * r * 0.72),
                pos2(cx, cy + dy * r),
            ];
            painter.add(Shape::line(pts.to_vec(), stroke));
        }
    }
}

/// Draw a subtle spring-loaded folder countdown progress bar along the bottom of a folder row.
pub fn paint_spring_progress(painter: &Painter, rect: Rect, frac: f32, cs: &ColorSystem) {
    if frac <= 0.01 {
        return;
    }
    let bar = Rect::from_min_max(
        pos2(rect.left() + 6.0, rect.bottom() - 2.0),
        pos2(rect.left() + 6.0 + (rect.width() - 12.0) * frac.clamp(0.0, 1.0), rect.bottom()),
    );
    painter.rect_filled(bar, 1.0, cs.accent().solid.gamma_multiply(0.8));
}

/// Linearly interpolate a point by `t`.
#[allow(dead_code)]
pub fn lerp_pos(a: Pos2, b: Pos2, t: f32) -> Pos2 {
    pos2(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
}

/// Compute a smooth horizontal displacement offset for live-reordering tabs.
pub fn tab_reorder_offset(idx: usize, dragged_idx: usize, target_idx: usize, tab_w: f32) -> Vec2 {
    if idx == dragged_idx {
        return Vec2::ZERO;
    }
    if dragged_idx < target_idx && idx > dragged_idx && idx <= target_idx {
        vec2(-tab_w, 0.0)
    } else if dragged_idx > target_idx && idx >= target_idx && idx < dragged_idx {
        vec2(tab_w, 0.0)
    } else {
        Vec2::ZERO
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

fn paint_glow_shadow(
    painter: &egui::Painter, rect: Rect, radius: f32, z: f32, hue: Color32, mode: Mode,
) {
    let s = (z / 5.0).clamp(0.0, 1.0);
    let (sh_alpha, sh_dy, sh_blur) = match mode {
        Mode::Light => (
            (36.0 * (0.25 + 0.75 * s)).round() as u8,
            (z * 0.95).round() as i8,
            (z * 2.6).round().max(1.0) as u8,
        ),
        Mode::Dark => (
            (168.0 * (0.35 + 0.65 * s)).round() as u8,
            (z * 0.85).round() as i8,
            (z * 2.6).round().max(1.0) as u8,
        ),
    };
    if sh_alpha > 0 {
        let sh = Shadow {
            offset: [0, sh_dy],
            blur: sh_blur,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, sh_alpha),
        };
        painter.add(sh.as_shape(rect, CornerRadius::same(radius.round() as u8)));
    }

    let center = pos2(rect.center().x, rect.center().y + z * 0.70);
    let rx = (rect.width() * (0.28 + 0.14 * s)).min(rect.width() * 0.48);
    let ry = rect.height() * (0.44 + 0.44 * s);

    let (glow_col, peak_a) = match mode {
        Mode::Light => (lerp_color(hue, Color32::WHITE, 0.14), 116.0 * (0.28 + 0.72 * s)),
        Mode::Dark => (hue, 152.0 * (0.32 + 0.68 * s)),
    };
    let gstop = |w: f32| -> Color32 {
        let a = (peak_a * w).clamp(0.0, 255.0).round() as u8;
        Color32::from_rgba_unmultiplied(glow_col.r(), glow_col.g(), glow_col.b(), a)
    };
    paint_radial_ellipse(
        painter,
        center,
        rx,
        ry,
        &[
            (0.00, gstop(1.00)),
            (0.32, gstop(0.84)),
            (0.56, gstop(0.46)),
            (0.78, gstop(0.16)),
            (1.00, Color32::TRANSPARENT),
        ],
    );

    let core_center = pos2(rect.center().x, rect.center().y + z * 0.35);
    let core_rx = (rect.height() * (0.44 + 0.38 * s)).min(rect.width() * 0.34);
    let core_ry = rect.height() * (0.40 + 0.34 * s);
    let add_white = |strength: f32| -> Color32 {
        let w = (255.0 * strength.clamp(0.0, 1.0)).round() as u8;
        Color32::from_rgba_premultiplied(w, w, w, 0)
    };
    let add_tint = |strength: f32| -> Color32 {
        let t = lerp_color(hue, Color32::WHITE, 0.62);
        let k = strength.clamp(0.0, 1.0);
        Color32::from_rgba_premultiplied(
            (t.r() as f32 * k).round() as u8,
            (t.g() as f32 * k).round() as u8,
            (t.b() as f32 * k).round() as u8,
            0,
        )
    };
    let core_peak = match mode {
        Mode::Light => 0.44 * (0.35 + 0.65 * s),
        Mode::Dark => 0.62 * (0.40 + 0.60 * s),
    };
    paint_radial_ellipse(
        painter,
        core_center,
        core_rx,
        core_ry,
        &[
            (0.00, add_white(core_peak)),
            (0.36, add_tint(core_peak * 0.72)),
            (0.66, add_tint(core_peak * 0.28)),
            (0.86, add_tint(core_peak * 0.08)),
            (1.00, Color32::from_rgba_premultiplied(0, 0, 0, 0)),
        ],
    );
}

fn paint_radial_ellipse(
    painter: &egui::Painter, center: Pos2, rx: f32, ry: f32, stops: &[(f32, Color32)],
) {
    if rx <= 0.5 || ry <= 0.5 || stops.len() < 2 {
        return;
    }
    const SEGS: usize = 48;
    const RINGS: usize = 12;
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t.clamp(0.0, 1.0);
    let sample_stop = |t: f32| -> Color32 {
        let t = t.clamp(0.0, 1.0);
        for w in stops.windows(2) {
            let (t0, c0) = w[0];
            let (t1, c1) = w[1];
            if t <= t1 {
                let u = if (t1 - t0).abs() > 1e-5 {
                    ((t - t0) / (t1 - t0)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let u = u * u * (3.0 - 2.0 * u);
                return Color32::from_rgba_premultiplied(
                    lerp(c0.r() as f32, c1.r() as f32, u).round() as u8,
                    lerp(c0.g() as f32, c1.g() as f32, u).round() as u8,
                    lerp(c0.b() as f32, c1.b() as f32, u).round() as u8,
                    lerp(c0.a() as f32, c1.a() as f32, u).round() as u8,
                );
            }
        }
        stops.last().unwrap().1
    };

    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(center, sample_stop(0.0));
    for ring in 1..=RINGS {
        let t = ring as f32 / RINGS as f32;
        let col = sample_stop(t);
        for seg in 0..SEGS {
            let angle = (seg as f32 / SEGS as f32) * TAU;
            mesh.colored_vertex(
                pos2(center.x + rx * t * angle.cos(), center.y + ry * t * angle.sin()),
                col,
            );
        }
    }
    for seg in 0..SEGS {
        mesh.add_triangle(0, 1 + seg as u32, 1 + ((seg + 1) % SEGS) as u32);
    }
    for ring in 1..RINGS {
        let base0 = 1 + ((ring - 1) * SEGS) as u32;
        let base1 = 1 + (ring * SEGS) as u32;
        for seg in 0..SEGS {
            let next = (seg + 1) % SEGS;
            let i00 = base0 + seg as u32;
            let i01 = base0 + next as u32;
            let i10 = base1 + seg as u32;
            let i11 = base1 + next as u32;
            mesh.add_triangle(i00, i10, i11);
            mesh.add_triangle(i00, i11, i01);
        }
    }
    painter.add(Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_drop_zone_splits_folders_and_files_cleanly() {
        let r = Rect::from_min_size(pos2(0.0, 100.0), vec2(200.0, 28.0));
        assert_eq!(row_drop_zone(r, 102.0, true), DropZoneHit::Above);
        assert_eq!(row_drop_zone(r, 114.0, true), DropZoneHit::Into);
        assert_eq!(row_drop_zone(r, 126.0, true), DropZoneHit::Below);

        assert_eq!(row_drop_zone(r, 110.0, false), DropZoneHit::Above);
        assert_eq!(row_drop_zone(r, 118.0, false), DropZoneHit::Below);
    }

    #[test]
    fn drag_deadzone_requires_minimum_movement() {
        let o = pos2(100.0, 100.0);
        assert!(!past_drag_deadzone(o, pos2(102.0, 102.0)));
        assert!(past_drag_deadzone(o, pos2(105.0, 100.0)));
    }

    #[test]
    fn dnd_style_deserializes_partial_json_to_defaults() {
        let partial: DndStyle = serde_json::from_str(r#"{"glow":"GlowAndSpotlight"}"#).unwrap();
        assert_eq!(partial.glow, DragGlowStyle::GlowAndSpotlight);
        assert_eq!(partial.preview, DragPreviewStyle::CompactPill);
        assert_eq!(partial.target, DropTargetStyle::AccentRing);
        assert_eq!(partial.origin, OriginSlotStyle::Ghost);
        assert_eq!(partial.cancel, CancelMotion::ReturnFlight);
    }
}
