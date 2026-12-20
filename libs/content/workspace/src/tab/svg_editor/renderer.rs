use std::collections::HashMap;
use std::sync::Arc;

use egui::{Mesh, TextureHandle};
use lb_rs::Uuid;
use lb_rs::model::svg::diff::DiffState;
use lb_rs::model::svg::element::{EditableElement, Image, Path, PolygonFill, WeakPathPressures};
use lyon::path::{AttributeIndex, LineCap, LineJoin};
use lyon::tessellation::{
    self, BuffersBuilder, FillVertexConstructor, StrokeOptions, StrokeTessellator,
    StrokeVertexConstructor, VertexBuffers,
};
use rayon::iter::Either;
use rayon::prelude::*;
use resvg::usvg::ImageKind;
use web_time::{Duration, Instant};

use super::coordinates::CanvasView;
use super::coordinates::{ScreenPoint, ScreenRect};
use super::element::BoundedElement;
use super::util::devc_to_point;
use crate::theme::palette::ThemePalette;

const STROKE_WIDTH: AttributeIndex = 0;
const REFINEMENT_BUDGET: Duration = Duration::from_millis(1);
const REFINEMENT_BATCH_SIZE: usize = 64;

pub struct VertexConstructor {
    pub(crate) color: epaint::Color32,
}

impl FillVertexConstructor<epaint::Vertex> for VertexConstructor {
    fn new_vertex(&mut self, vertex: tessellation::FillVertex) -> epaint::Vertex {
        epaint::Vertex {
            pos: egui::pos2(vertex.position().x, vertex.position().y),
            uv: epaint::WHITE_UV,
            color: self.color,
        }
    }
}

impl StrokeVertexConstructor<epaint::Vertex> for VertexConstructor {
    fn new_vertex(&mut self, vertex: tessellation::StrokeVertex) -> epaint::Vertex {
        epaint::Vertex {
            pos: egui::pos2(vertex.position().x, vertex.position().y),
            uv: epaint::WHITE_UV,
            color: self.color,
        }
    }
}

/// Each new document-space tessellation has a distinct Arc identity. The GPU
/// cache uses that identity as the element's immutable geometry revision.
#[derive(Default)]
pub struct Renderer {
    mesh_cache: HashMap<Uuid, MeshShape>,
    tex_cache: HashMap<Uuid, TextureHandle>,
    dark_mode: bool,
    pub request_rerender: bool,
}

struct MeshShape {
    shape: Arc<super::gpu::Revision>,
    zoom: f32,
    bounds: egui::Rect,
}

impl MeshShape {
    fn stale_at_zoom(&self, path: &Path, zoom: f32) -> bool {
        // Polygon fills have no curves to refine. For centerlines, keep the
        // target 0.1 pt tolerance within 0.15 pt while zooming in. Zooming
        // out only costs extra triangles, so reuse finer meshes for longer.
        path.fill.is_none() && (zoom > self.zoom * 1.5 || zoom * 5.0 < self.zoom)
    }

    fn intersects_clip(&self, document_clip: egui::Rect) -> bool {
        !self.bounds.is_finite() || self.bounds.intersects(document_clip)
    }

    fn screen_error(&self, zoom: f32) -> f32 {
        // Nominal tessellation tolerance, converted from document to screen points.
        (0.1 / self.zoom).max(0.00001) * zoom
    }
}

struct Refinement<'a> {
    paint_index: usize,
    id: Uuid,
    path: &'a Path,
    screen_error: f32,
    focus_distance: f32,
}

fn refine_meshes(
    candidates: &mut [Refinement<'_>], updates: &mut Vec<(Uuid, Option<MeshShape>)>,
    build_mesh: impl Fn(Uuid, &Path) -> (Uuid, Option<MeshShape>) + Sync, budget: Duration,
) -> usize {
    if candidates.is_empty() {
        return 0;
    }
    let start = Instant::now();
    // Candidates arrive in document order. Refining individual paths by
    // distance interleaves new GPU pages with old ones at every zoom step.
    // Prioritize equal-error neighbours together by their closest member.
    // Within each group the nearest path still goes first if a batch splits it.
    for group in candidates.chunk_by_mut(|a, b| {
        a.screen_error == b.screen_error
            && a.paint_index / REFINEMENT_BATCH_SIZE == b.paint_index / REFINEMENT_BATCH_SIZE
    }) {
        group.sort_unstable_by(|a, b| {
            a.focus_distance
                .total_cmp(&b.focus_distance)
                .then_with(|| a.id.cmp(&b.id))
        });
        let nearest = group[0].focus_distance;
        for candidate in group {
            candidate.focus_distance = nearest;
        }
    }
    // Stable sorting keeps groups intact even when several touch the focus.
    candidates.sort_by(|a, b| {
        b.screen_error
            .total_cmp(&a.screen_error)
            .then_with(|| a.focus_distance.total_cmp(&b.focus_distance))
    });

    let mut refined = 0;
    for batch in candidates.chunks(REFINEMENT_BATCH_SIZE) {
        // Always make progress, even if sorting consumed the budget. A running
        // Lyon batch cannot be interrupted, so the deadline is a soft limit.
        if refined > 0 && start.elapsed() >= budget {
            break;
        }
        updates.par_extend(
            batch
                .par_iter()
                .map(|candidate| build_mesh(candidate.id, candidate.path)),
        );
        refined += batch.len();
    }
    refined
}

impl Renderer {
    pub fn new(elements_count: usize) -> Self {
        Self {
            mesh_cache: HashMap::with_capacity(elements_count),
            request_rerender: true,
            ..Default::default()
        }
    }

    pub fn render_svg(
        &mut self, ui: &mut egui::Ui, view: CanvasView<'_>, painter: &mut egui::Painter,
        live_ids: [Uuid; 2], opacity: impl Fn(Uuid, f32) -> f32,
    ) -> DiffState {
        let buffer = view.document();
        let coordinates = view.coordinates();
        let zoom = coordinates.zoom().max(0.001);
        // Convert the clip once, keeping a screen pixel of slack at its edges.
        // Cached paint bounds are already in document space.
        let clip_rect = painter.clip_rect();
        let document_clip = coordinates
            .document_rect(ScreenRect(clip_rect.expand(1.0)))
            .into_inner();
        let focus = ui
            .input(|input| input.pointer.hover_pos())
            .filter(|pos| clip_rect.contains(*pos))
            .unwrap_or_else(|| clip_rect.center());
        let document_focus = coordinates.document_point(ScreenPoint(focus)).into_inner();
        let dark_mode = ui.visuals().dark_mode;
        let dark_mode_changed = dark_mode != self.dark_mode;
        self.dark_mode = dark_mode;

        // Document dirtiness comes exclusively from edits, never cache work.
        let mut diff_state = DiffState::default();
        for el in buffer.elements.values() {
            diff_state.data_changed |= el.data_changed();
            diff_state.delete_changed |= el.delete_changed();
            diff_state.opacity_changed |= el.opacity_changed();
            if let Some(transform) = el.transformed() {
                diff_state.transformed = Some(transform);
            }
        }

        self.mesh_cache
            .retain(|id, _| buffer.elements.get(id).is_some_and(|el| !el.deleted()));
        self.tex_cache
            .retain(|id, _| buffer.elements.get(id).is_some_and(|el| !el.deleted()));

        let build_mesh = |id: Uuid, path: &Path| {
            let mesh = tessellate_path(
                path,
                dark_mode,
                buffer
                    .weak_path_pressures
                    .get(&id)
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
                zoom,
                live_ids.contains(&id),
            )
            .map(|shape| MeshShape {
                shape: Arc::new(shape.into()),
                zoom,
                bounds: path_paint_bounds(path, &id, &buffer.weak_path_pressures),
            });
            (id, mesh)
        };

        let (mut paths, mut refinements): (Vec<_>, Vec<_>) = buffer
            .elements
            .par_iter()
            .enumerate()
            .filter_map(|(index, (id, el))| {
                let EditableElement::Path(path) = el else { return None };
                if path.deleted {
                    return None;
                }
                // Only cached, unchanged geometry may be refined over several frames.
                // Edits and theme changes must refresh before their flags are cleared.
                if let Some(mesh) = self.mesh_cache.get(id).filter(|_| {
                    !path.diff_state.is_dirty() && !dark_mode_changed && !self.request_rerender
                }) {
                    if !mesh.stale_at_zoom(path, zoom) || !mesh.intersects_clip(document_clip) {
                        return None;
                    }
                    if !live_ids.contains(id) {
                        let focus_distance = mesh
                            .bounds
                            .intersect(document_clip)
                            .center()
                            .distance_sq(document_focus);
                        return Some(Either::Right(Refinement {
                            paint_index: buffer.elements.len() - 1 - index,
                            id: *id,
                            path,
                            screen_error: mesh.screen_error(zoom),
                            focus_distance: if focus_distance.is_finite() {
                                focus_distance
                            } else {
                                f32::INFINITY
                            },
                        }));
                    }
                }
                Some(Either::Left(build_mesh(*id, path)))
            })
            .partition_map(|update| update);

        let refined = refine_meshes(&mut refinements, &mut paths, build_mesh, REFINEMENT_BUDGET);
        if refined < refinements.len() {
            // Keep painting the old meshes and reconsider the remaining work
            // against the next frame's viewport and zoom.
            ui.ctx().request_repaint();
        }
        for (id, mesh) in paths {
            if let Some(mesh) = mesh {
                self.mesh_cache.insert(id, mesh);
            } else {
                self.mesh_cache.remove(&id);
            }
        }

        for (id, el) in &buffer.elements {
            if let EditableElement::Image(image) = el {
                if !image.deleted
                    && (image.diff_state.is_dirty()
                        || self.request_rerender
                        || !self.mesh_cache.contains_key(id))
                {
                    self.alloc_image_mesh(*id, image, ui);
                }
            }
        }

        let pixels_per_point = ui.ctx().pixels_per_point();
        let mut gpu = super::gpu::Canvas::new(painter, coordinates);
        let mut shapes = Vec::new();
        for (id, element) in buffer.elements.iter().rev() {
            let Some(mesh) = self.mesh_cache.get(id) else { continue };
            if !mesh.intersects_clip(document_clip)
                || mesh.shape.indices.is_empty()
                || mesh.shape.vertices.is_empty()
            {
                continue;
            }
            let opacity = opacity(*id, element.opacity());
            // Lyon uses a single color per path. Images, opacity previews and
            // translucent ink retain the existing texture and coverage paths.
            if let Some(canvas) = &mut gpu {
                if opacity == 1.0
                    && matches!(element, EditableElement::Path(_))
                    && mesh.shape.vertices[0].color.a() == 255
                {
                    canvas.push(&mesh.shape);
                    continue;
                }
                canvas.flush(&mut shapes);
            }
            let mut shape = coordinates.screen_mesh(&mesh.shape);
            if opacity != 1.0 {
                // Opaque centerlines can also become temporarily translucent
                // during an eraser or selection preview.
                let preview = matches!(element, EditableElement::Path(p) if p.stroke.is_some_and(|s| s.opacity == 1.0));
                if live_ids.contains(id) || preview {
                    shape = super::coverage::mask(&shape, painter.clip_rect(), pixels_per_point);
                }
                for vertex in &mut shape.vertices {
                    vertex.color = vertex.color.linear_multiply(opacity);
                }
            }
            shapes.push(egui::Shape::mesh(shape));
        }
        if let Some(canvas) = &mut gpu {
            canvas.flush(&mut shapes);
        }
        painter.extend(shapes);
        self.request_rerender = false;

        diff_state
    }

    fn alloc_image_mesh(&mut self, id: Uuid, img: &Image, ui: &egui::Ui) {
        let (ImageKind::JPEG(bytes) | ImageKind::PNG(bytes)) = &img.data else { return };
        if let std::collections::hash_map::Entry::Vacant(entry) = self.tex_cache.entry(id) {
            let Ok(image) = image::load_from_memory(bytes) else { return };
            let pixels = egui::ColorImage::from_rgba_unmultiplied(
                [image.width() as usize, image.height() as usize],
                &image.to_rgba8(),
            );
            entry.insert(ui.ctx().load_texture(
                format!("canvas_img_{id}"),
                pixels,
                Default::default(),
            ));
        }
        let mut mesh = Mesh::with_texture(self.tex_cache[&id].id());
        mesh.add_rect_with_uv(
            egui::Rect::from_min_size(
                egui::pos2(img.view_box.x(), img.view_box.y()),
                egui::vec2(img.view_box.width(), img.view_box.height()),
            ),
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        self.mesh_cache.insert(
            id,
            MeshShape { shape: Arc::new(mesh.into()), zoom: 1.0, bounds: img.bounding_box() },
        );
    }
}

// The renderer uses round caps/joins, so half the widest stroke is enough
// padding around the path's geometric bounds. Cache this alongside the mesh;
// panning and zooming then only need to transform four corners per element.
fn path_paint_bounds(path: &Path, id: &Uuid, pressures: &WeakPathPressures) -> egui::Rect {
    let max_pressure = pressures
        .get(id)
        .map(|forces| forces.iter().copied().fold(0.0_f32, f32::max))
        .unwrap_or(0.0);
    let radius = path.stroke.map_or(0.0, |stroke| {
        (stroke.width * path.stroke_scale()).abs() * (1.0 + max_pressure) * 0.5
    });
    path.bounding_box().expand(radius)
}

fn tessellate_fill(
    first: &bezier_rs::Subpath<lb_rs::model::svg::element::ManipulatorGroupId>, fill: &PolygonFill,
    dark_mode: bool,
) -> Option<Mesh> {
    let mut builder = lyon::path::Path::builder();
    for contour in std::iter::once(first).chain(&fill.additional) {
        let (start, rest) = contour.manipulator_groups().split_first()?;
        builder.begin(devc_to_point(start.anchor));
        for group in rest {
            builder.line_to(devc_to_point(group.anchor));
        }
        builder.end(true);
    }
    let rule = match fill.rule {
        resvg::usvg::FillRule::NonZero => tessellation::FillRule::NonZero,
        resvg::usvg::FillRule::EvenOdd => tessellation::FillRule::EvenOdd,
    };
    let color = ThemePalette::resolve_dynamic_color(fill.color, dark_mode);
    let mut mesh = VertexBuffers::new();
    tessellation::FillTessellator::new()
        .tessellate_path(
            &builder.build(),
            &tessellation::FillOptions::default().with_fill_rule(rule),
            &mut BuffersBuilder::new(&mut mesh, VertexConstructor { color }),
        )
        .ok()?;
    Some(Mesh { indices: mesh.indices, vertices: mesh.vertices, texture_id: Default::default() })
}

fn tessellate_path(
    path: &Path, dark_mode: bool, forces: &[f32], zoom: f32, live: bool,
) -> Option<Mesh> {
    if let Some(fill) = &path.fill {
        return tessellate_fill(&path.data, fill, dark_mode);
    }
    let stroke = path.stroke?;
    if path.data.is_empty() {
        return None;
    }
    // Cache the union for translucent SVG strokes and legacy pressure paths.
    // Only live ink uses the screen-space mask on every frame.
    if stroke.opacity < 1.0 && !live {
        if let Some(mesh) = super::ink::outline(path, forces, 0.1 / f64::from(zoom))
            .and_then(|(first, fill)| tessellate_fill(&first, &fill, dark_mode))
        {
            return Some(mesh);
        }
    }
    let color = ThemePalette::resolve_dynamic_color(stroke.color, dark_mode);
    // Lyon's variable-width joins can fold at tight reversals, even
    // when every anchor has the same width. Use its fixed stroker then.
    let width = stroke.width * path.stroke_scale();
    let first_force = forces.first().copied().unwrap_or_default();
    let first_width = width * (1.0 + first_force);
    let variable = forces.iter().any(|&force| force != first_force);
    let options = StrokeOptions::default()
        .with_line_cap(LineCap::Round)
        .with_line_join(LineJoin::Round)
        .with_tolerance((0.1 / zoom).max(0.00001));
    let options = if variable {
        options.with_variable_line_width(STROKE_WIDTH)
    } else {
        options.with_line_width(first_width)
    };

    let mut width_attr = variable.then_some(first_width);
    let mut builder = lyon::path::BuilderWithAttributes::new(width_attr.as_slice().len());
    builder.begin(devc_to_point(path.data.get_segment(0)?.start()), width_attr.as_slice());
    for (i, segment) in path.data.iter().enumerate() {
        // Older paths can have fewer pressure entries. Hold their last value.
        if let (Some(attr), Some(force)) = (&mut width_attr, forces.get(i + 1)) {
            *attr = width * (1.0 + force);
        }
        let attributes = width_attr.as_slice();
        match (segment.handle_start(), segment.handle_end()) {
            (Some(start), Some(end)) => builder.cubic_bezier_to(
                devc_to_point(start),
                devc_to_point(end),
                devc_to_point(segment.end()),
                attributes,
            ),
            _ => builder.line_to(devc_to_point(segment.end()), attributes),
        };
    }
    builder.end(false);
    let mut mesh = VertexBuffers::new();
    StrokeTessellator::new()
        .tessellate_path(
            &builder.build(),
            &options,
            &mut BuffersBuilder::new(&mut mesh, VertexConstructor { color }),
        )
        .ok()?;
    Some(Mesh { indices: mesh.indices, vertices: mesh.vertices, texture_id: Default::default() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb_rs::model::svg::buffer::Buffer;
    use resvg::usvg::Transform;

    use super::super::coordinates::CanvasCoordinates;

    #[test]
    fn zoom_refines_centerlines_early_and_reuses_polygon_fills() {
        let buffer = Buffer::new(
            "<svg xmlns='http://www.w3.org/2000/svg'>
                <path fill='none' stroke='black' d='M0 0 C0 10 20 10 20 0'/>
                <path fill='black' d='M0 0 L10 10 L20 0 Z'/>
            </svg>",
        );
        let mesh = MeshShape {
            shape: Arc::new(Mesh::default().into()),
            zoom: 2.0,
            bounds: egui::Rect::NOTHING,
        };
        assert_eq!(buffer.elements.len(), 2);
        for element in buffer.elements.values() {
            let EditableElement::Path(path) = element else { unreachable!() };
            assert!(!mesh.stale_at_zoom(path, 3.0));
            assert!(!mesh.stale_at_zoom(path, 0.4));
            assert_eq!(mesh.stale_at_zoom(path, 3.01), path.stroke.is_some());
            assert_eq!(mesh.stale_at_zoom(path, 0.39), path.stroke.is_some());
            assert_eq!(mesh.stale_at_zoom(path, 20.0), path.stroke.is_some());
        }
    }

    #[test]
    fn refinement_budget_prioritizes_visual_error_then_focus() {
        let buffer = Buffer::new(
            "<svg xmlns='http://www.w3.org/2000/svg'>
                <path fill='none' stroke='black' d='M0 0 C0 10 20 10 20 0'/>
            </svg>",
        );
        let EditableElement::Path(path) = buffer.elements.values().next().unwrap() else {
            unreachable!()
        };
        let mesh = |zoom| MeshShape {
            shape: Arc::new(Mesh::default().into()),
            zoom,
            bounds: egui::Rect::NOTHING,
        };
        let coarse = mesh(1.0);
        let fine = mesh(2.0);
        let zoom = 4.0;
        assert!(coarse.screen_error(zoom) > fine.screen_error(zoom));
        let mut candidates = vec![Refinement {
            paint_index: 0,
            id: Uuid::nil(),
            path,
            screen_error: fine.screen_error(zoom),
            focus_distance: 0.0,
        }];
        candidates.extend((1..=REFINEMENT_BATCH_SIZE + 1).rev().map(|i| Refinement {
            paint_index: i,
            id: Uuid::from_u128(i as u128),
            path,
            screen_error: coarse.screen_error(zoom),
            focus_distance: i as f32,
        }));

        // An exhausted budget still allows one batch to make progress. The
        // zero duration makes this assertion independent of machine speed.
        let mut updates = Vec::new();
        let build = |id, _: &Path| (id, Some(mesh(zoom)));
        let refined = refine_meshes(&mut candidates, &mut updates, build, Duration::ZERO);
        assert_eq!(refined, REFINEMENT_BATCH_SIZE);
        assert_eq!(updates.len(), refined);
        assert_eq!(candidates[0].id, Uuid::from_u128(1));
        assert_eq!(candidates[refined - 1].id, Uuid::from_u128(refined as u128));
        assert_eq!(candidates[refined].id, Uuid::from_u128(refined as u128 + 1));
        assert_eq!(candidates[refined + 1].id, Uuid::nil());
        assert!(
            updates
                .iter()
                .all(|(id, _)| { id.as_u128() > 0 && id.as_u128() <= refined as u128 })
        );

        // The remaining work can be completed in the subsequent frame.
        let remaining =
            refine_meshes(&mut candidates[refined..], &mut updates, build, Duration::ZERO);
        assert_eq!(remaining, 2);
        assert_eq!(updates.len(), candidates.len());
    }

    #[test]
    fn refinement_keeps_equal_error_neighbours_together_when_focus_is_interleaved() {
        let buffer = Buffer::new(
            "<svg xmlns='http://www.w3.org/2000/svg'>
                <path fill='none' stroke='black' d='M0 0 L20 0'/>
            </svg>",
        );
        let EditableElement::Path(path) = buffer.elements.values().next().unwrap() else {
            unreachable!()
        };
        let n = REFINEMENT_BATCH_SIZE;
        // Every other path in both spans is close to the pointer. The second
        // span contains the closest path, so it should be refined in full.
        let mut candidates: Vec<_> = (0..2 * n)
            .rev()
            .map(|i| Refinement {
                paint_index: i,
                id: Uuid::from_u128(i as u128),
                path,
                screen_error: 1.0,
                focus_distance: if i == n {
                    0.0
                } else if i % 2 == 0 {
                    1.0
                } else {
                    20.0
                },
            })
            .collect();
        let mut updates = Vec::new();
        let count =
            refine_meshes(&mut candidates, &mut updates, |id, _| (id, None), Duration::ZERO);
        assert_eq!(count, n);
        assert!(updates.iter().all(|(id, _)| id.as_u128() >= n as u128));
    }

    #[test]
    fn zoom_refreshes_visible_meshes_and_defers_offscreen_meshes() {
        let near = Uuid::from_u128(1);
        let far = Uuid::from_u128(2);
        let mut buffer = Buffer::new(&format!(
            "<svg xmlns='http://www.w3.org/2000/svg'>
                <path id='{near}' fill='none' stroke='black' stroke-width='6' d='M-2 10 L-2 20'/>
                <path id='{far}' fill='none' stroke='black' d='M500 10 C500 20 520 20 520 10'/>
            </svg>"
        ));
        let ctx = egui::Context::default();
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0));
        let frame = |renderer: &mut Renderer, buffer: &Buffer, transform, dark_mode| {
            let mut diff = DiffState::default();
            let input = egui::RawInput { screen_rect: Some(viewport), ..Default::default() };
            let output = ctx.run_pass(input, |ctx| {
                ctx.root_ui(|ui| {
                    ui.visuals_mut().dark_mode = dark_mode;
                    let mut painter = ui.painter_at(viewport);
                    diff = renderer.render_svg(
                        ui,
                        CanvasView::new(buffer, CanvasCoordinates::new(transform)),
                        &mut painter,
                        [Uuid::nil(); 2],
                        |_, opacity| opacity,
                    );
                });
            });
            let painted = output
                .shapes
                .iter()
                .filter(|shape| matches!(shape.shape, egui::Shape::Mesh(_)))
                .count();
            (diff, painted)
        };
        let mut renderer = Renderer::new(2);
        frame(&mut renderer, &buffer, Transform::identity(), false);
        assert_eq!(renderer.mesh_cache[&near].zoom, 1.0);
        assert_eq!(renderer.mesh_cache[&far].zoom, 1.0);
        for element in buffer.elements.values_mut() {
            let EditableElement::Path(path) = element else { unreachable!() };
            path.diff_state = DiffState::default();
        }

        // The near centerline itself is offscreen, but its stroke crosses the edge.
        let zoomed = Transform::from_scale(2.0, 2.0);
        let (diff, painted) = frame(&mut renderer, &buffer, zoomed, false);
        assert!(!diff.is_dirty());
        assert_eq!(painted, 1);
        assert_eq!(renderer.mesh_cache[&near].zoom, 2.0);
        assert_eq!(renderer.mesh_cache[&far].zoom, 1.0);

        // Panning at the same zoom brings the stale mesh into view.
        let (diff, painted) =
            frame(&mut renderer, &buffer, zoomed.post_translate(-1000.0, 0.0), false);
        assert!(!diff.is_dirty());
        assert_eq!(painted, 1);
        assert_eq!(renderer.mesh_cache[&far].zoom, 2.0);

        // An offscreen edit still refreshes geometry and bounds immediately.
        let old_bounds = renderer.mesh_cache[&far].bounds;
        buffer.elements[&far].transform(Transform::from_translate(75.0, 0.0));
        let zoomed = Transform::from_scale(4.0, 4.0);
        let (diff, _) = frame(&mut renderer, &buffer, zoomed, false);
        assert!(diff.is_dirty());
        assert_eq!(renderer.mesh_cache[&far].zoom, 4.0);
        assert_eq!(renderer.mesh_cache[&far].bounds, old_bounds.translate(egui::vec2(75.0, 0.0)));
        let EditableElement::Path(path) = &mut buffer.elements[&far] else { unreachable!() };
        path.diff_state = DiffState::default();

        // Theme changes and explicit invalidations are also eager.
        frame(&mut renderer, &buffer, Transform::from_scale(8.0, 8.0), true);
        assert_eq!(renderer.mesh_cache[&far].zoom, 8.0);
        renderer.request_rerender = true;
        frame(&mut renderer, &buffer, Transform::from_scale(16.0, 16.0), true);
        assert_eq!(renderer.mesh_cache[&far].zoom, 16.0);
    }

    #[test]
    fn paint_bounds_include_thick_strokes_crossing_the_viewport_edge() {
        let mut buffer = Buffer::new(
            "<svg xmlns='http://www.w3.org/2000/svg'><path fill='none' stroke='black' \
             stroke-width='6' d='M-2 10 L-2 90'/></svg>",
        );
        let id = *buffer.elements.keys().next().unwrap();
        buffer.elements[&id].transform(Transform::from_scale(2.0, 2.0));
        buffer.weak_path_pressures.insert(id, vec![1.0]);
        let EditableElement::Path(path) = &buffer.elements[&id] else { unreachable!() };
        let bounds = path_paint_bounds(path, &id, &buffer.weak_path_pressures);
        let mesh =
            tessellate_path(path, false, &buffer.weak_path_pressures[&id], 1.0, true).unwrap();
        let viewport = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(100.0, 200.0));

        assert!(!path.bounding_box().intersects(viewport));
        assert!(bounds.intersects(viewport));
        assert!(bounds.expand(0.001).contains_rect(mesh.calc_bounds()));
    }
    #[test]
    fn pressure_at_the_final_anchor_controls_the_end_width() {
        let mut buffer = Buffer::new(
            "<svg xmlns='http://www.w3.org/2000/svg'><path fill='none' stroke='black' \
             stroke-width='10' d='M0 0 L100 0'/></svg>",
        );
        let id = *buffer.elements.keys().next().unwrap();
        buffer.weak_path_pressures.insert(id, vec![-0.5, 1.0]);
        let EditableElement::Path(path) = &buffer.elements[&id] else { unreachable!() };
        let mesh =
            tessellate_path(path, false, &buffer.weak_path_pressures[&id], 1.0, true).unwrap();
        let end_radius = mesh
            .vertices
            .iter()
            .filter(|v| v.pos.x >= 99.0)
            .map(|v| v.pos.y.abs())
            .fold(0.0_f32, f32::max);
        let start_radius = mesh
            .vertices
            .iter()
            .filter(|v| v.pos.x <= 1.0)
            .map(|v| v.pos.y.abs())
            .fold(0.0_f32, f32::max);
        assert!((end_radius - 10.0).abs() < 0.1);
        assert!((start_radius - 2.5).abs() < 0.1);
    }
}
