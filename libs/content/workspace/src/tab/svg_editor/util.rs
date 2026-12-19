use super::element::BoundedElement;
use super::{CanvasSettings, ViewportSettings};

use bezier_rs::{Bezier, Subpath};
use glam::DVec2;
use lb_rs::model::svg::WeakRect;
use lb_rs::model::svg::element::{EditableElement, ManipulatorGroupId};
use lyon::math::Point;
use resvg::usvg::Transform;

pub fn pointer_intersects_element(
    el: &EditableElement, pos: egui::Pos2, last_pos: Option<egui::Pos2>, error_radius: f64,
) -> bool {
    match el {
        EditableElement::Path(p) => {
            if p.fill.is_some() {
                p.intersects_fill(pos_to_dvec(pos), error_radius)
            } else {
                pointer_intersects_outline(&p.data, pos, last_pos, error_radius)
            }
        }
        EditableElement::Image(img) => {
            let rect = img.bounding_box().expand(error_radius as f32);

            let last_pos = last_pos.unwrap_or(pos.round());

            rect.contains(pos) || rect.contains(last_pos)
        }
        EditableElement::Text(_) => todo!(),
    }
}

pub fn pointer_intersects_outline(
    path: &Subpath<ManipulatorGroupId>, pos: egui::Pos2, last_pos: Option<egui::Pos2>,
    error_radius: f64,
) -> bool {
    if path.len_segments() == 0 {
        return false;
    }
    // first pass: check if the path bounding box contain the cursor.
    let bb = match path.bounding_box() {
        Some(bb) => egui::Rect {
            min: egui::pos2(bb[0].x as f32, bb[0].y as f32),
            max: egui::pos2(bb[1].x as f32, bb[1].y as f32),
        },
        None => return false,
    };

    let last_pos = last_pos.unwrap_or(pos.round());
    let last_pos_rect = egui::Rect::from_center_size(
        last_pos,
        egui::vec2(error_radius as f32 * 2.0, error_radius as f32 * 2.0),
    );
    let pos_rect = egui::Rect::from_center_size(
        pos,
        egui::vec2(error_radius as f32 * 2.0, error_radius as f32 * 2.0),
    );

    let needs_second_pass = bb.intersects(last_pos_rect)
        || bb.contains_rect(last_pos_rect)
        || bb.intersects(pos_rect)
        || bb.contains_rect(pos_rect);

    if !needs_second_pass {
        return false;
    }

    // second more rigorous pass
    let delete_brush = Bezier::from_linear_dvec2(
        glam::dvec2(last_pos.x as f64, last_pos.y as f64),
        glam::dvec2(pos.x as f64, pos.y as f64),
    )
    .outline(error_radius, bezier_rs::Cap::Round);

    let is_inside_delete_brush = path
        .manipulator_groups()
        .iter()
        .all(|m| delete_brush.contains_point(m.anchor));

    let intersects_delete_brush = !path
        .subpath_intersections(&delete_brush, None, None)
        .is_empty();

    intersects_delete_brush || is_inside_delete_brush
}

pub fn transform_point(point: egui::Pos2, t: Transform) -> egui::Pos2 {
    egui::Pos2 {
        x: t.sx * point.x + t.kx * point.y + t.tx,
        y: t.ky * point.x + t.sy * point.y + t.ty,
    }
}

pub fn transform_rect(rect: egui::Rect, t: Transform) -> egui::Rect {
    if !rect.is_finite() {
        return rect;
    }
    let mut transformed = egui::Rect::NOTHING;
    for corner in [rect.min, rect.max, rect.right_top(), rect.left_bottom()] {
        transformed.extend_with(transform_point(corner, t));
    }
    transformed
}

pub fn devc_to_point(dvec: DVec2) -> Point {
    Point::new(dvec.x as f32, dvec.y as f32)
}

pub fn pos_to_dvec(pos: egui::Pos2) -> DVec2 {
    DVec2 { x: pos.x.into(), y: pos.y.into() }
}

pub fn bb_to_rect(bb: [DVec2; 2]) -> egui::Rect {
    egui::Rect {
        min: egui::pos2(bb[0].x as f32, bb[0].y as f32),
        max: egui::pos2(bb[1].x as f32, bb[1].y as f32),
    }
}

pub fn promote_weak_rect(wk: WeakRect) -> egui::Rect {
    egui::Rect::from_min_max(egui::pos2(wk.min.0, wk.min.1), egui::pos2(wk.max.0, wk.max.1))
}
impl CanvasSettings {
    pub fn update_viewport_settings(&mut self, vs: &ViewportSettings) {
        self.bottom_locked = vs.bottom_locked;
        self.left_locked = vs.left_locked;
        self.right_locked = vs.right_locked;
        self.top_locked = vs.top_locked;
    }
}

pub fn draw_dashed_line(
    painter: &egui::Painter, edges: &[egui::Pos2], dash_length: f32, gap_length: f32,
    stroke: egui::Stroke,
) {
    let start = edges[0];
    let end = edges[1];
    let vec = end - start;

    let length = vec.length();
    let dir = vec / length;

    let dash_gap = dash_length + gap_length;
    let dash_count = (length / dash_gap).floor() as usize;

    for i in 0..dash_count {
        let dash_start = start + dir * (i as f32 * dash_gap);
        let dash_end = dash_start + dir * dash_length.min(length - i as f32 * dash_gap);

        painter.line_segment([dash_start, dash_end], stroke);
    }

    // Draw the remaining part if there's space
    let remaining = length - dash_count as f32 * dash_gap;
    if remaining > 0.0 {
        let last_dash_start = start + dir * (dash_count as f32 * dash_gap);

        let last_dash_end = last_dash_start + dir * remaining.min(dash_length);

        if (last_dash_end - last_dash_start).length() > 0.0 {
            painter.line_segment([last_dash_start, last_dash_end], stroke);
        }
    }
}
