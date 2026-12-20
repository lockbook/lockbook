//! Bounded-tail cubic fitting for freehand pen and highlighter strokes.
//!
//! Uses Schneider's least-squares construction, chord-length parameterization,
//! Newton refinement and recursive error splitting. See Graphics Gems (1990),
//! "An Algorithm for Automatically Fitting Digitized Curves". The error checked
//! here is positional error at input samples, not a continuous Hausdorff bound.
use bezier_rs::{AppendType, Bezier, Subpath};
use glam::DVec2;
use lb_rs::model::svg::element::ManipulatorGroupId;

const PRESSURE_ERROR: f64 = 0.025;
const MAX_SAMPLES: usize = 256;

#[derive(Clone, Copy, Debug)]
struct Sample {
    pos: DVec2,
    pressure: f32,
}

#[derive(Debug)]
struct Piece {
    curve: [DVec2; 4],
    #[cfg(test)]
    first: usize,
    last: usize,
    line: bool,
    #[cfg(test)]
    parameters: Vec<f64>,
}

impl Piece {
    fn new(curve: [DVec2; 4], _first: usize, last: usize, line: bool, _parameters: &[f64]) -> Self {
        Self {
            curve,
            #[cfg(test)]
            first: _first,
            last,
            line,
            #[cfg(test)]
            parameters: _parameters.to_vec(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct BezierFitter {
    /// Maximum positional residual at fitted input parameters, in document units.
    pub tolerance: f64,
    /// Set to 1 / zoom when used in a document-space editor.
    pub units_per_screen_point: f64,
    samples: Vec<Sample>,
    start_tangent: Option<DVec2>,
    committed: usize,
}

impl Default for BezierFitter {
    fn default() -> Self {
        Self {
            tolerance: 0.75,
            units_per_screen_point: 1.0,
            samples: vec![],
            start_tangent: None,
            committed: 0,
        }
    }
}

impl BezierFitter {
    /// Consume every real sample in order, including any prefix commits.
    /// Leave fitting the mutable tail to render() at the end of the batch.
    pub fn append(
        &mut self, point: egui::Pos2, pressure: Option<f32>,
        path: &mut Subpath<ManipulatorGroupId>, pressures: &mut Vec<f32>,
    ) {
        let pos = DVec2::new(point.x as f64, point.y as f64);
        if !pos.is_finite() {
            return;
        }
        let pressure = pressure
            .filter(|p| p.is_finite())
            .unwrap_or_else(|| self.samples.last().map_or(0.0, |s| s.pressure));
        if let Some(last) = self.samples.last_mut().filter(|last| last.pos == pos) {
            last.pressure = pressure;
        } else {
            self.samples.push(Sample { pos, pressure });
        }
        let length = arc_length(&self.samples);
        if self.samples.len() >= 3
            && (self.samples.len() > MAX_SAMPLES || length > 96.0 * self.units_per_screen_point)
        {
            // Commit about two thirds, keeping lookahead on the remaining tail.
            // This is spatially bounded rather than tied to device event rate.
            let mut walked = 0.0;
            let split = self
                .samples
                .windows(2)
                .position(|w| {
                    walked += w[0].pos.distance(w[1].pos);
                    walked >= length * 2.0 / 3.0
                })
                .map(|i| i + 1)
                .unwrap_or(1)
                .clamp(1, self.samples.len() - 2);
            let window = 4.0 * self.units_per_screen_point;
            let corner =
                corner_score(&self.samples, split, window).is_some_and(|score| score > 0.5);
            let tangent = direction(&self.samples, split, window);
            let end_tangent = if corner {
                endpoint_direction(&self.samples[..=split], false, window)
            } else {
                tangent
            };
            let pieces = fit(
                &self.samples[..=split],
                self.start_tangent,
                Some(end_tangent),
                self.tolerance,
                window,
            );
            write(&self.samples, &pieces, self.committed, path, pressures);
            self.committed += pieces.len();
            self.samples.drain(..split);
            self.start_tangent = Some(if corner {
                endpoint_direction(&self.samples, true, window)
            } else {
                tangent
            });
        }
    }

    #[cfg(test)]
    fn push(
        &mut self, point: egui::Pos2, pressure: Option<f32>,
        path: &mut Subpath<ManipulatorGroupId>, pressures: &mut Vec<f32>,
    ) {
        self.append(point, pressure, path, pressures);
        self.render(path, pressures);
    }

    pub fn has_samples(&self) -> bool {
        !self.samples.is_empty()
    }

    pub fn ends_at(&self, point: egui::Pos2) -> bool {
        self.samples
            .last()
            .is_some_and(|s| s.pos == DVec2::new(point.x as f64, point.y as f64))
    }

    pub fn predict(
        &self, point: egui::Pos2, path: &mut Subpath<ManipulatorGroupId>, pressures: &mut Vec<f32>,
    ) {
        let mut preview = self.clone();
        preview.append(point, None, path, pressures);
        preview.render(path, pressures);
    }

    pub fn clear(&mut self) {
        *self = Self {
            tolerance: self.tolerance,
            units_per_screen_point: self.units_per_screen_point,
            ..Self::default()
        };
    }

    pub fn render(&self, path: &mut Subpath<ManipulatorGroupId>, pressures: &mut Vec<f32>) {
        if self.samples.is_empty() {
            return;
        }
        if self.samples.len() == 1 {
            while path.len() > self.committed + 1 {
                path.remove_manipulator_group(path.len() - 1);
            }
            let s = self.samples[0];
            path.append_bezier(&Bezier::from_linear_dvec2(s.pos, s.pos), AppendType::IgnoreStart);
            pressures.truncate(self.committed);
            pressures.extend([s.pressure, s.pressure]);
        } else {
            let pieces = fit(
                &self.samples,
                self.start_tangent,
                None,
                self.tolerance,
                4.0 * self.units_per_screen_point,
            );
            write(&self.samples, &pieces, self.committed, path, pressures);
        }
    }
}

fn write(
    samples: &[Sample], pieces: &[Piece], offset: usize, path: &mut Subpath<ManipulatorGroupId>,
    pressures: &mut Vec<f32>,
) {
    while path.len() > offset + 1 {
        path.remove_manipulator_group(path.len() - 1);
    }
    pressures.truncate(offset);
    pressures.push(samples[0].pressure);
    for piece in pieces {
        let [a, b, c, d] = piece.curve;
        let bezier = if piece.line {
            Bezier::from_linear_dvec2(a, d)
        } else {
            Bezier::from_cubic_dvec2(a, b, c, d)
        };
        path.append_bezier(&bezier, AppendType::IgnoreStart);
        pressures.push(samples[piece.last].pressure);
    }
}

fn arc_length(samples: &[Sample]) -> f64 {
    samples
        .windows(2)
        .map(|w| w[0].pos.distance(w[1].pos))
        .sum()
}

fn neighbor(samples: &[Sample], i: usize, forward: bool, distance: f64) -> usize {
    let mut j = i;
    while if forward { j + 1 < samples.len() } else { j > 0 } {
        j = if forward { j + 1 } else { j - 1 };
        if samples[j].pos.distance(samples[i].pos) >= distance {
            break;
        }
    }
    j
}

fn endpoint_direction(samples: &[Sample], start: bool, window: f64) -> DVec2 {
    let i = if start { 0 } else { samples.len() - 1 };
    let j = neighbor(samples, i, start, window);
    let v = if start { samples[j].pos - samples[i].pos } else { samples[i].pos - samples[j].pos };
    unit(v)
}

fn direction(samples: &[Sample], i: usize, window: f64) -> DVec2 {
    let a = neighbor(samples, i, false, window);
    let b = neighbor(samples, i, true, window);
    unit(samples[b].pos - samples[a].pos)
}

fn unit(v: DVec2) -> DVec2 {
    if v.length_squared() > 1e-20 { v.normalize() } else { DVec2::X }
}

fn corner_score(samples: &[Sample], i: usize, window: f64) -> Option<f64> {
    let a = neighbor(samples, i, false, window);
    let b = neighbor(samples, i, true, window);
    let incoming = samples[i].pos - samples[a].pos;
    let outgoing = samples[b].pos - samples[i].pos;
    if incoming.length() < window || outgoing.length() < window {
        return None;
    }
    Some(1.0 - unit(incoming).dot(unit(outgoing)))
}

fn fit(
    samples: &[Sample], start: Option<DVec2>, end: Option<DVec2>, tolerance: f64, window: f64,
) -> Vec<Piece> {
    let mut result = vec![];
    // Cluster neighboring sharp-turn candidates and retain the strongest one.
    let mut corners: Vec<usize> = vec![];
    for i in 1..samples.len() - 1 {
        let score = corner_score(samples, i, window).unwrap_or(0.0);
        if score <= 0.5 {
            continue;
        }
        if let Some(last) = corners
            .last_mut()
            .filter(|j| samples[**j].pos.distance(samples[i].pos) < window * 2.0)
        {
            if score > corner_score(samples, *last, window).unwrap_or(0.0) {
                *last = i;
            }
        } else {
            corners.push(i);
        }
    }
    let mut first = 0;
    for last in corners
        .into_iter()
        .chain(std::iter::once(samples.len() - 1))
    {
        let section = &samples[first..=last];
        let t1 = if first == 0 {
            start.unwrap_or_else(|| endpoint_direction(section, true, window))
        } else {
            endpoint_direction(section, true, window)
        };
        let t2 = -if last == samples.len() - 1 {
            end.unwrap_or_else(|| endpoint_direction(section, false, window))
        } else {
            endpoint_direction(section, false, window)
        };
        fit_range(samples, first, last, t1, t2, tolerance.max(1e-6), window, &mut result);
        first = last;
    }
    result
}

fn parameterize(samples: &[Sample]) -> Vec<f64> {
    let mut u = vec![0.0];
    for pair in samples.windows(2) {
        u.push(u.last().unwrap() + pair[0].pos.distance(pair[1].pos));
    }
    let total = *u.last().unwrap();
    for t in &mut u {
        *t /= total;
    }
    u
}

fn evaluate(c: [DVec2; 4], t: f64) -> DVec2 {
    let s = 1.0 - t;
    c[0] * (s * s * s) + c[1] * (3.0 * s * s * t) + c[2] * (3.0 * s * t * t) + c[3] * (t * t * t)
}

fn generate(samples: &[Sample], u: &[f64], t1: DVec2, t2: DVec2) -> [DVec2; 4] {
    let p0 = samples[0].pos;
    let p3 = samples.last().unwrap().pos;
    let (mut c00, mut c01, mut c11, mut x0, mut x1) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (p, &t) in samples.iter().zip(u) {
        let s = 1.0 - t;
        let b0 = s * s * s;
        let b1 = 3.0 * s * s * t;
        let b2 = 3.0 * s * t * t;
        let b3 = t * t * t;
        let a = t1 * b1;
        let b = t2 * b2;
        let residual = p.pos - p0 * (b0 + b1) - p3 * (b2 + b3);
        c00 += a.dot(a);
        c01 += a.dot(b);
        c11 += b.dot(b);
        x0 += a.dot(residual);
        x1 += b.dot(residual);
    }
    let det = c00 * c11 - c01 * c01;
    let length = arc_length(samples);
    let (a, b) = if det.abs() > 1e-12 {
        ((x0 * c11 - x1 * c01) / det, (c00 * x1 - c01 * x0) / det)
    } else {
        (0.0, 0.0)
    };
    let (a, b) = if a > length * 1e-6 && b > length * 1e-6 && a < length * 2.0 && b < length * 2.0 {
        (a, b)
    } else {
        (length / 3.0, length / 3.0)
    };
    [p0, p0 + t1 * a, p3 + t2 * b, p3]
}

fn error(samples: &[Sample], curve: [DVec2; 4], u: &[f64], tolerance: f64) -> (f64, usize) {
    let (mut max, mut split) = (0.0, samples.len() / 2);
    for i in 1..samples.len() - 1 {
        let position =
            evaluate(curve, u[i]).distance_squared(samples[i].pos) / (tolerance * tolerance);
        let pressure = samples[0].pressure as f64
            + (samples.last().unwrap().pressure - samples[0].pressure) as f64 * u[i];
        let pressure = ((pressure - samples[i].pressure as f64) / PRESSURE_ERROR).powi(2);
        let e = position.max(pressure);
        if e > max {
            max = e;
            split = i;
        }
    }
    (max, split)
}

fn refine(samples: &[Sample], c: [DVec2; 4], u: &[f64]) -> Option<Vec<f64>> {
    let mut result = vec![0.0];
    for i in 1..samples.len() - 1 {
        let t = u[i];
        let s = 1.0 - t;
        let delta = evaluate(c, t) - samples[i].pos;
        let first = (c[1] - c[0]) * (3.0 * s * s)
            + (c[2] - c[1]) * (6.0 * s * t)
            + (c[3] - c[2]) * (3.0 * t * t);
        let second =
            (c[2] - c[1] * 2.0 + c[0]) * (6.0 * s) + (c[3] - c[2] * 2.0 + c[1]) * (6.0 * t);
        let denominator = first.dot(first) + delta.dot(second);
        let next = if denominator.abs() > 1e-12 {
            (t - delta.dot(first) / denominator).clamp(0.0, 1.0)
        } else {
            t
        };
        if next <= *result.last().unwrap() || next >= u[i + 1] {
            return None;
        }
        result.push(next);
    }
    result.push(1.0);
    Some(result)
}

/// Sample residuals alone can accept a looping cubic between sparse samples.
/// Require ordered control-point projections along the chord. A rejected fit
/// is subdivided rather than clamped, preserving its positional error checks.
fn has_monotone_projection(curve: [DVec2; 4]) -> bool {
    let chord = curve[3] - curve[0];
    let length_squared = chord.length_squared();
    if length_squared <= 1e-20 {
        return false;
    }
    let first = (curve[1] - curve[0]).dot(chord) / length_squared;
    let second = (curve[2] - curve[0]).dot(chord) / length_squared;
    first >= 0.0 && first <= second && second <= 1.0
}

#[allow(clippy::too_many_arguments)]
fn fit_range(
    samples: &[Sample], first: usize, last: usize, t1: DVec2, t2: DVec2, tolerance: f64,
    window: f64, out: &mut Vec<Piece>,
) {
    let section = &samples[first..=last];
    let n = section.len();
    let a = section[0].pos;
    let b = section[n - 1].pos;
    let line = [a, a + (b - a) / 3.0, a + (b - a) * 2.0 / 3.0, b];
    let mut u = parameterize(section);
    // A straight output command avoids spending six coordinates on a line.
    if n == 2 || error(section, line, &u, tolerance).0 <= 1.0 {
        out.push(Piece::new(line, first, last, true, &u));
        return;
    }
    let mut curve = generate(section, &u, t1, t2);
    let (mut max, mut split) = error(section, curve, &u, tolerance);
    if max <= 16.0 {
        for _ in 0..4 {
            if max <= 1.0 {
                break;
            }
            let Some(next) = refine(section, curve, &u) else {
                break;
            };
            u = next;
            curve = generate(section, &u, t1, t2);
            (max, split) = error(section, curve, &u, tolerance);
        }
    }
    if max <= 1.0 && has_monotone_projection(curve) {
        out.push(Piece::new(curve, first, last, false, &u));
        return;
    }
    let split = first + split.clamp(1, n - 2);
    let tangent = direction(samples, split, window);
    fit_range(samples, first, split, t1, -tangent, tolerance, window, out);
    fit_range(samples, split, last, tangent, t2, tolerance, window, out);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    fn samples(count: usize) -> Vec<Sample> {
        (0..count)
            .map(|i| {
                let x = i as f64 * 0.5;
                Sample {
                    pos: DVec2::new(x, (x * 0.05).sin() * 20.0 + (x * 1.7).sin() * 0.15),
                    pressure: 0.0,
                }
            })
            .collect()
    }

    fn geometry(path: &Subpath<ManipulatorGroupId>) -> Vec<(DVec2, Option<DVec2>, Option<DVec2>)> {
        path.manipulator_groups()
            .iter()
            .map(|g| (g.anchor, g.in_handle, g.out_handle))
            .collect()
    }

    #[test]
    fn fit_meets_sample_position_and_pressure_error() {
        let mut samples = samples(240);
        for (i, p) in samples.iter_mut().enumerate() {
            p.pressure = (i as f32 * 0.03).sin() * 0.3;
        }
        let pieces = fit(&samples, None, None, 0.25, 4.0);
        assert!(pieces.len() < samples.len() / 4);
        for p in pieces {
            assert_eq!(p.curve[0], samples[p.first].pos);
            assert_eq!(p.curve[3], samples[p.last].pos);
            let section = &samples[p.first..=p.last];
            assert!(error(section, p.curve, &p.parameters, 0.25).0 <= 1.0 + 1e-10);
            assert!(p.parameters.windows(2).all(|w| w[0] < w[1]));
        }
    }

    #[test]
    fn straight_input_is_one_line_instead_of_many_cubics() {
        let samples: Vec<_> = (0..100)
            .map(|i| Sample { pos: DVec2::new(i as f64, 0.0), pressure: 0.0 })
            .collect();
        let result = fit(&samples, None, None, 0.25, 4.0);
        assert_eq!(result.len(), 1);
        assert!(result[0].line);
    }

    #[test]
    fn broad_smooth_arc_fits_a_small_number_of_cubics() {
        let samples: Vec<_> = (0..=180)
            .map(|i| {
                let t = i as f64 * std::f64::consts::PI / 180.0;
                Sample { pos: DVec2::new(t.cos() * 50.0, t.sin() * 50.0), pressure: 0.0 }
            })
            .collect();
        let result = fit(&samples, None, None, 0.25, 4.0);
        assert!(result.len() < 8, "{} pieces", result.len());
        assert!(result.iter().any(|p| !p.line));
    }

    #[test]
    fn deliberate_right_angle_remains_an_anchor() {
        let samples: Vec<_> = (0..=40)
            .map(|i| Sample {
                pos: if i <= 20 {
                    DVec2::new(i as f64, 0.0)
                } else {
                    DVec2::new(20.0, (i - 20) as f64)
                },
                pressure: 0.0,
            })
            .collect();
        let result = fit(&samples, None, None, 0.25, 4.0);
        assert!(result.iter().any(|p| p.curve[3] == DVec2::new(20.0, 0.0)));
        assert!(result.iter().all(|p| p.line));
    }

    #[test]
    fn reversal_and_closed_loop_do_not_divide_by_zero() {
        for samples in [
            vec![DVec2::ZERO, DVec2::new(10.0, 0.0), DVec2::ZERO],
            (0..=80)
                .map(|i| {
                    let t = i as f64 * std::f64::consts::TAU / 80.0;
                    DVec2::new(20.0 * t.cos(), 20.0 * t.sin())
                })
                .collect(),
        ] {
            let samples: Vec<_> = samples
                .into_iter()
                .map(|pos| Sample { pos, pressure: 0.0 })
                .collect();
            let result = fit(&samples, None, None, 0.25, 4.0);
            assert!(result.iter().flat_map(|p| p.curve).all(|p| p.is_finite()));
            for piece in result {
                assert!(
                    error(&samples[piece.first..=piece.last], piece.curve, &piece.parameters, 0.25)
                        .0
                        <= 1.0 + 1e-10
                );
            }
        }
    }

    #[test]
    fn pressure_peak_forces_a_split_even_on_a_straight_line() {
        let samples = vec![
            Sample { pos: DVec2::ZERO, pressure: 0.0 },
            Sample { pos: DVec2::new(10.0, 0.0), pressure: 0.5 },
            Sample { pos: DVec2::new(20.0, 0.0), pressure: 0.0 },
        ];
        let result = fit(&samples, None, None, 0.25, 4.0);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].last, 1);
    }

    #[test]
    fn batched_tail_matches_incremental_fits_across_commits_and_predictions() {
        for scale in [0.1, 1.0] {
            let mut batched = BezierFitter::default();
            let mut single = BezierFitter::default();
            let mut a = Subpath::new(vec![], false);
            let mut b = Subpath::new(vec![], false);
            let (mut wa, mut wb) = (vec![], vec![]);
            for batch in samples(800).chunks(13) {
                for s in batch {
                    let p = pos2((scale * s.pos.x) as f32, (scale * s.pos.y) as f32);
                    let pressure = Some((s.pos.x as f32 * 0.08).sin() * 0.3);
                    single.push(p, pressure, &mut a, &mut wa);
                    batched.append(p, pressure, &mut b, &mut wb);
                }
                batched.render(&mut b, &mut wb);
                assert_eq!(single.committed, batched.committed);
                assert_eq!(geometry(&a), geometry(&b));
                assert_eq!(wa, wb);
                // A disposable preview may cross the length limit itself.
                batched.predict(pos2(900.0, 50.0), &mut b, &mut wb);
            }
            assert!(batched.committed > 0);
        }
    }

    #[test]
    fn streaming_tail_is_bounded_and_committed_geometry_stays_fixed() {
        let mut builder = BezierFitter::default();
        let mut path = Subpath::new(vec![], false);
        let mut pressures = vec![];
        let mut previous_prefix = vec![];
        for s in samples(2000) {
            builder.push(
                pos2(s.pos.x as f32, s.pos.y as f32),
                Some(s.pressure),
                &mut path,
                &mut pressures,
            );
            let geo = geometry(&path);
            // Outgoing handle of the boundary anchor belongs to the mutable tail.
            let prefix: Vec<_> = geo.iter().take(builder.committed).cloned().collect();
            assert_eq!(previous_prefix, prefix[..previous_prefix.len()]);
            previous_prefix = prefix;
            assert!(builder.samples.len() <= MAX_SAMPLES);
            assert!(arc_length(&builder.samples) <= 96.0 + 1e-8);
            assert_eq!(pressures.len(), path.len());
        }
        assert!(builder.committed > 0);
        assert!(path.len() < 200);
    }

    #[test]
    fn predictions_restore_geometry_and_pressure_after_a_commit() {
        let mut builder = BezierFitter::default();
        let mut path = Subpath::new(vec![], false);
        let mut pressures = vec![];
        for s in samples(250) {
            builder.push(
                pos2(s.pos.x as f32, s.pos.y as f32),
                Some(0.3),
                &mut path,
                &mut pressures,
            );
        }
        let before = geometry(&path);
        let forces = pressures.clone();
        builder.predict(pos2(300.0, 30.0), &mut path, &mut pressures);
        builder.render(&mut path, &mut pressures);
        assert_eq!(geometry(&path), before);
        assert_eq!(pressures, forces);
    }

    #[test]
    fn tap_duplicates_release_and_clear_preserve_endpoints() {
        let mut builder = BezierFitter::default();
        let mut path = Subpath::new(vec![], false);
        let mut pressures = vec![];
        builder.push(pos2(3.0, 4.0), Some(0.2), &mut path, &mut pressures);
        assert_eq!(path.len(), 2);
        assert_eq!(pressures, vec![0.2, 0.2]);
        builder.predict(pos2(10.0, 10.0), &mut path, &mut pressures);
        builder.render(&mut path, &mut pressures);
        assert_eq!(path.len(), 2);
        builder.push(pos2(f32::NAN, 0.0), None, &mut path, &mut pressures);
        builder.push(pos2(3.01, 4.0), None, &mut path, &mut pressures);
        assert_eq!(path.manipulator_groups().last().unwrap().anchor.x, 3.01_f32 as f64);
        assert_eq!(pressures, vec![0.2, 0.2]);
        builder.clear();
        path = Subpath::new(vec![], false);
        builder.push(pos2(20.0, 20.0), None, &mut path, &mut pressures);
        assert_eq!(pressures, vec![0.0, 0.0]);
    }

    #[test]
    fn fitting_is_invariant_under_document_zoom_scaling() {
        let points = samples(150);
        let reference = fit(&points, None, None, 0.25, 4.0);
        let scaled: Vec<_> = points
            .iter()
            .map(|s| Sample { pos: s.pos * 4.0, pressure: s.pressure })
            .collect();
        let result = fit(&scaled, None, None, 1.0, 16.0);
        assert_eq!(reference.len(), result.len());
        for (a, b) in reference.iter().zip(result) {
            for (x, y) in a.curve.into_iter().zip(b.curve) {
                assert!((x * 4.0 - y).length() < 1e-8);
            }
        }
    }
    #[test]
    fn large_first_movement_and_prediction_do_not_require_three_samples() {
        let mut builder = BezierFitter::default();
        let mut path = Subpath::new(vec![], false);
        let mut pressures = vec![];
        builder.push(pos2(10.0, 10.0), Some(0.3), &mut path, &mut pressures);
        builder.predict(pos2(500.0, 10.0), &mut path, &mut pressures);
        builder.render(&mut path, &mut pressures);
        assert_eq!(path.len(), 2);
        builder.push(pos2(500.0, 10.0), None, &mut path, &mut pressures);
        builder.push(pos2(501.0, 10.0), None, &mut path, &mut pressures);
        assert_eq!(path.manipulator_groups().last().unwrap().anchor, DVec2::new(501.0, 10.0));
        assert_eq!(path.len(), pressures.len());
    }
    #[test]
    fn sparse_turns_cannot_fit_a_loop_between_samples() {
        let samples: Vec<_> =
            [(100.0, 100.0), (70.0, 70.0), (74.0, 69.0), (83.0, 54.0), (92.0, 54.0)]
                .into_iter()
                .map(|(x, y)| Sample { pos: DVec2::new(x, y), pressure: 0.0 })
                .collect();
        for n in 2..=samples.len() {
            for piece in fit(&samples[..n], None, None, 0.75, 4.0) {
                assert!(piece.line || has_monotone_projection(piece.curve));
                assert!(
                    error(&samples[piece.first..=piece.last], piece.curve, &piece.parameters, 0.75)
                        .0
                        <= 1.0 + 1e-10
                );
            }
        }
    }
}
