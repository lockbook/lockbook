//! Deterministic replay of the current Catmull–Rom builder and experimental
//! streaming Bézier fitter. Run with `cargo run -p workspace --example
//! svg_path_compare --no-default-features > replay.json`. The optional first
//! argument sets the fitter's sample-error tolerance (default 0.25 screen pt).
#[allow(dead_code)]
#[path = "../src/tab/svg_editor/tools/path_builder.rs"]
mod catmull;
#[allow(dead_code)]
#[path = "../src/tab/svg_editor/tools/bezier_fitter.rs"]
mod fitter;

use bezier_rs::Subpath;
use lb_rs::model::svg::element::ManipulatorGroupId;
use serde_json::{Value, json};
use std::f64::consts::PI;
use std::time::{Duration, Instant};

fn sample(stroke: usize, t: f64) -> egui::Pos2 {
    let u = (t / 2.0).clamp(0.0, 1.0);
    // Identical continuous motion and noise, sampled at each input rate.
    let noise = 0.42 * (t * 2.0 * PI * 11.0).sin() + 0.18 * (t * 2.0 * PI * 17.0 + 0.4).sin();
    let (x, y) = match stroke {
        0 => (40.0 + 620.0 * u, 72.0 + 30.0 * u + noise),
        1 => (40.0 + 620.0 * u, 176.0 + 28.0 * (u * 4.0 * PI).sin() + noise),
        _ => {
            let vertices = [
                (40.0, 285.0),
                (190.0, 235.0),
                (190.0, 290.0),
                (380.0, 235.0),
                (520.0, 285.0),
                (660.0, 235.0),
            ];
            let p = u * 5.0;
            let i = (p.floor() as usize).min(4);
            let f = p - i as f64;
            (
                vertices[i].0 + (vertices[i + 1].0 - vertices[i].0) * f,
                vertices[i].1 + (vertices[i + 1].1 - vertices[i].1) * f + noise,
            )
        }
    };
    egui::pos2(x as f32, y as f32)
}

fn encode(path: &Subpath<ManipulatorGroupId>) -> Value {
    json!(
        path.iter()
            .map(|b| json!({
                "a": b.start().to_array(), "b": b.end().to_array(),
                "c1": b.handle_start().map(|v| v.to_array()),
                "c2": b.handle_end().map(|v| v.to_array()),
            }))
            .collect::<Vec<_>>()
    )
}

fn main() {
    let tolerance = std::env::args()
        .nth(1)
        .map(|s| s.parse::<f64>().expect("numeric tolerance"))
        .unwrap_or(0.25);
    assert!(tolerance.is_finite() && tolerance > 0.0);
    let mut rates = vec![];
    for hz in [30, 240] {
        let mut frames = vec![];
        let (mut cm_count, mut fit_count) = (0, 0);
        let (mut cm_bytes, mut fit_bytes) = (0, 0);
        let (mut cm_time, mut fit_time) = (Duration::ZERO, Duration::ZERO);
        let mut events = 0;
        let mut final_paths = vec![];
        for stroke in 0..3 {
            let mut cm = catmull::PathBuilder::new();
            let mut fit = fitter::BezierFitter::default();
            fit.tolerance = tolerance;
            let mut cp = Subpath::new(vec![], false);
            let mut bp = Subpath::new(vec![], false);
            let (mut cpressure, mut bpressure) = (vec![], vec![]);
            let mut next = 0;
            for frame in 0..=120 {
                let now = frame as f64 / 60.0;
                while next <= hz * 2 && next as f64 / hz as f64 <= now + 1e-8 {
                    let p = sample(stroke, next as f64 / hz as f64);
                    let start = Instant::now();
                    cm.push(p, None, &mut cp, &mut cpressure);
                    cm_time += start.elapsed();
                    let start = Instant::now();
                    fit.push(p, None, &mut bp, &mut bpressure);
                    fit_time += start.elapsed();
                    events += 1;
                    next += 1;
                }
                if frame == 120 {
                    cm.finish(sample(stroke, 2.0), None, &mut cp, &mut cpressure);
                    fit.finish(sample(stroke, 2.0), None, &mut bp, &mut bpressure);
                }
                frames.push(json!({"stroke":stroke,"old":encode(&cp),"new":encode(&bp)}));
            }
            cm_count += cp.len_segments();
            fit_count += bp.len_segments();
            let mut svg = String::new();
            cp.to_svg(&mut svg, "fill='none'".into(), String::new(), String::new(), String::new());
            cm_bytes += svg.len();
            svg.clear();
            bp.to_svg(&mut svg, "fill='none'".into(), String::new(), String::new(), String::new());
            fit_bytes += svg.len();
            final_paths.push(json!({"old":encode(&cp),"new":encode(&bp)}));
        }
        rates.push(json!({"hz":hz,"frames":frames,"final":final_paths,
            "old_segments":cm_count,"new_segments":fit_count,
            "old_svg_bytes":cm_bytes,"new_svg_bytes":fit_bytes,
            "old_us_per_sample":cm_time.as_secs_f64()*1e6/events as f64,
            "new_us_per_sample":fit_time.as_secs_f64()*1e6/events as f64}));
    }
    println!(
        "{}",
        json!({"rates":rates,"fps":60,"catmull_simplification":0.25,"fit_sample_error":tolerance,
        "noise":"0.42 sin(2π11t) + 0.18 sin(2π17t + 0.4)"})
    );
}
