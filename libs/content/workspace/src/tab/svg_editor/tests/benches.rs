//! Headless CPU frame benchmarks. Run serially in release mode:
//!   cargo test -p workspace --lib --release svg_perf -- --ignored --nocapture --test-threads=1
//!
//! SVG_BENCH_FILTER selects scenarios by substring (e.g. dense/zoom).
//! SVG_BENCH_FRAMES sets frames per continuous scenario (default 300).
//! SVG_BENCH_PATHS sets scene sizes (default 100,1000,10000).
//! SVG_BENCH_LIFTS sets repeated pen lifts (default 30).
//! SVG_BENCH_JSON writes timings in frame order and summaries to a JSON file.
//! SVG_BENCH_MAX_MS optionally fails after reporting if any CPU frame exceeds this budget.
//!
//! The clock advances at 60 Hz independently of wall time. The viewport is
//! 800x600 points at 1 pixel/point, with the minimap disabled. Actions enter
//! through the editor's command queue. The timed frame includes egui layout and CPU
//! tessellation, but excludes GPU work, presentation and workspace-level saving.
//! Build with --profile profiling for sampling via samply, as in the markdown benches.

use std::fmt::Write as _;
use std::time::Instant;

use egui::{pos2, vec2};
use lb_rs::Uuid;
use resvg::usvg::Transform;
use serde::Serialize;

use super::super::{CanvasAction, PathEvent, Tool};
use super::harness::TestCanvas;
use crate::tab::input_controller::ToolPayload;

const EMPTY: &str = "<svg xmlns='http://www.w3.org/2000/svg'/>";
const WARMUP_FRAMES: usize = 30;
const SAMPLES_PER_FRAME: usize = 4;
const LIFT_STROKE_FRAMES: usize = 120;

#[derive(Clone, Copy)]
enum Scene {
    Sparse,
    Dense,
}

impl Scene {
    fn name(self) -> &'static str {
        match self {
            Self::Sparse => "sparse",
            Self::Dense => "dense",
        }
    }

    fn document(self, count: usize) -> String {
        let mut svg = String::from("<svg xmlns='http://www.w3.org/2000/svg'>");
        let columns = (count as f64).sqrt().ceil() as usize;
        for i in 0..count {
            // Sparse scenes keep about a viewport's worth of geometry near the
            // camera as the document grows. Dense scenes pack all paths into it.
            let (x, y) = match self {
                Self::Sparse => (80.0 * (i % 10) as f64, 64.0 * (i / 10) as f64),
                Self::Dense => (
                    30.0 + 680.0 * (i % columns) as f64 / columns as f64,
                    40.0 + 480.0 * (i / columns) as f64 / columns as f64,
                ),
            };
            let id = Uuid::from_u128(i as u128 + 1);
            write!(
                svg,
                "<path id='{id}' fill='none' stroke='black' stroke-width='2' \
                 d='M{x},{y} c4,-10 14,10 20,0 s12,-8 20,4'/>"
            )
            .unwrap();
        }
        svg.push_str("</svg>");
        svg
    }
}

#[derive(Clone, Copy)]
enum Movement {
    Idle,
    Pan,
    Zoom,
    ZoomOscillation,
}

impl Movement {
    fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Pan => "pan",
            Self::Zoom => "zoom",
            Self::ZoomOscillation => "zoom-oscillation",
        }
    }

    fn action(self, frame: usize) -> Option<CanvasAction> {
        let triangle = |frame: usize, half_cycle: usize| {
            let phase = frame % (2 * half_cycle);
            phase.min(2 * half_cycle - phase) as f32 / half_cycle as f32
        };
        let transform = match self {
            Self::Idle => return None,
            Self::Pan => {
                let dy = 360.0 * (triangle(frame, 90) - triangle(frame + 1, 90));
                Transform::from_translate(0.0, dy)
            }
            Self::Zoom | Self::ZoomOscillation => {
                // Smoothly sweep 1x to 4x to 0.25x, or rapidly revisit the
                // 1.5x mesh-refinement boundary with a smaller oscillation.
                let zoom = |frame| match self {
                    Self::Zoom => {
                        let direction = if frame / 180 % 2 == 0 { 1.0 } else { -1.0 };
                        4.0_f32.powf(direction * triangle(frame, 90))
                    }
                    _ => 1.0 + 0.65 * triangle(frame, 12),
                };
                let scale = zoom(frame + 1) / zoom(frame);
                Transform::from_scale(scale, scale)
                    .post_translate(400.0 * (1.0 - scale), 300.0 * (1.0 - scale))
            }
        };
        Some(CanvasAction::TransformViewport(transform))
    }
}

#[derive(Serialize)]
struct Budget {
    hz: u32,
    deadline_ms: f64,
    over_budget_frames: usize,
    over_budget_percent: f64,
    longest_over_budget_streak: Option<usize>,
}

#[derive(Serialize)]
struct Report {
    scenario: String,
    samples: usize,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    p999_ms: Option<f64>,
    max_ms: f64,
    budgets: Vec<Budget>,
    frame_ms: Vec<f64>,
}

impl Report {
    fn new(scenario: String, frame_ms: Vec<f64>) -> Self {
        let samples = frame_ms.len();
        let mut sorted = frame_ms.clone();
        sorted.sort_by(f64::total_cmp);
        let percentile = |p: f64| sorted[(p * samples as f64).ceil() as usize - 1];
        let consecutive_frames = scenario != "pen/lift";
        let budgets = [60, 90, 120]
            .into_iter()
            .map(|hz| {
                let deadline_ms = 1000.0 / f64::from(hz);
                let mut missed_frames = 0;
                let mut longest_miss_streak = 0;
                let mut streak = 0;
                for &ms in &frame_ms {
                    if ms > deadline_ms {
                        missed_frames += 1;
                        streak += 1;
                        longest_miss_streak = longest_miss_streak.max(streak);
                    } else {
                        streak = 0;
                    }
                }
                Budget {
                    hz,
                    deadline_ms,
                    over_budget_frames: missed_frames,
                    over_budget_percent: 100.0 * missed_frames as f64 / samples as f64,
                    longest_over_budget_streak: consecutive_frames.then_some(longest_miss_streak),
                }
            })
            .collect();
        Self {
            scenario,
            samples,
            p50_ms: percentile(0.50),
            p95_ms: percentile(0.95),
            p99_ms: percentile(0.99),
            p999_ms: (samples >= 1000).then(|| percentile(0.999)),
            max_ms: sorted[samples - 1],
            budgets,
            frame_ms,
        }
    }

    fn print(&self) {
        println!(
            "{:<32} {:>6} {:>8.3} {:>8.3} {:>8.3} {:>8.3} {:>7.1}% {:>7.1}% {:>7.1}%",
            self.scenario,
            self.samples,
            self.p50_ms,
            self.p95_ms,
            self.p99_ms,
            self.max_ms,
            self.budgets[0].over_budget_percent,
            self.budgets[1].over_budget_percent,
            self.budgets[2].over_budget_percent,
        );
    }
}

fn timed_frame(canvas: &mut TestCanvas, actions: impl IntoIterator<Item = CanvasAction>) -> f64 {
    let start = Instant::now();
    canvas.bench_frame(actions);
    start.elapsed().as_secs_f64() * 1000.0
}

fn warm_canvas(svg: &str, count: usize) -> TestCanvas {
    let mut canvas = TestCanvas::open(svg);
    assert_eq!(canvas.svg_ref().buffer.elements.len(), count);
    canvas.set_viewport(Transform::identity());
    for _ in 0..WARMUP_FRAMES {
        canvas.bench_frame([]);
    }
    canvas
}

fn viewport_bench(svg: &str, count: usize, movement: Movement, frames: usize) -> Vec<f64> {
    let mut canvas = warm_canvas(svg, count);
    let mut samples = Vec::with_capacity(frames);
    let initial_transform = canvas.master();
    for frame in 0..frames {
        samples.push(timed_frame(&mut canvas, movement.action(frame)));
        if frame == 0 && !matches!(movement, Movement::Idle) {
            assert_ne!(canvas.master(), initial_transform);
        }
    }
    samples
}

fn pen_payload(sample: usize) -> ToolPayload {
    let t = sample as f32 * 0.025;
    ToolPayload {
        pos: pos2(400.0 + 170.0 * t.sin(), 300.0 + 100.0 * (t * 1.37).sin()),
        force: Some(0.5 + 0.3 * (t * 0.83).sin()),
        id: None,
    }
}

fn pen_actions(frame: usize, predictions: bool) -> Vec<CanvasAction> {
    let start = frame * SAMPLES_PER_FRAME;
    let end = start + SAMPLES_PER_FRAME;
    let mut actions: Vec<_> = (start..end)
        .map(|sample| CanvasAction::Pen(PathEvent::Draw(pen_payload(sample))))
        .collect();
    if predictions {
        let mut prediction = pen_payload(end);
        prediction.pos += vec2(3.0, 2.0);
        actions.push(CanvasAction::Pen(PathEvent::PredictedDraw(prediction)));
    }
    actions
}

fn pen_canvas(translucent: bool) -> TestCanvas {
    let mut canvas = warm_canvas(EMPTY, 0);
    canvas.tool(Tool::Pen);
    let pen = &mut canvas.svg().toolbar.pen;
    pen.pressure_alpha = 0.8;
    pen.active_stroke_width = 3.0;
    pen.active_opacity = if translucent { 0.25 } else { 1.0 };
    canvas
}

fn pen_lift(canvas: &mut TestCanvas, frames: usize) -> f64 {
    let payload = pen_payload(frames * SAMPLES_PER_FRAME - 1);
    let id = canvas.svg_ref().toolbar.pen.current_id;
    let ms = timed_frame(canvas, [CanvasAction::Pen(PathEvent::End(payload))]);
    assert_eq!(canvas.svg_ref().buffer.elements.len(), 1);
    assert_ne!(canvas.svg_ref().toolbar.pen.current_id, id);
    assert!(canvas.svg_ref().history.has_undo());
    ms
}

fn pen_bench(frames: usize, translucent: bool, predictions: bool) -> Vec<f64> {
    let mut canvas = pen_canvas(translucent);
    let samples = (0..frames)
        .map(|frame| {
            let actions = pen_actions(frame, predictions);
            timed_frame(&mut canvas, actions)
        })
        .collect();
    pen_lift(&mut canvas, frames);
    samples
}

fn lift_bench(lifts: usize) -> Vec<f64> {
    (0..lifts)
        .map(|_| {
            // Identical fresh stroke each time. Its input frames are setup,
            // allowing this distribution to isolate the finalization frame.
            let mut canvas = pen_canvas(false);
            for frame in 0..LIFT_STROKE_FRAMES {
                canvas.bench_frame(pen_actions(frame, true));
            }
            pen_lift(&mut canvas, LIFT_STROKE_FRAMES)
        })
        .collect()
}

fn positive(value: &str) -> usize {
    let n = value.trim().parse().expect("expected a positive integer");
    assert!(n > 0, "expected a positive integer");
    n
}

fn env_count(name: &str, default: usize) -> usize {
    std::env::var(name).map_or(default, |value| positive(&value))
}

#[test]
#[ignore]
fn svg_perf() {
    let frames = env_count("SVG_BENCH_FRAMES", 300);
    let lifts = env_count("SVG_BENCH_LIFTS", 30);
    let counts: Vec<_> = std::env::var("SVG_BENCH_PATHS")
        .unwrap_or_else(|_| "100,1000,10000".to_owned())
        .split(',')
        .map(positive)
        .collect();
    let filter = std::env::var("SVG_BENCH_FILTER").unwrap_or_default();
    let max_ms = std::env::var("SVG_BENCH_MAX_MS").ok().map(|value| {
        let ms: f64 = value
            .parse()
            .expect("expected a positive budget in milliseconds");
        assert!(ms.is_finite() && ms > 0.0, "expected a positive finite budget");
        ms
    });
    let mut reports = Vec::new();
    let matches = |scenario: &str| scenario.contains(&filter);
    let mut record = |scenario: String, sample: Vec<f64>| {
        let report = Report::new(scenario, sample);
        report.print();
        reports.push(report);
    };

    println!("CPU frame ms (including egui tessellation); percentage over refresh budgets");
    println!(
        "{:<32} {:>6} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8}",
        "scenario", "frames", "p50", "p95", "p99", "max", "60Hz", "90Hz", "120Hz"
    );
    if matches("empty/idle") {
        record("empty/idle".into(), viewport_bench(EMPTY, 0, Movement::Idle, frames));
    }
    for scene in [Scene::Sparse, Scene::Dense] {
        for &count in &counts {
            let svg = scene.document(count);
            for movement in
                [Movement::Idle, Movement::Pan, Movement::Zoom, Movement::ZoomOscillation]
            {
                let scenario = format!("{}/{}/{}", scene.name(), movement.name(), count);
                if matches(&scenario) {
                    record(scenario, viewport_bench(&svg, count, movement, frames));
                }
            }
        }
    }
    for (scenario, translucent, predictions) in [
        ("pen/opaque", false, false),
        ("pen/predicted", false, true),
        ("pen/translucent", true, true),
    ] {
        if matches(scenario) {
            record(scenario.into(), pen_bench(frames, translucent, predictions));
        }
    }
    if matches("pen/lift") {
        record("pen/lift".into(), lift_bench(lifts));
    }
    assert!(!reports.is_empty(), "SVG_BENCH_FILTER matched no benchmark scenarios");
    if let Ok(path) = std::env::var("SVG_BENCH_JSON") {
        let file = std::fs::File::create(path).unwrap();
        serde_json::to_writer_pretty(file, &reports).unwrap();
    }
    if let Some(max_ms) = max_ms {
        let violations: Vec<_> = reports
            .iter()
            .filter(|report| report.max_ms > max_ms)
            .map(|report| format!("{} ({:.3} ms)", report.scenario, report.max_ms))
            .collect();
        assert!(
            violations.is_empty(),
            "CPU frame budget {max_ms} ms exceeded: {}",
            violations.join(", ")
        );
    }
}

// Run with the same scene controls as svg_perf, selecting svg_gpu_perf.
#[cfg(not(target_family = "wasm"))]
mod resident;
