Catmull–Rom / streaming Bézier fitter experiment

The pen and highlighter now use the Bézier fitter, with a default sample error
of 0.75 screen points. Pen > Advanced exposes sample error and pressure
sensitivity. The Catmull–Rom source remains for the comparison and its tests.
The example explicitly sets each tolerance so its comparison stays reproducible.

Run from the repository root (Rust dependencies must be available):
  mkdir -p /private/tmp/canvas-bezier-demo/output
  cargo run -p workspace --example svg_path_compare --no-default-features --quiet > /private/tmp/canvas-bezier-demo/output/replay.json
  cargo run -p workspace --example svg_path_compare --no-default-features --quiet -- 0.75 > /private/tmp/canvas-bezier-demo/output/relaxed.json
  cargo test -p workspace --example svg_path_compare --no-default-features

Render the 15-second, 1920x1080, 60 fps comparison on macOS:
  swiftc -O -module-cache-path /private/tmp/canvas-bezier-demo/swift-cache libs/content/workspace/examples/svg_path_compare/render.swift -o /private/tmp/canvas-bezier-demo/render
  /private/tmp/canvas-bezier-demo/render /private/tmp/canvas-bezier-demo/output
The renderer expects ffmpeg at /opt/homebrew/bin/ffmpeg; adjust if needed.

Columns:
  Catmull–Rom: current local implementation; 0.25-point point reduction.
  Tight Bézier fit: 0.25-point positional sample error.
  Relaxed Bézier fit: 0.75-point positional sample error.
The Catmull–Rom simplification setting is NOT an error bound on its output
curve. The controls therefore do not provide equivalent geometric guarantees.
The two fitter settings expose the fidelity/smoothing tradeoff.

Inputs: same three 2-second synthetic strokes at 30 Hz and 240 Hz. Same noise
signal as the previous polyline/Catmull demo:
  0.42 sin(2*pi*11*t) + 0.18 sin(2*pi*17*t + 0.4), in screen points.
Pressure is constant; prediction and time-based denoising are disabled.
Overview is scaled to 0.8x; detail is 6x. Dots are retained anchors.
Video rendering uses CoreGraphics with equal 1.5-point centerline widths.
This is a geometry replay, not a screen capture of the editor or a benchmark
of hardware latency, the GPU renderer, or subjective tablet writing feel.

Fitter:
  chord-length parameters -> least-squares handle lengths -> up to 4 Newton
  refinements -> split at worst position/pressure error until within tolerance.
  Sharp turns are detected over a 4-screen-point neighborhood and split first.
  Straight sections use line commands. Pressure residual allowance is 0.025.
  Active tail is bounded to 256 samples or 96 screen points of traveled distance.
  On reaching the limit, approximately two thirds is committed; the remainder
  supplies lookahead. Tangents are shared at smooth commit boundaries where
  fitting retains a cubic, with independent directions at deliberate corners.
  Predictions use a disposable copy and can be rolled back.
  Production additionally rejects fits whose control-point projections reverse
  along the chord, subdividing them to prevent loops between sparse samples.

Prototype limits:
  Error is checked at fitted sample parameters, not continuously between samples.
  Very sparse input can hide curvature between samples.
  Straight-line fallbacks and two-point sections can break tangent continuity.
  Fitting is more expensive than local Catmull tangent updates; this experiment
  does not establish a latency budget. JSON timings are illustrative local build
  measurements, not controlled benchmarks.

Original experiment results, before the production monotone-projection guard
(all three strokes combined; rerun the generator for the current implementation):
  30 Hz:  Catmull 133 segments / 14,103 bytes;
          tight fit 122 / 5,880; relaxed fit 35 / 2,340.
  240 Hz: Catmull 135 segments / 14,183 bytes;
          tight fit 137 / 6,429; relaxed fit 59 / 3,023.
Bytes measure actual uncompressed bezier-rs SVG path markup with identical
attributes, excluding pressure sidecars and document wrappers. They are not
compressed or complete-document sizes. A line costs fewer coordinates than a
cubic, so segment count alone does not predict byte count.

Validation: comparison-example tests cover both algorithms, including sample
error and pressure checks, arcs, corners, reversals, closed loops, bounded
streaming state, committed geometry stability, prediction rollback, taps,
release endpoints and zoom scaling.
