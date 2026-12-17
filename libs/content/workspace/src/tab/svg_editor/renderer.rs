use std::collections::HashMap;

use egui::{Mesh, TextureHandle};
use lb_rs::Uuid;
use lb_rs::model::svg::diff::DiffState;
use lb_rs::model::svg::element::{EditableElement, Image, Path, PolygonFill, WeakPathPressures};
use lyon::path::{AttributeIndex, LineCap, LineJoin};
use lyon::tessellation::{
    self, BuffersBuilder, FillVertexConstructor, StrokeOptions, StrokeTessellator,
    StrokeVertexConstructor, VertexBuffers,
};
use rayon::prelude::*;
use resvg::usvg::ImageKind;

use super::coordinates::CanvasView;
use super::coordinates::DocumentRect;
use super::element::BoundedElement;
use super::util::devc_to_point;
use crate::theme::palette::ThemePalette;

const STROKE_WIDTH: AttributeIndex = 0;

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

/// Meshes are cached in document space. Each consumer projects a copy into
/// its own viewport, without changing the buffer or generating document diffs.
#[derive(Default)]
pub struct Renderer {
    mesh_cache: HashMap<Uuid, MeshShape>,
    tex_cache: HashMap<Uuid, TextureHandle>,
    dark_mode: bool,
    pub request_rerender: bool,
}

struct MeshShape {
    shape: Mesh,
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

        let paths: Vec<_> = buffer
            .elements
            .par_iter()
            .filter_map(|(id, el)| {
                let EditableElement::Path(path) = el else { return None };
                if path.deleted {
                    return None;
                }
                let stale = self
                    .mesh_cache
                    .get(id)
                    .is_none_or(|mesh| mesh.stale_at_zoom(path, zoom));
                if !path.diff_state.is_dirty()
                    && !dark_mode_changed
                    && !stale
                    && !self.request_rerender
                {
                    return None;
                }
                let mesh = tessellate_path(
                    path,
                    dark_mode,
                    buffer
                        .weak_path_pressures
                        .get(id)
                        .map(Vec::as_slice)
                        .unwrap_or_default(),
                    zoom,
                    live_ids.contains(id),
                )
                .map(|shape| MeshShape {
                    shape,
                    zoom,
                    bounds: path_paint_bounds(path, id, &buffer.weak_path_pressures),
                });
                Some((*id, mesh))
            })
            .collect();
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

        // Painter::extend holds the egui context lock while consuming the iterator.
        let pixels_per_point = ui.ctx().pixels_per_point();
        painter.extend(buffer.elements.iter().rev().filter_map(|(id, element)| {
            let mesh = self.mesh_cache.get(id)?;
            let bounds = coordinates
                .screen_rect(DocumentRect(mesh.bounds))
                .into_inner();
            // Keep a screen pixel of slack at the viewport edge. Reject before
            // allocating or projecting vertices for invisible meshes.
            if (bounds.is_finite() && !painter.clip_rect().expand(1.0).intersects(bounds))
                || mesh.shape.vertices.is_empty()
                || mesh.shape.indices.is_empty()
            {
                return None;
            }
            let mut shape = coordinates.screen_mesh(&mesh.shape);
            let opacity = opacity(*id, element.opacity());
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
            Some(egui::Shape::mesh(shape))
        }));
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
        self.mesh_cache
            .insert(id, MeshShape { shape: mesh, zoom: 1.0, bounds: img.bounding_box() });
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

    #[test]
    fn zoom_refines_centerlines_early_and_reuses_polygon_fills() {
        let buffer = Buffer::new(
            "<svg xmlns='http://www.w3.org/2000/svg'>
                <path fill='none' stroke='black' d='M0 0 C0 10 20 10 20 0'/>
                <path fill='black' d='M0 0 L10 10 L20 0 Z'/>
            </svg>",
        );
        let mesh = MeshShape { shape: Mesh::default(), zoom: 2.0, bounds: egui::Rect::NOTHING };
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
