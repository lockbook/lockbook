//! Scroll views: a window onto content longer than its slot.
//!
//! One component covers every scroller in the lab — the page column, popover
//! lists, sticky file trees, horizontal strips — so they share one answer to
//! each scroll question:
//!
//! - **Edges** say whether there is more. An edge under pinned chrome (a
//!   header, a footer) gets the scroll-under cue; an open edge, where content
//!   runs off its container, gets the open-edge cue. Both are driven by how
//!   far content extends past the edge, so they are absent at rest and need no
//!   animation frames.
//! - **The bar** says where you are, and takes no hits while hidden.
//! - **Motion** is the platform's: wheel and trackpad deltas apply 1:1, in the
//!   frame they arrive. Programmatic reveals move the least distance that
//!   brings the target into view, and yield to the user at once.
//!
//! Each frame runs input, then layout, then rendering: the wheel, keys, bar
//! drag, and reveal all settle the offset before the content is laid out.

use egui::{
    Color32, Id, Key, LayerId, Mesh, Modifiers, Painter, Pos2, Rect, Sense, Shadow, Shape, Stroke,
    Ui, UiBuilder, Vec2, vec2,
};
use workspace_rs::theme::palette_v2::Mode;

use lb_ui::tokens::ColorSystem;

use super::chrome::AnimChannel;
use super::elements::DesignElements;

// ---------------------------------------------------------------------------
// 1. Style options
// ---------------------------------------------------------------------------

/// The cue where content scrolls under pinned chrome: a view's header or
/// footer, and the sticky folder plates in a file tree.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum ScrollUnderCue {
    /// Crisp 1pt neutral hairline with zero blur.
    Hairline,
    /// A contact shadow cast onto the content, no line.
    ContactShadow,
    /// Crisp hairline paired with a subtle contact shadow.
    #[default]
    ShadowAndRule,
    /// Soft gradient scrim fading into the content — no hard line.
    ScrollFade,
}

impl ScrollUnderCue {
    pub const ALL: [Self; 4] =
        [Self::Hairline, Self::ContactShadow, Self::ShadowAndRule, Self::ScrollFade];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Hairline => "Hairline · 1pt",
            Self::ContactShadow => "Contact · Shadow",
            Self::ShadowAndRule => "Rule + Shadow",
            Self::ScrollFade => "Scroll · Fade",
        }
    }
}

/// The cue at an edge where content runs off its container with nothing
/// pinned against it.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum OpenEdgeCue {
    /// Rows are simply cut off; the bar and the cut carry the message.
    None,
    /// Content dissolves into its ground over 16pt.
    #[default]
    Fade,
    /// Content dissolves into its ground over 32pt.
    LongFade,
    /// An inner shade, as if content slides beneath the container's edge.
    Shade,
}

impl OpenEdgeCue {
    pub const ALL: [Self; 4] = [Self::None, Self::Fade, Self::LongFade, Self::Shade];

    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "None · cut off",
            Self::Fade => "Fade · 16pt",
            Self::LongFade => "Fade · 32pt",
            Self::Shade => "Inner shade",
        }
    }
}

/// When the scrollbar shows and whether it takes room.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Scrollbar {
    /// Floats over content; shows while scrolling, then fades.
    #[default]
    OnScroll,
    /// Floats over content; shows while the pointer is in the view.
    OnHover,
    /// Always shown, in a gutter of its own beside the content.
    Always,
    /// Never shown: the wheel and reveals still move the view.
    Hidden,
}

impl Scrollbar {
    pub const ALL: [Self; 4] = [Self::OnScroll, Self::OnHover, Self::Always, Self::Hidden];

    pub const fn label(self) -> &'static str {
        match self {
            Self::OnScroll => "On scroll",
            Self::OnHover => "On hover",
            Self::Always => "Always · gutter",
            Self::Hidden => "Hidden",
        }
    }
}

/// The thumb's weight.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum ThumbShape {
    Slim,
    #[default]
    Regular,
    /// Regular at rest; widens under the pointer so it is easier to grab.
    Expanding,
}

impl ThumbShape {
    pub const ALL: [Self; 3] = [Self::Slim, Self::Regular, Self::Expanding];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Slim => "Slim · 4pt",
            Self::Regular => "Regular · 6pt",
            Self::Expanding => "Grows on hover",
        }
    }

    const fn width(self) -> f32 {
        match self {
            Self::Slim => 4.0,
            Self::Regular | Self::Expanding => 6.0,
        }
    }

    /// Extra width under the pointer.
    const fn growth(self) -> f32 {
        match self {
            Self::Slim | Self::Regular => 0.0,
            Self::Expanding => 4.0,
        }
    }
}

/// The thumb's ink while it is held.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum GrabInk {
    #[default]
    Neutral,
    Accent,
}

impl GrabInk {
    pub const ALL: [Self; 2] = [Self::Neutral, Self::Accent];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Neutral => "Neutral",
            Self::Accent => "Accent",
        }
    }
}

/// Room past the last content, so it can be brought up off the bottom edge.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum TailRoom {
    Flush,
    Breath,
    #[default]
    Rows,
    HalfView,
}

impl TailRoom {
    pub const ALL: [Self; 4] = [Self::Flush, Self::Breath, Self::Rows, Self::HalfView];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Flush => "Flush",
            Self::Breath => "Breath · 16pt",
            Self::Rows => "Three rows",
            Self::HalfView => "Half the view",
        }
    }

    /// Room for a view `view_len` long over rows `row` long. However much
    /// room, the last row never leaves the view.
    pub fn pts(self, view_len: f32, row: f32) -> f32 {
        match self {
            Self::Flush => 0.0,
            Self::Breath => 16.0,
            Self::Rows => row * 3.0,
            Self::HalfView => view_len * 0.5,
        }
        .min((view_len - row).max(0.0))
    }
}

/// Where a revealed target lands when the view has to move to show it.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum RevealPlacement {
    /// Flush against the nearest edge: the least movement.
    Nearest,
    /// One row in from the nearest edge, keeping a neighbor in sight.
    #[default]
    Margin,
    /// In the middle of the view.
    Center,
}

impl RevealPlacement {
    pub const ALL: [Self; 3] = [Self::Nearest, Self::Margin, Self::Center];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Nearest => "Nearest edge",
            Self::Margin => "One row in",
            Self::Center => "Centered",
        }
    }
}

/// How the view travels to a revealed target, and on Page Up / Page Down.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum RevealMotion {
    Jump,
    #[default]
    Ease,
}

impl RevealMotion {
    pub const ALL: [Self; 2] = [Self::Jump, Self::Ease];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Jump => "Jump",
            Self::Ease => "Ease",
        }
    }
}

/// Which view a scroll belongs to when one view is nested in another.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum ScrollChain {
    /// A gesture belongs to the view it starts in, for as long as it lasts:
    /// scrolling the page never gets caught by a list that slides under the
    /// pointer, and a list that reaches its end never drags the page along.
    /// A new gesture over a list already at its end moves the page.
    #[default]
    Latch,
    /// Position decides, moment to moment: the innermost view under the
    /// pointer scrolls, and at its end the leftover scrolls the view around it.
    Chain,
    /// The pointer's view keeps the scroll; the view around it stays put.
    Contain,
}

impl ScrollChain {
    pub const ALL: [Self; 3] = [Self::Latch, Self::Chain, Self::Contain];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Latch => "Gesture keeps its view",
            Self::Chain => "Hand off at the end",
            Self::Contain => "Contain",
        }
    }
}

/// Scroll choices shared by Light and Dark. The scroll-under cue is saved per
/// mode and travels beside this as [`DesignElements::scroll_under`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ScrollStyle {
    pub open_cue: OpenEdgeCue,
    pub bar: Scrollbar,
    pub thumb: ThumbShape,
    pub grab_ink: GrabInk,
    pub tail: TailRoom,
    pub reveal_place: RevealPlacement,
    pub reveal_motion: RevealMotion,
    pub chain: ScrollChain,
}

// ---------------------------------------------------------------------------
// 2. Geometry and tuning
// ---------------------------------------------------------------------------

/// Scroll distance over which an edge cue reaches full strength.
const CUE_RAMP: f32 = 12.0;
/// Gap between the bar and the view's edge.
const BAR_INSET: f32 = 2.0;
/// Width of the strip along the edge that grabs the bar.
const BAR_HIT_W: f32 = 12.0;
const MIN_THUMB: f32 = 24.0;
/// How long an on-scroll bar stays after the last scroll.
const BAR_HOLD_SECS: f64 = 0.85;
/// Step a scrollbar scalar via our shared closed-form [`AnimChannel`], snapping
/// on first sight and respecting `MotionAttack` / `MotionSettle` (including `Instant`).
fn step_bar_channel(
    ctx: &egui::Context, id: Id, active: bool, now: f64, el: DesignElements,
) -> f32 {
    let target = f32::from(active);
    let dur = if active {
        el.motion_attack.duration_secs()
    } else {
        el.motion_settle.duration_secs()
    };
    let mut ch = ctx.data(|d| d.get_temp::<AnimChannel>(id)).unwrap_or_else(|| {
        let mut init = AnimChannel::default();
        init.snap(target, now);
        init
    });
    let (val, moving) = ch.step(target, now, dur);
    ctx.data_mut(|d| d.insert_temp(id, ch));
    if moving {
        ctx.request_repaint();
    }
    val
}
/// A list row, unless the view is told its own: the reveal margin and the
/// unit of tail room.
const DEFAULT_ROW: f32 = 28.0;
/// What Page Up / Page Down keep in sight from the previous page.
const PAGE_OVERLAP: f32 = 40.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollAxis {
    Vertical,
    Horizontal,
}

impl ScrollAxis {
    fn main(self, v: Vec2) -> f32 {
        match self {
            Self::Vertical => v.y,
            Self::Horizontal => v.x,
        }
    }

    fn cross(self, v: Vec2) -> f32 {
        match self {
            Self::Vertical => v.x,
            Self::Horizontal => v.y,
        }
    }

    fn vec(self, main: f32, cross: f32) -> Vec2 {
        match self {
            Self::Vertical => vec2(cross, main),
            Self::Horizontal => vec2(main, cross),
        }
    }

    fn pos(self, main: f32, cross: f32) -> Pos2 {
        self.vec(main, cross).to_pos2()
    }

    /// `rect`'s extent along the scroll axis.
    fn span(self, rect: Rect) -> (f32, f32) {
        match self {
            Self::Vertical => (rect.top(), rect.bottom()),
            Self::Horizontal => (rect.left(), rect.right()),
        }
    }

    fn cross_span(self, rect: Rect) -> (f32, f32) {
        match self {
            Self::Vertical => (rect.left(), rect.right()),
            Self::Horizontal => (rect.top(), rect.bottom()),
        }
    }

    fn rect(self, main: (f32, f32), cross: (f32, f32)) -> Rect {
        Rect::from_two_pos(self.pos(main.0, cross.0), self.pos(main.1, cross.1))
    }
}

/// What a view's edge sits against, which decides its cue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    /// Content runs off the container: the open-edge cue.
    Open,
    /// Pinned chrome sits against this edge: the scroll-under cue.
    Chrome,
    /// Pinned chrome that already draws a permanent rule here: the
    /// scroll-under cue without its hairline.
    ChromeRuled,
    /// No cue; whatever is pinned inside the view draws its own.
    Bare,
}

/// How long the view is along its scroll axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Extent {
    /// All the room its parent has left.
    Fill,
    /// The parent owns the length.
    Fixed(f32),
    /// The content owns the length, up to a cap.
    UpTo(f32),
}

/// How a static preview draws its bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarLook {
    Hidden,
    Idle,
    Hover,
    Grabbed,
}

/// A view pinned at an offset for a static preview: it takes no input and
/// keeps no state. Needs [`ScrollView::content_hint`].
#[derive(Clone, Copy, Debug)]
pub struct Frozen {
    /// Clamped to the content, so `f32::INFINITY` is the end.
    pub offset: f32,
    pub bar: BarLook,
}

// ---------------------------------------------------------------------------
// 3. Pure scroll math
// ---------------------------------------------------------------------------

/// The offset that brings `range` (content points) into a view `view_len`
/// long whose first `occluded` points are covered by pinned content, over
/// rows `row` long. Returns `offset` unchanged when the range already shows.
pub fn reveal_offset(
    place: RevealPlacement, range: (f32, f32), offset: f32, view_len: f32, limit: f32,
    occluded: f32, row: f32,
) -> f32 {
    let (lo, hi) = range;
    let band = (view_len - occluded).max(1.0);
    let target = match place {
        RevealPlacement::Center => {
            if lo >= offset + occluded && hi <= offset + view_len {
                offset
            } else {
                (lo + hi) * 0.5 - occluded - band * 0.5
            }
        }
        RevealPlacement::Nearest | RevealPlacement::Margin => {
            let slack = ((band - (hi - lo)) * 0.5).max(0.0);
            let m = if place == RevealPlacement::Margin { row.min(slack) } else { 0.0 };
            let back = lo - m - occluded;
            if back < offset {
                back
            } else if hi + m > offset + view_len {
                // A target longer than the view keeps its start in sight.
                (hi + m - view_len).min(back)
            } else {
                offset
            }
        }
    };
    target.clamp(0.0, limit.max(0.0))
}

/// How long an eased reveal over `dist` points takes.
pub fn reveal_secs(dist: f32) -> f32 {
    (0.14 + dist.abs() / 2400.0).clamp(0.14, 0.34)
}

/// Position of an eased reveal `t` (0–1) of the way through.
pub fn reveal_ease(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// What is left of `wanted` (points forward; negative is back) for a view once
/// the views nested inside it under the pointer, deepest first, have taken
/// theirs. Each is `(room back, room forward, contains its scroll)`.
fn wheel_share(wanted: f32, inner: impl IntoIterator<Item = (f32, f32, bool)>) -> f32 {
    let mut left = wanted;
    for (back, forward, contain) in inner {
        if contain {
            return 0.0;
        }
        let room = if left > 0.0 { forward } else { back };
        left -= left.signum() * left.abs().min(room.max(0.0));
    }
    left
}

/// Whether a gesture starting now, wanting `wanted` points, belongs to a view
/// with `own` room `(back, forward)`: it can move that way, and no view
/// nested inside it under the pointer can.
fn starts_gesture(
    wanted: f32, own: (f32, f32), inner: impl IntoIterator<Item = (f32, f32)>,
) -> bool {
    let room = |(back, forward): (f32, f32)| if wanted > 0.0 { forward } else { back };
    room(own) > 0.5 && !inner.into_iter().any(|r| room(r) > 0.5)
}

struct Thumb {
    lane_min: f32,
    travel: f32,
    min: f32,
    len: f32,
}

fn thumb(lane: (f32, f32), view_len: f32, limit: f32, offset: f32) -> Thumb {
    let lane_len = (lane.1 - lane.0).max(1.0);
    let len = (lane_len * view_len / (view_len + limit)).clamp(MIN_THUMB.min(lane_len), lane_len);
    let travel = lane_len - len;
    let at = if limit > 0.0 { (offset / limit).clamp(0.0, 1.0) } else { 0.0 };
    Thumb { lane_min: lane.0, travel, min: lane.0 + travel * at, len }
}

// ---------------------------------------------------------------------------
// 4. State
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct RevealAnim {
    from: f32,
    to: f32,
    t0: f64,
    secs: f32,
}

#[derive(Clone, Copy)]
struct RevealRequest {
    range: (f32, f32),
    placement: Option<RevealPlacement>,
}

#[derive(Clone, Copy)]
struct ViewState {
    offset: f32,
    content_len: f32,
    /// False until the content has been laid out once.
    measured: bool,
    anim: Option<RevealAnim>,
    /// A reveal asked for during layout, applied at the next frame's input.
    pending: Option<RevealRequest>,
    last_active: f64,
    /// Where in the thumb the pointer holds it, while dragging.
    grab: Option<f32>,
    /// The view sat at its end when last drawn; one that sticks there stays
    /// there as its content or its own length changes.
    at_end: bool,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            offset: 0.0,
            content_len: 0.0,
            measured: false,
            anim: None,
            pending: None,
            last_active: f64::NEG_INFINITY,
            grab: None,
            at_end: false,
        }
    }
}

impl ViewState {
    fn travel_to(&mut self, to: f32, now: f64, motion: RevealMotion) {
        if motion == RevealMotion::Jump || (to - self.offset).abs() < 1.0 {
            self.offset = to;
            self.anim = None;
        } else if self.anim.is_none_or(|a| (a.to - to).abs() > 0.5) {
            self.anim = Some(RevealAnim {
                from: self.offset,
                to,
                t0: now,
                secs: reveal_secs(to - self.offset),
            });
        }
    }
}

/// What each view left behind last frame, so a view can tell before its own
/// layout which views nested in it sit under the pointer.
#[derive(Clone, Copy)]
struct Entry {
    id: Id,
    layer: LayerId,
    axis: ScrollAxis,
    rect: Rect,
    depth: u32,
    room_back: f32,
    room_forward: f32,
    contain: bool,
    frame: u64,
}

#[derive(Clone, Default)]
struct Registry {
    entries: Vec<Entry>,
    depth: u32,
    /// The view the gesture in flight belongs to, per axis (vertical,
    /// horizontal).
    latch: [Option<Id>; 2],
}

fn registry_id() -> Id {
    Id::unique("design_lab_scroll_registry")
}

// ---------------------------------------------------------------------------
// 5. The view
// ---------------------------------------------------------------------------

/// Handed to a view's content while it lays out.
pub struct ScrollPort {
    axis: ScrollAxis,
    origin: f32,
    pending: Option<RevealRequest>,
    /// The view's rect on screen.
    pub view: Rect,
    /// Points of content scrolled past the start edge.
    pub offset: f32,
}

impl ScrollPort {
    /// The visible part of the content, in content points.
    pub fn viewport(&self) -> Rect {
        let (lo, hi) = self.axis.span(self.view);
        let cross = self.axis.cross_span(self.view);
        self.axis
            .rect((self.offset, self.offset + hi - lo), (0.0, cross.1 - cross.0))
    }

    /// Bring a rect of this frame's layout into view. It was laid out with
    /// this frame's offset, so the view moves on the next frame; a caller
    /// that knows its geometry up front uses [`ScrollView::reveal`] instead.
    pub fn reveal(&mut self, rect: Rect) {
        self.reveal_with(rect, None);
    }

    pub fn reveal_with(&mut self, rect: Rect, placement: Option<RevealPlacement>) {
        let (lo, hi) = self.axis.span(rect);
        self.pending =
            Some(RevealRequest { range: (lo - self.origin, hi - self.origin), placement });
    }
}

pub struct ScrollOutput<R> {
    pub inner: R,
    pub view: Rect,
    pub offset: f32,
    /// The furthest the view scrolls.
    pub limit: f32,
    pub content_len: f32,
}

pub struct ScrollView<'a> {
    cs: &'a ColorSystem,
    el: DesignElements,
    id: Id,
    axis: ScrollAxis,
    extent: Extent,
    cross: Option<f32>,
    ground: Color32,
    start: Edge,
    end: Edge,
    tail: Option<bool>,
    bar: Option<Scrollbar>,
    occluded_start: f32,
    row: f32,
    forced_offset: Option<f32>,
    initial_offset: f32,
    content_hint: Option<f32>,
    reveal: Option<(f32, f32)>,
    frozen: Option<Frozen>,
    keyboard_nav: bool,
    stick_end: bool,
}

impl<'a> ScrollView<'a> {
    pub fn vertical(cs: &'a ColorSystem, el: DesignElements, id: Id) -> Self {
        Self::new(cs, el, id, ScrollAxis::Vertical)
    }

    pub fn horizontal(cs: &'a ColorSystem, el: DesignElements, id: Id) -> Self {
        Self::new(cs, el, id, ScrollAxis::Horizontal)
    }

    fn new(cs: &'a ColorSystem, el: DesignElements, id: Id, axis: ScrollAxis) -> Self {
        Self {
            cs,
            el,
            id,
            axis,
            extent: Extent::Fill,
            cross: None,
            ground: cs.neutral.canvas,
            start: Edge::Open,
            end: Edge::Open,
            tail: None,
            bar: None,
            occluded_start: 0.0,
            row: DEFAULT_ROW,
            forced_offset: None,
            initial_offset: 0.0,
            content_hint: None,
            reveal: None,
            frozen: None,
            keyboard_nav: true,
            stick_end: false,
        }
    }

    /// Enable or disable PageUp / PageDown / Home / End key handling on hover.
    pub fn keyboard_nav(mut self, enabled: bool) -> Self {
        self.keyboard_nav = enabled;
        self
    }

    pub fn extent(mut self, extent: Extent) -> Self {
        self.extent = extent;
        self
    }

    /// Size across the scroll axis; the available room when unset.
    pub fn cross(mut self, cross: f32) -> Self {
        self.cross = Some(cross);
        self
    }

    /// The fill behind the content, which fades dissolve into.
    pub fn ground(mut self, ground: Color32) -> Self {
        self.ground = ground;
        self
    }

    pub fn edges(mut self, start: Edge, end: Edge) -> Self {
        self.start = start;
        self.end = end;
        self
    }

    /// Whether the style's tail room applies. On by default for vertical
    /// views whose parent owns the length.
    pub fn tail(mut self, tail: bool) -> Self {
        self.tail = Some(tail);
        self
    }

    /// Override the style's scrollbar, for strips that never show one.
    pub fn bar(mut self, bar: Scrollbar) -> Self {
        self.bar = Some(bar);
        self
    }

    /// Points at the start of the view covered by content pinned inside it,
    /// which reveals and paging keep clear of.
    pub fn occluded_start(mut self, occluded: f32) -> Self {
        self.occluded_start = occluded.max(0.0);
        self
    }

    /// The length of one row of this view's content: the reveal margin and
    /// the unit of tail room.
    pub fn row(mut self, len: f32) -> Self {
        self.row = len.max(1.0);
        self
    }

    /// A view that starts at its end and, while it sits there, stays there
    /// as content is added: a transcript being written. Scrolling away lets
    /// go, and scrolling back to the end takes hold again.
    pub fn stick_end(mut self, stick: bool) -> Self {
        self.stick_end = stick;
        self
    }

    /// Put the view at this offset, this frame.
    pub fn scroll_to(mut self, offset: Option<f32>) -> Self {
        self.forced_offset = offset;
        self
    }

    /// Where the view starts the first time it is shown.
    pub fn initial_offset(mut self, offset: f32) -> Self {
        self.initial_offset = offset;
        self
    }

    /// The content's length, when known before layout: sizes a content-owned
    /// view without waiting a frame for the measurement.
    pub fn content_hint(mut self, len: f32) -> Self {
        self.content_hint = Some(len);
        self
    }

    /// Bring this range of content points into view, this frame.
    pub fn reveal(mut self, range: Option<(f32, f32)>) -> Self {
        self.reveal = range;
        self
    }

    pub fn frozen(mut self, frozen: Frozen) -> Self {
        self.frozen = Some(frozen);
        self
    }

    pub fn show<R>(
        self, ui: &mut Ui, body: impl FnOnce(&mut Ui, &mut ScrollPort) -> R,
    ) -> ScrollOutput<R> {
        let Self { cs, el, id, axis, ground, frozen, .. } = self;
        let style = el.scroll;
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        let live = frozen.is_none();

        let mut st = if live {
            ctx.data(|d| d.get_temp::<ViewState>(id))
                .unwrap_or_default()
        } else {
            ViewState::default()
        };
        if !st.measured {
            st.offset = self.initial_offset;
        }
        // A caller that knows its content's length sizes the view with it, so
        // the view never lags a frame behind a list that just changed.
        if let Some(len) = self.content_hint {
            st.content_len = len;
        }
        let len_known = st.measured || self.content_hint.is_some();

        // ── Measurement: the slot ──
        let avail = ui.available_size();
        let cross_len = self.cross.unwrap_or_else(|| axis.cross(avail)).max(1.0);
        let view_len = match self.extent {
            Extent::Fill => axis.main(avail),
            Extent::Fixed(len) => len,
            Extent::UpTo(cap) if len_known => st.content_len.min(cap),
            Extent::UpTo(cap) => cap,
        }
        .max(1.0);
        let (view, _) = ui.allocate_exact_size(axis.vec(view_len, cross_len), Sense::hover());
        let clip = view.intersect(ui.clip_rect());

        let bar_kind = self.bar.unwrap_or(style.bar);
        let gutter =
            if bar_kind == Scrollbar::Always { style.thumb.width() + BAR_INSET * 2.0 } else { 0.0 };
        let tail_on = self
            .tail
            .unwrap_or(axis == ScrollAxis::Vertical && !matches!(self.extent, Extent::UpTo(_)));
        let tail = if tail_on { style.tail.pts(view_len, self.row) } else { 0.0 };
        // Tail room is for content that overflows; content that fits stays put.
        let limit_for = |content_len: f32| {
            if content_len <= view_len + 0.5 { 0.0 } else { content_len + tail - view_len }
        };
        let mut limit = if len_known { limit_for(st.content_len) } else { f32::INFINITY };
        // A view at its end follows it: the end moves when the view's own
        // length changes, as well as when its content's does.
        let stuck = live && self.stick_end && (st.at_end || !st.measured);
        if stuck && limit.is_finite() {
            st.offset = limit;
        }
        st.offset = st.offset.clamp(0.0, limit);

        let (view_lo, view_hi) = axis.span(view);
        let (cross_lo, cross_hi) = axis.cross_span(view);
        let lane = (view_lo + self.occluded_start + BAR_INSET, view_hi - BAR_INSET);
        let bar_id = id.with("bar");

        // ── Input: settle the offset before anything is laid out ──
        let frame = ctx.cumulative_frame_nr();
        let layer = ui.layer_id();
        let hovered = live && ui.rect_contains_pointer(view);
        let mut user_moved = false;
        let mut lane_hovered = false;
        let mut depth = 0;
        // The view holding the gesture in flight, when gestures latch.
        let mut latched: Option<Id> = None;
        if let Some(f) = frozen {
            st.offset = f.offset.clamp(0.0, limit);
        } else {
            if let Some(to) = self.forced_offset {
                st.offset = to.clamp(0.0, limit);
                st.anim = None;
                st.pending = None;
            }

            // Views nested in this one under the pointer, deepest first.
            let pointer = ctx.input(|i| i.pointer.interact_pos());
            // A gesture lasts while the platform says the wheel is still
            // turning: through trackpad momentum, and through the smoothing of
            // a mouse wheel's notches.
            let scrolling = ctx.input(|i| i.is_scrolling());
            let slot = axis as usize;
            let mut inner: Vec<Entry> = ctx.data_mut(|d| {
                let reg = d.get_temp_mut_or_default::<Registry>(registry_id());
                depth = reg.depth;
                if !scrolling {
                    reg.latch[slot] = None;
                }
                latched = reg.latch[slot];
                let Some(p) = pointer else { return Vec::new() };
                reg.entries
                    .iter()
                    .filter(|e| {
                        e.id != id
                            && e.frame + 1 >= frame
                            && e.layer == layer
                            && e.depth > depth
                            && e.rect.contains(p)
                            && e.room_back + e.room_forward > 0.5
                    })
                    .copied()
                    .collect()
            });
            inner.sort_by_key(|v| std::cmp::Reverse(v.depth));

            let wanted = -axis.main(ctx.input(|i| i.smooth_scroll_delta));
            if wanted != 0.0 && limit > 0.0 && limit.is_finite() {
                let own = (st.offset, limit - st.offset);
                let nested = || inner.iter().filter(|e| e.axis == axis);
                let left = match style.chain {
                    // The gesture's view takes all of it, wherever the
                    // pointer has got to; a gesture nobody holds goes to the
                    // innermost view that can move its way.
                    ScrollChain::Latch => {
                        let mine = match latched {
                            Some(holder) => holder == id,
                            None => {
                                hovered
                                    && starts_gesture(
                                        wanted,
                                        own,
                                        nested().map(|e| (e.room_back, e.room_forward)),
                                    )
                            }
                        };
                        if mine && latched.is_none() {
                            ctx.data_mut(|d| {
                                d.get_temp_mut_or_default::<Registry>(registry_id()).latch[slot] =
                                    Some(id);
                            });
                        }
                        if mine { wanted } else { 0.0 }
                    }
                    ScrollChain::Chain | ScrollChain::Contain if hovered => wheel_share(
                        wanted,
                        nested().map(|e| (e.room_back, e.room_forward, e.contain)),
                    ),
                    ScrollChain::Chain | ScrollChain::Contain => 0.0,
                };
                let take = left.clamp(-own.0, own.1.max(0.0));
                if take != 0.0 {
                    st.offset += take;
                    st.anim = None;
                    st.pending = None;
                    user_moved = true;
                }
            }

            if self.keyboard_nav && hovered && limit > 0.0 {
                // Paging keys go to the innermost view under the pointer.
                let innermost = !inner.iter().any(|e| e.axis == ScrollAxis::Vertical);
                if axis == ScrollAxis::Vertical && innermost && !ctx.egui_wants_keyboard_input() {
                    let page = (view_len - self.occluded_start - PAGE_OVERLAP).max(view_len * 0.5);
                    let from = st.anim.map_or(st.offset, |a| a.to);
                    let to = ui.input_mut(|i| {
                        if i.consume_key(Modifiers::NONE, Key::PageDown) {
                            Some(from + page)
                        } else if i.consume_key(Modifiers::NONE, Key::PageUp) {
                            Some(from - page)
                        } else if i.consume_key(Modifiers::NONE, Key::Home) {
                            Some(0.0)
                        } else if i.consume_key(Modifiers::NONE, Key::End) {
                            Some(limit)
                        } else {
                            None
                        }
                    });
                    if let Some(to) = to {
                        st.pending = None;
                        st.travel_to(to.clamp(0.0, limit), now, style.reveal_motion);
                        user_moved = true;
                    }
                }
            }

            // The bar was registered after last frame's content, so it sits
            // above the rows; its response is read here, ahead of layout.
            let bar_resp = ctx.read_response(bar_id);
            lane_hovered = bar_resp.as_ref().is_some_and(|r| r.hovered());
            let held = bar_resp
                .as_ref()
                .filter(|r| r.is_pointer_button_down_on())
                .and_then(|r| r.interact_pointer_pos());
            match held {
                Some(p) if limit > 0.0 && limit.is_finite() => {
                    let p = axis.main(p.to_vec2());
                    let th = thumb(lane, view_len, limit, st.offset);
                    let grab = *st.grab.get_or_insert_with(|| {
                        if (th.min..=th.min + th.len).contains(&p) {
                            p - th.min
                        } else {
                            th.len * 0.5
                        }
                    });
                    if th.travel > 0.0 {
                        st.offset = ((p - grab - th.lane_min) / th.travel).clamp(0.0, 1.0) * limit;
                        st.anim = None;
                        st.pending = None;
                        user_moved = true;
                    }
                }
                _ => st.grab = None,
            }

            // Advance any in-flight reveal animation to `now` before handling a
            // new reveal request so rapid key-repeat retargeting starts from the
            // live interpolated position rather than stalling at the old `from`.
            if let Some(a) = st.anim {
                let t = ((now - a.t0) as f32 / a.secs).clamp(0.0, 1.0);
                st.offset = (a.from + (a.to - a.from) * reveal_ease(t)).clamp(0.0, limit);
                if t >= 1.0 {
                    st.anim = None;
                }
            }

            // Reveals: a range known up front lands this frame.
            let request = self
                .reveal
                .map(|range| RevealRequest { range, placement: None })
                .or(st.pending.take());
            if let Some(req) = request.filter(|_| limit.is_finite() && !user_moved) {
                let to = reveal_offset(
                    req.placement.unwrap_or(style.reveal_place),
                    req.range,
                    st.anim.map_or(st.offset, |a| a.to),
                    view_len,
                    limit,
                    self.occluded_start,
                    self.row,
                );
                st.travel_to(to, now, style.reveal_motion);
            }
            if st.anim.is_some() {
                ctx.request_repaint();
            }
        }

        // Where input left the view: at its end, it goes where layout puts
        // the end.
        let ended = !limit.is_finite() || st.offset >= limit - 0.5;

        // ── Layout: content, translated by the offset ──
        let origin = view_lo - st.offset;
        let content_rect = axis.rect((origin, f32::INFINITY), (cross_lo, cross_hi - gutter));
        let layout = match axis {
            ScrollAxis::Vertical => egui::Layout::top_down(egui::Align::Min),
            ScrollAxis::Horizontal => egui::Layout::left_to_right(egui::Align::Center),
        };
        let mut child = ui.new_child(
            UiBuilder::new()
                .id_salt(id)
                .max_rect(content_rect)
                .layout(layout),
        );
        child.set_clip_rect(clip);
        let mut port = ScrollPort { axis, origin, pending: None, view, offset: st.offset };
        if live {
            ctx.data_mut(|d| d.get_temp_mut_or_default::<Registry>(registry_id()).depth += 1);
        }
        let inner = body(&mut child, &mut port);
        if live {
            ctx.data_mut(|d| d.get_temp_mut_or_default::<Registry>(registry_id()).depth -= 1);
        }
        let content_len = (axis.span(child.min_rect()).1 - origin).max(0.0);

        st.content_len = content_len;
        st.measured = true;
        limit = limit_for(content_len);
        if live && self.stick_end {
            if ended && st.anim.is_none() && st.offset < limit {
                // This frame drew the old end, the next draws the new one.
                st.offset = limit;
                ctx.request_repaint();
            }
            st.at_end = st.offset >= limit - 0.5;
        }
        if st.offset > limit {
            // The content shrank under the view: this frame drew the old
            // offset, the next draws the clamped one.
            st.offset = limit;
            ctx.request_repaint();
        }
        if let Some(req) = port.pending {
            st.pending = Some(req);
            ctx.request_repaint();
        }

        // ── Render: edge cues and the bar, over the content ──
        let painter = ui.painter().with_clip_rect(clip);
        let cross = (cross_lo, cross_hi);
        let strength = |beyond: f32| {
            let t = (beyond / CUE_RAMP).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let before = st.offset;
        let after = content_len - view_len - st.offset;
        paint_edge(
            &painter,
            cs,
            el,
            axis,
            self.start,
            view_lo,
            1.0,
            cross,
            strength(before),
            ground,
        );
        paint_edge(&painter, cs, el, axis, self.end, view_hi, -1.0, cross, strength(after), ground);

        let scrollable = limit > 0.5;
        let grabbed = st.grab.is_some();
        if user_moved || lane_hovered || grabbed {
            st.last_active = now;
        }
        let (alpha, look) = match frozen {
            Some(f) => (if f.bar == BarLook::Hidden { 0.0 } else { 1.0 }, f.bar),
            None => {
                let shown = scrollable
                    && match bar_kind {
                        Scrollbar::Hidden => false,
                        Scrollbar::Always => true,
                        Scrollbar::OnHover => hovered || grabbed,
                        Scrollbar::OnScroll => {
                            let since = now - st.last_active;
                            if since < BAR_HOLD_SECS {
                                ctx.request_repaint_after(std::time::Duration::from_secs_f64(
                                    BAR_HOLD_SECS - since,
                                ));
                            }
                            since < BAR_HOLD_SECS
                        }
                    };
                let alpha = match bar_kind {
                    Scrollbar::Always => f32::from(shown),
                    _ => step_bar_channel(&ctx, id.with("bar_alpha"), shown, now, el),
                };
                let look = if grabbed {
                    BarLook::Grabbed
                } else if lane_hovered {
                    BarLook::Hover
                } else {
                    BarLook::Idle
                };
                (alpha, look)
            }
        };
        if scrollable && alpha > 0.01 {
            let engaged = look != BarLook::Idle;
            let grow = match frozen {
                Some(_) => f32::from(engaged),
                None => step_bar_channel(&ctx, id.with("bar_grow"), engaged, now, el),
            };
            let w = style.thumb.width() + style.thumb.growth() * grow;
            let bar_cross = (cross_hi - BAR_INSET - w, cross_hi - BAR_INSET);
            let ink = cs.neutral.text_secondary;
            if bar_kind == Scrollbar::Always || engaged {
                painter.rect_filled(
                    axis.rect(lane, bar_cross),
                    w * 0.5,
                    cs.neutral.text_primary.gamma_multiply(0.07 * alpha),
                );
            }
            let th = thumb(lane, view_len, limit, st.offset);
            let fill = match look {
                BarLook::Grabbed if style.grab_ink == GrabInk::Accent => cs.accent().solid,
                BarLook::Grabbed => ink.gamma_multiply(0.9),
                BarLook::Hover => ink.gamma_multiply(0.7),
                BarLook::Idle | BarLook::Hidden => ink.gamma_multiply(0.45),
            };
            painter.rect_filled(
                axis.rect((th.min, th.min + th.len), bar_cross),
                w * 0.5,
                fill.gamma_multiply(alpha),
            );
        }

        if live {
            // A hidden bar takes no hits, so it cannot steal a drag from the
            // rows beneath it.
            if scrollable && alpha > 0.5 {
                let hit = axis.rect((view_lo, view_hi), (cross_hi - BAR_HIT_W, cross_hi));
                ui.interact(hit.intersect(clip), bar_id, Sense::click_and_drag());
            }
            ctx.data_mut(|d| {
                let reg = d.get_temp_mut_or_default::<Registry>(registry_id());
                reg.entries.retain(|e| e.id != id && e.frame + 1 >= frame);
                reg.entries.push(Entry {
                    id,
                    layer,
                    axis,
                    rect: clip,
                    depth,
                    room_back: st.offset,
                    room_forward: limit - st.offset,
                    contain: style.chain == ScrollChain::Contain,
                    frame,
                });
                d.insert_temp(id, st);
            });
            if hovered || latched == Some(id) {
                // This view and the ones around it have each taken their
                // share of the wheel; nothing after them should take it again.
                ctx.input_mut(|i| match axis {
                    ScrollAxis::Vertical => i.smooth_scroll_delta.y = 0.0,
                    ScrollAxis::Horizontal => i.smooth_scroll_delta.x = 0.0,
                });
            }
        }

        ScrollOutput { inner, view, offset: st.offset, limit, content_len }
    }
}

// ---------------------------------------------------------------------------
// 6. Edge cues
// ---------------------------------------------------------------------------

/// Paint the cue for the edge at `edge` along the scroll axis. `dir` points
/// from the edge into the view (`1.0` at the start edge, `-1.0` at the end).
#[allow(clippy::too_many_arguments)]
fn paint_edge(
    painter: &Painter, cs: &ColorSystem, el: DesignElements, axis: ScrollAxis, kind: Edge,
    edge: f32, dir: f32, cross: (f32, f32), strength: f32, ground: Color32,
) {
    if strength <= 0.003 {
        return;
    }
    match kind {
        Edge::Bare => {}
        Edge::Open => match el.scroll.open_cue {
            OpenEdgeCue::None => {}
            OpenEdgeCue::Fade => {
                paint_falloff(painter, axis, edge, dir * 16.0, cross, ground, strength)
            }
            OpenEdgeCue::LongFade => {
                paint_falloff(painter, axis, edge, dir * 32.0, cross, ground, strength);
            }
            OpenEdgeCue::Shade => {
                let a = match cs.mode {
                    Mode::Light => 0.11,
                    Mode::Dark => 0.38,
                };
                paint_falloff(painter, axis, edge, dir * 10.0, cross, Color32::BLACK, a * strength);
            }
        },
        Edge::Chrome | Edge::ChromeRuled => {
            let draw_rule = kind == Edge::Chrome;
            let rule = || {
                let at = edge + dir * 0.5;
                painter.line_segment(
                    [axis.pos(at, cross.0), axis.pos(at, cross.1)],
                    Stroke::new(1.0, cs.neutral.border_subtle.gamma_multiply(strength)),
                );
            };
            // Shadows are cast by a stand-in for the chrome, just outside the
            // view, and clipped to the band they fall on inside it.
            let cast = |reach: f32, shadows: &[(i8, u8, f32)]| {
                let plate = axis.rect((edge - dir * 48.0, edge), cross);
                let band = axis.rect((edge, edge + dir * reach), cross);
                let p = painter.with_clip_rect(band.intersect(painter.clip_rect()));
                for &(offset, blur, alpha) in shadows {
                    let offset = offset * dir as i8;
                    let shadow = Shadow {
                        offset: match axis {
                            ScrollAxis::Vertical => [0, offset],
                            ScrollAxis::Horizontal => [offset, 0],
                        },
                        blur,
                        spread: 0,
                        color: Color32::from_black_alpha(
                            (alpha * strength).round().clamp(0.0, 255.0) as u8,
                        ),
                    };
                    p.add(shadow.as_shape(plate, 0.0));
                }
            };
            match el.scroll_under {
                ScrollUnderCue::Hairline => {
                    if draw_rule {
                        rule();
                    }
                }
                ScrollUnderCue::ContactShadow => {
                    let (crease, drop) = match cs.mode {
                        Mode::Light => (22.0, 30.0),
                        Mode::Dark => (70.0, 115.0),
                    };
                    cast(20.0, &[(3, 12, drop), (1, 3, crease)]);
                }
                ScrollUnderCue::ShadowAndRule => {
                    let a = match cs.mode {
                        Mode::Light => 28.0,
                        Mode::Dark => 115.0,
                    };
                    cast(14.0, &[(2, 9, a * 0.78)]);
                    if draw_rule {
                        rule();
                    }
                }
                ScrollUnderCue::ScrollFade => {
                    let a = match cs.mode {
                        Mode::Light => 185.0,
                        Mode::Dark => 205.0,
                    };
                    paint_falloff(
                        painter,
                        axis,
                        edge,
                        dir * 12.0,
                        cross,
                        ground,
                        a / 255.0 * strength,
                    );
                }
            }
        }
    }
}

/// A band of `color` at full `alpha` on the edge, easing to clear `reach`
/// points away (signed: toward the inside of the view).
fn paint_falloff(
    painter: &Painter, axis: ScrollAxis, edge: f32, reach: f32, cross: (f32, f32), color: Color32,
    alpha: f32,
) {
    const SLICES: u32 = 6;
    let mut mesh = Mesh::default();
    for i in 0..=SLICES {
        let u = i as f32 / SLICES as f32;
        let at = edge + reach * u;
        // Quadratic falloff: most of the change sits near the edge.
        let col = color.gamma_multiply(alpha * (1.0 - u) * (1.0 - u));
        mesh.colored_vertex(axis.pos(at, cross.0), col);
        mesh.colored_vertex(axis.pos(at, cross.1), col);
        if i > 0 {
            let v = i * 2;
            mesh.add_triangle(v - 2, v - 1, v);
            mesh.add_triangle(v - 1, v, v + 1);
        }
    }
    painter.add(Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_moves_the_least_and_clears_pinned_content() {
        use RevealPlacement::{Center, Margin, Nearest};
        // A 200pt view over 1000pt of content, so the offset tops out at 800.
        let reveal = |place, range, offset, occluded| {
            reveal_offset(place, range, offset, 200.0, 800.0, occluded, 28.0)
        };

        // Already in view: nothing moves, whatever the placement.
        for place in [Nearest, Margin, Center] {
            assert_eq!(reveal(place, (300.0, 328.0), 250.0, 0.0), 250.0);
        }
        // Below the view: flush to the end edge, or one row in from it.
        assert_eq!(reveal(Nearest, (500.0, 528.0), 100.0, 0.0), 328.0);
        assert_eq!(reveal(Margin, (500.0, 528.0), 100.0, 0.0), 356.0);
        // Above the view: flush to the start edge, or one row in from it.
        assert_eq!(reveal(Nearest, (100.0, 128.0), 400.0, 0.0), 100.0);
        assert_eq!(reveal(Margin, (100.0, 128.0), 400.0, 0.0), 72.0);
        // A row hidden under 56pt of pinned headers counts as out of view,
        // and lands below them.
        assert_eq!(reveal(Nearest, (420.0, 448.0), 400.0, 56.0), 364.0);
        // Centered in what the pinned headers leave free.
        assert_eq!(reveal(Center, (500.0, 528.0), 0.0, 56.0), 514.0 - 56.0 - 72.0);
        // Targets near either end stop at the ends.
        assert_eq!(reveal(Margin, (0.0, 28.0), 300.0, 0.0), 0.0);
        assert_eq!(reveal(Center, (980.0, 1000.0), 0.0, 0.0), 800.0);
        // A target longer than the view keeps its start in sight.
        assert_eq!(reveal(Nearest, (300.0, 700.0), 0.0, 0.0), 300.0);
    }

    #[test]
    fn a_view_that_sticks_follows_its_end_until_moved_off_it() {
        let ctx = egui::Context::default();
        crate::components::install(&ctx);
        let _ = workspace_rs::register_font_system(&ctx);
        let ds = crate::components::ds::DesktopDs::resolve(&ctx);
        // A frame with the view `view_len` long over `content_len` of content.
        let frame = |view_len: f32, content_len: f32, to: Option<f32>| {
            let mut shown = None;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let slot = Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(300.0, view_len));
                let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(slot));
                let out = ScrollView::vertical(&ds.cs, ds.el(), Id::unique("sticks"))
                    .tail(false)
                    .stick_end(true)
                    .scroll_to(to)
                    .show(&mut ui, |ui, _| {
                        ui.allocate_exact_size(vec2(100.0, content_len), Sense::hover());
                    });
                shown = Some((out.offset, out.limit));
            });
            out.textures_delta.clear();
            shown.unwrap()
        };

        // It starts at its end.
        assert_eq!(frame(200.0, 1000.0, None), (800.0, 800.0));
        // Content is added: the end moves, and the view with it.
        assert_eq!(frame(200.0, 1300.0, None), (1100.0, 1100.0));
        // The view itself gets shorter, as under a composer that grows.
        frame(150.0, 1300.0, None);
        assert_eq!(frame(150.0, 1300.0, None), (1150.0, 1150.0));
        // Both at once.
        frame(200.0, 1500.0, None);
        assert_eq!(frame(200.0, 1500.0, None), (1300.0, 1300.0));

        // Moved off its end, it stays where it was put as content is added.
        assert_eq!(frame(200.0, 1500.0, Some(400.0)).0, 400.0);
        assert_eq!(frame(200.0, 1900.0, None), (400.0, 1700.0));
        assert_eq!(frame(200.0, 1900.0, None).0, 400.0);

        // Put back at its end, even as content arrives, it follows again.
        assert_eq!(frame(200.0, 2000.0, Some(f32::INFINITY)), (1800.0, 1800.0));
        assert_eq!(frame(200.0, 2400.0, None), (2200.0, 2200.0));
    }

    #[test]
    fn nested_views_share_the_wheel() {
        // No nested view under the pointer: the view gets all of it.
        assert_eq!(wheel_share(30.0, []), 30.0);
        // A nested view with room takes what it can and hands on the rest.
        assert_eq!(wheel_share(30.0, [(0.0, 12.0, false)]), 18.0);
        assert_eq!(wheel_share(-30.0, [(50.0, 0.0, false)]), 0.0);
        // At its end, a chaining view hands on everything …
        assert_eq!(wheel_share(30.0, [(80.0, 0.0, false)]), 30.0);
        // … and a containing one hands on nothing.
        assert_eq!(wheel_share(30.0, [(80.0, 0.0, true)]), 0.0);
        // Deepest first: each takes its share in turn.
        assert_eq!(wheel_share(30.0, [(0.0, 5.0, false), (0.0, 10.0, false)]), 15.0);

        // Latching: a new gesture goes to the innermost view that can move
        // its way. Over a list with room, that is the list …
        assert!(starts_gesture(30.0, (0.0, 200.0), []));
        assert!(!starts_gesture(30.0, (0.0, 900.0), [(0.0, 200.0)]));
        // … and over a list already at its end, the page around it.
        assert!(starts_gesture(30.0, (0.0, 900.0), [(200.0, 0.0)]));
        // The other way, that same list can move, so it takes the gesture.
        assert!(!starts_gesture(-30.0, (400.0, 500.0), [(200.0, 0.0)]));
        // A view with nowhere to go that way starts nothing.
        assert!(!starts_gesture(30.0, (900.0, 0.0), []));
    }
}
