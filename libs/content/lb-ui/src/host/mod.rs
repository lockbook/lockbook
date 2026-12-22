//! Windowed and headless hosts that execute any [`ThreePhaseApp`] through
//! strictly separated **input → layout → paint** call trees.

pub mod headless;
pub mod window;

use egui::{Color32, Rect};

use crate::core::{FrameEffects, FrameInput, MeasureCtx, PaintCtx, PaintStats};

/// Timing & draw metrics captured across one complete 3-phase frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameTelemetry {
    pub input_us: u32,
    pub layout_us: u32,
    pub paint_us: u32,
    pub paint_stats: PaintStats,
}

/// Application contract enforced by both [`window::run`] and
/// [`headless::HeadlessHost`].
///
/// The Rust borrow checker guarantees:
/// - Only [`handle_input`](Self::handle_input) can mutate `self`, and it runs
///   only when real input events arrive (never to tick idle animations).
/// - [`layout`](Self::layout) and [`paint`](Self::paint) take `&self`, evaluate
///   closed-form animation rules at `now`, and report `valid_until` via
///   [`MeasureCtx`] / [`PaintCtx`].
/// - Purely visual animations skip both `handle_input` and `layout`.
pub trait ThreePhaseApp {
    type Layout;

    /// Phase 1 — Event-driven input (only mutating phase; starts/redirects rules).
    fn handle_input(&mut self, layout: Option<&Self::Layout>, input: &FrameInput) -> FrameEffects;

    /// Phase 2 — Pure measurement & layout over `&self`.
    fn layout(&self, viewport: Rect, m: &MeasureCtx<'_>) -> Self::Layout;

    /// Phase 3 — Pure painting over `&self` and `&Self::Layout`.
    fn paint(&self, layout: &Self::Layout, p: &mut PaintCtx<'_>);

    /// Frame clear color.
    fn clear_color(&self) -> Color32;

    /// Optional hook to receive timing/draw telemetry from the completed frame.
    fn on_frame_telemetry(&mut self, _telemetry: FrameTelemetry) {}
}
