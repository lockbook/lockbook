//! Egui scroll viewport host backed directly by `lb_ui::containers::scroll`.
//!
//! Retains `lb_ui::containers::scroll::State` + previous-frame `scroll::Layout`
//! in `egui::Context` temp data keyed by `egui::Id`, running strict 3-phase
//! `handle_input` → child layout → `paint_chrome` for vertical scroll viewports
//! (plus a compact horizontal scroll path for wide mono dumps).

use egui::{
    Align, Color32, Id, Key, Layout, Mesh, Modifiers, Painter, Rect, Sense, Shape, Ui, UiBuilder,
    pos2, vec2,
};
use lb_ui::containers::scroll as lb_scroll;
use lb_ui::core::PaintCtx;
use lb_ui::tokens::{ColorSystem, SurfaceGround};

use super::ui_host;

const DEFAULT_ROW: f32 = 28.0;
const PAGE_OVERLAP: f32 = 40.0;

/// Tail room past the last vertical content row (3 rows, capped so the last row
/// always stays in view).
pub fn tail_room_pts(view_len: f32, row: f32) -> f32 {
    (row * 3.0).min((view_len - row).max(0.0))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScrollAxis {
    Vertical,
    Horizontal,
}

/// What a view's edge sits against, deciding whether an open-edge fade paints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Open,
    ChromeRuled,
    Bare,
}

/// How long the view is along its scroll axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Extent {
    Fill,
    Fixed(f32),
    UpTo(f32),
}

#[derive(Clone, Copy, Default)]
struct RetainedScroll {
    state: lb_scroll::State,
    layout: Option<lb_scroll::Layout>,
    content_len: f32,
    measured: bool,
    pending_reveal: Option<(f32, f32)>,
}

/// Handed to a view's content while it lays out.
pub struct ScrollPort {
    axis: ScrollAxis,
    origin: f32,
    pending: Option<(f32, f32)>,
    /// The view's rect on screen.
    pub view: Rect,
    /// Points of content scrolled past the start edge.
    pub offset: f32,
}

impl ScrollPort {
    /// The visible part of the content, in content-local coordinates.
    pub fn viewport(&self) -> Rect {
        match self.axis {
            ScrollAxis::Vertical => Rect::from_min_size(
                pos2(0.0, self.offset),
                vec2(self.view.width(), self.view.height()),
            ),
            ScrollAxis::Horizontal => Rect::from_min_size(
                pos2(self.offset, 0.0),
                vec2(self.view.width(), self.view.height()),
            ),
        }
    }

    /// Bring a rect laid out this frame into view on the next frame.
    pub fn reveal(&mut self, rect: Rect) {
        let range = match self.axis {
            ScrollAxis::Vertical => (rect.top() - self.origin, rect.bottom() - self.origin),
            ScrollAxis::Horizontal => (rect.left() - self.origin, rect.right() - self.origin),
        };
        self.pending = Some(range);
    }
}

pub struct ScrollOutput<R> {
    pub inner: R,
    #[allow(dead_code)]
    pub view: Rect,
    #[allow(dead_code)]
    pub offset: f32,
    #[allow(dead_code)]
    pub limit: f32,
    #[allow(dead_code)]
    pub content_len: f32,
}

pub struct ScrollView<'a> {
    cs: &'a ColorSystem,
    id: Id,
    axis: ScrollAxis,
    extent: Extent,
    cross: Option<f32>,
    ground: Color32,
    start: Edge,
    end: Edge,
    tail: Option<bool>,
    row: f32,
    forced_offset: Option<f32>,
    content_hint: Option<f32>,
    reveal: Option<(f32, f32)>,
    keyboard_nav: bool,
}

impl<'a> ScrollView<'a> {
    pub fn vertical(cs: &'a ColorSystem, id: Id) -> Self {
        Self::new(cs, id, ScrollAxis::Vertical)
    }

    pub fn horizontal(cs: &'a ColorSystem, id: Id) -> Self {
        Self::new(cs, id, ScrollAxis::Horizontal)
    }

    fn new(cs: &'a ColorSystem, id: Id, axis: ScrollAxis) -> Self {
        Self {
            cs,
            id,
            axis,
            extent: Extent::Fill,
            cross: None,
            ground: cs.neutral.canvas,
            start: Edge::Open,
            end: Edge::Open,
            tail: None,
            row: DEFAULT_ROW,
            forced_offset: None,
            content_hint: None,
            reveal: None,
            keyboard_nav: true,
        }
    }

    pub fn keyboard_nav(mut self, enabled: bool) -> Self {
        self.keyboard_nav = enabled;
        self
    }

    pub fn extent(mut self, extent: Extent) -> Self {
        self.extent = extent;
        self
    }

    pub fn cross(mut self, cross: f32) -> Self {
        self.cross = Some(cross);
        self
    }

    pub fn ground(mut self, ground: Color32) -> Self {
        self.ground = ground;
        self
    }

    pub fn edges(mut self, start: Edge, end: Edge) -> Self {
        self.start = start;
        self.end = end;
        self
    }

    pub fn tail(mut self, tail: bool) -> Self {
        self.tail = Some(tail);
        self
    }

    pub fn row(mut self, len: f32) -> Self {
        self.row = len.max(1.0);
        self
    }

    pub fn scroll_to(mut self, offset: Option<f32>) -> Self {
        self.forced_offset = offset;
        self
    }

    pub fn content_hint(mut self, len: f32) -> Self {
        self.content_hint = Some(len);
        self
    }

    pub fn reveal(mut self, range: Option<(f32, f32)>) -> Self {
        self.reveal = range;
        self
    }

    pub fn show<R>(
        self, ui: &mut Ui, body: impl FnOnce(&mut Ui, &mut ScrollPort) -> R,
    ) -> ScrollOutput<R> {
        match self.axis {
            ScrollAxis::Vertical => self.show_vertical(ui, body),
            ScrollAxis::Horizontal => self.show_horizontal(ui, body),
        }
    }

    fn show_vertical<R>(
        self, ui: &mut Ui, body: impl FnOnce(&mut Ui, &mut ScrollPort) -> R,
    ) -> ScrollOutput<R> {
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        let state_key = self.id.with("lb_ui_scroll_state");
        let mut retained = ctx
            .data(|d| d.get_temp::<RetainedScroll>(state_key))
            .unwrap_or_default();

        if let Some(len) = self.content_hint {
            retained.content_len = len;
        }
        let len_known = retained.measured || self.content_hint.is_some();

        let avail = ui.available_size();
        let cross_len = self.cross.unwrap_or(avail.x).max(1.0);
        let view_len = match self.extent {
            Extent::Fill => avail.y,
            Extent::Fixed(len) => len,
            Extent::UpTo(cap) if len_known => retained.content_len.min(cap),
            Extent::UpTo(cap) => cap,
        }
        .max(1.0);
        let (view, _) = ui.allocate_exact_size(vec2(cross_len, view_len), Sense::hover());
        let clip = view.intersect(ui.clip_rect());

        let tail_on = self.tail.unwrap_or(!matches!(self.extent, Extent::UpTo(_)));
        let tail = if tail_on { tail_room_pts(view_len, self.row) } else { 0.0 };
        let eff_len = |len: f32| if len <= view_len + 0.5 { len } else { len + tail };
        let pre_content_h = if len_known {
            eff_len(retained.content_len)
        } else {
            let requested = self
                .forced_offset
                .filter(|v| v.is_finite())
                .unwrap_or(retained.state.offset)
                .max(0.0);
            view_len + requested
        };

        let both_fade = self.start != Edge::Bare && self.end != Edge::Bare;
        let pre_props = lb_scroll::Props::new(view_len, pre_content_h)
            .fade_edges(both_fade)
            .show_bar_on_hover(true);
        let active_layout = retained
            .layout
            .filter(|l| (l.viewport.min - view.min).length_sq() < 0.25 && (l.viewport.max - view.max).length_sq() < 0.25)
            .unwrap_or_else(|| lb_scroll::layout(&retained.state, &pre_props, view));

        // ── Phase 1: Input ──
        if let Some(to) = self.forced_offset {
            retained.state.offset = to;
            retained.state.clamp(view_len, pre_content_h);
            retained.pending_reveal = None;
        }

        let ptr_unoccluded = ctx.rect_contains_pointer(ui.layer_id(), view);
        let mut eff_input = ui_host::frame_input(&ctx);
        eff_input.pointer.wheel_delta = ctx.input(|i| i.smooth_scroll_delta);
        if !ptr_unoccluded && !retained.state.dragging_thumb {
            eff_input = eff_input.occlude_pointer();
        }

        let out = lb_scroll::handle_input(&mut retained.state, &pre_props, Some(&active_layout), &eff_input);
        let mut user_moved = out.scrolled;
        if out.scrolled && ptr_unoccluded && eff_input.pointer.wheel_delta.y.abs() > 1e-4 {
            ctx.input_mut(|i| i.smooth_scroll_delta.y = 0.0);
        }

        let pre_max = lb_scroll::State::max_offset(view_len, pre_content_h);
        if self.keyboard_nav && ptr_unoccluded && pre_max > 0.5 && !ctx.egui_wants_keyboard_input() {
            let page = (view_len - PAGE_OVERLAP).max(view_len * 0.5);
            let cur = retained.state.offset;
            let next = ui.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::PageDown) {
                    Some(cur + page)
                } else if i.consume_key(Modifiers::NONE, Key::PageUp) {
                    Some(cur - page)
                } else if i.consume_key(Modifiers::NONE, Key::Home) {
                    Some(0.0)
                } else if i.consume_key(Modifiers::NONE, Key::End) {
                    Some(pre_max)
                } else {
                    None
                }
            });
            if let Some(to) = next {
                retained.state.offset = to.clamp(0.0, pre_max);
                retained.pending_reveal = None;
                user_moved = true;
                ctx.request_repaint();
            }
        }

        let reveal_req = self
            .reveal
            .or_else(|| retained.pending_reveal.take())
            .filter(|_| !user_moved && len_known);
        if let Some((lo, hi)) = reveal_req {
            if retained.state.scroll_into_view(lo, hi, view_len, pre_content_h) {
                ctx.request_repaint();
            }
        }

        out.effects.apply_to_egui(&ctx);
        if out.effects.needs_repaint {
            ctx.request_repaint();
        }

        // ── Phase 2: Child layout ──
        let origin = view.top() - retained.state.offset;
        let content_rect = Rect::from_min_max(pos2(view.left(), origin), pos2(view.right(), f32::INFINITY));
        let mut child = ui.new_child(
            UiBuilder::new()
                .id_salt(self.id)
                .max_rect(content_rect)
                .layout(Layout::top_down(Align::Min)),
        );
        child.set_clip_rect(clip);
        let mut port = ScrollPort {
            axis: ScrollAxis::Vertical,
            origin,
            pending: None,
            view,
            offset: retained.state.offset,
        };
        let inner = body(&mut child, &mut port);
        let content_len = (child.min_rect().bottom() - origin).max(0.0);

        retained.content_len = content_len;
        retained.measured = true;
        let final_content_h = eff_len(content_len);
        let limit = lb_scroll::State::max_offset(view_len, final_content_h);
        let prev_off = retained.state.offset;
        retained.state.clamp(view_len, final_content_h);
        if (retained.state.offset - prev_off).abs() > 0.5 {
            ctx.request_repaint();
        }
        if let Some(req) = port.pending {
            retained.pending_reveal = Some(req);
            ctx.request_repaint();
        }

        let final_props = lb_scroll::Props::new(view_len, final_content_h)
            .fade_edges(both_fade)
            .show_bar_on_hover(true);
        let final_layout = lb_scroll::layout(&retained.state, &final_props, view);

        // ── Phase 3: Paint chrome (`lb_ui::containers::scroll::paint_chrome`) ──
        let painter = ui.painter().with_clip_rect(clip);
        let ground_token = resolve_ground(self.cs, self.ground);
        let mut pctx = PaintCtx::new(painter.clone(), now);
        lb_scroll::paint_chrome(
            &retained.state,
            &final_props,
            &final_layout,
            ground_token,
            self.cs,
            &mut pctx,
        );
        if !both_fade && final_layout.max_offset > 0.5 {
            let fade_h = lb_scroll::EDGE_FADE_HEIGHT.min(view_len * 0.35);
            if fade_h > 1.0 {
                if self.start == Edge::Open && final_layout.offset > 0.5 {
                    let s = (final_layout.offset / lb_scroll::EDGE_FADE_HEIGHT).clamp(0.0, 1.0);
                    let r = Rect::from_min_size(view.min, vec2(view.width(), fade_h));
                    paint_vertical_fade(&painter, r, self.ground.gamma_multiply(s), Color32::TRANSPARENT);
                }
                let rem = final_layout.max_offset - final_layout.offset;
                if self.end == Edge::Open && rem > 0.5 {
                    let s = (rem / lb_scroll::EDGE_FADE_HEIGHT).clamp(0.0, 1.0);
                    let r = Rect::from_min_size(pos2(view.left(), view.bottom() - fade_h), vec2(view.width(), fade_h));
                    paint_vertical_fade(&painter, r, Color32::TRANSPARENT, self.ground.gamma_multiply(s));
                }
            }
        }
        ui_host::schedule_valid_until(&ctx, now, pctx.valid_until);

        if let Some(track) = final_layout.track_rect {
            if retained.state.dragging_thumb || retained.state.bar_opacity.sample(now) > 0.05 {
                let hit = track.expand2(vec2(lb_scroll::BAR_HIT_SLOP_X, 0.0)).intersect(clip);
                ui.interact(hit, self.id.with("bar"), Sense::click_and_drag());
            }
        }

        retained.layout = Some(final_layout);
        ctx.data_mut(|d| d.insert_temp(state_key, retained));

        ScrollOutput { inner, view, offset: retained.state.offset, limit, content_len }
    }

    fn show_horizontal<R>(
        self, ui: &mut Ui, body: impl FnOnce(&mut Ui, &mut ScrollPort) -> R,
    ) -> ScrollOutput<R> {
        let ctx = ui.ctx().clone();
        let state_key = self.id.with("lb_ui_hscroll_state");
        let mut retained = ctx
            .data(|d| d.get_temp::<RetainedScroll>(state_key))
            .unwrap_or_default();

        let avail = ui.available_size();
        let view_w = match self.extent {
            Extent::Fill => avail.x,
            Extent::Fixed(len) => len,
            Extent::UpTo(cap) if retained.measured => retained.content_len.min(cap),
            Extent::UpTo(cap) => cap,
        }
        .max(1.0);

        // Pre-measure offset with last measured content width.
        let pre_max = lb_scroll::State::max_offset(view_w, retained.content_len);
        retained.state.clamp(view_w, retained.content_len);
        if let Some(to) = self.forced_offset {
            retained.state.offset = to.clamp(0.0, pre_max);
        }

        let start_pos = ui.cursor().min;
        let finite_h = self
            .cross
            .or_else(|| retained.layout.map(|l| l.viewport.height()))
            .unwrap_or_else(|| {
                if avail.y.is_finite() { avail.y.max(24.0) } else { (ui.clip_rect().bottom() - start_pos.y).max(24.0) }
            })
            .max(1.0);
        let probe_rect = Rect::from_min_size(start_pos, vec2(view_w, finite_h));
        let hovered = ctx.rect_contains_pointer(ui.layer_id(), probe_rect);
        if hovered && pre_max > 0.5 {
            let delta = ctx.input(|i| i.smooth_scroll_delta);
            let dx = if delta.x.abs() > 1e-4 { delta.x } else { 0.0 };
            if dx.abs() > 1e-4 {
                retained.state.offset = (retained.state.offset - dx).clamp(0.0, pre_max);
                ctx.input_mut(|i| i.smooth_scroll_delta.x = 0.0);
                ctx.request_repaint();
            }
        }

        let origin = start_pos.x - retained.state.offset;
        let child_max = Rect::from_min_max(pos2(origin, start_pos.y), pos2(f32::INFINITY, start_pos.y + finite_h));
        let clip_x = Rect::from_min_max(
            pos2(start_pos.x, start_pos.y),
            pos2(start_pos.x + view_w, f32::INFINITY),
        )
        .intersect(ui.clip_rect());

        let mut child = ui.new_child(
            UiBuilder::new()
                .id_salt(self.id)
                .max_rect(child_max)
                .layout(Layout::left_to_right(Align::Center)),
        );
        child.set_clip_rect(clip_x);
        let mut port = ScrollPort {
            axis: ScrollAxis::Horizontal,
            origin,
            pending: None,
            view: probe_rect,
            offset: retained.state.offset,
        };
        let inner = body(&mut child, &mut port);
        let used = child.min_rect();
        let content_len = (used.right() - origin).max(0.0);
        let actual_h = self.cross.unwrap_or_else(|| used.height().max(1.0));
        let (view, _) = ui.allocate_exact_size(vec2(view_w, actual_h), Sense::hover());

        retained.content_len = content_len;
        retained.measured = true;
        retained.layout = Some(lb_scroll::Layout {
            viewport: view,
            content_rect: Rect::from_min_size(pos2(origin, view.top()), vec2(content_len, view.height())),
            track_rect: None,
            thumb_rect: None,
            offset: retained.state.offset,
            max_offset: lb_scroll::State::max_offset(view_w, content_len),
        });
        let limit = lb_scroll::State::max_offset(view_w, content_len);
        retained.state.clamp(view_w, content_len);

        if limit > 0.5 && ctx.rect_contains_pointer(ui.layer_id(), view) {
            let bar_h = lb_scroll::BAR_WIDTH;
            let inset = lb_scroll::BAR_INSET;
            let track_w = (view.width() - inset * 2.0).max(1.0);
            let thumb_w = ((view_w / content_len.max(1.0)) * track_w).clamp(lb_scroll::MIN_THUMB_HEIGHT.min(track_w), track_w);
            let frac = (retained.state.offset / limit).clamp(0.0, 1.0);
            let thumb_x = view.left() + inset + frac * (track_w - thumb_w).max(0.0);
            let thumb = Rect::from_min_size(pos2(thumb_x, view.bottom() - inset - bar_h), vec2(thumb_w, bar_h));
            ui.painter()
                .with_clip_rect(view.intersect(ui.clip_rect()))
                .rect_filled(thumb, bar_h * 0.5, self.cs.neutral.border_strong.gamma_multiply(0.68));
        }

        ctx.data_mut(|d| d.insert_temp(state_key, retained));

        ScrollOutput { inner, view, offset: retained.state.offset, limit, content_len }
    }
}

fn resolve_ground(cs: &ColorSystem, color: Color32) -> SurfaceGround {
    if color == SurfaceGround::Elevated.fill(cs) {
        SurfaceGround::Elevated
    } else if color == SurfaceGround::Chrome.fill(cs) {
        SurfaceGround::Chrome
    } else if color == SurfaceGround::Tinted.fill(cs) {
        SurfaceGround::Tinted
    } else {
        SurfaceGround::Canvas
    }
}

fn paint_vertical_fade(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    painter.add(Shape::mesh(mesh));
}
