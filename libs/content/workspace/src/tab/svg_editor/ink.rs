//! Convert a fitted centerline to a single, non-overlapping ink region.
use bezier_rs::Subpath;
use glam::DVec2;
use i_overlay::mesh::float::variable_stroke::{
    StrokeVertex, VariableStrokeStyle, offset::VariableStrokeOffset,
};
use lb_rs::model::svg::element::{ManipulatorGroupId, Path, PolygonFill};
use lyon::geom::{CubicBezierSegment, point};

type Contour = Subpath<ManipulatorGroupId>;

pub(super) fn outline(
    path: &Path, forces: &[f32], tolerance: f64,
) -> Option<(Contour, PolygonFill)> {
    let stroke = path.stroke?;
    let width = f64::from(stroke.width * path.stroke_scale());
    let thickness = |i| {
        let force = forces
            .get(i)
            .or_else(|| forces.last())
            .copied()
            .unwrap_or_default();
        width * (1.0 + f64::from(force)).max(0.0)
    };
    if !width.is_finite()
        || width <= 0.0
        || !tolerance.is_finite()
        || forces.iter().any(|f| !f.is_finite())
        || path.data.manipulator_groups().iter().any(|g| {
            !g.anchor.is_finite()
                || g.in_handle.is_some_and(|p| !p.is_finite())
                || g.out_handle.is_some_and(|p| !p.is_finite())
        })
    {
        return None;
    }

    let start = path.data.get_segment(0)?.start();
    let mut samples = vec![StrokeVertex::new(start.to_array(), thickness(0))];
    let pt = |p: DVec2| point(p.x, p.y);
    for (i, b) in path.data.iter().enumerate() {
        let end = thickness(i + 1);
        if let (Some(h1), Some(h2)) = (b.handle_start(), b.handle_end()) {
            let curve = CubicBezierSegment {
                from: pt(b.start()),
                ctrl1: pt(h1),
                ctrl2: pt(h2),
                to: pt(b.end()),
            };
            // Match Lyon's interpolation of pressure in the curve parameter.
            let start = thickness(i);
            curve.for_each_flattened_with_t(tolerance.max(0.00001), &mut |line, t| {
                samples
                    .push(StrokeVertex::new([line.to.x, line.to.y], start + (end - start) * t.end));
            });
        } else {
            samples.push(StrokeVertex::new(b.end().to_array(), end));
        }
    }

    let mut contours = samples
        .variable_stroke(VariableStrokeStyle::new())
        .into_iter()
        .flatten()
        .filter(|points| points.len() >= 3)
        .map(|points| {
            Subpath::from_anchors(
                points.into_iter().map(|[x, y]| {
                    // Match the precision of the SVG reader and the rendering mesh.
                    DVec2::new(x as f32 as f64, y as f32 as f64)
                }),
                true,
            )
        });
    Some((
        contours.next()?,
        PolygonFill {
            color: stroke.color,
            opacity: stroke.opacity,
            rule: resvg::usvg::FillRule::NonZero,
            additional: contours.collect(),
        },
    ))
}
