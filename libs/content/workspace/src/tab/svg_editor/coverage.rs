//! Sparse screen-space coverage for translucent ink during input.
//! Merge the Lyon triangles' spans on each pixel row before applying alpha.
//! This avoids a full-canvas texture allocation/upload and any polygon union
//! while predictions and the fitted tail are still changing.
use egui::{Mesh, Rect, pos2};

pub(super) fn mask(mesh: &Mesh, clip: Rect, scale: f32) -> Mesh {
    let mut result = Mesh::default();
    let bounds = mesh.calc_bounds().intersect(clip);
    if !bounds.is_positive() || !bounds.is_finite() {
        return result;
    }
    let color = mesh.vertices[0].color;
    let top = (bounds.top() * scale).floor() as i32;
    let bottom = (bounds.bottom() * scale).ceil() as i32;
    let mut rows = vec![Vec::new(); (bottom - top) as usize];

    for tri in mesh.indices.chunks_exact(3) {
        let mut points = [tri[0], tri[1], tri[2]].map(|i| mesh.vertices[i as usize].pos * scale);
        points.sort_unstable_by(|a, b| a.y.total_cmp(&b.y));
        let [a, b, c] = points;
        // Half-open intervals assign shared edges to exactly one triangle.
        let first = ((a.y - 0.5).ceil() as i32).max(top);
        let last = ((c.y - 0.5).ceil() as i32).min(bottom);
        for row in first..last {
            let y = row as f32 + 0.5;
            let x = |p: egui::Pos2, q: egui::Pos2| p.x + (q.x - p.x) * ((y - p.y) / (q.y - p.y));
            let left = x(a, c);
            let right = if y < b.y { x(a, b) } else { x(b, c) };
            rows[(row - top) as usize].push((left.min(right), left.max(right)));
        }
    }

    for (i, spans) in rows.iter_mut().enumerate() {
        spans.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let Some((&(mut left, mut right), rest)) = spans.split_first() else { continue };
        let y = (top + i as i32) as f32;
        let mut emit = |l, r| {
            result.add_colored_rect(
                Rect::from_min_max(pos2(l, y) / scale, pos2(r, y + 1.0) / scale),
                color,
            )
        };
        for &(l, r) in rest {
            if l > right {
                emit(left, right);
                left = l;
            }
            right = right.max(r);
        }
        emit(left, right);
    }
    result
}
