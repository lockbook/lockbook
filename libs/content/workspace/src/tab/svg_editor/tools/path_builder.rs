use bezier_rs::{AppendType, Bezier, Subpath};
use glam::DVec2;
use lb_rs::model::svg::element::ManipulatorGroupId;

#[derive(Clone, Copy, Debug)]
struct Sample {
    pos: DVec2,
    pressure: f32,
}

/// Online simplification followed by centripetal Catmull–Rom interpolation.
/// Only four anchors and at most 32 candidate samples remain mutable. Older
/// geometry lives exclusively in the document, not a second stroke-sized buffer.
#[derive(Clone, Debug)]
pub struct PathBuilder {
    pub has_prediction: bool,
    /// Point-reduction tolerance in document units (0.25 screen points).
    /// This is not a denoising threshold or a bound on the interpolated curve.
    pub simplification_tolerance: f64,
    anchors: Vec<Sample>,
    candidates: Vec<Sample>,
    previous: Option<Sample>,
    offset: usize,
}

impl Default for PathBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl PathBuilder {
    pub fn new() -> Self {
        Self {
            has_prediction: false,
            simplification_tolerance: 0.25,
            anchors: Vec::new(),
            candidates: Vec::new(),
            previous: None,
            offset: 0,
        }
    }

    pub fn push(
        &mut self, dest: egui::Pos2, pressure: Option<f32>, path: &mut Subpath<ManipulatorGroupId>,
        pressures: &mut Vec<f32>,
    ) {
        let pos = DVec2::new(dest.x as f64, dest.y as f64);
        if !pos.is_finite() {
            return;
        }
        let pressure = pressure
            .filter(|p| p.is_finite())
            .unwrap_or_else(|| self.anchors.last().map_or(0.0, |s| s.pressure));
        let sample = Sample { pos, pressure };
        if let Some(last) = self.anchors.last_mut() {
            // Repeated samples may update pressure, but never introduce zero
            // knot intervals. The special coincident segment is reserved for taps.
            if last.pos == pos {
                last.pressure = pressure;
                if let Some(last) = self.candidates.last_mut() {
                    last.pressure = pressure;
                }
                self.render(path, pressures);
                return;
            }
        }
        // Every distinct finite sample reaches geometric simplification;
        // no distance gate discards fine movements beforehand.
        let n = self.anchors.len();
        let replace = n >= 2
            && self.candidates.len() < 32
            && !(is_corner(self.anchors[n - 2].pos, self.anchors[n - 1].pos, pos)
                && self.anchors[n - 2].pos.distance(self.anchors[n - 1].pos)
                    >= self.simplification_tolerance * 3.0
                && self.anchors[n - 1].pos.distance(pos) >= self.simplification_tolerance * 3.0)
            && self.can_replace(sample);
        if replace {
            self.anchors[n - 1] = sample;
            self.candidates.push(sample);
        } else {
            self.candidates.clear();
            self.candidates.push(sample);
            self.anchors.push(sample);
        }
        self.render(path, pressures);
        if self.anchors.len() > 4 {
            self.previous = Some(self.anchors.remove(0));
            self.offset += 1;
        }
    }

    pub fn finish(
        &mut self, dest: egui::Pos2, pressure: Option<f32>, path: &mut Subpath<ManipulatorGroupId>,
        pressures: &mut Vec<f32>,
    ) {
        self.push(dest, pressure, path, pressures);
    }

    fn can_replace(&self, end: Sample) -> bool {
        let start = self.anchors[self.anchors.len() - 2];
        let chord = end.pos - start.pos;
        let length_squared = chord.length_squared();
        if length_squared < 1e-12 {
            return false;
        }
        let mut previous_t = 0.0;
        self.candidates.iter().all(|sample| {
            let t = (sample.pos - start.pos).dot(chord) / length_squared;
            let distance = sample.pos.distance(start.pos + chord * t);
            let expected_pressure = start.pressure + (end.pressure - start.pressure) * t as f32;
            let valid = t >= previous_t
                && t <= 1.0
                && distance <= self.simplification_tolerance
                && (sample.pressure - expected_pressure).abs() <= 0.025;
            previous_t = t;
            valid
        })
    }

    /// Predictions use a bounded copy, so neither simplification nor tangent
    /// changes can leak back into real input state.
    pub fn predict(
        &mut self, dest: egui::Pos2, path: &mut Subpath<ManipulatorGroupId>,
        pressures: &mut Vec<f32>,
    ) {
        let mut preview = self.clone();
        preview.push(dest, None, path, pressures);
        self.has_prediction = true;
    }

    pub fn clear_prediction(
        &mut self, path: &mut Subpath<ManipulatorGroupId>, pressures: &mut Vec<f32>,
    ) {
        self.render(path, pressures);
        self.has_prediction = false;
    }

    pub fn clear(&mut self) {
        *self = Self { simplification_tolerance: self.simplification_tolerance, ..Self::new() };
    }

    fn render(&self, path: &mut Subpath<ManipulatorGroupId>, pressures: &mut Vec<f32>) {
        while path.len() > self.offset + 1 {
            path.remove_manipulator_group(path.len() - 1);
        }
        pressures.truncate(self.offset);
        pressures.extend(self.anchors.iter().map(|s| s.pressure));
        if self.anchors.len() == 1 {
            let p = self.anchors[0];
            path.append_bezier(&Bezier::from_linear_dvec2(p.pos, p.pos), AppendType::IgnoreStart);
            pressures.push(p.pressure);
            return;
        }
        let tangents: Vec<_> = (0..self.anchors.len()).map(|i| self.tangent(i)).collect();
        for i in 0..self.anchors.len().saturating_sub(1) {
            let a = self.anchors[i].pos;
            let b = self.anchors[i + 1].pos;
            let dt = a.distance(b).sqrt();
            let c1 = a + tangents[i] * dt / 3.0;
            let c2 = b - tangents[i + 1] * dt / 3.0;
            let chord = b - a;
            let cross = |v: DVec2| chord.x * v.y - chord.y * v.x;
            let bezier = if cross(c1 - a).abs() < 1e-10 && cross(c2 - a).abs() < 1e-10 {
                Bezier::from_linear_dvec2(a, b)
            } else {
                Bezier::from_cubic_dvec2(a, c1, c2, b)
            };
            path.append_bezier(&bezier, AppendType::IgnoreStart);
        }
    }

    fn tangent(&self, i: usize) -> DVec2 {
        let p = self.anchors[i].pos;
        let before = i
            .checked_sub(1)
            .map(|j| self.anchors[j].pos)
            .or_else(|| self.previous.map(|s| s.pos));
        let after = self.anchors.get(i + 1).map(|s| s.pos);
        let (a, b) = match (before, after) {
            (Some(a), Some(b)) => (a, b),
            (None, Some(b)) => (p * 2.0 - b, b),
            (Some(a), None) => (a, p * 2.0 - a),
            _ => return DVec2::ZERO,
        };
        if is_corner(a, p, b) {
            return DVec2::ZERO;
        }
        // Nonuniform Catmull–Rom derivative with knot spacing |delta|^0.5.
        let left = a.distance(p).sqrt();
        let right = p.distance(b).sqrt();
        let tangent = (p - a) / left - (b - a) / (left + right) + (b - p) / right;
        // Keep handles within each chord's longitudinal extent. This is a
        // dimensionless overshoot guard; there is no screen-space curve budget.
        // A common scale preserves tangent direction on both sides of a join.
        let mut scale: f64 = 1.0;
        for neighbor in [before, after].into_iter().flatten() {
            let chord = neighbor - p;
            let dt = chord.length().sqrt();
            let handle = tangent * dt / 3.0 * if Some(neighbor) == before { -1.0 } else { 1.0 };
            let projection = handle.dot(chord) / chord.length_squared();
            if projection < 0.0 {
                return DVec2::ZERO;
            }
            if projection > 1.0 {
                scale = scale.min(1.0 / projection);
            }
        }
        tangent * scale
    }
}

fn is_corner(a: DVec2, b: DVec2, c: DVec2) -> bool {
    let incoming = b - a;
    let outgoing = c - b;
    incoming.dot(outgoing) < 0.5 * incoming.length() * outgoing.length()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bezier_rs::TValue;
    use egui::pos2;

    fn stroke(points: &[(f32, f32, f32)]) -> (PathBuilder, Subpath<ManipulatorGroupId>, Vec<f32>) {
        let mut builder = PathBuilder::new();
        let mut path = Subpath::new(vec![], false);
        let mut pressures = vec![];
        for &(x, y, force) in points {
            builder.push(pos2(x, y), Some(force), &mut path, &mut pressures);
        }
        (builder, path, pressures)
    }

    fn geometry(path: &Subpath<ManipulatorGroupId>) -> Vec<(DVec2, Option<DVec2>, Option<DVec2>)> {
        path.manipulator_groups()
            .iter()
            .map(|g| (g.anchor, g.in_handle, g.out_handle))
            .collect()
    }

    #[test]
    fn tap_is_a_dot_at_the_actual_touch_and_movement_replaces_its_endpoint() {
        let (mut builder, mut path, mut forces) = stroke(&[(552.23, 425.79, 0.3)]);
        assert_eq!(path.len(), 2);
        assert_eq!(path.get_segment(0).unwrap().start(), path.get_segment(0).unwrap().end());
        builder.push(pos2(555.0, 426.0), Some(0.4), &mut path, &mut forces);
        assert_eq!(path.len(), 2);
        assert_eq!(path.get_segment(0).unwrap().end(), DVec2::new(555.0, 426.0));
        assert_eq!(forces, vec![0.3, 0.4]);
    }

    #[test]
    fn dense_straight_stroke_stays_small_and_uses_lines() {
        let points: Vec<_> = (0..1000).map(|i| (i as f32, 0.0, 0.0)).collect();
        let (builder, path, forces) = stroke(&points);
        assert!(path.len() < 40, "{} anchors", path.len());
        assert_eq!(path.len(), forces.len());
        assert!(builder.anchors.len() <= 4);
        assert!(builder.candidates.len() <= 32);
        assert!(
            path.iter()
                .all(|b| b.handle_start().is_none() && b.handle_end().is_none())
        );
    }

    #[test]
    fn noisy_diagonal_is_reduced_and_stays_near_the_sampled_line() {
        let points: Vec<_> = (0..200)
            .map(|i| {
                let x = i as f32;
                (x, x + if i % 2 == 0 { 0.12 } else { -0.12 }, 0.0)
            })
            .collect();
        let (_, path, _) = stroke(&points);
        assert!(path.len() < 15, "{} anchors", path.len());
        for bezier in path.iter() {
            for i in 0..=32 {
                let p = bezier.evaluate(TValue::Parametric(i as f64 / 32.0));
                assert!((p.y - p.x).abs() < 0.75);
            }
        }
    }

    #[test]
    fn curved_stroke_has_cubic_handles_and_preserves_both_endpoints() {
        let points: Vec<_> = (0..101)
            .map(|i| {
                let t = i as f32 * std::f32::consts::PI / 100.0;
                (50.0 * t.cos(), 50.0 * t.sin(), 0.0)
            })
            .collect();
        let (_, path, _) = stroke(&points);
        assert!(path.len() < 40);
        assert_eq!(path.manipulator_groups().first().unwrap().anchor, DVec2::new(50.0, 0.0));
        assert_eq!(path.manipulator_groups().last().unwrap().anchor.x, -50.0);
        assert!(
            path.iter()
                .any(|b| b.handle_start().is_some() && b.handle_end().is_some())
        );
        for b in path.iter() {
            for i in 0..=32 {
                let p = b.evaluate(TValue::Parametric(i as f64 / 32.0));
                assert!((p.length() - 50.0).abs() < 0.75);
            }
        }
    }

    #[test]
    fn sharp_corner_and_reversal_survive() {
        let (_, path, _) = stroke(&[
            (0.0, 0.0, 0.0),
            (10.0, 0.0, 0.0),
            (10.0, 10.0, 0.0),
            (10.0, 20.0, 0.0),
            (10.0, 10.0, 0.0),
        ]);
        let anchors: Vec<_> = path.manipulator_groups().iter().map(|g| g.anchor).collect();
        assert!(anchors.contains(&DVec2::new(10.0, 0.0)));
        assert!(anchors.contains(&DVec2::new(10.0, 20.0)));
        assert!(
            path.iter()
                .all(|b| b.start().is_finite() && b.end().is_finite())
        );
    }

    #[test]
    fn pressure_peak_survives_geometrically_straight_simplification() {
        let (_, path, forces) = stroke(&[(0.0, 0.0, 0.0), (5.0, 0.0, 0.5), (10.0, 0.0, 0.0)]);
        assert_eq!(path.len(), 3);
        assert_eq!(forces, vec![0.0, 0.5, 0.0]);
    }

    #[test]
    fn release_keeps_exact_subpixel_endpoint_and_holds_missing_pressure() {
        let (mut builder, mut path, mut forces) = stroke(&[(0.0, 0.0, 0.4), (10.0, 0.0, 0.4)]);
        builder.finish(pos2(10.1, 0.0), None, &mut path, &mut forces);
        assert_eq!(path.manipulator_groups().last().unwrap().anchor.x, 10.1_f32 as f64);
        assert_eq!(forces.last(), Some(&0.4));
        assert_eq!(forces.len(), path.len());
    }

    #[test]
    fn predictions_restore_handles_pressure_and_future_real_geometry() {
        let points: Vec<_> = (0..120)
            .map(|i| (i as f32, (i as f32 * 0.1).sin() * 10.0, 0.2))
            .collect();
        let (mut builder, mut path, mut forces) = stroke(&points);
        let before = geometry(&path);
        let old_forces = forces.clone();
        builder.predict(pos2(150.0, -30.0), &mut path, &mut forces);
        assert_ne!(geometry(&path), before);
        builder.clear_prediction(&mut path, &mut forces);
        assert_eq!(geometry(&path), before);
        assert_eq!(forces, old_forces);
        builder.push(pos2(121.0, 2.0), Some(0.1), &mut path, &mut forces);
        let mut real_points = points;
        real_points.push((121.0, 2.0, 0.1));
        let (_, expected, expected_forces) = stroke(&real_points);
        assert_eq!(geometry(&path), geometry(&expected));
        assert_eq!(forces, expected_forces);
    }

    #[test]
    fn predicted_movement_restores_a_tap() {
        let (mut builder, mut path, mut forces) = stroke(&[(3.0, 4.0, 0.2)]);
        let before = geometry(&path);
        builder.predict(pos2(10.0, 8.0), &mut path, &mut forces);
        builder.clear_prediction(&mut path, &mut forces);
        assert_eq!(geometry(&path), before);
        assert_eq!(forces, vec![0.2, 0.2]);
    }

    #[test]
    fn duplicate_invalid_and_cleared_samples_never_produce_invalid_curves() {
        let (mut builder, mut path, mut forces) =
            stroke(&[(0.0, 0.0, 0.0), (0.0, 0.0, 0.3), (10.0, 10.0, 0.3), (10.0, 10.0, 0.4)]);
        let before = geometry(&path);
        builder.push(pos2(f32::NAN, 0.0), None, &mut path, &mut forces);
        assert_eq!(geometry(&path), before);
        assert_eq!(path.len(), forces.len());
        builder.clear();
        path = Subpath::new(vec![], false);
        builder.push(pos2(20.0, 20.0), None, &mut path, &mut forces);
        assert_eq!(forces, vec![0.0, 0.0]);
        assert_eq!(path.get_segment(0).unwrap().start(), DVec2::new(20.0, 20.0));
    }
    #[test]
    fn smoothing_has_the_same_screen_geometry_at_different_zooms() {
        let points: Vec<_> = (0..200)
            .map(|i| (i as f32, (i as f32 * 0.1).sin() * 10.0, 0.2))
            .collect();
        let (_, reference, _) = stroke(&points);
        for zoom in [0.25_f64, 4.0] {
            let mut builder = PathBuilder::new();
            builder.simplification_tolerance /= zoom;
            let mut path = Subpath::new(vec![], false);
            let mut forces = vec![];
            for &(x, y, force) in &points {
                builder.push(
                    pos2(x / zoom as f32, y / zoom as f32),
                    Some(force),
                    &mut path,
                    &mut forces,
                );
            }
            assert_eq!(path.len(), reference.len());
            for (actual, expected) in geometry(&path).into_iter().zip(geometry(&reference)) {
                assert!((actual.0 * zoom - expected.0).length() < 1e-8);
                for (a, b) in [(actual.1, expected.1), (actual.2, expected.2)] {
                    assert_eq!(a.is_some(), b.is_some());
                    if let (Some(a), Some(b)) = (a, b) {
                        assert!((a * zoom - b).length() < 1e-8);
                    }
                }
            }
        }
    }

    #[test]
    fn every_distinct_subpixel_movement_reaches_simplification() {
        let (mut builder, mut path, mut forces) = stroke(&[(0.0, 0.0, 0.2)]);
        for point in [pos2(0.0000001, 0.0), pos2(0.1, 0.0), pos2(0.1, 0.1), pos2(0.0, 0.1)] {
            builder.push(point, Some(0.2), &mut path, &mut forces);
            let expected = DVec2::new(point.x as f64, point.y as f64);
            assert_eq!(builder.candidates.last().unwrap().pos, expected);
            assert_eq!(path.manipulator_groups().last().unwrap().anchor, expected);
            assert_eq!(forces.len(), path.len());
        }
    }

    #[test]
    fn curve_handles_are_not_clamped_to_a_screen_space_error_strip() {
        let (_, path, _) = stroke(&[(0.0, 0.0, 0.0), (30.0, 10.0, 0.0), (60.0, 0.0, 0.0)]);
        let has_free_curve = path.iter().any(|segment| {
            let chord = segment.end() - segment.start();
            [segment.handle_start(), segment.handle_end()]
                .into_iter()
                .flatten()
                .any(|handle| {
                    let delta = handle - segment.start();
                    (chord.x * delta.y - chord.y * delta.x).abs() / chord.length() > 0.25
                })
        });
        assert!(has_free_curve);
    }
}
