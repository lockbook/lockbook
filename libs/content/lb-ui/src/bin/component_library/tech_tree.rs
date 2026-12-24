//! Organic 2D dependency-shaped pan & zoom spatial canvas where implemented
//! nodes render live miniatures of the actual `lb_ui` components.
//!
//! Layout is computed deterministically from the transitive-reduced dependency
//! graph (no artificial tier bands). Opening or closing the floating Index
//! overlay never resizes this viewport, so the graph stays rock-steady.

use std::collections::{BTreeMap, BTreeSet};

use egui::{
    Color32, CursorIcon, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2,
    epaint::CubicBezierShape, pos2, vec2,
};
use lb_ui::phosphor;

use lb_ui::core::{AnimChannel, FrameEffects, FrameInput, MeasureCtx, MotionToken, PaintCtx};
use lb_ui::primitives::{
    badge, button,
    checkbox::{self, CheckState},
    status::{self, paint_progress_bar, paint_status_dot},
};
use lb_ui::registry::{
    CATALOG, ComponentId, ComponentStatus, reduced_edges, transitive_dependents,
    transitive_ingredients,
};
use lb_ui::tokens::{
    ColorSystem, FileIcon, FileIconTone, Hue, IconVariant, Ink, Radii, ShapedText, Space, TextRole,
    Weight, hairline, lerp_color, paint_card, paint_file_icon, paint_focus_halo,
    paint_icon_centered, shape_role, shape_role_scaled,
};

const IMPL_TILE_W: f32 = 144.0;
const IMPL_TILE_H: f32 = Space::S64.pts();
const IMPL_LABEL_H: f32 = Space::S24.pts();
const PLANNED_H: f32 = Space::S32.pts();
const MIN_ZOOM: f32 = 0.45;
const MAX_ZOOM: f32 = 2.40;

fn node_world_size(id: ComponentId) -> Vec2 {
    if id.spec().status.is_built() {
        vec2(IMPL_TILE_W, IMPL_TILE_H + IMPL_LABEL_H)
    } else {
        let chars = id.spec().name.chars().count() as f32;
        vec2((chars * 7.5 + Space::S32.pts()).clamp(96.0, 192.0), PLANNED_H)
    }
}

/// Precomputed organic 2D world-space constellation for every component.
#[derive(Clone, Debug)]
pub struct GraphGeometry {
    pub positions: BTreeMap<ComponentId, Pos2>,
    pub sizes: BTreeMap<ComponentId, Vec2>,
    pub edges: Vec<(ComponentId, ComponentId)>,
    pub bounds: Rect,
}

impl GraphGeometry {
    pub fn compute() -> Self {
        let edges = reduced_edges();
        let sizes: BTreeMap<ComponentId, Vec2> = ComponentId::ALL
            .iter()
            .map(|&id| (id, node_world_size(id)))
            .collect();

        // 1. Longest-path depth from atomic roots.
        let mut depth: BTreeMap<ComponentId, usize> =
            ComponentId::ALL.iter().map(|&id| (id, 0)).collect();
        for _ in 0..ComponentId::ALL.len() {
            let mut changed = false;
            for &(u, v) in &edges {
                let d = depth[&u] + 1;
                if d > depth[&v] {
                    depth.insert(v, d);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let max_depth = depth.values().copied().max().unwrap_or(1);

        // 2. Barycenter sweeps to minimize edge crossings.
        let mut cols: Vec<Vec<ComponentId>> = vec![Vec::new(); max_depth + 1];
        for spec in CATALOG {
            cols[depth[&spec.id]].push(spec.id);
        }
        let mut incoming: BTreeMap<ComponentId, Vec<ComponentId>> = BTreeMap::new();
        let mut outgoing: BTreeMap<ComponentId, Vec<ComponentId>> = BTreeMap::new();
        for &(u, v) in &edges {
            incoming.entry(v).or_default().push(u);
            outgoing.entry(u).or_default().push(v);
        }

        let mut y_rank: BTreeMap<ComponentId, f32> = BTreeMap::new();
        let sync_ranks = |cols: &[Vec<ComponentId>], y_rank: &mut BTreeMap<ComponentId, f32>| {
            for col in cols {
                let n = col.len() as f32;
                for (i, &id) in col.iter().enumerate() {
                    y_rank.insert(id, i as f32 - (n - 1.0) * 0.5);
                }
            }
        };
        sync_ranks(&cols, &mut y_rank);
        for _ in 0..6 {
            for c in 1..=max_depth {
                cols[c].sort_by(|&a, &b| {
                    let avg = |id: ComponentId| -> f32 {
                        incoming
                            .get(&id)
                            .filter(|l| !l.is_empty())
                            .map(|l| l.iter().map(|d| y_rank[d]).sum::<f32>() / l.len() as f32)
                            .unwrap_or(y_rank[&id])
                    };
                    avg(a).total_cmp(&avg(b)).then_with(|| a.cmp(&b))
                });
                sync_ranks(&cols, &mut y_rank);
            }
            for c in (0..max_depth).rev() {
                cols[c].sort_by(|&a, &b| {
                    let avg = |id: ComponentId| -> f32 {
                        outgoing
                            .get(&id)
                            .filter(|l| !l.is_empty())
                            .map(|l| l.iter().map(|d| y_rank[d]).sum::<f32>() / l.len() as f32)
                            .unwrap_or(y_rank[&id])
                    };
                    avg(a).total_cmp(&avg(b)).then_with(|| a.cmp(&b))
                });
                sync_ranks(&cols, &mut y_rank);
            }
        }

        let mut pos: BTreeMap<ComponentId, Pos2> = BTreeMap::new();
        for (c, col) in cols.iter().enumerate() {
            let n = col.len() as f32;
            let x = (c as f32 - max_depth as f32 * 0.5) * 205.0;
            for (i, &id) in col.iter().enumerate() {
                let y = (i as f32 - (n - 1.0) * 0.5) * 136.0;
                pos.insert(id, pos2(x, y));
            }
        }

        // 3. 2D spring relaxation shaped by dependencies + strict zero-overlap separation.
        let ideal_edge_len = 215.0_f32;
        let pad_x = 38.0_f32;
        let pad_y = 34.0_f32;

        for iter in 0..160 {
            let cooling = 1.0 - (iter as f32 / 180.0);
            let mut force: BTreeMap<ComponentId, Vec2> =
                ComponentId::ALL.iter().map(|&id| (id, Vec2::ZERO)).collect();

            for &(u, v) in &edges {
                let pu = pos[&u];
                let pv = pos[&v];
                let delta = pv - pu;
                let dist = delta.length().max(1.0);
                let dir = delta / dist;
                let stretch = dist - ideal_edge_len;
                let spring = dir * (stretch * 0.045);
                *force.get_mut(&u).unwrap() += spring;
                *force.get_mut(&v).unwrap() -= spring;

                let desired_min_dx = (sizes[&u].x + sizes[&v].x) * 0.5 + 42.0;
                if delta.x < desired_min_dx {
                    let push = (desired_min_dx - delta.x) * 0.08;
                    force.get_mut(&u).unwrap().x -= push * 0.45;
                    force.get_mut(&v).unwrap().x += push * 0.55;
                }
            }

            for i in 0..ComponentId::ALL.len() {
                let a = ComponentId::ALL[i];
                for &b in &ComponentId::ALL[i + 1..] {
                    let delta = pos[&b] - pos[&a];
                    let dist = delta.length_sq().max(400.0).sqrt();
                    if dist < 360.0 {
                        let rep = (360.0 - dist) * 0.04;
                        let dir = if dist > 1.0 { delta / dist } else { vec2(0.0, 1.0) };
                        *force.get_mut(&a).unwrap() -= dir * rep;
                        *force.get_mut(&b).unwrap() += dir * rep;
                    }
                }
            }

            for &id in ComponentId::ALL {
                let p = pos[&id];
                let f = force.get_mut(&id).unwrap();
                f.x -= p.x * 0.008;
                f.y -= p.y * 0.003;
            }

            let max_step = 14.0 * cooling + 1.5;
            for &id in ComponentId::ALL {
                let f = force[&id];
                let len = f.length();
                let step = if len > max_step { f * (max_step / len) } else { f };
                *pos.get_mut(&id).unwrap() += step;
            }

            resolve_box_overlaps(&mut pos, &sizes, pad_x, pad_y, 0.45);
        }

        for _ in 0..36 {
            resolve_box_overlaps(&mut pos, &sizes, pad_x, pad_y, 0.55);
        }

        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for &id in ComponentId::ALL {
            let p = pos[&id];
            let s = sizes[&id];
            min_x = min_x.min(p.x - s.x * 0.5);
            max_x = max_x.max(p.x + s.x * 0.5);
            min_y = min_y.min(p.y - s.y * 0.5);
            max_y = max_y.max(p.y + s.y * 0.5);
        }
        let cx = (min_x + max_x) * 0.5;
        let cy = (min_y + max_y) * 0.5;
        for p in pos.values_mut() {
            p.x -= cx;
            p.y -= cy;
        }
        let bounds = Rect::from_min_max(
            pos2(min_x - cx, min_y - cy),
            pos2(max_x - cx, max_y - cy),
        );

        Self { positions: pos, sizes, edges, bounds }
    }
}

fn resolve_box_overlaps(
    pos: &mut BTreeMap<ComponentId, Pos2>,
    sizes: &BTreeMap<ComponentId, Vec2>,
    pad_x: f32,
    pad_y: f32,
    strength: f32,
) {
    for i in 0..ComponentId::ALL.len() {
        let a = ComponentId::ALL[i];
        for &b in &ComponentId::ALL[i + 1..] {
            let pa = pos[&a];
            let pb = pos[&b];
            let sa = sizes[&a];
            let sb = sizes[&b];
            let need_x = (sa.x + sb.x) * 0.5 + pad_x;
            let need_y = (sa.y + sb.y) * 0.5 + pad_y;
            let dx = pb.x - pa.x;
            let dy = pb.y - pa.y;
            let ov_x = need_x - dx.abs();
            let ov_y = need_y - dy.abs();
            if ov_x > 0.0 && ov_y > 0.0 {
                if ov_y <= ov_x * 1.35 {
                    let sign = if dy.abs() < 0.5 {
                        if a < b { 1.0 } else { -1.0 }
                    } else {
                        dy.signum()
                    };
                    let shift = sign * ov_y * strength;
                    pos.get_mut(&a).unwrap().y -= shift;
                    pos.get_mut(&b).unwrap().y += shift;
                } else {
                    let sign = if dx.abs() < 0.5 {
                        if a < b { 1.0 } else { -1.0 }
                    } else {
                        dx.signum()
                    };
                    let shift = sign * ov_x * strength;
                    pos.get_mut(&a).unwrap().x -= shift;
                    pos.get_mut(&b).unwrap().x += shift;
                }
            }
        }
    }
}

/// Interactive camera & pointer state for the spatial dependency canvas.
#[derive(Clone, Debug)]
pub struct State {
    pub graph: GraphGeometry,
    pub cam_x: AnimChannel,
    pub cam_y: AnimChannel,
    pub cam_zoom: AnimChannel,
    pub initialized_fit: bool,
    pub hovered: Option<ComponentId>,
    pub pressed_node: Option<ComponentId>,
    pub dragging_canvas: bool,
    pub drag_moved: f32,
    pub last_click_time: f64,
    /// Real button::State for the live Button specimen right on the map!
    pub map_button_state: button::State,
    /// Real checkbox::State for the live Checkbox specimen right on the map!
    pub map_checkbox_state: checkbox::State,
    pub map_checkbox_val: CheckState,
}

impl Default for State {
    fn default() -> Self {
        Self {
            graph: GraphGeometry::compute(),
            cam_x: AnimChannel::settled(0.0),
            cam_y: AnimChannel::settled(0.0),
            cam_zoom: AnimChannel::settled(0.78),
            initialized_fit: false,
            hovered: None,
            pressed_node: None,
            dragging_canvas: false,
            drag_moved: 0.0,
            last_click_time: -10.0,
            map_button_state: button::State::new(),
            map_checkbox_state: checkbox::State::settled(CheckState::Checked),
            map_checkbox_val: CheckState::Checked,
        }
    }
}

impl State {
    pub fn fit_params(&self, viewport: Rect) -> (Pos2, f32) {
        let pad_x = 76.0;
        let pad_y = 84.0;
        let avail_w = (viewport.width() - pad_x).max(160.0);
        let avail_h = (viewport.height() - pad_y).max(160.0);
        let bw = self.graph.bounds.width().max(1.0);
        let bh = self.graph.bounds.height().max(1.0);
        let z = (avail_w / bw).min(avail_h / bh).clamp(MIN_ZOOM, 1.02);
        (self.graph.bounds.center(), z)
    }

    pub fn fit_to_viewport(&mut self, viewport: Rect, now: f64, instant: bool) {
        let (center, z) = self.fit_params(viewport);
        if instant {
            self.cam_x.snap(center.x);
            self.cam_y.snap(center.y);
            self.cam_zoom.snap(z);
        } else {
            self.cam_x.set_target(center.x, now, MotionToken::Gentle);
            self.cam_y.set_target(center.y, now, MotionToken::Gentle);
            self.cam_zoom.set_target(z, now, MotionToken::Gentle);
        }
        self.initialized_fit = true;
    }

    /// Gently glide camera so `id` sits centered in the open portion of the
    /// canvas (shifted left by `overlay_w / 2` so it never hides behind the
    /// floating Index overlay).
    pub fn focus_node(&mut self, id: ComponentId, overlay_w: f32, now: f64) {
        if let Some(&world_pos) = self.graph.positions.get(&id) {
            let z = self.cam_zoom.target().max(0.85);
            self.cam_zoom.set_target(z, now, MotionToken::Gentle);
            // Offset camera rightward in world space so `world_pos` lands to the
            // left of the right-docked overlay.
            self.cam_x.set_target(world_pos.x + (overlay_w * 0.5) / z, now, MotionToken::Gentle);
            self.cam_y.set_target(world_pos.y, now, MotionToken::Gentle);
            self.initialized_fit = true;
        }
    }

    #[inline]
    pub fn camera_at(&self, now: f64) -> (Pos2, f32) {
        (pos2(self.cam_x.sample(now), self.cam_y.sample(now)), self.cam_zoom.sample(now))
    }

    #[inline]
    pub fn world_to_screen(viewport: Rect, camera: Pos2, zoom: f32, world: Pos2) -> Pos2 {
        viewport.center() + (world - camera) * zoom
    }

    #[inline]
    pub fn screen_to_world(viewport: Rect, camera: Pos2, zoom: f32, screen: Pos2) -> Pos2 {
        camera + (screen - viewport.center()) / zoom
    }
}

#[derive(Clone, Debug, Default)]
pub struct Output {
    pub select_component: Option<ComponentId>,
    pub effects: FrameEffects,
}

/// Optional live miniature specimen measured during Phase 2 for implemented nodes.
pub enum NodeMiniature {
    None,
    Button {
        props: button::Props<'static>,
        layout: button::Layout,
    },
    Checkbox {
        props: checkbox::Props<'static>,
        layout: checkbox::Layout,
    },
    Status {
        badge_props: badge::Props<'static>,
        badge_layout: badge::Layout,
    },
    Typography {
        aa: ShapedText,
        sub: ShapedText,
    },
    Layout {
        boxes: [Rect; 3],
    },
    Interact {
        label: ShapedText,
    },
    FocusActions {
        path: ShapedText,
        chord: ShapedText,
    },
    TextInput {
        placeholder: ShapedText,
    },
    Controls {
        seg_a: ShapedText,
        seg_b: ShapedText,
    },
    Callout {
        title: ShapedText,
    },
    Overlay {
        row_a: ShapedText,
        keycap: ShapedText,
    },
    Picker {
        trigger: ShapedText,
        item: ShapedText,
    },
    Disclosure {
        title: ShapedText,
        meta: ShapedText,
    },
    Composer {
        prompt: ShapedText,
        pill: ShapedText,
    },
    ToolActivity {
        header: ShapedText,
        badge: ShapedText,
    },
    ToolPermissions {
        row1: ShapedText,
        pill1: ShapedText,
        row2: ShapedText,
        pill2: ShapedText,
    },
    ApprovalDeck {
        title: ShapedText,
        allow: ShapedText,
    },
    StatusBanner {
        label: ShapedText,
    },
    Threads {
        badge: ShapedText,
    },
}

pub struct MapNodeLayout {
    pub id: ComponentId,
    /// Full hit-test footprint (tile + caption for implemented; pill for planned).
    pub rect: Rect,
    /// Visual tile rect (equals `rect` for planned nodes; upper specimen area for implemented).
    pub tile_rect: Rect,
    pub name: ShapedText,
    pub miniature: NodeMiniature,
}

pub struct Layout {
    pub viewport: Rect,
    pub camera: Pos2,
    pub zoom: f32,
    pub nodes: Vec<MapNodeLayout>,
    pub node_rects: BTreeMap<ComponentId, Rect>,
    pub hud_label: ShapedText,
    pub hud_pos: Pos2,
}

    /// **Phase 1 — Input (`&mut State`)**.
    pub fn handle_input(
        state: &mut State,
        layout: Option<&Layout>,
        input: &FrameInput,
    ) -> Output {
        let mut out = Output::default();
        let Some(lay) = layout else {
            return out;
        };

        if !state.initialized_fit && lay.viewport.width() > 60.0 {
            state.fit_to_viewport(lay.viewport, input.time, true);
        }

        let pointer_in_map = input.pointer.pos.is_some_and(|p| lay.viewport.contains(p));
        let (cur_cam, cur_zoom) = state.camera_at(input.time);

        // 1. Trackpad pinch-to-zoom (anchored at pointer) — 1:1 immediate.
        if pointer_in_map && (input.pointer.zoom_delta - 1.0).abs() > 0.0005 {
            let anchor = input.pointer.pos.unwrap_or_else(|| lay.viewport.center());
            let world_before = State::screen_to_world(lay.viewport, cur_cam, cur_zoom, anchor);
            let next_zoom = (cur_zoom * input.pointer.zoom_delta).clamp(MIN_ZOOM, MAX_ZOOM);
            let next_cam = world_before - (anchor - lay.viewport.center()) / next_zoom;
            state.cam_x.snap(next_cam.x);
            state.cam_y.snap(next_cam.y);
            state.cam_zoom.snap(next_zoom);
            out.effects.request_repaint();
        }
        // 2. Trackpad 2D two-finger scroll pan — 1:1 immediate.
        else if pointer_in_map && input.pointer.wheel_delta.length_sq() > 0.001 {
            let next_cam = cur_cam - input.pointer.wheel_delta / cur_zoom;
            state.cam_x.snap(next_cam.x);
            state.cam_y.snap(next_cam.y);
            state.cam_zoom.snap(cur_zoom);
            out.effects.request_repaint();
        }

        // 3. Keyboard zoom & Fit (`0`, `+`, `-`).
        if input.key_pressed(egui::Key::Num0) {
            state.fit_to_viewport(lay.viewport, input.time, false);
            out.effects.request_repaint();
        } else if input.key_pressed(egui::Key::Plus) || input.key_pressed(egui::Key::Equals) {
            let next = (state.cam_zoom.target() * 1.2).clamp(MIN_ZOOM, MAX_ZOOM);
            state.cam_zoom.set_target(next, input.time, MotionToken::Smooth);
            out.effects.request_repaint();
        } else if input.key_pressed(egui::Key::Minus) {
            let next = (state.cam_zoom.target() / 1.2).clamp(MIN_ZOOM, MAX_ZOOM);
            state.cam_zoom.set_target(next, input.time, MotionToken::Smooth);
            out.effects.request_repaint();
        }

        // 4. Hover hit-test.
        let prev_hover = state.hovered;
        state.hovered = if state.dragging_canvas {
            None
        } else {
            input.pointer.pos.and_then(|pos| {
                if !lay.viewport.contains(pos) {
                    return None;
                }
                lay.nodes.iter().find(|n| n.rect.contains(pos)).map(|n| n.id)
            })
        };
        if state.hovered != prev_hover {
            out.effects.request_repaint();
        }

        // Forward pointer events to the live Button & Checkbox specimens right on the map!
        if let Some(btn_node) = lay.nodes.iter().find(|n| n.id == ComponentId::Button) {
            if let NodeMiniature::Button { props, layout: blay } = &btn_node.miniature {
                let res = button::handle_input(&mut state.map_button_state, props, Some(blay), input);
                out.effects.merge(res.effects);
            }
        }
        if let Some(cb_node) = lay.nodes.iter().find(|n| n.id == ComponentId::Checkbox) {
            if let NodeMiniature::Checkbox { props, layout: clay } = &cb_node.miniature {
                let res = checkbox::handle_input(&mut state.map_checkbox_state, props, Some(clay), input);
                out.effects.merge(res.effects);
                if res.toggled {
                    state.map_checkbox_val = res.next_state;
                }
            }
        }

        // 5. Click-drag canvas pan vs node click.
        if input.pointer.primary_pressed && pointer_in_map {
            state.drag_moved = 0.0;
            if let Some(h) = state.hovered {
                state.pressed_node = Some(h);
                state.dragging_canvas = false;
            } else {
                state.pressed_node = None;
                state.dragging_canvas = true;
            }
        }

        if state.dragging_canvas && input.pointer.primary_down {
            if input.pointer.delta.length_sq() > 0.0 {
                state.drag_moved += input.pointer.delta.length();
                let next_cam = cur_cam - input.pointer.delta / cur_zoom;
                state.cam_x.snap(next_cam.x);
                state.cam_y.snap(next_cam.y);
                state.cam_zoom.snap(cur_zoom);
                out.effects.request_repaint();
            }
            out.effects.set_cursor(CursorIcon::Grabbing);
        } else if state.hovered.is_some() {
            out.effects.set_cursor(CursorIcon::PointingHand);
        } else if pointer_in_map {
            out.effects.set_cursor(CursorIcon::Grab);
        }

        if input.pointer.primary_released {
            if let (Some(p), Some(h)) = (state.pressed_node, state.hovered) {
                if p == h && state.drag_moved < 6.0 {
                    out.select_component = Some(h);
                    out.effects.request_repaint();
                }
            } else if state.dragging_canvas && state.drag_moved < 4.0 && pointer_in_map {
                if input.time - state.last_click_time < 0.32 {
                    state.fit_to_viewport(lay.viewport, input.time, false);
                    state.last_click_time = -10.0;
                    out.effects.request_repaint();
                } else {
                    state.last_click_time = input.time;
                }
            }
            state.pressed_node = None;
            state.dragging_canvas = false;
        } else if !input.pointer.primary_down {
            state.pressed_node = None;
            state.dragging_canvas = false;
        }

        out
    }

    /// **Phase 2 — Measure & Layout (`&State`, pure)**.
    pub fn layout(
        state: &State,
        selected: Option<ComponentId>,
        viewport: Rect,
        m: &MeasureCtx<'_>,
    ) -> Layout {
        let (camera, z) = if state.initialized_fit {
            (
                pos2(m.sample(&state.cam_x), m.sample(&state.cam_y)),
                m.sample(&state.cam_zoom),
            )
        } else {
            state.fit_params(viewport)
        };

        let mut nodes = Vec::with_capacity(CATALOG.len());
        let mut node_rects = BTreeMap::new();

        for spec in CATALOG {
            let world = state.graph.positions[&spec.id];
            let sz = state.graph.sizes[&spec.id] * z;
            let center = State::world_to_screen(viewport, camera, z, world);
            let full_rect = Rect::from_center_size(center, sz);

            if spec.status.is_built() {
                let tile_h = IMPL_TILE_H * z;
                let tile_rect = Rect::from_min_size(full_rect.min, vec2(full_rect.width(), tile_h));
                let name = shape_role_scaled(
                    m,
                    TextRole::Caption,
                    Some(Weight::Strong),
                    spec.name,
                    full_rect.width(),
                    1,
                    z,
                );
                let miniature = layout_node_miniature(state, spec.id, tile_rect, z, m);
                // Edges attach to the visual tile rect for clean alignment.
                node_rects.insert(spec.id, tile_rect);
                nodes.push(MapNodeLayout { id: spec.id, rect: full_rect, tile_rect, name, miniature });
            } else {
                let name = shape_role_scaled(
                    m,
                    TextRole::Caption,
                    Some(Weight::Regular),
                    spec.name,
                    (full_rect.width() - Space::S24.pts() * z).max(28.0),
                    1,
                    z,
                );
                node_rects.insert(spec.id, full_rect);
                nodes.push(MapNodeLayout {
                    id: spec.id,
                    rect: full_rect,
                    tile_rect: full_rect,
                    name,
                    miniature: NodeMiniature::None,
                });
            }
        }

        let hud_txt = if let Some(h) = state.hovered {
            let up = transitive_ingredients(h).len();
            let down = transitive_dependents(h).len();
            format!(
                "{} · {}  ·  {} ingredients · {} uses  ·  {:.0}%",
                h.spec().name,
                h.spec().status.label(),
                up,
                down,
                z * 100.0
            )
        } else if let Some(s) = selected {
            format!(
                "{}  ·  Trackpad pan & pinch zoom · Esc closes Index · 0 to fit  ·  {:.0}%",
                s.spec().name,
                z * 100.0
            )
        } else {
            format!(
                "Trackpad pan & pinch zoom · Click any component to inspect · 0 to fit  ·  {:.0}%",
                z * 100.0
            )
        };
        let hud_label = shape_role(
            m,
            TextRole::Caption,
            Some(Weight::Regular),
            &hud_txt,
            (viewport.width() - Space::S32.pts()).max(120.0),
            1,
        );
        let hud_pos = pos2(
            viewport.left() + Space::S16.pts(),
            viewport.bottom() - Space::S16.pts() - hud_label.height(),
        );

        Layout { viewport, camera, zoom: z, nodes, node_rects, hud_label, hud_pos }
    }

    /// **Phase 3 — Paint (`&State`, `&Layout`, pure)**.
    pub fn paint(
        state: &State,
        selected: Option<ComponentId>,
        external_highlight: Option<ComponentId>,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        let focus_id = state.hovered.or(external_highlight).or(selected);
        let hovering = state.hovered.is_some() || external_highlight.is_some();
        let upstream: BTreeSet<ComponentId> =
            focus_id.map(transitive_ingredients).unwrap_or_default();
        let downstream: BTreeSet<ComponentId> =
            focus_id.map(transitive_dependents).unwrap_or_default();

        let cyan_line = cs.hue(Hue::Cyan).solid;
        let accent_line = cs.accent().solid;
        let quiet_edge = cs.neutral.border;

        p.with_clip(layout.viewport, |p| {
            let z = layout.zoom;
            paint_dot_grid(layout.camera, z, layout.viewport, cs, p);

            // 1. Transitive-reduced dependency curves with crisp arrowheads.
            for pass_hot in [false, true] {
                for &(src, dst) in &state.graph.edges {
                    let (Some(&r_src), Some(&r_dst)) =
                        (layout.node_rects.get(&src), layout.node_rects.get(&dst))
                    else {
                        continue;
                    };

                    let is_up = focus_id.is_some_and(|f| {
                        (dst == f && upstream.contains(&src))
                            || (upstream.contains(&dst) && upstream.contains(&src))
                    });
                    let is_down = focus_id.is_some_and(|f| {
                        (src == f && downstream.contains(&dst))
                            || (downstream.contains(&src) && downstream.contains(&dst))
                    });
                    let is_hot = is_up || is_down;
                    if is_hot != pass_hot {
                        continue;
                    }

                    let (width, color) = if is_up {
                        let direct = focus_id == Some(dst);
                        (
                            if direct { 1.8 } else { 1.2 },
                            cyan_line.gamma_multiply(if direct { 0.92 } else { 0.55 }),
                        )
                    } else if is_down {
                        let direct = focus_id == Some(src);
                        (
                            if direct { 1.8 } else { 1.2 },
                            accent_line.gamma_multiply(if direct { 0.92 } else { 0.55 }),
                        )
                    } else if hovering {
                        (1.0, quiet_edge.gamma_multiply(0.18))
                    } else if focus_id.is_some() {
                        (1.0, quiet_edge.gamma_multiply(0.30))
                    } else {
                        (1.1, quiet_edge.gamma_multiply(0.55))
                    };

                    let (p0, p3, tangent) = edge_endpoints(r_src, r_dst, 2.0 * z);
                    let span = (p3 - p0).length().max(16.0);
                    let ctrl = (span * 0.36).clamp(18.0 * z, 90.0 * z);
                    let dir = (p3 - p0) / span;
                    let p1 = p0 + vec2(dir.x.abs().max(0.45) * dir.x.signum() * ctrl, dir.y * ctrl * 0.35);
                    let p2 = p3 - tangent * ctrl;

                    p.add_shape(Shape::CubicBezier(CubicBezierShape::from_points_stroke(
                        [p0, p1, p2, p3],
                        false,
                        Color32::TRANSPARENT,
                        Stroke::new(width, color),
                    )));

                    let ah = (5.0 * z).clamp(2.8, 7.0);
                    let perp = vec2(-tangent.y, tangent.x);
                    let back = p3 - tangent * ah;
                    p.line_segment([back + perp * (ah * 0.55), p3], Stroke::new(width, color));
                    p.line_segment([back - perp * (ah * 0.55), p3], Stroke::new(width, color));
                }
            }

            // 2. Component nodes (real miniature specimens for Implemented, quiet pills for Planned).
            for node in &layout.nodes {
                let spec = node.id.spec();
                let is_hovered = state.hovered == Some(node.id) || external_highlight == Some(node.id);
                let is_selected = selected == Some(node.id);
                let is_up = upstream.contains(&node.id);
                let is_down = downstream.contains(&node.id);
                let dimmed = hovering && !is_hovered && !is_up && !is_down;
                let alpha = if dimmed { 0.35 } else { 1.0 };

                if spec.status.is_built() {
                    let tile = node.tile_rect;
                    let radius = (Radii::SURFACE * z).clamp(6.0, 18.0);
                    let tile_bg = if is_hovered || is_selected {
                        lerp_color(cs.neutral.canvas, cs.accent().tint_bg, 0.55)
                    } else if is_up {
                        lerp_color(cs.neutral.canvas, cs.hue(Hue::Cyan).tint_bg, 0.50)
                    } else if is_down {
                        lerp_color(cs.neutral.canvas, cs.accent().tint_bg, 0.35)
                    } else {
                        cs.neutral.canvas
                    };

                    if !dimmed {
                        paint_card(p, tile, radius, tile_bg, cs);
                    } else {
                        p.rect_filled(tile, radius, lerp_color(cs.neutral.canvas, cs.neutral.subtle, 0.5));
                    }

                    // Render the actual miniature component inside the tile!
                    p.with_clip(tile.shrink(Space::Micro.pts()), |p| {
                        paint_node_miniature(state, node, z, alpha, cs, p);
                    });

                    let border = if is_hovered || is_selected {
                        Stroke::new(1.5, cs.accent().border_strong)
                    } else if is_up {
                        Stroke::new(1.2, cyan_line.gamma_multiply(0.80))
                    } else if is_down {
                        Stroke::new(1.2, accent_line.gamma_multiply(0.75))
                    } else if dimmed {
                        Stroke::new(1.0, cs.neutral.border_subtle.gamma_multiply(0.4))
                    } else {
                        hairline(cs)
                    };
                    p.rect_stroke(tile, radius, border, StrokeKind::Inside);

                    // Quiet caption + review status dot (green = Reviewed, amber = Unreviewed),
                    // sharing an exact optical centerline.
                    let cap_cy = tile.bottom() + Space::S4.pts() * z + node.name.height() * 0.5;
                    let dot_r = (3.0 * z).clamp(2.0, 4.0);
                    let dot_gap = Space::S4.pts() * z;
                    let total_w = dot_r * 2.0 + dot_gap + node.name.width();
                    let start_x = tile.center().x - total_w * 0.5;
                    let status_tone = match spec.status {
                        ComponentStatus::Reviewed => status::Tone::Success,
                        ComponentStatus::Unreviewed => status::Tone::Warning,
                        ComponentStatus::Planned => status::Tone::Neutral,
                    };
                    if dimmed {
                        p.circle_filled(pos2(start_x + dot_r, cap_cy), dot_r, cs.neutral.text_muted.gamma_multiply(0.35));
                    } else {
                        paint_status_dot(p, pos2(start_x + dot_r, cap_cy), dot_r, status_tone, cs);
                    }
                    let text_ink = if is_hovered || is_selected {
                        Ink::Primary.resolve(cs)
                    } else {
                        Ink::Secondary.resolve(cs)
                    }
                    .gamma_multiply(alpha);
                    let cap_top = node.name.metrics.box_top_for_optical_center(cap_cy);
                    node.name.paint_at(p, pos2(start_x + dot_r * 2.0 + dot_gap, cap_top), text_ink);
                } else {
                    // Quiet planned node pill
                    let r = (Radii::control(PLANNED_H) * z).clamp(4.0, 14.0);
                    let fill = if is_hovered || is_selected {
                        cs.accent().tint_fill
                    } else if is_up {
                        lerp_color(cs.neutral.subtle, cs.hue(Hue::Cyan).tint_fill, 0.4)
                    } else if is_down {
                        lerp_color(cs.neutral.subtle, cs.accent().tint_fill, 0.3)
                    } else if dimmed {
                        lerp_color(cs.neutral.canvas, cs.neutral.subtle, 0.45)
                    } else {
                        cs.neutral.subtle
                    };
                    p.rect_filled(node.rect, r, fill);
                    let border = if is_hovered || is_selected {
                        Stroke::new(1.5, cs.accent().border_strong)
                    } else if is_up {
                        Stroke::new(1.1, cyan_line.gamma_multiply(0.75))
                    } else if is_down {
                        Stroke::new(1.1, accent_line.gamma_multiply(0.70))
                    } else {
                        Stroke::new(1.0, cs.neutral.border_subtle.gamma_multiply(if dimmed { 0.4 } else { 0.9 }))
                    };
                    p.rect_stroke(node.rect, r, border, StrokeKind::Inside);

                    let dot_r = (3.0 * z).clamp(2.0, 4.0);
                    let dot_pos = pos2(node.rect.left() + Space::S12.pts() * z, node.rect.center().y);
                    p.circle_stroke(dot_pos, dot_r, Stroke::new(1.0, cs.neutral.text_muted.gamma_multiply(0.55 * alpha)));

                    let ink = if is_hovered || is_selected {
                        Ink::Primary.resolve(cs)
                    } else {
                        Ink::Secondary.resolve(cs)
                    }
                    .gamma_multiply(alpha);
                    let text_x = dot_pos.x + dot_r + Space::S8.pts() * z;
                    let text_y = node.name.metrics.box_top_for_optical_center(node.rect.center().y);
                    node.name.paint_at(p, pos2(text_x, text_y), ink);
                }
            }

            layout.hud_label.paint_at(p, layout.hud_pos, Ink::Tertiary.resolve(cs));
        });
    }

fn layout_node_miniature(state: &State, id: ComponentId, tile: Rect, z: f32, m: &MeasureCtx<'_>) -> NodeMiniature {
    match id {
        ComponentId::Button => {
            let props = button::Props::primary_accent("Save").compact();
            let measured = button::measure_max_width(&props, (tile.width() - Space::S16.pts() * z).max(32.0), m);
            let origin = pos2(
                tile.center().x - measured.rect.width() * 0.5,
                tile.center().y - measured.rect.height() * 0.5,
            );
            NodeMiniature::Button { props, layout: measured.at(origin) }
        }
        ComponentId::Checkbox => {
            let props = checkbox::Props::new(state.map_checkbox_val).label("Synced");
            let measured = checkbox::measure_max_width(&props, (tile.width() - Space::S16.pts() * z).max(32.0), m);
            let origin = pos2(
                tile.center().x - measured.rect.width() * 0.5,
                tile.center().y - measured.rect.height() * 0.5,
            );
            NodeMiniature::Checkbox { props, layout: measured.at(origin) }
        }
        ComponentId::Status => {
            let badge_props = badge::Props::new("Synced", status::Tone::Success).with_dot();
            let bm = badge::measure(&badge_props, m);
            let pos = pos2(tile.center().x - bm.rect.width() * 0.5, tile.top() + Space::S8.pts() * z);
            NodeMiniature::Status { badge_props, badge_layout: bm.at(pos) }
        }
        ComponentId::Typography => {
            let aa = shape_role_scaled(m, TextRole::Title, Some(Weight::Strong), "Aa", 72.0 * z, 1, z);
            let sub = shape_role_scaled(m, TextRole::Mono, Some(Weight::Regular), "14/20", 72.0 * z, 1, z);
            NodeMiniature::Typography { aa, sub }
        }
        ComponentId::Layout => {
            let inner = tile.shrink(Space::S8.pts() * z);
            let gap = Space::S4.pts() * z;
            let top_h = (inner.height() - gap) * 0.45;
            let bot_h = inner.height() - gap - top_h;
            let left_w = (inner.width() - gap) * 0.35;
            let b0 = Rect::from_min_size(inner.min, vec2(inner.width(), top_h));
            let b1 = Rect::from_min_size(pos2(inner.left(), inner.top() + top_h + gap), vec2(left_w, bot_h));
            let b2 = Rect::from_min_size(pos2(inner.left() + left_w + gap, inner.top() + top_h + gap), vec2(inner.width() - left_w - gap, bot_h));
            NodeMiniature::Layout { boxes: [b0, b1, b2] }
        }
        ComponentId::Interact => {
            let label = shape_role_scaled(
                m,
                TextRole::Mono,
                Some(Weight::Regular),
                "hover · press",
                tile.width() - Space::S16.pts() * z,
                1,
                z,
            );
            NodeMiniature::Interact { label }
        }
        ComponentId::FocusActions => {
            let path = shape_role_scaled(
                m,
                TextRole::Mono,
                Some(Weight::Regular),
                "App › Tree",
                tile.width() - Space::S16.pts() * z,
                1,
                z,
            );
            let chord = shape_role_scaled(
                m,
                TextRole::Mono,
                Some(Weight::Strong),
                "⌘K",
                40.0 * z,
                1,
                z,
            );
            NodeMiniature::FocusActions { path, chord }
        }
        ComponentId::TextInput => {
            let placeholder = shape_role_scaled(
                m,
                TextRole::Caption,
                Some(Weight::Regular),
                "Search vault…",
                (tile.width() - Space::S48.pts() * z).max(24.0),
                1,
                z,
            );
            NodeMiniature::TextInput { placeholder }
        }
        ComponentId::Controls => {
            let seg_a = shape_role_scaled(m, TextRole::Mono, Some(Weight::Strong), "A", 24.0 * z, 1, z);
            let seg_b = shape_role_scaled(m, TextRole::Mono, Some(Weight::Regular), "B", 24.0 * z, 1, z);
            NodeMiniature::Controls { seg_a, seg_b }
        }
        ComponentId::Callout => {
            let title = shape_role_scaled(
                m,
                TextRole::Caption,
                Some(Weight::Strong),
                "Synced",
                (tile.width() - Space::S48.pts() * z).max(24.0),
                1,
                z,
            );
            NodeMiniature::Callout { title }
        }
        ComponentId::Overlay => {
            let row_a = shape_role_scaled(
                m,
                TextRole::Caption,
                Some(Weight::Regular),
                "Palette",
                (tile.width() - Space::S64.pts() * z).max(24.0),
                1,
                z,
            );
            let keycap = shape_role_scaled(m, TextRole::Mono, Some(Weight::Regular), "⌘K", 32.0 * z, 1, z);
            NodeMiniature::Overlay { row_a, keycap }
        }
        ComponentId::Picker => {
            let trigger = shape_role_scaled(
                m,
                TextRole::Caption,
                Some(Weight::Strong),
                "Sonnet ▾",
                (tile.width() - Space::S32.pts() * z).max(28.0),
                1,
                z,
            );
            let item = shape_role_scaled(
                m,
                TextRole::Caption,
                Some(Weight::Regular),
                "/table",
                (tile.width() - Space::S32.pts() * z).max(28.0),
                1,
                z,
            );
            NodeMiniature::Picker { trigger, item }
        }
        ComponentId::Disclosure => {
            let title = shape_role_scaled(
                m,
                TextRole::Caption,
                Some(Weight::Strong),
                "4 tool calls",
                (tile.width() - Space::S48.pts() * z).max(28.0),
                1,
                z,
            );
            let meta = shape_role_scaled(m, TextRole::Mono, Some(Weight::Regular), "4×", 24.0 * z, 1, z);
            NodeMiniature::Disclosure { title, meta }
        }
        ComponentId::Composer => {
            let prompt = shape_role_scaled(
                m,
                TextRole::Caption,
                Some(Weight::Regular),
                "Message…",
                (tile.width() - Space::S32.pts() * z).max(28.0),
                1,
                z,
            );
            let pill = shape_role_scaled(
                m,
                TextRole::Caption,
                Some(Weight::Strong),
                "TS",
                28.0 * z,
                1,
                z,
            );
            NodeMiniature::Composer { prompt, pill }
        }
        ComponentId::ToolActivity => {
            let header = shape_role_scaled(
                m,
                TextRole::Caption,
                Some(Weight::Strong),
                "Parallel",
                (tile.width() - Space::S48.pts() * z).max(28.0),
                1,
                z,
            );
            let badge = shape_role_scaled(m, TextRole::Mono, Some(Weight::Regular), "4×", 24.0 * z, 1, z);
            NodeMiniature::ToolActivity { header, badge }
        }
        ComponentId::ToolPermissions => {
            let row1 = shape_role_scaled(m, TextRole::Caption, Some(Weight::Strong), "Sync", 48.0 * z, 1, z);
            let pill1 = shape_role_scaled(m, TextRole::Caption, Some(Weight::Regular), "Allow", 36.0 * z, 1, z);
            let row2 = shape_role_scaled(m, TextRole::Caption, Some(Weight::Strong), "Share", 48.0 * z, 1, z);
            let pill2 = shape_role_scaled(m, TextRole::Caption, Some(Weight::Regular), "Mixed", 38.0 * z, 1, z);
            NodeMiniature::ToolPermissions { row1, pill1, row2, pill2 }
        }
        ComponentId::ApprovalDeck => {
            let title = shape_role_scaled(m, TextRole::Caption, Some(Weight::Strong), "Edit note", (tile.width() - Space::S32.pts() * z).max(28.0), 1, z);
            let allow = shape_role_scaled(m, TextRole::Caption, Some(Weight::Strong), "Allow", 40.0 * z, 1, z);
            NodeMiniature::ApprovalDeck { title, allow }
        }
        ComponentId::StatusBanner => {
            let label = shape_role_scaled(m, TextRole::Caption, Some(Weight::Strong), "Queued", (tile.width() - Space::S32.pts() * z).max(28.0), 1, z);
            NodeMiniature::StatusBanner { label }
        }
        ComponentId::Threads => {
            let badge = shape_role_scaled(m, TextRole::Mono, Some(Weight::Strong), "Pin", 36.0 * z, 1, z);
            NodeMiniature::Threads { badge }
        }
        _ => NodeMiniature::None,
    }
}

fn paint_node_miniature(
    state: &State,
    node: &MapNodeLayout,
    z: f32,
    alpha: f32,
    cs: &ColorSystem,
    p: &mut PaintCtx<'_>,
) {
    let tile = node.tile_rect;
    match (node.id, &node.miniature) {
        (ComponentId::Button, NodeMiniature::Button { props, layout }) => {
            button::paint(&state.map_button_state, props, layout, cs, p);
        }
        (ComponentId::Checkbox, NodeMiniature::Checkbox { props, layout }) => {
            checkbox::paint(&state.map_checkbox_state, props, layout, cs, p);
        }
        (ComponentId::Status, NodeMiniature::Status { badge_props, badge_layout }) => {
            badge::paint(badge_props, badge_layout, cs, p);
            let bar = Rect::from_min_size(
                pos2(tile.left() + Space::S16.pts() * z, tile.bottom() - Space::S16.pts() * z),
                vec2((tile.width() - Space::S32.pts() * z).max(20.0), (Space::S4.pts() * z).max(3.0)),
            );
            paint_progress_bar(p, bar, 0.68, status::Tone::Accent, cs);
        }
        (ComponentId::Color, _) => {
            let inner = tile.shrink(Space::S12.pts() * z);
            let hues = [Hue::Red, Hue::Yellow, Hue::Green, Hue::Cyan, Hue::Blue, Hue::Magenta];
            let neutral_samples = [
                cs.neutral.subtle,
                cs.neutral.fill,
                cs.neutral.border,
                cs.neutral.text_muted,
                cs.neutral.text_secondary,
                cs.neutral.text_primary,
            ];
            let gap = Space::S4.pts() * z;
            let sw = ((inner.width() - gap * 5.0) / 6.0).max(4.0);
            let sh = ((inner.height() - gap) * 0.5).max(6.0);
            let rad = (Space::S4.pts() * z).max(2.0);
            for (i, h) in hues.into_iter().enumerate() {
                let x = inner.left() + i as f32 * (sw + gap);
                p.rect_filled(Rect::from_min_size(pos2(x, inner.top()), vec2(sw, sh)), rad, cs.hue(h).solid.gamma_multiply(alpha));
                p.rect_filled(Rect::from_min_size(pos2(x, inner.top() + sh + gap), vec2(sw, sh)), rad, neutral_samples[i].gamma_multiply(alpha));
            }
        }
        (ComponentId::Space, _) => {
            let inner = tile.shrink2(vec2(Space::S16.pts() * z, Space::S12.pts() * z));
            let widths = [0.22, 0.42, 0.68, 1.0];
            let row_h = inner.height() / 4.0;
            for (i, frac) in widths.into_iter().enumerate() {
                let r = Rect::from_min_size(
                    pos2(inner.left(), inner.top() + i as f32 * row_h + Space::Micro.pts() * z),
                    vec2((inner.width() * frac).max(6.0), (row_h - Space::S4.pts() * z).max(3.0)),
                );
                p.rect_filled(r, Space::Micro.pts() * z, cs.accent().solid.gamma_multiply(alpha * (0.45 + 0.18 * i as f32)));
            }
        }
        (ComponentId::Typography, NodeMiniature::Typography { aa, sub }) => {
            let gap = Space::S8.pts() * z;
            let total_w = aa.width() + gap + sub.width();
            let x = tile.center().x - total_w * 0.5;
            let ay = aa.metrics.box_top_for_optical_center(tile.center().y);
            let sy = sub.metrics.box_top_for_optical_center(tile.center().y + Space::Micro.pts() * z);
            aa.paint_at(p, pos2(x, ay), Ink::Primary.resolve(cs).gamma_multiply(alpha));
            sub.paint_at(p, pos2(x + aa.width() + gap, sy), Ink::Tertiary.resolve(cs).gamma_multiply(alpha));
        }
        (ComponentId::Icon, _) => {
            let cy = tile.center().y;
            let sz = (16.0 * z).clamp(11.0, 26.0);
            let dx = (Space::S24.pts() + Space::S4.pts()) * z;
            p.with_opacity(alpha, |p| {
                paint_file_icon(p, pos2(tile.center().x - dx, cy), sz, FileIcon::Folder, FileIconTone::Color, None, cs);
                paint_icon_centered(p, tile.center(), phosphor::PUSH_PIN, sz, IconVariant::Duotone, Ink::Accent.resolve(cs));
                paint_file_icon(p, pos2(tile.center().x + dx, cy), sz, FileIcon::Note, FileIconTone::Color, None, cs);
            });
        }
        (ComponentId::Surface, _) => {
            let card = Rect::from_center_size(tile.center(), vec2(tile.width() * 0.56, tile.height() * 0.52));
            let rad = (Radii::CHIP * z).max(3.0);
            p.with_opacity(alpha, |p| {
                paint_card(p, card, rad, lb_ui::tokens::SurfaceGround::Elevated.fill(cs), cs);
                if alpha > 0.5 {
                    paint_focus_halo(p, card, rad, cs);
                }
            });
        }
        (ComponentId::Motion, _) => {
            let inner = tile.shrink(Space::S16.pts() * z);
            let p0 = pos2(inner.left(), inner.bottom());
            let p1 = pos2(inner.left() + inner.width() * 0.14, inner.top());
            let p2 = pos2(inner.left() + inner.width() * 0.45, inner.top());
            let p3 = pos2(inner.right(), inner.top());
            p.add_shape(Shape::CubicBezier(CubicBezierShape::from_points_stroke(
                [p0, p1, p2, p3],
                false,
                Color32::TRANSPARENT,
                Stroke::new((1.8 * z).max(1.2), cs.accent().solid.gamma_multiply(alpha)),
            )));
            p.circle_filled(p0, (3.0 * z).max(2.0), cs.neutral.text_muted.gamma_multiply(alpha));
            p.circle_filled(p3, (3.5 * z).max(2.2), cs.accent().solid.gamma_multiply(alpha));
        }
        (ComponentId::Layout, NodeMiniature::Layout { boxes }) => {
            let rad = (Radii::inner(Radii::SURFACE, Space::S8.pts()) * z).max(2.0);
            for (i, r) in boxes.iter().enumerate() {
                let fill = if i == 0 { cs.accent().tint_fill } else { cs.neutral.fill }.gamma_multiply(alpha);
                let bdr = if i == 0 { cs.accent().border } else { cs.neutral.border }.gamma_multiply(alpha);
                p.rect_filled(*r, rad, fill);
                p.rect_stroke(*r, rad, Stroke::new(1.0, bdr), StrokeKind::Inside);
            }
        }
        (ComponentId::Interact, NodeMiniature::Interact { label }) => {
            let pill = Rect::from_center_size(tile.center(), vec2(tile.width() * 0.78, tile.height() * 0.50));
            let hov = state.hovered == Some(ComponentId::Interact);
            let fill = if hov { cs.accent().tint_fill } else { cs.neutral.fill }.gamma_multiply(alpha);
            let bdr = if hov { cs.accent().border_strong } else { cs.neutral.border }.gamma_multiply(alpha);
            p.rect_filled(pill, Radii::pill(pill.height()), fill);
            p.rect_stroke(pill, Radii::pill(pill.height()), Stroke::new(1.0, bdr), StrokeKind::Inside);
            label.paint_centered(p, pill, Ink::Secondary.resolve(cs).gamma_multiply(alpha));
        }
        (ComponentId::FocusActions, NodeMiniature::FocusActions { path, chord }) => {
            let inner = tile.shrink(Space::S12.pts() * z);
            let gap = Space::S4.pts() * z;
            let kbd_w = (chord.width() + Space::S12.pts() * z).max(24.0 * z);
            let row_h = (inner.height() * 0.62).max(16.0 * z);
            let row_y = inner.center().y - row_h * 0.5;
            let focus_box = Rect::from_min_size(
                pos2(inner.left(), row_y),
                vec2((inner.width() - kbd_w - gap).max(24.0 * z), row_h),
            );
            let kbd_box = Rect::from_min_size(
                pos2(focus_box.right() + gap, row_y),
                vec2(kbd_w, row_h),
            );
            let rad = (Radii::CHIP * z).max(3.0);
            p.with_opacity(alpha, |p| {
                p.rect_filled(focus_box, rad, cs.accent().tint_bg);
                if alpha > 0.5 {
                    paint_focus_halo(p, focus_box, rad, cs);
                }
                path.paint_centered(p, focus_box, cs.accent().ink);
                p.rect_filled(kbd_box, rad, cs.neutral.fill);
                p.rect_stroke(kbd_box, rad, Stroke::new(1.0, cs.neutral.border), StrokeKind::Inside);
                chord.paint_centered(p, kbd_box, Ink::Primary.resolve(cs));
            });
        }
        (ComponentId::TextInput, NodeMiniature::TextInput { placeholder }) => {
            let field = Rect::from_center_size(
                tile.center(),
                vec2(tile.width() * 0.82, (24.0 * z).clamp(14.0, 32.0)),
            );
            let rad = Radii::pill(field.height());
            p.with_opacity(alpha, |p| {
                p.rect_filled(field, rad, cs.neutral.subtle);
                p.rect_stroke(field, rad, Stroke::new(1.0, cs.accent().border), StrokeKind::Inside);
                if alpha > 0.5 {
                    paint_focus_halo(p, field, rad, cs);
                }
                let icon_x = field.left() + Space::S12.pts() * z;
                paint_icon_centered(
                    p,
                    pos2(icon_x, field.center().y),
                    phosphor::SEARCH,
                    (11.0 * z).clamp(8.0, 16.0),
                    IconVariant::Regular,
                    Ink::Tertiary.resolve(cs),
                );
                let text_x = icon_x + Space::S8.pts() * z;
                let text_y = placeholder.metrics.box_top_for_optical_center(field.center().y);
                placeholder.paint_at(p, pos2(text_x, text_y), Ink::Secondary.resolve(cs));
                // Crisp accent caret bar
                let cx = (text_x + placeholder.width() + 2.0 * z).min(field.right() - Space::S8.pts() * z);
                let ch = field.height() * 0.52;
                p.line_segment(
                    [pos2(cx, field.center().y - ch * 0.5), pos2(cx, field.center().y + ch * 0.5)],
                    Stroke::new((1.5 * z).max(1.0), cs.accent().solid),
                );
            });
        }
        (ComponentId::Controls, NodeMiniature::Controls { seg_a, seg_b }) => {
            let inner = tile.shrink2(vec2(Space::S12.pts() * z, Space::S12.pts() * z));
            p.with_opacity(alpha, |p| {
                // Top row: mini ON Switch + mini RaisedThumb Segmented pill
                let top_cy = inner.top() + inner.height() * 0.28;
                let sw_w = (26.0 * z).clamp(16.0, 36.0);
                let sw_h = (14.0 * z).clamp(9.0, 20.0);
                let sw_rect = Rect::from_min_size(
                    pos2(inner.left(), top_cy - sw_h * 0.5),
                    vec2(sw_w, sw_h),
                );
                p.rect_filled(sw_rect, Radii::pill(sw_h), cs.accent().solid);
                let thumb_r = (sw_h * 0.5 - 2.0 * z).max(2.5);
                p.circle_filled(pos2(sw_rect.right() - thumb_r - 2.0 * z, top_cy), thumb_r, cs.accent().on_solid);

                let seg_x = sw_rect.right() + Space::S8.pts() * z;
                let seg_w = (inner.right() - seg_x).max(24.0 * z);
                let seg_h = (18.0 * z).clamp(12.0, 24.0);
                let seg_rect = Rect::from_min_size(pos2(seg_x, top_cy - seg_h * 0.5), vec2(seg_w, seg_h));
                let seg_r = (Radii::CHIP * z).max(3.0);
                p.rect_filled(seg_rect, seg_r, cs.neutral.subtle);
                let half_w = (seg_w - 4.0 * z) * 0.5;
                let tab_a = Rect::from_min_size(
                    pos2(seg_rect.left() + 2.0 * z, seg_rect.top() + 2.0 * z),
                    vec2(half_w, seg_h - 4.0 * z),
                );
                let tab_b = Rect::from_min_size(
                    pos2(tab_a.right(), tab_a.top()),
                    vec2(half_w, seg_h - 4.0 * z),
                );
                p.rect_filled(tab_a, (seg_r - 1.5 * z).max(2.0), lb_ui::tokens::SurfaceGround::Elevated.fill(cs));
                seg_a.paint_centered(p, tab_a, Ink::Primary.resolve(cs));
                seg_b.paint_centered(p, tab_b, Ink::Tertiary.resolve(cs));

                // Bottom row: discrete step slider track + thumb
                let bot_cy = inner.bottom() - inner.height() * 0.22;
                let track_h = (4.0 * z).clamp(2.5, 6.0);
                let track = Rect::from_min_size(
                    pos2(inner.left(), bot_cy - track_h * 0.5),
                    vec2(inner.width(), track_h),
                );
                let tr = Radii::pill(track_h);
                p.rect_filled(track, tr, cs.neutral.fill);
                let fill_w = track.width() * 0.66;
                p.rect_filled(
                    Rect::from_min_size(track.min, vec2(fill_w, track_h)),
                    tr,
                    cs.accent().solid,
                );
                let dot_c = pos2(track.left() + fill_w, bot_cy);
                let r_dot = (4.5 * z).clamp(3.0, 6.5);
                p.circle_filled(dot_c, r_dot, cs.neutral.canvas);
                p.circle_stroke(dot_c, r_dot, Stroke::new((1.5 * z).max(1.0), cs.accent().solid));
            });
        }
        (ComponentId::Callout, NodeMiniature::Callout { title }) => {
            let card = tile.shrink2(vec2(Space::S12.pts() * z, Space::S12.pts() * z));
            let rad = (Radii::CHIP * z).max(3.0);
            p.with_opacity(alpha, |p| {
                p.rect_filled(card, rad, cs.accent().tint_bg);
                let rail_w = (3.0 * z).max(2.0);
                let rail = Rect::from_min_max(
                    pos2(card.left() + 4.0 * z, card.top() + 5.0 * z),
                    pos2(card.left() + 4.0 * z + rail_w, card.bottom() - 5.0 * z),
                );
                p.rect_filled(rail, Radii::pill(rail_w), cs.accent().solid);
                let icon_c = pos2(rail.right() + Space::S12.pts() * z, card.top() + 13.0 * z);
                paint_icon_centered(
                    p,
                    icon_c,
                    phosphor::LIGHTBULB,
                    (11.0 * z).clamp(8.0, 16.0),
                    IconVariant::Regular,
                    cs.accent().ink,
                );
                let tx = icon_c.x + Space::S8.pts() * z;
                let ty = title.metrics.box_top_for_optical_center(icon_c.y);
                title.paint_at(p, pos2(tx, ty), Ink::Primary.resolve(cs));
                // Quiet muted body line beneath title
                let bar_y = card.bottom() - 12.0 * z;
                let bar_h = (4.0 * z).clamp(2.5, 5.0);
                let bar_w = (card.right() - tx - Space::S8.pts() * z).max(16.0);
                p.rect_filled(
                    Rect::from_min_size(pos2(tx, bar_y), vec2(bar_w, bar_h)),
                    Radii::pill(bar_h),
                    cs.neutral.border.gamma_multiply(0.75),
                );
            });
        }
        (ComponentId::ScrollView, _) => {
            let box_r = tile.shrink2(vec2(Space::S16.pts() * z, Space::S8.pts() * z));
            let rad = (Radii::CHIP * z).max(3.0);
            p.with_opacity(alpha, |p| {
                p.rect_filled(box_r, rad, cs.neutral.subtle);
                p.rect_stroke(box_r, rad, hairline(cs), StrokeKind::Inside);
                let row_gap = 4.0 * z;
                let row_h = ((box_r.height() - row_gap * 5.0) / 4.0).max(3.0);
                let bar_right = box_r.right() - 12.0 * z;
                let widths = [0.75, 0.92, 0.65, 0.84];
                for (i, frac) in widths.into_iter().enumerate() {
                    let y = box_r.top() + row_gap + i as f32 * (row_h + row_gap);
                    let w = ((bar_right - box_r.left() - 8.0 * z) * frac).max(8.0);
                    let col = if i == 0 || i == 3 {
                        cs.neutral.border.gamma_multiply(0.45)
                    } else if i == 1 {
                        cs.accent().tint_fill
                    } else {
                        cs.neutral.fill_hover
                    };
                    p.rect_filled(
                        Rect::from_min_size(pos2(box_r.left() + 6.0 * z, y), vec2(w, row_h)),
                        (2.5 * z).max(1.5),
                        col,
                    );
                }
                // Floating OnHover vertical scrollbar thumb
                let sb_w = (4.0 * z).clamp(2.5, 6.0);
                let sb_h = (box_r.height() * 0.42).max(10.0);
                let sb = Rect::from_min_size(
                    pos2(box_r.right() - sb_w - 3.0 * z, box_r.top() + box_r.height() * 0.22),
                    vec2(sb_w, sb_h),
                );
                p.rect_filled(sb, Radii::pill(sb_w), cs.neutral.border_strong);
            });
        }
        (ComponentId::Overlay, NodeMiniature::Overlay { row_a, keycap }) => {
            let card = tile.shrink2(vec2(Space::S12.pts() * z, Space::S8.pts() * z));
            let rad = (Radii::CHIP * z).max(3.0);
            p.with_opacity(alpha, |p| {
                paint_card(p, card, rad, lb_ui::tokens::SurfaceGround::Elevated.fill(cs), cs);
                let r1 = Rect::from_min_size(
                    pos2(card.left() + 4.0 * z, card.top() + 5.0 * z),
                    vec2(card.width() - 8.0 * z, (card.height() - 12.0 * z) * 0.54),
                );
                p.rect_filled(r1, (3.0 * z).max(2.0), cs.neutral.fill_hover);
                let ty = row_a.metrics.box_top_for_optical_center(r1.center().y);
                row_a.paint_at(p, pos2(r1.left() + 6.0 * z, ty), Ink::Primary.resolve(cs));
                let kc_w = (keycap.width() + 8.0 * z).max(16.0 * z);
                let kc_h = (r1.height() - 4.0 * z).max(10.0 * z);
                let kc_r = Rect::from_min_size(
                    pos2(r1.right() - kc_w - 3.0 * z, r1.center().y - kc_h * 0.5),
                    vec2(kc_w, kc_h),
                );
                p.rect_filled(kc_r, (2.5 * z).max(1.5), cs.neutral.fill);
                keycap.paint_centered(p, kc_r, Ink::Secondary.resolve(cs));
                // Quiet second row bar
                let r2_y = r1.bottom() + 5.0 * z;
                let r2_h = (4.0 * z).clamp(2.5, 5.0);
                p.rect_filled(
                    Rect::from_min_size(pos2(r1.left() + 6.0 * z, r2_y), vec2(r1.width() * 0.55, r2_h)),
                    Radii::pill(r2_h),
                    cs.neutral.border.gamma_multiply(0.7),
                );
            });
        }
        (ComponentId::Picker, NodeMiniature::Picker { trigger, item }) => {
            let inner = tile.shrink2(vec2(Space::S12.pts() * z, Space::S8.pts() * z));
            p.with_opacity(alpha, |p| {
                // Top compact trigger pill
                let trig_h = (17.0 * z).clamp(11.0, 22.0);
                let trig_w = (trigger.width() + Space::S16.pts() * z).min(inner.width());
                let trig = Rect::from_min_size(inner.min, vec2(trig_w, trig_h));
                let trig_r = (Radii::CHIP * z).max(3.0);
                p.rect_filled(trig, trig_r, cs.accent().tint_fill);
                trigger.paint_centered(p, trig, cs.accent().ink);

                // Anchored floating popover card below trigger
                let pop_top = trig.bottom() + 3.0 * z;
                let pop = Rect::from_min_max(pos2(inner.left(), pop_top), inner.max);
                let pop_r = (Radii::CHIP * z).max(3.0);
                paint_card(p, pop, pop_r, lb_ui::tokens::SurfaceGround::Elevated.fill(cs), cs);
                let row_h = (pop.height() * 0.56).max(10.0);
                let row = Rect::from_min_size(
                    pos2(pop.left() + 3.0 * z, pop.top() + 3.0 * z),
                    vec2(pop.width() - 6.0 * z, row_h),
                );
                p.rect_filled(row, (2.5 * z).max(1.5), cs.neutral.fill_hover);
                let iy = item.metrics.box_top_for_optical_center(row.center().y);
                item.paint_at(p, pos2(row.left() + 5.0 * z, iy), cs.accent().ink);
                // Tiny slider bar at bottom of picker menu
                let bar_y = pop.bottom() - 5.0 * z;
                let bar_h = (2.5 * z).max(2.0);
                p.rect_filled(
                    Rect::from_min_size(pos2(pop.left() + 6.0 * z, bar_y), vec2(pop.width() - 12.0 * z, bar_h)),
                    Radii::pill(bar_h),
                    cs.neutral.fill,
                );
                p.rect_filled(
                    Rect::from_min_size(pos2(pop.left() + 6.0 * z, bar_y), vec2((pop.width() - 12.0 * z) * 0.6, bar_h)),
                    Radii::pill(bar_h),
                    cs.accent().solid,
                );
            });
        }
        (ComponentId::Disclosure, NodeMiniature::Disclosure { title, meta }) => {
            let inner = tile.shrink2(vec2(Space::S12.pts() * z, Space::S8.pts() * z));
            p.with_opacity(alpha, |p| {
                let row_h = (16.0 * z).clamp(11.0, 20.0);
                let row = Rect::from_min_size(inner.min, vec2(inner.width(), row_h));
                p.rect_filled(row, (Radii::CHIP * z).max(3.0), cs.neutral.fill);
                paint_icon_centered(
                    p,
                    pos2(row.left() + 7.0 * z, row.center().y),
                    phosphor::CARET_DOWN,
                    (9.0 * z).clamp(6.0, 12.0),
                    IconVariant::Regular,
                    Ink::Secondary.resolve(cs),
                );
                let ty = title.metrics.box_top_for_optical_center(row.center().y);
                title.paint_at(p, pos2(row.left() + 14.0 * z, ty), Ink::Primary.resolve(cs));
                let my = meta.metrics.box_top_for_optical_center(row.center().y);
                meta.paint_at(p, pos2(row.right() - meta.width() - 5.0 * z, my), cs.accent().ink);
                // Guide line + 2 indented skeleton lines
                let gx = row.left() + 7.0 * z;
                p.line_segment(
                    [pos2(gx, row.bottom() + 3.0 * z), pos2(gx, inner.bottom() - 2.0 * z)],
                    Stroke::new(1.0, cs.neutral.border),
                );
                for (i, frac) in [(0, 0.72_f32), (1, 0.52_f32)] {
                    let ly = row.bottom() + (6.0 + i as f32 * 8.0) * z;
                    let lh = (4.0 * z).clamp(2.5, 5.0);
                    p.rect_filled(
                        Rect::from_min_size(
                            pos2(gx + 8.0 * z, ly),
                            vec2((inner.width() - 18.0 * z) * frac, lh),
                        ),
                        Radii::pill(lh),
                        cs.neutral.border,
                    );
                }
            });
        }
        (ComponentId::Composer, NodeMiniature::Composer { prompt, pill }) => {
            let card = tile.shrink2(vec2(Space::S8.pts() * z, Space::S8.pts() * z));
            let rad = (Radii::CHIP * z).max(4.0);
            p.with_opacity(alpha, |p| {
                paint_card(p, card, rad, lb_ui::tokens::SurfaceGround::Elevated.fill(cs), cs);
                prompt.paint_at(
                    p,
                    pos2(card.left() + 7.0 * z, card.top() + 5.0 * z),
                    Ink::Tertiary.resolve(cs),
                );
                // Bottom toolbar row: pill on left, accent send square on right
                let bar_y = card.bottom() - 15.0 * z;
                let pill_h = (11.0 * z).clamp(8.0, 14.0);
                let pill_w = (pill.width() + 10.0 * z).max(20.0 * z);
                let pill_r = Rect::from_min_size(pos2(card.left() + 6.0 * z, bar_y), vec2(pill_w, pill_h));
                p.rect_filled(pill_r, (3.0 * z).max(2.0), cs.accent().tint_fill);
                pill.paint_centered(p, pill_r, cs.accent().ink);
                let btn_s = pill_h;
                let send_r = Rect::from_min_size(pos2(card.right() - btn_s - 5.0 * z, bar_y), vec2(btn_s, btn_s));
                p.rect_filled(send_r, (3.0 * z).max(2.0), cs.accent().solid);
            });
        }
        (ComponentId::ToolActivity, NodeMiniature::ToolActivity { header, badge }) => {
            let inner = tile.shrink2(vec2(Space::S12.pts() * z, Space::S8.pts() * z));
            p.with_opacity(alpha, |p| {
                let top_h = (13.0 * z).clamp(9.0, 16.0);
                let ty = header.metrics.box_top_for_optical_center(inner.top() + top_h * 0.5);
                header.paint_at(p, pos2(inner.left(), ty), Ink::Primary.resolve(cs));
                let bw = (badge.width() + 8.0 * z).max(16.0 * z);
                let br = Rect::from_min_size(pos2(inner.right() - bw, inner.top()), vec2(bw, top_h));
                p.rect_filled(br, Radii::pill(top_h), cs.accent().tint_fill);
                badge.paint_centered(p, br, cs.accent().ink);
                // Accent parallel rail + 3 concurrent lane bars with status dots
                let rail_top = inner.top() + top_h + 4.0 * z;
                let rail_x = inner.left() + 3.0 * z;
                p.line_segment(
                    [pos2(rail_x, rail_top), pos2(rail_x, inner.bottom() - 2.0 * z)],
                    Stroke::new((2.0 * z).clamp(1.5, 3.0), cs.accent().border_strong),
                );
                for (i, (done, frac)) in [(true, 0.72_f32), (false, 0.84), (false, 0.58)].into_iter().enumerate() {
                    let ly = rail_top + (3.0 + i as f32 * 8.0) * z;
                    let dot_r = (2.2 * z).clamp(1.5, 3.0);
                    paint_status_dot(
                        p,
                        pos2(rail_x + 8.0 * z, ly + dot_r),
                        dot_r,
                        if done { status::Tone::Success } else { status::Tone::Accent },
                        cs,
                    );
                    let bh = (4.0 * z).clamp(2.5, 5.0);
                    p.rect_filled(
                        Rect::from_min_size(
                            pos2(rail_x + 15.0 * z, ly + dot_r - bh * 0.5),
                            vec2((inner.width() - 20.0 * z) * frac, bh),
                        ),
                        Radii::pill(bh),
                        if done { cs.neutral.border } else { cs.accent().tint_fill },
                    );
                }
            });
        }
        (ComponentId::ToolPermissions, NodeMiniature::ToolPermissions { row1, pill1, row2, pill2 }) => {
            let inner = tile.shrink2(vec2(Space::S12.pts() * z, Space::S8.pts() * z));
            p.with_opacity(alpha, |p| {
                let row_h = (inner.height() - 4.0 * z) * 0.5;
                let pill_h = (13.0 * z).clamp(9.0, 16.0);
                for (i, (lbl, pill, tone)) in [
                    (row1, pill1, status::Tone::Success),
                    (row2, pill2, status::Tone::Accent),
                ]
                .into_iter()
                .enumerate()
                {
                    let ry = inner.top() + i as f32 * (row_h + 4.0 * z);
                    let row_r = Rect::from_min_size(pos2(inner.left(), ry), vec2(inner.width(), row_h));
                    p.rect_filled(row_r, (4.0 * z).max(2.0), cs.neutral.subtle);
                    let dot_r = (2.2 * z).clamp(1.5, 3.0);
                    paint_status_dot(p, pos2(row_r.left() + 7.0 * z, row_r.center().y), dot_r, tone, cs);
                    let ty = lbl.metrics.box_top_for_optical_center(row_r.center().y);
                    lbl.paint_at(p, pos2(row_r.left() + 14.0 * z, ty), Ink::Primary.resolve(cs));
                    let pw = (pill.width() + 8.0 * z).max(24.0 * z);
                    let pr = Rect::from_min_size(
                        pos2(row_r.right() - pw - 4.0 * z, row_r.center().y - pill_h * 0.5),
                        vec2(pw, pill_h),
                    );
                    let (bg, fg) = match tone {
                        status::Tone::Success => (cs.success().tint_fill, cs.success().ink),
                        _ => (cs.accent().tint_fill, cs.accent().ink),
                    };
                    p.rect_filled(pr, Radii::pill(pill_h), bg);
                    pill.paint_centered(p, pr, fg);
                }
            });
        }
        (ComponentId::StickyViewport, _) => {
            let box_r = tile.shrink2(vec2(Space::S16.pts() * z, Space::S8.pts() * z));
            let rad = (Radii::CHIP * z).max(3.0);
            p.with_opacity(alpha, |p| {
                p.rect_filled(box_r, rad, cs.neutral.subtle);
                p.rect_stroke(box_r, rad, hairline(cs), StrokeKind::Inside);
                let pill_s = (13.0 * z).clamp(9.0, 16.0);
                let pill = Rect::from_min_size(
                    pos2(box_r.center().x - pill_s * 0.5, box_r.bottom() - pill_s - 4.0 * z),
                    vec2(pill_s, pill_s),
                );
                paint_card(p, pill, Radii::pill(pill_s), lb_ui::tokens::SurfaceGround::Elevated.fill(cs), cs);
                paint_icon_centered(
                    p,
                    pill.center(),
                    phosphor::ARROW_DOWN,
                    (8.0 * z).clamp(6.0, 11.0),
                    IconVariant::Regular,
                    cs.accent().ink,
                );
            });
        }
        (ComponentId::MessageBubble, _) => {
            let inner = tile.shrink2(vec2(Space::S12.pts() * z, Space::S12.pts() * z));
            p.with_opacity(alpha, |p| {
                let bw = inner.width() * 0.78;
                let bh = (inner.height() * 0.62).max(16.0);
                let bubble = Rect::from_min_size(pos2(inner.right() - bw, inner.top()), vec2(bw, bh));
                p.rect_filled(bubble, (Radii::CHIP * z).max(4.0), cs.neutral.fill);
                let lh = (4.0 * z).clamp(2.5, 5.0);
                p.rect_filled(
                    Rect::from_min_size(pos2(bubble.left() + 6.0 * z, bubble.top() + 6.0 * z), vec2(bw * 0.72, lh)),
                    Radii::pill(lh),
                    cs.neutral.text_muted,
                );
                p.rect_filled(
                    Rect::from_min_size(pos2(bubble.left() + 6.0 * z, bubble.top() + 13.0 * z), vec2(bw * 0.48, lh)),
                    Radii::pill(lh),
                    cs.neutral.border_strong,
                );
            });
        }
        (ComponentId::WorkTrace, _) => {
            let inner = tile.shrink2(vec2(Space::S12.pts() * z, Space::S8.pts() * z));
            p.with_opacity(alpha, |p| {
                let gx = inner.left() + 5.0 * z;
                p.line_segment([pos2(gx, inner.top() + 4.0 * z), pos2(gx, inner.bottom() - 4.0 * z)], hairline(cs));
                for (i, tone) in [status::Tone::Success, status::Tone::Accent, status::Tone::Neutral].into_iter().enumerate() {
                    let y = inner.top() + (8.0 + i as f32 * 13.0) * z;
                    paint_status_dot(p, pos2(gx + 8.0 * z, y), (2.2 * z).clamp(1.5, 3.0), tone, cs);
                    let bh = (4.0 * z).clamp(2.5, 5.0);
                    p.rect_filled(
                        Rect::from_min_size(pos2(gx + 15.0 * z, y - bh * 0.5), vec2((inner.width() - 22.0 * z) * (0.8 - i as f32 * 0.14), bh)),
                        Radii::pill(bh),
                        cs.neutral.border,
                    );
                }
            });
        }
        (ComponentId::AssistantReply, _) => {
            let inner = tile.shrink2(vec2(Space::S12.pts() * z, Space::S12.pts() * z));
            p.with_opacity(alpha, |p| {
                let lh = (4.0 * z).clamp(2.5, 5.0);
                for (i, frac) in [0.92_f32, 0.84, 0.62].into_iter().enumerate() {
                    let y = inner.top() + i as f32 * 9.0 * z;
                    p.rect_filled(
                        Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width() * frac, lh)),
                        Radii::pill(lh),
                        cs.neutral.border_strong,
                    );
                }
            });
        }
        (ComponentId::TurnMinimap, _) => {
            let inner = tile.shrink2(vec2(Space::S12.pts() * z, Space::S8.pts() * z));
            p.with_opacity(alpha, |p| {
                let rx = inner.right() - 2.0 * z;
                let widths = [8.0_f32, 12.0, 18.0, 12.0, 8.0];
                for (i, tw) in widths.into_iter().enumerate() {
                    let y = inner.top() + (6.0 + i as f32 * 8.0) * z;
                    let w = (tw * z).max(4.0);
                    let h = (2.5 * z).max(2.0);
                    p.rect_filled(
                        Rect::from_min_size(pos2(rx - w, y), vec2(w, h)),
                        Radii::pill(h),
                        if i == 2 { cs.accent().solid } else { cs.neutral.border_strong },
                    );
                }
                let pop = Rect::from_min_size(pos2(inner.left(), inner.center().y - 11.0 * z), vec2(inner.width() * 0.56, 22.0 * z));
                paint_card(p, pop, (Radii::CHIP * z).max(3.0), lb_ui::tokens::SurfaceGround::Elevated.fill(cs), cs);
            });
        }
        (ComponentId::ApprovalDeck, NodeMiniature::ApprovalDeck { title, allow }) => {
            let card = tile.shrink2(vec2(Space::S8.pts() * z, Space::S8.pts() * z));
            p.with_opacity(alpha, |p| {
                paint_card(p, card, (Radii::CHIP * z).max(4.0), lb_ui::tokens::SurfaceGround::Elevated.fill(cs), cs);
                title.paint_at(p, pos2(card.left() + 7.0 * z, card.top() + 6.0 * z), Ink::Primary.resolve(cs));
                let bh = (12.0 * z).clamp(8.0, 15.0);
                let bw = (allow.width() + 10.0 * z).max(24.0 * z);
                let br = Rect::from_min_size(pos2(card.left() + 7.0 * z, card.bottom() - bh - 5.0 * z), vec2(bw, bh));
                p.rect_filled(br, (3.0 * z).max(2.0), cs.neutral.text_primary);
                allow.paint_centered(p, br, cs.neutral.canvas);
            });
        }
        (ComponentId::StatusBanner, NodeMiniature::StatusBanner { label }) => {
            let inner = tile.shrink2(vec2(Space::S12.pts() * z, Space::S8.pts() * z));
            p.with_opacity(alpha, |p| {
                let bar = Rect::from_min_size(inner.min, vec2(inner.width(), (18.0 * z).clamp(12.0, 22.0)));
                paint_card(p, bar, (Radii::CHIP * z).max(3.0), lb_ui::tokens::SurfaceGround::Elevated.fill(cs), cs);
                paint_status_dot(p, pos2(bar.left() + 7.0 * z, bar.center().y), (2.2 * z).clamp(1.5, 3.0), status::Tone::Accent, cs);
                let ty = label.metrics.box_top_for_optical_center(bar.center().y);
                label.paint_at(p, pos2(bar.left() + 14.0 * z, ty), Ink::Primary.resolve(cs));
                let dy = inner.bottom() - 6.0 * z;
                p.line_segment([pos2(inner.left(), dy), pos2(inner.right(), dy)], hairline(cs));
            });
        }
        (ComponentId::Threads, NodeMiniature::Threads { badge }) => {
            let inner = tile.shrink2(vec2(Space::S8.pts() * z, Space::S8.pts() * z));
            p.with_opacity(alpha, |p| {
                let gap = Space::S4.pts() * z;
                let left_w = (inner.width() - gap) * 0.62;
                let right_w = (inner.width() - gap - left_w).max(16.0 * z);
                let left = Rect::from_min_size(inner.min, vec2(left_w, inner.height()));
                let right = Rect::from_min_size(pos2(left.right() + gap, inner.top()), vec2(right_w, inner.height()));

                // Left: mini transcript (right-aligned prompt bubble + work-trace guide + reply lines)
                let bub_w = left.width() * 0.68;
                let bub_h = (9.0 * z).clamp(6.0, 12.0);
                let bub = Rect::from_min_size(pos2(left.right() - bub_w - 6.0 * z, left.top() + 2.0 * z), vec2(bub_w, bub_h));
                p.rect_filled(bub, (3.0 * z).max(2.0), cs.neutral.fill);

                let trace_top = bub.bottom() + 4.0 * z;
                let gx = left.left() + 3.0 * z;
                p.line_segment(
                    [pos2(gx, trace_top), pos2(gx, trace_top + 14.0 * z)],
                    hairline(cs),
                );
                let dot_r = (1.8 * z).clamp(1.2, 2.6);
                paint_status_dot(p, pos2(gx + 6.0 * z, trace_top + 3.5 * z), dot_r, status::Tone::Success, cs);
                paint_status_dot(p, pos2(gx + 6.0 * z, trace_top + 10.5 * z), dot_r, status::Tone::Accent, cs);
                let lh = (3.0 * z).clamp(2.0, 4.0);
                p.rect_filled(
                    Rect::from_min_size(pos2(gx + 11.0 * z, trace_top + 2.0 * z), vec2((left.width() - 24.0 * z) * 0.72, lh)),
                    Radii::pill(lh),
                    cs.neutral.border,
                );
                p.rect_filled(
                    Rect::from_min_size(pos2(gx + 11.0 * z, trace_top + 9.0 * z), vec2((left.width() - 24.0 * z) * 0.54, lh)),
                    Radii::pill(lh),
                    cs.accent().tint_fill,
                );

                // Settled reply lines below trace
                let rep_y = trace_top + 19.0 * z;
                p.rect_filled(
                    Rect::from_min_size(pos2(left.left(), rep_y), vec2((left.width() - 10.0 * z) * 0.88, lh)),
                    Radii::pill(lh),
                    cs.neutral.border_strong,
                );
                p.rect_filled(
                    Rect::from_min_size(pos2(left.left(), rep_y + 5.5 * z), vec2((left.width() - 10.0 * z) * 0.62, lh)),
                    Radii::pill(lh),
                    cs.neutral.border,
                );

                // Tiny right-edge minimap ticks inside transcript column
                for (i, tw) in [4.0_f32, 6.0, 4.0].into_iter().enumerate() {
                    let ty = left.top() + (10.0 + i as f32 * 8.0) * z;
                    let w = (tw * z).max(2.5);
                    let h = (2.0 * z).max(1.5);
                    p.rect_filled(
                        Rect::from_min_size(pos2(left.right() - w, ty), vec2(w, h)),
                        Radii::pill(h),
                        if i == 1 { cs.accent().solid } else { cs.neutral.border_strong },
                    );
                }

                // Right: borderless Chrome state inspector miniature
                p.rect_filled(right, (4.0 * z).max(2.0), cs.neutral.subtle);
                let pill_h = (12.0 * z).clamp(8.0, 15.0);
                let pill = Rect::from_min_size(
                    pos2(right.left() + 3.0 * z, right.top() + 3.0 * z),
                    vec2((right.width() - 6.0 * z).max(10.0), pill_h),
                );
                p.rect_filled(pill, Radii::pill(pill_h), cs.accent().tint_fill);
                badge.paint_centered(p, pill, cs.accent().ink);

                for (i, frac) in [0.85_f32, 0.68, 0.78].into_iter().enumerate() {
                    let ry = pill.bottom() + (5.0 + i as f32 * 6.5) * z;
                    p.rect_filled(
                        Rect::from_min_size(
                            pos2(right.left() + 4.0 * z, ry),
                            vec2(((right.width() - 8.0 * z) * frac).max(6.0), lh),
                        ),
                        Radii::pill(lh),
                        if i == 1 { cs.accent().border } else { cs.neutral.border },
                    );
                }
            });
        }
        _ => {}
    }
}

fn edge_endpoints(src: Rect, dst: Rect, gap: f32) -> (Pos2, Pos2, Vec2) {
    let sc = src.center();
    let dc = dst.center();
    let v = dc - sc;
    let len = v.length().max(1.0);
    let dir = v / len;

    let clip_box = |rect: Rect, d: Vec2| -> Pos2 {
        let hx = (rect.width() * 0.5).max(1.0);
        let hy = (rect.height() * 0.5).max(1.0);
        let tx = if d.x.abs() > 1e-4 { hx / d.x.abs() } else { f32::INFINITY };
        let ty = if d.y.abs() > 1e-4 { hy / d.y.abs() } else { f32::INFINITY };
        rect.center() + d * tx.min(ty)
    };

    let p0 = clip_box(src, dir);
    let p3 = clip_box(dst, -dir) - dir * gap;
    (p0, p3, dir)
}

fn paint_dot_grid(camera: Pos2, zoom: f32, viewport: Rect, cs: &ColorSystem, p: &mut PaintCtx<'_>) {
    let spacing_world = Space::S48.pts();
    let step_px = spacing_world * zoom;
    if step_px < 16.0 {
        return;
    }
    let tl_world = State::screen_to_world(viewport, camera, zoom, viewport.min);
    let br_world = State::screen_to_world(viewport, camera, zoom, viewport.max);
    let start_x = (tl_world.x / spacing_world).floor() as i32;
    let end_x = (br_world.x / spacing_world).ceil() as i32;
    let start_y = (tl_world.y / spacing_world).floor() as i32;
    let end_y = (br_world.y / spacing_world).ceil() as i32;

    if (end_x - start_x) * (end_y - start_y) > 2800 {
        return;
    }

    let dot_col = cs.neutral.border_subtle.gamma_multiply(0.45);
    for gx in start_x..=end_x {
        for gy in start_y..=end_y {
            let s = State::world_to_screen(
                viewport,
                camera,
                zoom,
                pos2(gx as f32 * spacing_world, gy as f32 * spacing_world),
            );
            p.circle_filled(s, 1.0, dot_col);
        }
    }
}
