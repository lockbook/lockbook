//! Production-grade virtualized sticky-folder engine & interactive workbench
//! for `design_lab` — mirrors Lockbook's `workspace_rs::style::sticky`
//! boundary-push physics, scroll-under painting, exclusive hit clipping, and
//! rounded-sheet top-corner nesting while exposing every visual style token.

use egui::{
    Color32, CornerRadius, Id, Mesh, Rect, Response, Sense, Shadow, Shape, Stroke, Ui, pos2, vec2,
};
use workspace_rs::theme::palette_v2::Mode;

use lb_ui::tokens::{ColorSystem, SurfaceGround};

use super::button::ButtonStyle;
use super::file_row::{
    FileStyle, StickyBleed, StickyFolders, StickySeparator, StickyStacking, StickySurface,
};
use super::scroll::{Edge, Extent, ScrollView};

// ---------------------------------------------------------------------------
// 1. Virtualized Sticky Layout Engine (exact boundary-push + scroll-under)
// ---------------------------------------------------------------------------

/// Subpixel epsilon for view-y band overlap checks.
const BAND_EPS: f32 = 0.5;

/// Minimal flat tree entry needed for sticky-header math.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StickyFlatRow {
    pub id: u32,
    pub depth: usize,
    pub is_folder: bool,
}

/// Content-space vertical layout for a flat list supporting variable row
/// heights and optional inter-row gaps (`RowGap`).
#[derive(Clone, Debug)]
pub struct RowGeom {
    tops: Vec<f32>,
    heights: Vec<f32>,
    pub gap: f32,
    pub total: f32,
}

impl RowGeom {
    pub fn uniform_with_gap(n: usize, h: f32, gap: f32) -> Self {
        let mut tops = Vec::with_capacity(n);
        let mut y = 0.0_f32;
        for i in 0..n {
            tops.push(y);
            y += h;
            if i + 1 < n {
                y += gap;
            }
        }
        Self { tops, heights: vec![h; n], gap, total: y }
    }

    pub fn from_heights_with_gap(heights: &[f32], gap: f32) -> Self {
        let mut tops = Vec::with_capacity(heights.len());
        let mut y = 0.0_f32;
        for (i, &h) in heights.iter().enumerate() {
            tops.push(y);
            y += h;
            if i + 1 < heights.len() {
                y += gap;
            }
        }
        Self { tops, heights: heights.to_vec(), gap, total: y }
    }

    pub fn len(&self) -> usize {
        self.tops.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tops.is_empty()
    }

    pub fn top(&self, i: usize) -> f32 {
        self.tops[i]
    }

    pub fn height(&self, i: usize) -> f32 {
        self.heights[i]
    }

    pub fn bottom(&self, i: usize) -> f32 {
        self.tops[i] + self.heights[i]
    }

    /// Last row index with `top <= cy`, or `None` outside `[0, total)`.
    pub fn index_at_y(&self, cy: f32) -> Option<usize> {
        if self.tops.is_empty() || cy < 0.0 || cy >= self.total {
            return None;
        }
        let mut lo = 0usize;
        let mut hi = self.tops.len();
        while lo + 1 < hi {
            let mid = (lo + hi) / 2;
            if self.tops[mid] <= cy {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Some(lo)
    }
}

/// One pinned ancestor header this frame (`vy` and `clip_top` are viewport-relative).
#[derive(Clone, Copy, Debug)]
pub struct Stuck {
    pub index: usize,
    pub row: StickyFlatRow,
    pub h: f32,
    pub vy: f32,
    pub clip_top: f32,
}

impl Stuck {
    pub fn height(self) -> f32 {
        (self.vy + self.h - self.clip_top).max(0.0)
    }

    /// True while held at its pin slot; false while being boundary-pushed upward
    /// by an approaching sibling or shallower row.
    pub fn elevated(self) -> bool {
        self.vy >= self.clip_top - 0.01
    }

    /// Visible viewport-relative y band after clipping under parent stickies.
    pub fn visible_band(self) -> Option<(f32, f32)> {
        let top = self.vy.max(self.clip_top);
        let bot = self.vy + self.h;
        (bot - top >= BAND_EPS).then_some((top, bot))
    }

    pub fn overlaps_row(self, row_vy: f32, row_h: f32) -> bool {
        let Some((top, bot)) = self.visible_band() else {
            return false;
        };
        row_vy < bot - BAND_EPS && row_vy + row_h > top + BAND_EPS
    }
}

pub fn folder_has_flat_child(flat: &[StickyFlatRow], fi: usize) -> bool {
    let d = flat[fi].depth;
    flat.get(fi + 1).is_some_and(|r| r.depth > d)
}

pub fn ancestor_at_depth(flat: &[StickyFlatRow], i: usize, d: usize) -> Option<usize> {
    if flat[i].depth < d {
        return None;
    }
    let mut j = i;
    loop {
        if flat[j].depth == d {
            return Some(j);
        }
        j = j.checked_sub(1)?;
    }
}

/// Minimum live scrolling rows that must remain visible beneath pinned sticky headers.
pub const MIN_SCROLLING_ROWS: usize = 4;

/// Effective maximum sticky slots for a viewport of height `view_h`, honoring both
/// the user's `StickyFolders` cap and the invariant that at least
/// [`MIN_SCROLLING_ROWS`] scrolling rows stay unobstructed beneath the stack.
pub fn viewport_sticky_cap(mode: StickyFolders, view_h: f32, row_stride: f32) -> usize {
    let style_cap = match mode.max_slots() {
        Some(0) => return 0,
        Some(n) => n,
        None => usize::MAX,
    };
    if row_stride <= 0.5 || !view_h.is_finite() {
        return style_cap;
    }
    let visible_rows = ((view_h + 0.5) / row_stride).floor().max(0.0) as usize;
    let viewport_budget = visible_rows.saturating_sub(MIN_SCROLLING_ROWS);
    style_cap.min(viewport_budget)
}

/// Compute the sticky ancestor stack at scroll `offset` inside a viewport of
/// height `view_h`.
///
/// Folders pin continuously when `natural == prev_bottom`, hold across all
/// descendants, then boundary-push cleanly under their parent as the next
/// shallower row arrives. Collapsed or childless folders never pin, and the
/// stack backs off automatically if `view_h` is too short to keep
/// [`MIN_SCROLLING_ROWS`] scrolling rows visible.
pub fn sticky_layout(
    flat: &[StickyFlatRow], geom: &RowGeom, offset: f32, view_h: f32, mode: StickyFolders,
) -> Vec<Stuck> {
    if flat.is_empty() || mode == StickyFolders::Off {
        return Vec::new();
    }
    debug_assert_eq!(flat.len(), geom.len());
    let stride = geom.height(0) + geom.gap;
    let max_slots = viewport_sticky_cap(mode, view_h, stride);
    if max_slots == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut prev_bottom = 0.0_f32;

    for slot in 0..max_slots {
        let probe_cy = offset + prev_bottom;
        let Some(probe) = geom.index_at_y(probe_cy) else {
            break;
        };
        if flat[probe].depth < slot {
            break;
        }
        let Some(fi) = ancestor_at_depth(flat, probe, slot) else {
            break;
        };
        if !flat[fi].is_folder || !folder_has_flat_child(flat, fi) {
            break;
        }
        let h = geom.height(fi);
        let natural = geom.top(fi) - offset;
        if natural > prev_bottom - 0.01 {
            break; // Still in-flow; continuous handoff at natural == prev_bottom
        }
        let boundary = flat[fi + 1..]
            .iter()
            .position(|r| r.depth <= slot)
            .map(|k| geom.top(fi + 1 + k) - offset)
            .unwrap_or(f32::INFINITY);
        let vy = natural.max(prev_bottom).min(boundary - h);
        let stuck = Stuck { index: fi, row: flat[fi], h, vy, clip_top: prev_bottom };
        if stuck.height() <= 0.0 {
            break;
        }
        out.push(stuck);
        prev_bottom = prev_bottom.max(vy + h);
    }
    out
}

/// Flat indices to paint in-flow. Stickied folders paint in the sticky pass.
/// Rows scrolling underneath elevated stickies still paint (scroll-under &
/// frosted translucency), while rows behind a boundary-pushed sticky are
/// skipped so they never double-paint.
pub fn painted_inflow(
    flat: &[StickyFlatRow], geom: &RowGeom, sticky: &[Stuck], offset: f32, view_h: f32,
) -> Vec<usize> {
    if flat.is_empty() {
        return Vec::new();
    }
    let view_bot = offset + view_h;
    // Binary-search first potentially visible row so cost scales with viewport, not vault size.
    let start = geom.index_at_y(offset.max(0.0)).unwrap_or(0);
    let mut out = Vec::new();
    for (i, row) in flat.iter().enumerate().skip(start) {
        let y = geom.top(i);
        if y > view_bot {
            break;
        }
        let h = geom.height(i);
        if y + h < offset {
            continue;
        }
        if sticky.iter().any(|s| s.row.id == row.id) {
            continue;
        }
        let row_vy = y - offset;
        if sticky
            .iter()
            .any(|s| !s.elevated() && s.overlaps_row(row_vy, h))
        {
            continue;
        }
        out.push(i);
    }
    out
}

/// Configuration for [`paint_sticky_viewport`].
#[derive(Clone, Copy, Debug)]
pub struct StickyViewportOpts {
    pub height: f32,
    /// Fixed room below the last row, for sheets sized to their rows.
    pub bottom_pad: f32,
    /// Add the scroll style's tail room below the last row as well: for
    /// full-height trees, where the last row should lift clear of the edge.
    pub tail_room: bool,
    pub content_h_pad: f32,
    /// Top corner radius for flush rounded sheet plates (`0` in full-height sidebars).
    pub plate_top_radius: u8,
    pub ground: SurfaceGround,
    pub ground_fill: Color32,
    /// One-shot programmatic scroll jump (e.g. scrub presets).
    pub scroll_to_offset: Option<f32>,
}

/// Geometry & interaction context passed to the row paint closure for every row.
#[derive(Clone, Copy, Debug)]
pub struct StickyRowCtx {
    pub index: usize,
    pub row: StickyFlatRow,
    pub paint_rect: Rect,
    pub hit_rect: Rect,
    /// Extra horizontal inset inside full-bleed sticky plates so icons/text
    /// stay aligned with inset in-flow rows.
    pub content_inset: f32,
    pub corner_override: Option<CornerRadius>,
    pub is_sticky: bool,
    pub elevated: bool,
}

/// Telemetry returned by [`paint_sticky_viewport`].
pub struct StickyViewportOutput {
    pub offset: f32,
    pub stuck_count: usize,
    pub pushing: bool,
    pub bg_resp: Response,
    pub viewport_rect: Rect,
}

/// Resolve the plate fill color for an elevated sticky header given `StickySurface`
/// and the surrounding tree ground.
pub fn resolve_sticky_plate_fill(
    cs: &ColorSystem, surface: StickySurface, ground: SurfaceGround, ground_fill: Color32,
) -> Color32 {
    let base = match surface {
        StickySurface::MatchGround => ground_fill,
        StickySurface::Elevated => match (cs.mode, ground) {
            (Mode::Light, SurfaceGround::Chrome) => cs.neutral.canvas,
            (Mode::Dark, SurfaceGround::Chrome) => cs.neutral.fill,
            (_, SurfaceGround::Canvas) => cs.neutral.subtle,
            (_, SurfaceGround::Elevated) => ground_fill,
            (_, SurfaceGround::Tinted) => cs.accent().tint_bg,
        },
        StickySurface::Frosted => match (cs.mode, ground) {
            (Mode::Light, SurfaceGround::Chrome) => cs.neutral.subtle,
            (Mode::Dark, SurfaceGround::Chrome) => cs.neutral.subtle,
            (_, SurfaceGround::Canvas) => cs.neutral.canvas,
            (_, SurfaceGround::Elevated) => ground_fill,
            (_, SurfaceGround::Tinted) => cs.accent().tint_bg,
        },
    };
    if surface == StickySurface::Frosted {
        Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 224)
    } else {
        base
    }
}

fn sticky_shadow_ink(cs: &ColorSystem, alpha_scale: f32) -> Color32 {
    let base_a = match cs.mode {
        Mode::Light => 28.0,
        Mode::Dark => 115.0,
    };
    Color32::from_rgba_unmultiplied(0, 0, 0, (base_a * alpha_scale).round().clamp(0.0, 255.0) as u8)
}

fn paint_vertical_fade(painter: &egui::Painter, rect: Rect, top_col: Color32, bot_col: Color32) {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top_col);
    mesh.colored_vertex(rect.right_top(), top_col);
    mesh.colored_vertex(rect.left_bottom(), bot_col);
    mesh.colored_vertex(rect.right_bottom(), bot_col);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    painter.add(Shape::mesh(mesh));
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_sticky_edge_cue(
    ui: &Ui, cs: &ColorSystem, sep: StickySeparator, plate_rect: Rect, plate_corners: CornerRadius,
    plate_fill: Color32, view_clip: Rect, soft_layer: bool,
) {
    let bottom_y = plate_rect.bottom();
    let alpha_scale = if soft_layer { 0.55 } else { 1.0 };

    match sep {
        StickySeparator::Hairline => {
            let col = if soft_layer {
                cs.neutral.border_subtle.gamma_multiply(0.75)
            } else {
                cs.neutral.border_subtle
            };
            ui.painter().with_clip_rect(view_clip).hline(
                plate_rect.left()..=plate_rect.right(),
                bottom_y - 0.5,
                Stroke::new(1.0, col),
            );
        }
        StickySeparator::ContactShadow => {
            // Two-layer physical contact shadow: tight ambient crease right at the
            // plate edge + soft diffused drop shadow so same-ground white plates in
            // Light mode float cleanly without needing a gray fill or harsh border.
            let below_clip = Rect::from_min_max(
                pos2(plate_rect.left(), bottom_y),
                pos2(plate_rect.right(), (bottom_y + 20.0).min(view_clip.max.y)),
            )
            .intersect(view_clip);
            if below_clip.height() > 0.5 {
                let p = ui.painter().with_clip_rect(below_clip);
                let (crease_a, drop_a): (f32, f32) = match cs.mode {
                    Mode::Light => (22.0 * alpha_scale, 30.0 * alpha_scale),
                    Mode::Dark => (70.0 * alpha_scale, 115.0 * alpha_scale),
                };
                let crease = Shadow {
                    offset: [0, 1],
                    blur: if soft_layer { 2 } else { 3 },
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(
                        0,
                        0,
                        0,
                        crease_a.round().clamp(0.0, 255.0) as u8,
                    ),
                };
                let drop = Shadow {
                    offset: [0, if soft_layer { 2 } else { 3 }],
                    blur: if soft_layer { 8 } else { 12 },
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(
                        0,
                        0,
                        0,
                        drop_a.round().clamp(0.0, 255.0) as u8,
                    ),
                };
                p.add(drop.as_shape(plate_rect, plate_corners));
                p.add(crease.as_shape(plate_rect, plate_corners));
            }
        }
        StickySeparator::ShadowAndRule => {
            let shadow = Shadow {
                offset: [0, 2],
                blur: if soft_layer { 6 } else { 9 },
                spread: 0,
                color: sticky_shadow_ink(cs, alpha_scale * 0.78),
            };
            let below_clip = Rect::from_min_max(
                pos2(plate_rect.left(), bottom_y),
                pos2(plate_rect.right(), (bottom_y + 14.0).min(view_clip.max.y)),
            )
            .intersect(view_clip);
            if below_clip.height() > 0.5 {
                ui.painter()
                    .with_clip_rect(below_clip)
                    .add(shadow.as_shape(plate_rect, plate_corners));
            }
            let rule_col = if soft_layer {
                cs.neutral.border_subtle.gamma_multiply(0.7)
            } else {
                cs.neutral.border_subtle
            };
            ui.painter().with_clip_rect(view_clip).hline(
                plate_rect.left()..=plate_rect.right(),
                bottom_y - 0.5,
                Stroke::new(1.0, rule_col),
            );
        }
        StickySeparator::ScrollFade => {
            if soft_layer {
                ui.painter().with_clip_rect(view_clip).hline(
                    plate_rect.left()..=plate_rect.right(),
                    bottom_y - 0.5,
                    Stroke::new(1.0, cs.neutral.border_subtle.gamma_multiply(0.55)),
                );
            } else {
                let fade_h = 12.0;
                let fade_rect = Rect::from_min_max(
                    pos2(plate_rect.left(), bottom_y),
                    pos2(plate_rect.right(), (bottom_y + fade_h).min(view_clip.max.y)),
                )
                .intersect(view_clip);
                if fade_rect.height() > 0.5 {
                    let top_a = match cs.mode {
                        Mode::Light => 185,
                        Mode::Dark => 205,
                    };
                    let top_col = Color32::from_rgba_unmultiplied(
                        plate_fill.r(),
                        plate_fill.g(),
                        plate_fill.b(),
                        top_a,
                    );
                    let bot_col = Color32::from_rgba_unmultiplied(
                        plate_fill.r(),
                        plate_fill.g(),
                        plate_fill.b(),
                        0,
                    );
                    let p = ui.painter().with_clip_rect(view_clip);
                    paint_vertical_fade(&p, fade_rect, top_col, bot_col);
                }
            }
        }
    }
}

/// Render a virtualized scrollable tree viewport with true boundary-push sticky
/// folder headers, exclusive `pin_hit_floor` hit clipping, and live `FileStyle`
/// sticky tokens.
#[allow(clippy::too_many_arguments)]
pub fn paint_sticky_viewport(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: FileStyle,
    scroll_salt: impl std::hash::Hash + std::fmt::Debug, width: f32, flat: &[StickyFlatRow],
    geom: &RowGeom, opts: StickyViewportOpts, paint_row: impl FnMut(&mut Ui, StickyRowCtx),
) -> StickyViewportOutput {
    paint_sticky_viewport_kb(ui, cs, btn_style, file_style, scroll_salt, width, flat, geom, opts, true, paint_row)
}

#[allow(clippy::too_many_arguments)]
pub fn paint_sticky_viewport_kb(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: FileStyle,
    scroll_salt: impl std::hash::Hash + std::fmt::Debug, width: f32, flat: &[StickyFlatRow],
    geom: &RowGeom, opts: StickyViewportOpts, keyboard_nav: bool,
    mut paint_row: impl FnMut(&mut Ui, StickyRowCtx),
) -> StickyViewportOutput {
    // The pinned plates draw their own cue at the top edge, so the view adds
    // none there.
    let area = ScrollView::vertical(cs, btn_style.elements, ui.make_persistent_id(scroll_salt))
        .extent(Extent::Fixed(opts.height))
        .cross(width)
        .ground(opts.ground_fill)
        .edges(Edge::Bare, Edge::Open)
        .tail(opts.tail_room)
        .row(file_style.density.single_height())
        .scroll_to(opts.scroll_to_offset)
        .keyboard_nav(keyboard_nav);

    let mut out_offset = 0.0_f32;
    let mut out_stuck_count = 0usize;
    let mut out_pushing = false;
    let mut out_bg: Option<Response> = None;
    let mut out_view_rect = Rect::NOTHING;

    let scroll_out = area.show(ui, |ui, port| {
        let viewport = port.viewport();
        let content_min = ui.max_rect().min;
        let view_screen = port.view;
        let view_clip = view_screen.intersect(ui.clip_rect());
        ui.set_clip_rect(view_clip);
        out_view_rect = view_screen;

        let content_h = (geom.total + opts.bottom_pad.max(0.0)).max(view_screen.height());
        let full_w = width.max(1.0);
        let pad = opts.content_h_pad.max(0.0);
        let inner_w = (full_w - 2.0 * pad).max(1.0);
        let inner_left = view_screen.left() + pad;

        let (_, bg_resp) = ui.allocate_exact_size(vec2(full_w, content_h), Sense::click());
        out_bg = Some(bg_resp);

        let offset = viewport.min.y.max(0.0);
        out_offset = offset;

        let sticky =
            sticky_layout(flat, geom, offset, viewport.height(), file_style.sticky_folders);
        out_stuck_count = sticky.len();
        out_pushing = sticky.iter().any(|s| !s.elevated());

        // Exclusive hit floor below the deepest elevated sticky header
        let pin_hit_floor = sticky
            .iter()
            .filter(|s| s.elevated())
            .map(|s| view_screen.top() + s.vy + s.h)
            .fold(None, |acc: Option<f32>, y| Some(acc.map_or(y, |a| a.max(y))));

        let elev_fill =
            resolve_sticky_plate_fill(cs, file_style.sticky_surface, opts.ground, opts.ground_fill);
        // When the sticky surface is opaque (`MatchGround` / `Elevated`), clip in-flow rows
        // cleanly below `pin_hit_floor` so scrolled-under rows can never bleed through even
        // if an ancestor reduces `ui.opacity()`. `Frosted` intentionally lets rows scroll under.
        let opaque_inflow_floor = if elev_fill.a() == 255 { pin_hit_floor } else { None };

        // 1. Paint in-flow rows (clipped below opaque sticky headers; scroll-under for Frosted)
        let prev_inflow_clip = ui.clip_rect();
        if let Some(floor) = opaque_inflow_floor {
            let mut clipped = prev_inflow_clip;
            clipped.min.y = clipped.min.y.max(floor);
            ui.set_clip_rect(clipped);
        }
        for i in painted_inflow(flat, geom, &sticky, offset, viewport.height()) {
            let top = content_min.y + geom.top(i);
            let h = geom.height(i);
            if let Some(floor) = opaque_inflow_floor {
                if top + h <= floor {
                    continue;
                }
            }
            let paint_rect = Rect::from_min_size(pos2(inner_left, top), vec2(inner_w, h));
            let mut hit_rect = paint_rect.intersect(view_clip);
            if let Some(floor) = pin_hit_floor {
                if hit_rect.min.y < floor {
                    hit_rect.min.y = floor;
                }
            }
            paint_row(
                ui,
                StickyRowCtx {
                    index: i,
                    row: flat[i],
                    paint_rect,
                    hit_rect,
                    content_inset: 0.0,
                    corner_override: None,
                    is_sticky: false,
                    elevated: false,
                },
            );
        }
        ui.set_clip_rect(prev_inflow_clip);

        // 2. Paint sticky ancestor headers bottom-to-top (deepest first, root topmost)
        //    so shallower layers cast layered shadows cleanly onto deeper layers.
        let last_elevated = sticky.iter().rposition(|s| s.elevated());
        let inset_r = btn_style
            .elements
            .corner
            .control_radius(file_style.density.single_height().min(32.0))
            .round()
            .clamp(0.0, 255.0) as u8;

        for (s_idx, s) in sticky.iter().enumerate().rev() {
            let top = view_screen.top() + s.vy;
            let clip = Rect::from_min_max(
                pos2(view_screen.left(), view_screen.top() + s.clip_top),
                pos2(view_screen.right(), top + s.h),
            )
            .intersect(view_clip);
            if clip.height() < 0.5 {
                continue;
            }
            let elevated = s.elevated();
            let full_bleed = file_style.sticky_bleed == StickyBleed::FullBleed;
            let at_plate_top = opts.plate_top_radius > 0 && s.clip_top <= 0.5;
            let is_bottom_elevated = last_elevated == Some(s_idx);

            let (plate_rect, plate_corners, content_inset, row_corners) = if full_bleed {
                let r = Rect::from_min_size(pos2(view_screen.left(), top), vec2(full_w, s.h));
                let c = if at_plate_top {
                    CornerRadius {
                        nw: opts.plate_top_radius,
                        ne: opts.plate_top_radius,
                        sw: 0,
                        se: 0,
                    }
                } else {
                    CornerRadius::ZERO
                };
                (r, c, pad, Some(c))
            } else {
                // Inset sticky plate aligns with in-flow rows; mask side gutters with ground_fill
                if pad > 0.5 {
                    let gutter_mask =
                        Rect::from_min_size(pos2(view_screen.left(), top), vec2(full_w, s.h));
                    let mask_c = if at_plate_top {
                        CornerRadius {
                            nw: opts.plate_top_radius,
                            ne: opts.plate_top_radius,
                            sw: 0,
                            se: 0,
                        }
                    } else {
                        CornerRadius::ZERO
                    };
                    ui.painter().with_clip_rect(clip).rect_filled(
                        gutter_mask,
                        mask_c,
                        opts.ground_fill,
                    );
                }
                let r = Rect::from_min_size(pos2(inner_left, top), vec2(inner_w, s.h));
                let join_top = s_idx > 0 && file_style.sticky_stacking == StickyStacking::Unified;
                let join_bot =
                    !is_bottom_elevated && file_style.sticky_stacking == StickyStacking::Unified;
                let c = CornerRadius {
                    nw: if join_top { 0 } else { inset_r },
                    ne: if join_top { 0 } else { inset_r },
                    sw: if join_bot { 0 } else { inset_r },
                    se: if join_bot { 0 } else { inset_r },
                };
                (r, c, 0.0, Some(c))
            };

            // Paint plate surface fill (opaque ground while pushing; styled surface while elevated)
            let plate_fill = if elevated { elev_fill } else { opts.ground_fill };
            ui.painter()
                .with_clip_rect(clip)
                .rect_filled(plate_rect, plate_corners, plate_fill);

            // Paint the row content clipped to its visible sticky band
            let hit = plate_rect.intersect(clip);
            let prev_clip = ui.clip_rect();
            ui.set_clip_rect(clip.intersect(prev_clip));
            paint_row(
                ui,
                StickyRowCtx {
                    index: s.index,
                    row: s.row,
                    paint_rect: plate_rect,
                    hit_rect: hit,
                    content_inset,
                    corner_override: row_corners,
                    is_sticky: true,
                    elevated,
                },
            );
            ui.set_clip_rect(prev_clip);

            // Paint separator cue (hairline / contact shadow / rule+shadow / scroll fade)
            if elevated {
                match file_style.sticky_stacking {
                    StickyStacking::Unified => {
                        if is_bottom_elevated {
                            paint_sticky_edge_cue(
                                ui,
                                cs,
                                file_style.sticky_separator,
                                plate_rect,
                                plate_corners,
                                plate_fill,
                                view_clip,
                                false,
                            );
                        }
                    }
                    StickyStacking::Layered => {
                        paint_sticky_edge_cue(
                            ui,
                            cs,
                            file_style.sticky_separator,
                            plate_rect,
                            plate_corners,
                            plate_fill,
                            view_clip,
                            !is_bottom_elevated,
                        );
                    }
                }
            }
        }
    });

    StickyViewportOutput {
        offset: scroll_out.offset.max(out_offset),
        stuck_count: out_stuck_count,
        pushing: out_pushing,
        bg_resp: out_bg.unwrap_or_else(|| {
            ui.interact(Rect::NOTHING, Id::unique("sticky_bg_fb"), Sense::hover())
        }),
        viewport_rect: out_view_rect,
    }
}

// ---------------------------------------------------------------------------
// 4. Unit Tests (Boundary-Push, Scroll-Under, Depth Cap, Row Gaps)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(id: u32, depth: usize) -> StickyFlatRow {
        StickyFlatRow { id, depth, is_folder: true }
    }
    fn doc(id: u32, depth: usize) -> StickyFlatRow {
        StickyFlatRow { id, depth, is_folder: false }
    }

    #[test]
    fn collapsed_folder_never_sticks() {
        let flat = vec![folder(1, 0), folder(2, 0), doc(3, 0)];
        let geom = RowGeom::uniform_with_gap(flat.len(), 28.0, 0.0);
        for step in 0..20 {
            let off = step as f32 * 4.0;
            assert!(
                sticky_layout(&flat, &geom, off, 300.0, StickyFolders::Unlimited).is_empty(),
                "collapsed folder stuck at off={off}"
            );
        }
    }

    #[test]
    fn continuous_handoff_and_boundary_push_physics() {
        // Folder 1 (0) -> Doc 10 (1) -> Folder 2 (1) -> Docs 3, 4 (2) -> Sibling Folder 5 (0) -> Doc 6 (1)
        let flat = vec![
            folder(1, 0),
            doc(10, 1),
            folder(2, 1),
            doc(3, 2),
            doc(4, 2),
            folder(5, 0),
            doc(6, 1),
        ];
        let h = 28.0;
        let geom = RowGeom::uniform_with_gap(flat.len(), h, 0.0);
        let vh = 280.0; // 10 rows tall

        // At offset 0 nothing is stuck yet
        assert!(sticky_layout(&flat, &geom, 0.0, vh, StickyFolders::Max3).is_empty());

        // Past row 0 (still in Doc 10 before Folder 2 reaches slot 1) -> only Folder 1 pins at vy = 0
        let s1 = sticky_layout(&flat, &geom, 10.0, vh, StickyFolders::Max3);
        assert_eq!(s1.iter().map(|s| s.row.id).collect::<Vec<_>>(), vec![1]);
        assert!(s1[0].elevated());
        assert!((s1[0].vy - 0.0).abs() < 0.01);

        // Past Folder 2 reaching slot 1 (y = 2*h = 56, slot 1 = h = 28 -> off > 28) -> [1, 2] elevated
        let s2 = sticky_layout(&flat, &geom, h + 10.0, vh, StickyFolders::Max3);
        assert_eq!(s2.iter().map(|s| s.row.id).collect::<Vec<_>>(), vec![1, 2]);
        assert!(s2.iter().all(|s| s.elevated()));

        // Approaching sibling 5 at y = 5*h = 140: at off = 98, boundary = 42,
        // Folder 2 wants vy = min(28, 42 - 28) = 14 -> pushed up, not elevated!
        let push_off = 98.0;
        let sp = sticky_layout(&flat, &geom, push_off, vh, StickyFolders::Max3);
        assert_eq!(sp.iter().map(|s| s.row.id).collect::<Vec<_>>(), vec![1, 2]);
        assert!(sp[0].elevated());
        assert!(!sp[1].elevated(), "Folder 2 must release elevation while boundary-pushed");
        assert!((sp[1].vy - 14.0).abs() < 0.01);

        // No in-flow row may overlap a boundary-pushed sticky
        let inflow = painted_inflow(&flat, &geom, &sp, push_off, vh);
        for i in inflow {
            let rvy = geom.top(i) - push_off;
            assert!(
                !sp[1].overlaps_row(rvy, geom.height(i)),
                "inflow row {i} overlapped pushed sticky"
            );
        }
    }

    #[test]
    fn depth_cap_max3_vs_unlimited_and_off() {
        let flat = vec![
            folder(1, 0),
            folder(2, 1),
            folder(3, 2),
            folder(4, 3),
            doc(5, 4),
            doc(6, 4),
            doc(7, 4),
            doc(8, 4),
        ];
        let h = 28.0;
        let geom = RowGeom::uniform_with_gap(flat.len(), h, 0.0);
        let off = 20.0;
        let vh = h * 10.0; // 10 rows -> budget = 6

        assert!(sticky_layout(&flat, &geom, off, vh, StickyFolders::Off).is_empty());

        let capped = sticky_layout(&flat, &geom, off, vh, StickyFolders::Max3);
        assert_eq!(capped.iter().map(|s| s.row.id).collect::<Vec<_>>(), vec![1, 2, 3]);

        let unlim = sticky_layout(&flat, &geom, off, vh, StickyFolders::Unlimited);
        assert_eq!(unlim.iter().map(|s| s.row.id).collect::<Vec<_>>(), vec![1, 2, 3, 4]);
    }

    #[test]
    fn viewport_budget_preserves_minimum_scrolling_rows() {
        let flat = vec![
            folder(1, 0),
            folder(2, 1),
            folder(3, 2),
            folder(4, 3),
            doc(5, 4),
            doc(6, 4),
            doc(7, 4),
            doc(8, 4),
        ];
        let h = 28.0;
        let geom = RowGeom::uniform_with_gap(flat.len(), h, 0.0);
        let off = 20.0;

        // 7-row floor -> 3 pinned (4 scrolling rows remain)
        assert_eq!(sticky_layout(&flat, &geom, off, h * 7.0, StickyFolders::Max3).len(), 3);
        // 6-row resized pane -> backs off to 2 pinned (4 scrolling rows remain)
        assert_eq!(sticky_layout(&flat, &geom, off, h * 6.0, StickyFolders::Max3).len(), 2);
        // 5-row resized pane -> backs off to 1 pinned (4 scrolling rows remain)
        assert_eq!(sticky_layout(&flat, &geom, off, h * 5.0, StickyFolders::Max3).len(), 1);
        // 4-row tiny pane -> unpins completely so all 4 rows stay scrollable
        assert!(sticky_layout(&flat, &geom, off, h * 4.0, StickyFolders::Max3).is_empty());
    }

    #[test]
    fn row_gap_preserves_exact_handoff_and_zero_overlap() {
        let flat = vec![folder(1, 0), doc(2, 1), doc(3, 1), folder(4, 0), doc(5, 1)];
        let h = 28.0;
        let gap = 4.0;
        let geom = RowGeom::uniform_with_gap(flat.len(), h, gap);
        assert!((geom.top(3) - (h + gap) * 3.0).abs() < 0.01);

        // Scan across entire scroll range and verify no pushed sticky overlaps in-flow
        let vh = (h + gap) * 7.0;
        for step in 0..60 {
            let off = step as f32 * 2.5;
            let st = sticky_layout(&flat, &geom, off, vh, StickyFolders::Max3);
            let inf = painted_inflow(&flat, &geom, &st, off, vh);
            for s in st.iter().filter(|s| !s.elevated()) {
                for &i in &inf {
                    assert!(
                        !s.overlaps_row(geom.top(i) - off, geom.height(i)),
                        "overlap at off={off} row={i}"
                    );
                }
            }
        }
    }

    #[test]
    fn opaque_sticky_clips_inflow_below_header_floor_while_frosted_scrolls_under() {
        use super::super::button::ButtonStyle;
        use lb_ui::tokens::ThemeSeed;

        let flat = vec![
            folder(1, 0),
            doc(2, 1),
            doc(3, 1),
            doc(4, 1),
            doc(5, 1),
            doc(6, 1),
            doc(7, 1),
            doc(8, 1),
            doc(9, 1),
        ];
        let h = 28.0;
        let geom = RowGeom::uniform_with_gap(flat.len(), h, 0.0);
        let cs = ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Dark);
        let btn = ButtonStyle::default();
        let ground_fill = cs.neutral.subtle;

        let run_pass = |surface: StickySurface| -> (Vec<(usize, f32)>, f32) {
            let ctx = egui::Context::default();
            let file_style = FileStyle {
                sticky_folders: StickyFolders::Max3,
                sticky_surface: surface,
                ..Default::default()
            };
            let mut inflow_clips = Vec::new();
            let mut view_top = 0.0;
            let mut full = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(260.0, 240.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::Area::new(Id::unique(("sticky_clip_test", surface as u8)))
                        .fixed_pos(pos2(0.0, 0.0))
                        .show(ctx, |ui| {
                            ui.set_width(240.0);
                            let out = paint_sticky_viewport_kb(
                                ui,
                                &cs,
                                btn,
                                file_style,
                                ("sticky_clip_scroll", surface as u8),
                                240.0,
                                &flat,
                                &geom,
                                StickyViewportOpts {
                                    height: h * 6.0,
                                    bottom_pad: 0.0,
                                    tail_room: false,
                                    content_h_pad: 8.0,
                                    plate_top_radius: 0,
                                    ground: SurfaceGround::Chrome,
                                    ground_fill,
                                    scroll_to_offset: Some(h * 1.5),
                                },
                                false,
                                |ui, rctx| {
                                    if !rctx.is_sticky {
                                        inflow_clips.push((rctx.index, ui.clip_rect().min.y));
                                    }
                                },
                            );
                            view_top = out.viewport_rect.top();
                        });
                },
            );
            full.textures_delta.clear();
            (inflow_clips, view_top)
        };

        // Opaque MatchGround: row 1 (fully under sticky folder 0 at off=1.5*h) is skipped,
        // and all painted in-flow rows have their clip_rect clipped at >= view_top + h.
        let (opaque_clips, opaque_top) = run_pass(StickySurface::MatchGround);
        assert!(
            !opaque_clips.iter().any(|(idx, _)| *idx == 1),
            "fully covered in-flow row 1 should be skipped under opaque sticky header"
        );
        assert!(!opaque_clips.is_empty());
        for (idx, clip_min_y) in opaque_clips {
            assert!(
                clip_min_y >= opaque_top + h - 0.5,
                "in-flow row {idx} clip_min_y={clip_min_y} must be >= sticky floor {}",
                opaque_top + h
            );
        }

        // Frosted: intentionally translucent, so row 1 still paints behind the sticky header.
        let (frosted_clips, frosted_top) = run_pass(StickySurface::Frosted);
        assert!(
            frosted_clips.iter().any(|(idx, _)| *idx == 1),
            "Frosted sticky surface must keep scroll-under row 1 painted"
        );
        assert!(frosted_clips.iter().all(|(_, y)| *y <= frosted_top + 0.5));
    }
}
