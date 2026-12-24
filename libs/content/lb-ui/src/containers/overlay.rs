//! Smart-flip popovers, canonical OptionList, split-footer modal dialogs, and delayed tooltips.
//!
//! # Goals & Challenges
//!
//! Floating menus, tooltips, and confirmation dialogs are where desktop UIs most
//! easily feel fragile: panels clip off window edges, stationary mice steal
//! keyboard highlights, stray separators appear at menu edges, and closing a
//! modal forgets where focus belongs.
//!
//! # Alternatives Considered
//!
//! Building separate list renderers for context menus, slash pickers, and
//! command palettes duplicates keyboard roving, scroll-into-view, and match
//! highlighting.
//!
//! Unifying floating surfaces around four composable building blocks—popover,
//! option_list, dialog, and tooltip—gives every overlay identical flip math,
//! dismissal occlusion, and row ergonomics.
//!
//! # Approach
//!
//! Popover computes Floating-UI-style smart placement (prefer, flip when room
//! runs short, clamp inside viewport margins), emits one-shot restore_focus on
//! close, and provides SafeTriangle submenu corridors plus PageSlide
//! cross-slides. OptionList normalizes separators automatically, auto-collapses
//! the icon gutter when unused, highlights matched substrings, and enforces
//! strict pointer-vs-keyboard arbitration. Dialog adds a modal scrim and split
//! Cancel/Confirm footer; Tooltip waits 450ms via invalid_after with zero idle
//! CPU.
//!
//! # Implementation
//!
//! All floating plates render borderless elevated surfaces with layered
//! contact and ambient shadows under Standard contrast, upgrading to 1pt
//! border_strong under High Contrast. Callers run overlays front-to-back in
//! handle_input and back-to-front in paint.
//!
//! ```ignore
//! let pop = popover::Props::new(popover::Anchor::below(anchor), size, viewport);
//! let out = popover::handle_input(&mut st, &pop, lay.as_ref(), input);
//! popover::paint(&st, &pop, &lay, cs, p, |p| option_list::paint(&lst, &lp, &ll, cs, p));
//! ```

use egui::{Color32, Shadow};
use workspace_rs::theme::palette_v2::Mode;

use crate::core::PaintCtx;
use crate::tokens::{ColorSystem, Contrast, SurfaceGround, contact_shadow};

/// Soft ambient float shadow layered underneath [`contact_shadow`] on floating
/// overlays (`popover`, `dialog`, `tooltip`).
pub(crate) fn overlay_ambient_shadow(mode: Mode) -> Shadow {
    match mode {
        Mode::Light => Shadow {
            offset: [0, 6],
            blur: 18,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, 28),
        },
        Mode::Dark => Shadow {
            offset: [0, 8],
            blur: 22,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, 96),
        },
    }
}

/// Modal backdrop scrim tint (modulated by overlay presence alpha).
pub(crate) fn scrim_color(mode: Mode) -> Color32 {
    match mode {
        Mode::Light => Color32::from_rgba_unmultiplied(0, 0, 0, 56),
        Mode::Dark => Color32::from_rgba_unmultiplied(0, 0, 0, 128),
    }
}

/// Paint an elevated floating plate: borderless tonal fill + multi-layer soft
/// shadow in Standard contrast, upgrading to a crisp `1pt` `border_strong`
/// outline in High contrast.
pub(crate) fn paint_elevated_plate(
    p: &mut PaintCtx<'_>,
    rect: egui::Rect,
    radius: f32,
    cs: &ColorSystem,
) {
    p.shadow(rect, radius, overlay_ambient_shadow(cs.mode));
    p.shadow(rect, radius, contact_shadow(cs.mode));
    p.rect_filled(rect, radius, SurfaceGround::Elevated.fill(cs));
    if cs.contrast == Contrast::High {
        p.rect_stroke(
            rect,
            radius,
            egui::Stroke::new(1.0, cs.neutral.border_strong),
            egui::StrokeKind::Inside,
        );
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 1. Popover
// ─────────────────────────────────────────────────────────────────────────────

/// Floating elevated surface with smart flip/clamp placement, dismissal,
/// `restore_focus` signaling, safe-triangle submenu aiming, and in-place page
/// cross-slide (`popover::{Props, State, Layout, Output, SafeTriangle, PageSlide}`).
pub mod popover {
    use egui::{Key, Pos2, Rect, Vec2, pos2, vec2};

    use super::{paint_elevated_plate, scrim_color};
    use crate::core::{
        AnimChannel, FrameEffects, FrameInput, Insets, MotionToken, PaintCtx, Presence,
        PresenceStyle, Size, pad,
    };
    use crate::tokens::{ColorSystem, Radii, Space};

    /// Minimum margin between a clamped popover and the viewport edge (`8pt`).
    pub const VIEWPORT_MARGIN: f32 = Space::S8.pts();
    /// Gap separating an anchored popover from its trigger rect (`4pt`).
    pub const ANCHOR_GAP: f32 = Space::S4.pts();
    /// Duration of the diagonal submenu aiming corridor (`300ms`).
    pub const SAFE_TRIANGLE_SECS: f64 = 0.30;
    /// Horizontal travel distance during an in-place page cross-slide (`14pt`).
    const PAGE_SLIDE_PTS: f32 = 14.0;

    /// Preferred side relative to an anchor rect.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub enum Placement {
        #[default]
        Below,
        Above,
        Right,
        Left,
    }

    impl Placement {
        #[inline]
        pub const fn opposite(self) -> Self {
            match self {
                Self::Below => Self::Above,
                Self::Above => Self::Below,
                Self::Right => Self::Left,
                Self::Left => Self::Right,
            }
        }

        /// Directional enter offset matching `PresenceStyle::anchored`.
        #[inline]
        pub const fn enter_offset(self) -> Vec2 {
            match self {
                Self::Below => vec2(0.0, -4.0),
                Self::Above => vec2(0.0, 4.0),
                Self::Right => vec2(-4.0, 0.0),
                Self::Left => vec2(4.0, 0.0),
            }
        }
    }

    /// How a popover is positioned within `Props::viewport`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Anchor {
        /// Positioned adjacent to `rect` on `prefer`, auto-flipping to the
        /// opposite side when insufficient room exists, then clamping inside
        /// the viewport margin.
        Rect { rect: Rect, prefer: Placement },
        /// Positioned relative to an inline text caret (slash menus, inline
        /// completions): prefers below caret, flips above near bottom, clamps
        /// horizontally.
        Caret(Rect),
        /// Centered horizontally and vertically inside the viewport.
        Center,
        /// Horizontally centered and anchored `fraction` down from the top of
        /// the viewport (e.g. `0.20` for `⌘K` Command Palette).
        TopWeighted(f32),
    }

    impl Anchor {
        pub const fn below(rect: Rect) -> Self {
            Self::Rect { rect, prefer: Placement::Below }
        }

        pub const fn above(rect: Rect) -> Self {
            Self::Rect { rect, prefer: Placement::Above }
        }

        pub const fn right_of(rect: Rect) -> Self {
            Self::Rect { rect, prefer: Placement::Right }
        }

        pub const fn left_of(rect: Rect) -> Self {
            Self::Rect { rect, prefer: Placement::Left }
        }

        /// Top-weighted centered anchor (`20%` from viewport top) for `⌘K`.
        pub const fn command_palette() -> Self {
            Self::TopWeighted(0.20)
        }
    }

    /// Declarative configuration for a floating popover (`popover::Props`).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Props {
        pub anchor: Anchor,
        pub content_size: Size,
        pub viewport: Rect,
        pub padding: Insets,
        pub scrim: bool,
        pub close_on_outside_click: bool,
        pub close_on_escape: bool,
    }

    impl Props {
        pub const fn new(anchor: Anchor, content_size: Size, viewport: Rect) -> Self {
            Self {
                anchor,
                content_size,
                viewport,
                padding: Insets::uniform(Space::S4.pts()),
                scrim: false,
                close_on_outside_click: true,
                close_on_escape: true,
            }
        }

        pub const fn padding(mut self, padding: Insets) -> Self {
            self.padding = padding;
            self
        }

        pub const fn scrim(mut self, scrim: bool) -> Self {
            self.scrim = scrim;
            self
        }

        pub const fn close_on_outside_click(mut self, close: bool) -> Self {
            self.close_on_outside_click = close;
            self
        }

        pub const fn close_on_escape(mut self, close: bool) -> Self {
            self.close_on_escape = close;
            self
        }
    }

    /// Retained popover visibility state (`popover::State`).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct State {
        pub presence: Presence,
        pub was_open: bool,
    }

    impl Default for State {
        fn default() -> Self {
            Self::new()
        }
    }

    impl State {
        pub const fn new() -> Self {
            Self { presence: Presence::new(false, PresenceStyle::MENU), was_open: false }
        }

        pub const fn with_style(style: PresenceStyle) -> Self {
            Self { presence: Presence::new(false, style), was_open: false }
        }

        pub fn open(&mut self, now: f64) {
            self.presence.set_open(true, now);
        }

        /// Open with `0ms` cut (for keyboard-triggered menus & palettes).
        pub fn open_instant(&mut self) {
            self.presence.snap_open(true);
        }

        pub fn close(&mut self, now: f64) {
            self.presence.set_open(false, now);
        }

        pub fn close_instant(&mut self) {
            self.presence.snap_open(false);
        }

        #[inline]
        pub const fn is_open(&self) -> bool {
            self.presence.is_open()
        }

        /// True while logically open or still fading out at `now`.
        #[inline]
        pub fn is_visible(&self, now: f64) -> bool {
            self.presence.is_open() || self.presence.pose(now).visible
        }
    }

    /// Output emitted by [`handle_input`] / [`handle_input_with_extra_rects`].
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Output {
        pub dismissed: bool,
        pub occludes_pointer: bool,
        pub consumed_keyboard: bool,
        /// True on the exact frame the popover transitions open -> closed so
        /// callers can restore their saved `FocusTarget` cleanly.
        pub restore_focus: bool,
        pub effects: FrameEffects,
    }

    /// Placed popover geometry produced by [`layout`].
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Layout {
        pub viewport: Rect,
        pub panel_rect: Rect,
        pub content_rect: Rect,
        /// Resolved placement after auto-flip (`None` for centered anchors).
        pub resolved_placement: Option<Placement>,
        pub radius: f32,
    }

    /// **Phase 1 — Input (`&mut State`)**.
    ///
    /// Handles `Escape` and outside-click dismissal, pointer/keyboard occlusion
    /// reporting, and one-shot `restore_focus` signaling on close.
    pub fn handle_input(
        state: &mut State,
        props: &Props,
        layout: Option<&Layout>,
        input: &FrameInput,
    ) -> Output {
        handle_input_with_extra_rects(state, props, layout, &[], input)
    }

    /// Like [`handle_input`], treating clicks inside `extra_inside_rects`
    /// (e.g. an open cascading submenu panel) as inside the popover rather than
    /// triggering outside-click dismissal.
    pub fn handle_input_with_extra_rects(
        state: &mut State,
        props: &Props,
        layout: Option<&Layout>,
        extra_inside_rects: &[Rect],
        input: &FrameInput,
    ) -> Output {
        let mut effects = FrameEffects::default();
        let open_at_entry = state.is_open();

        if !open_at_entry {
            let restore_focus = state.was_open;
            state.was_open = false;
            if restore_focus {
                effects.request_repaint();
            }
            return Output {
                dismissed: false,
                occludes_pointer: false,
                consumed_keyboard: false,
                restore_focus,
                effects,
            };
        }

        let mut dismissed = false;
        let mut consumed_keyboard = false;

        if props.close_on_escape && input.key_pressed(Key::Escape) {
            state.close(input.time);
            dismissed = true;
            consumed_keyboard = true;
            effects.request_repaint();
        }

        let pointer_in_panel = input.pointer.pos.is_some_and(|p| {
            layout.is_some_and(|l| l.panel_rect.contains(p))
                || extra_inside_rects.iter().any(|r| r.contains(p))
        });

        let click_triggered = input.pointer.primary_pressed || input.pointer.secondary_pressed;
        if !dismissed
            && props.close_on_outside_click
            && click_triggered
            && !pointer_in_panel
            && layout.is_some()
        {
            state.close(input.time);
            dismissed = true;
            effects.request_repaint();
        }

        let occludes_pointer = props.scrim || pointer_in_panel || dismissed;
        if props.scrim && (!input.keys.is_empty() || !input.text.is_empty()) {
            consumed_keyboard = true;
        }

        let restore_focus = (state.was_open || open_at_entry) && !state.is_open();
        state.was_open = state.is_open();

        Output { dismissed, occludes_pointer, consumed_keyboard, restore_focus, effects }
    }

    /// **Phase 2 — Layout (`&Props`, pure)**.
    ///
    /// Computes Floating-UI-style smart placement (prefer -> flip to opposite
    /// when room is insufficient -> clamp inside `viewport` with
    /// [`VIEWPORT_MARGIN`]).
    pub fn layout(props: &Props) -> Layout {
        let bounds = pad(props.viewport, Insets::uniform(VIEWPORT_MARGIN));
        let max_w = bounds.width().max(0.0);
        let max_h = bounds.height().max(0.0);
        let panel_w = (props.content_size.w + props.padding.horizontal()).clamp(0.0, max_w);
        let panel_h = (props.content_size.h + props.padding.vertical()).clamp(0.0, max_h);

        let (raw_pos, resolved_placement) = match props.anchor {
            Anchor::Rect { rect, prefer } => {
                let chosen = resolve_flip(rect, prefer, panel_w, panel_h, bounds);
                (anchored_origin(rect, chosen, panel_w, panel_h), Some(chosen))
            }
            Anchor::Caret(caret) => {
                let chosen = resolve_flip(caret, Placement::Below, panel_w, panel_h, bounds);
                (anchored_origin(caret, chosen, panel_w, panel_h), Some(chosen))
            }
            Anchor::Center => {
                let x = bounds.left() + (bounds.width() - panel_w).max(0.0) * 0.5;
                let y = bounds.top() + (bounds.height() - panel_h).max(0.0) * 0.5;
                (pos2(x, y), None)
            }
            Anchor::TopWeighted(frac) => {
                let x = bounds.left() + (bounds.width() - panel_w).max(0.0) * 0.5;
                let y = props.viewport.top() + props.viewport.height() * frac.clamp(0.0, 0.5);
                (pos2(x, y), None)
            }
        };

        let max_x = (bounds.right() - panel_w).max(bounds.left());
        let max_y = (bounds.bottom() - panel_h).max(bounds.top());
        let clamped_x = raw_pos.x.clamp(bounds.left(), max_x).round();
        let clamped_y = raw_pos.y.clamp(bounds.top(), max_y).round();

        let panel_rect = Rect::from_min_size(pos2(clamped_x, clamped_y), vec2(panel_w, panel_h));
        let content_rect = pad(panel_rect, props.padding);

        Layout {
            viewport: props.viewport,
            panel_rect,
            content_rect,
            resolved_placement,
            radius: Radii::SURFACE,
        }
    }

    fn room_for(anchor: Rect, side: Placement, bounds: Rect) -> f32 {
        match side {
            Placement::Below => bounds.bottom() - (anchor.bottom() + ANCHOR_GAP),
            Placement::Above => (anchor.top() - ANCHOR_GAP) - bounds.top(),
            Placement::Right => bounds.right() - (anchor.right() + ANCHOR_GAP),
            Placement::Left => (anchor.left() - ANCHOR_GAP) - bounds.left(),
        }
    }

    fn needed_extent(side: Placement, panel_w: f32, panel_h: f32) -> f32 {
        match side {
            Placement::Below | Placement::Above => panel_h,
            Placement::Right | Placement::Left => panel_w,
        }
    }

    fn resolve_flip(
        anchor: Rect,
        prefer: Placement,
        panel_w: f32,
        panel_h: f32,
        bounds: Rect,
    ) -> Placement {
        let need = needed_extent(prefer, panel_w, panel_h);
        let pref_room = room_for(anchor, prefer, bounds);
        if pref_room >= need {
            return prefer;
        }
        let opp = prefer.opposite();
        let opp_room = room_for(anchor, opp, bounds);
        if opp_room >= need || opp_room > pref_room {
            opp
        } else {
            prefer
        }
    }

    fn anchored_origin(anchor: Rect, side: Placement, panel_w: f32, panel_h: f32) -> Pos2 {
        match side {
            Placement::Below => pos2(anchor.left(), anchor.bottom() + ANCHOR_GAP),
            Placement::Above => pos2(anchor.left(), anchor.top() - ANCHOR_GAP - panel_h),
            Placement::Right => pos2(anchor.right() + ANCHOR_GAP, anchor.top()),
            Placement::Left => pos2(anchor.left() - ANCHOR_GAP - panel_w, anchor.top()),
        }
    }

    /// **Phase 3 — Paint (`&State`, `&Props`, `&Layout`, pure)**.
    ///
    /// Renders optional backdrop scrim, elevated tonal plate + multi-layer soft
    /// shadow (or crisp `1pt` High-Contrast border), and invokes `content` under
    /// the sampled [`Presence`] opacity & directional slide transform.
    pub fn paint(
        state: &State,
        props: &Props,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
        content: impl FnOnce(&mut PaintCtx<'_>),
    ) {
        let pose = p.sample_presence(&state.presence);
        if !pose.visible || pose.alpha <= 0.001 {
            return;
        }

        if props.scrim {
            p.rect_filled(layout.viewport, 0.0, scrim_color(cs.mode).gamma_multiply(pose.alpha));
        }

        p.with_transform(pose.alpha, pose.offset, |p| {
            paint_elevated_plate(p, layout.panel_rect, layout.radius, cs);
            p.with_clip(layout.panel_rect, content);
        });
    }

    /// Point-in-triangle test (inclusive of edges) for diagonal submenu aiming.
    pub fn point_in_triangle(p: Pos2, a: Pos2, b: Pos2, c: Pos2) -> bool {
        let cross =
            |o: Pos2, x: Pos2, y: Pos2| (x.x - o.x) * (y.y - o.y) - (x.y - o.y) * (y.x - o.x);
        let d1 = cross(p, a, b);
        let d2 = cross(p, b, c);
        let d3 = cross(p, c, a);
        let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
        let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
        !(has_neg && has_pos)
    }

    /// Safe-triangle submenu aiming corridor (`SAFE_TRIANGLE_SECS = 0.30s`).
    ///
    /// Prevents accidental submenu dismissal while the pointer travels
    /// diagonally across sibling rows in the root menu toward an open submenu.
    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    pub struct SafeTriangle {
        pub aim_anchor: Option<(Pos2, f64)>,
    }

    impl SafeTriangle {
        pub const fn new() -> Self {
            Self { aim_anchor: None }
        }

        /// Arm the aiming corridor from `pointer` at timestamp `now`.
        pub fn arm(&mut self, pointer: Pos2, now: f64) {
            self.aim_anchor = Some((pointer, now));
        }

        /// Clear the aiming corridor (e.g. once the pointer enters the submenu
        /// or clicks a leaf item).
        pub fn clear(&mut self) {
            self.aim_anchor = None;
        }

        /// True when `pointer` is inside the triangle formed by `aim_anchor`
        /// and the near vertical edge of `submenu_rect` within
        /// [`SAFE_TRIANGLE_SECS`] of `opened_at`.
        pub fn is_aiming(
            &self,
            pointer: Pos2,
            root_rect: Rect,
            submenu_rect: Rect,
            now: f64,
        ) -> bool {
            if submenu_rect.contains(pointer) {
                return false;
            }
            let Some((anchor_pos, opened_at)) = self.aim_anchor else {
                return false;
            };
            let elapsed = now - opened_at;
            if !(0.0..SAFE_TRIANGLE_SECS).contains(&elapsed) {
                return false;
            }
            let (top_corner, bottom_corner) = if submenu_rect.left() >= root_rect.left() {
                (submenu_rect.left_top(), submenu_rect.left_bottom())
            } else {
                (submenu_rect.right_top(), submenu_rect.right_bottom())
            };
            point_in_triangle(pointer, anchor_pos, top_corner, bottom_corner)
        }

        /// Timestamp when the active corridor expires, suitable for
        /// `PaintCtx::invalid_after` so idle frames burn zero CPU.
        #[inline]
        pub fn expires_at(&self) -> Option<f64> {
            self.aim_anchor.map(|(_, opened_at)| opened_at + SAFE_TRIANGLE_SECS)
        }
    }

    /// In-place menu page cross-slide helper (slide + opacity + height morph
    /// + monotonic width stabilization, driven by closed-form [`AnimChannel`]s).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct PageSlide {
        pub page: usize,
        pub slide_x: AnimChannel,
        pub opacity: AnimChannel,
        pub height: AnimChannel,
        pub stable_width: f32,
    }

    impl Default for PageSlide {
        fn default() -> Self {
            Self::new(0)
        }
    }

    impl PageSlide {
        pub const fn new(page: usize) -> Self {
            Self {
                page,
                slide_x: AnimChannel::settled(0.0),
                opacity: AnimChannel::settled(1.0),
                height: AnimChannel::settled(0.0),
                stable_width: 0.0,
            }
        }

        /// Transition to `next_page`, morphing smoothly from `from_height` to
        /// `to_height`. Returns `true` if a page change began.
        pub fn set_page(
            &mut self,
            next_page: usize,
            from_height: f32,
            to_height: f32,
            now: f64,
        ) -> bool {
            if next_page == self.page {
                if self.height.target() <= 0.0 && to_height > 0.0 {
                    self.height.snap(to_height);
                }
                return false;
            }
            let dir = if next_page > self.page { 1.0 } else { -1.0 };
            self.page = next_page;
            self.slide_x.snap(dir * PAGE_SLIDE_PTS);
            self.slide_x.set_target(0.0, now, MotionToken::Smooth);
            self.opacity.snap(0.15);
            self.opacity.set_target(1.0, now, MotionToken::Smooth);
            if from_height > 0.0 {
                self.height.snap(from_height);
                self.height.set_target(to_height, now, MotionToken::Smooth);
            } else {
                self.height.snap(to_height);
            }
            true
        }

        /// Prevent jittery width shrinking across sibling pages while open.
        #[inline]
        pub fn stabilize_width(&mut self, measured_w: f32) -> f32 {
            self.stable_width = self.stable_width.max(measured_w);
            self.stable_width
        }

        /// Paint page content under the active cross-slide opacity and X offset.
        pub fn paint(&self, p: &mut PaintCtx<'_>, content: impl FnOnce(&mut PaintCtx<'_>)) {
            let dx = p.sample(&self.slide_x);
            let alpha = p.sample(&self.opacity);
            p.with_transform(alpha, vec2(dx, 0.0), content);
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. Option List
// ─────────────────────────────────────────────────────────────────────────────

/// Canonical selectable row engine shared by dropdowns, cascading menus,
/// slash pickers, completions, and `⌘K`
/// (`option_list::{Props, State, Layout, Output, Item, OptionRow, Density}`).
pub mod option_list {
    use egui::{Color32, CursorIcon, Key, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
    use workspace_rs::style::phosphor;

    use crate::containers::scroll;
    use crate::core::{FrameEffects, FrameInput, MeasureCtx, PaintCtx, Size};
    use crate::primitives::status::{self, badge};
    use crate::tokens::{
        ColorSystem, Contrast, IconVariant, Ink, Radii, ShapedShortcut, ShapedText, Space,
        SurfaceGround, TextRole, Weight, paint_icon_centered, shape_role,
    };

    const HEADER_HEIGHT: f32 = 24.0;
    const SEPARATOR_HEIGHT: f32 = 9.0;
    const EMPTY_HEIGHT: f32 = 48.0;
    const ICON_SLOT_W: f32 = 16.0;
    const ICON_GAP: f32 = Space::S8.pts();
    const ROW_PAD_X: f32 = Space::S8.pts();
    const TRAILING_GAP: f32 = Space::S8.pts();
    const KEYCAP_H: f32 = 20.0;
    const KEYCAP_PAD_X: f32 = 6.0;
    const SUBTITLE_GAP: f32 = Space::Micro.pts();
    const POINTER_MOVE_EPS_SQ: f32 = 0.25;

    /// Row height density preset.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub enum Density {
        /// 28pt single-line rows (compact menus, dense pickers).
        Compact,
        /// 32pt single-line rows (default desktop menus, `⌘K`, slash pickers).
        #[default]
        Default,
        /// 42pt touch-friendly rows (sheets, tablet pickers).
        Touch,
    }

    impl Density {
        #[inline]
        pub const fn row_height(self) -> f32 {
            match self {
                Self::Compact => 28.0,
                Self::Default => 32.0,
                Self::Touch => 42.0,
            }
        }
    }

    /// One entry in an [`super::option_list`] (`Header`, `Separator`, or `Option`).
    #[derive(Clone, Copy, Debug)]
    pub enum Item<'a> {
        Header(&'a str),
        Separator,
        Option(OptionRow<'a>),
    }

    /// Selectable option row descriptor.
    #[derive(Clone, Copy, Debug)]
    pub struct OptionRow<'a> {
        pub id: usize,
        pub label: &'a str,
        pub subtitle: Option<&'a str>,
        pub icon: Option<&'static str>,
        pub swatch: Option<Color32>,
        pub checked: bool,
        pub selected: bool,
        pub trailing_detail: Option<&'a str>,
        pub trailing_keycap: Option<&'a str>,
        pub trailing_badge: Option<(&'a str, status::Tone)>,
        pub has_submenu: bool,
        pub info_hint: Option<&'a str>,
        pub danger: bool,
        pub disabled: bool,
        pub match_range: Option<(usize, usize)>,
    }

    impl<'a> OptionRow<'a> {
        pub const fn new(id: usize, label: &'a str) -> Self {
            Self {
                id,
                label,
                subtitle: None,
                icon: None,
                swatch: None,
                checked: false,
                selected: false,
                trailing_detail: None,
                trailing_keycap: None,
                trailing_badge: None,
                has_submenu: false,
                info_hint: None,
                danger: false,
                disabled: false,
                match_range: None,
            }
        }

        pub const fn subtitle(mut self, subtitle: &'a str) -> Self {
            self.subtitle = Some(subtitle);
            self
        }

        pub const fn icon(mut self, icon: &'static str) -> Self {
            self.icon = Some(icon);
            self
        }

        pub const fn swatch(mut self, color: Color32) -> Self {
            self.swatch = Some(color);
            self
        }

        pub const fn checked(mut self, checked: bool) -> Self {
            self.checked = checked;
            self
        }

        pub const fn selected(mut self, selected: bool) -> Self {
            self.selected = selected;
            self
        }

        pub const fn trailing_detail(mut self, detail: &'a str) -> Self {
            self.trailing_detail = Some(detail);
            self
        }

        pub const fn trailing_keycap(mut self, keycap: &'a str) -> Self {
            self.trailing_keycap = Some(keycap);
            self
        }

        pub const fn trailing_badge(mut self, label: &'a str, tone: status::Tone) -> Self {
            self.trailing_badge = Some((label, tone));
            self
        }

        pub const fn has_submenu(mut self, has_submenu: bool) -> Self {
            self.has_submenu = has_submenu;
            self
        }

        pub const fn info_hint(mut self, hint: &'a str) -> Self {
            self.info_hint = Some(hint);
            self
        }

        pub const fn danger(mut self, danger: bool) -> Self {
            self.danger = danger;
            self
        }

        pub const fn disabled(mut self, disabled: bool) -> Self {
            self.disabled = disabled;
            self
        }

        pub const fn match_range(mut self, start: usize, end: usize) -> Self {
            self.match_range = Some((start, end));
            self
        }

        #[inline]
        fn has_leading_visual(&self) -> bool {
            self.icon.is_some() || self.swatch.is_some() || self.checked
        }

        #[inline]
        fn row_height(&self, density: Density) -> f32 {
            let base = density.row_height();
            if self.subtitle.is_some() {
                base + TextRole::Caption.line_height()
            } else {
                base
            }
        }
    }

    /// Declarative configuration for an option list (`option_list::Props`).
    #[derive(Clone, Copy, Debug)]
    pub struct Props<'a> {
        pub items: &'a [Item<'a>],
        pub max_height: f32,
        pub width: f32,
        pub density: Density,
        pub empty_label: &'a str,
        pub keyboard_active: bool,
    }

    impl<'a> Props<'a> {
        pub const fn new(items: &'a [Item<'a>]) -> Self {
            Self {
                items,
                max_height: 320.0,
                width: 240.0,
                density: Density::Default,
                empty_label: "No results",
                keyboard_active: true,
            }
        }

        pub const fn max_height(mut self, max_height: f32) -> Self {
            self.max_height = max_height;
            self
        }

        pub const fn width(mut self, width: f32) -> Self {
            self.width = width;
            self
        }

        pub const fn density(mut self, density: Density) -> Self {
            self.density = density;
            self
        }

        pub const fn empty_label(mut self, label: &'a str) -> Self {
            self.empty_label = label;
            self
        }

        pub const fn keyboard_active(mut self, active: bool) -> Self {
            self.keyboard_active = active;
            self
        }
    }

    /// Normalize separators: drops leading separators, trailing separators, and
    /// collapses consecutive separators into a single hairline.
    pub fn normalize_items<'a>(items: &'a [Item<'a>]) -> Vec<Item<'a>> {
        let mut out = Vec::with_capacity(items.len());
        let mut pending_sep = false;
        let mut saw_content = false;
        for &item in items {
            match item {
                Item::Separator => {
                    if saw_content {
                        pending_sep = true;
                    }
                }
                other => {
                    if pending_sep {
                        out.push(Item::Separator);
                        pending_sep = false;
                    }
                    out.push(other);
                    saw_content = true;
                }
            }
        }
        out
    }

    /// Retained option-list state — mutated ONLY by [`handle_input`].
    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    pub struct State {
        /// Index into normalized selectable (non-disabled `Option`) items.
        pub highlighted: Option<usize>,
        /// Pointer position recorded on hover or keyboard navigation so a
        /// stationary mouse never steals keyboard highlight back.
        pub last_pointer_pos: Option<Pos2>,
        pub scroll: scroll::State,
        pub hovered_row: Option<usize>,
        pub pressed_row: Option<usize>,
    }

    impl State {
        pub const fn new() -> Self {
            Self {
                highlighted: None,
                last_pointer_pos: None,
                scroll: scroll::State::new(),
                hovered_row: None,
                pressed_row: None,
            }
        }

        pub fn reset(&mut self) {
            self.highlighted = None;
            self.hovered_row = None;
            self.pressed_row = None;
            self.scroll.offset = 0.0;
        }
    }

    /// Output emitted by [`handle_input`].
    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    pub struct Output {
        /// Item `id` activated via click or `Enter`/`Tab`.
        pub activated: Option<usize>,
        /// Item `id` of the currently highlighted selectable row.
        pub highlighted: Option<usize>,
        /// `(item_id, screen_row_rect)` when a submenu row is requested via
        /// `ArrowRight`, `Enter`, click, or pointer hover.
        pub submenu_requested: Option<(usize, Rect)>,
        /// True when `ArrowLeft` requested stepping back out of a submenu/page.
        pub back_requested: bool,
        pub consumed_keyboard: bool,
        pub effects: FrameEffects,
    }

    #[derive(Clone)]
    pub struct MatchedLabel {
        pub prefix: Option<(ShapedText, Pos2)>,
        pub matched: (ShapedText, Pos2),
        pub suffix: Option<(ShapedText, Pos2)>,
    }

    #[derive(Clone)]
    pub enum PlacedLabel {
        Plain(ShapedText, Pos2),
        Matched(Box<MatchedLabel>),
    }

    #[derive(Clone)]
    pub struct PlacedOption {
        pub id: usize,
        pub selectable_index: Option<usize>,
        pub icon: Option<&'static str>,
        pub swatch: Option<Color32>,
        pub checked: bool,
        pub selected: bool,
        pub has_submenu: bool,
        pub info_hint: bool,
        pub danger: bool,
        pub disabled: bool,
        pub leading_center: Option<Pos2>,
        pub label: PlacedLabel,
        pub subtitle: Option<(ShapedText, Pos2)>,
        pub trailing_detail: Option<(ShapedText, Pos2)>,
        pub trailing_keycap: Option<(ShapedShortcut, Rect, f32)>,
        pub trailing_badge: Option<(badge::Layout, status::Tone)>,
        pub info_center: Option<Pos2>,
        pub submenu_center: Option<Pos2>,
    }

    #[derive(Clone)]
    pub enum PlacedRowKind {
        Header(ShapedText, Pos2),
        Separator(f32),
        Option(Box<PlacedOption>),
    }

    #[derive(Clone)]
    pub struct PlacedRow {
        /// Content-space rect (before vertical scroll offset subtraction).
        pub rect: Rect,
        pub kind: PlacedRowKind,
    }

    /// Placed geometry and already-shaped text runs produced by [`measure`] /
    /// [`layout`] / [`layout_in`].
    #[derive(Clone)]
    pub struct Layout {
        pub rect: Rect,
        pub content_height: f32,
        /// False when no row in the normalized list has an icon, swatch, or
        /// checkmark (auto-collapsing icon column).
        pub has_icon_column: bool,
        pub scroll: scroll::Layout,
        pub rows: Vec<PlacedRow>,
        /// Indices into [`Self::rows`] for each selectable (non-disabled) row.
        pub selectable_rows: Vec<usize>,
        pub empty_label: Option<(ShapedText, Pos2)>,
    }

    impl Layout {
        #[inline]
        pub fn size(&self) -> Size {
            Size::new(self.rect.width(), self.rect.height())
        }

        /// Screen-space rect of the `selectable_index`-th selectable row.
        pub fn selectable_screen_rect(&self, selectable_index: usize) -> Option<Rect> {
            let row_idx = *self.selectable_rows.get(selectable_index)?;
            let row = self.rows.get(row_idx)?;
            Some(row.rect.translate(vec2(0.0, -self.scroll.offset)))
        }

        /// Item `id` of the `selectable_index`-th selectable row.
        pub fn selectable_id(&self, selectable_index: usize) -> Option<usize> {
            let row_idx = *self.selectable_rows.get(selectable_index)?;
            match &self.rows.get(row_idx)?.kind {
                PlacedRowKind::Option(opt) => Some(opt.id),
                _ => None,
            }
        }
    }

    struct SelectableMeta {
        id: usize,
        has_submenu: bool,
        top: f32,
        bottom: f32,
        screen_rect: Rect,
    }

    fn collect_selectable_meta(
        props: &Props<'_>,
        layout: Option<&Layout>,
    ) -> (Vec<SelectableMeta>, f32, f32) {
        if let Some(lay) = layout {
            let mut out = Vec::with_capacity(lay.selectable_rows.len());
            for &row_idx in &lay.selectable_rows {
                let row = &lay.rows[row_idx];
                if let PlacedRowKind::Option(opt) = &row.kind {
                    out.push(SelectableMeta {
                        id: opt.id,
                        has_submenu: opt.has_submenu,
                        top: row.rect.top() - lay.rect.top(),
                        bottom: row.rect.bottom() - lay.rect.top(),
                        screen_rect: row.rect.translate(vec2(0.0, -lay.scroll.offset)),
                    });
                }
            }
            return (out, lay.rect.height(), lay.content_height);
        }

        let norm = normalize_items(props.items);
        let mut y = 0.0_f32;
        let mut out = Vec::new();
        for item in &norm {
            match item {
                Item::Header(_) => y += HEADER_HEIGHT,
                Item::Separator => y += SEPARATOR_HEIGHT,
                Item::Option(r) => {
                    let h = r.row_height(props.density);
                    if !r.disabled {
                        let rect = Rect::from_min_size(pos2(0.0, y), vec2(props.width, h));
                        out.push(SelectableMeta {
                            id: r.id,
                            has_submenu: r.has_submenu,
                            top: y,
                            bottom: y + h,
                            screen_rect: rect,
                        });
                    }
                    y += h;
                }
            }
        }
        let content_h = if norm.is_empty() { EMPTY_HEIGHT } else { y };
        let viewport_h = content_h.min(props.max_height).max(0.0);
        (out, viewport_h, content_h)
    }

    /// **Phase 1 — Input (`&mut State`)**.
    ///
    /// Handles scroll wheel/thumb, keyboard roving (`↑`/`↓`/`Home`/`End`/
    /// `Enter`/`Tab`/`ArrowRight`/`ArrowLeft`) with automatic `scroll_into_view`,
    /// pointer click activation, and strict pointer-vs-keyboard arbitration.
    pub fn handle_input(
        state: &mut State,
        props: &Props<'_>,
        layout: Option<&Layout>,
        input: &FrameInput,
    ) -> Output {
        let mut effects = FrameEffects::default();
        let (selectable, viewport_h, content_h) = collect_selectable_meta(props, layout);
        let count = selectable.len();

        // Reconcile highlight against current selectable count.
        if let Some(h) = state.highlighted {
            if h >= count {
                state.highlighted = (count > 0).then_some(count - 1);
            }
        }
        if let Some(h) = state.hovered_row {
            if h >= count {
                state.hovered_row = None;
            }
        }
        if let Some(p) = state.pressed_row {
            if p >= count {
                state.pressed_row = None;
            }
        }

        // Scroll container input first (wheel + thumb drag).
        let scroll_props = scroll::Props::new(viewport_h, content_h);
        let scroll_out = scroll::handle_input(
            &mut state.scroll,
            &scroll_props,
            layout.map(|l| &l.scroll),
            input,
        );
        effects.merge(scroll_out.effects);

        let mut activated = None;
        let mut submenu_requested = None;
        let mut back_requested = false;
        let mut consumed_keyboard = false;
        let mut keyboard_moved = false;

        // 1. Keyboard roving navigation.
        if props.keyboard_active && count > 0 {
            let mut next_highlight: Option<usize> = None;
            for k in &input.keys {
                if k.modifiers.command || k.modifiers.alt || k.modifiers.ctrl {
                    continue;
                }
                match k.key {
                    Key::ArrowDown if k.modifiers.is_none() => {
                        let cur = next_highlight.or(state.highlighted);
                        next_highlight = Some(match cur {
                            Some(i) => (i + 1) % count,
                            None => 0,
                        });
                        keyboard_moved = true;
                        consumed_keyboard = true;
                    }
                    Key::ArrowUp if k.modifiers.is_none() => {
                        let cur = next_highlight.or(state.highlighted);
                        next_highlight = Some(match cur {
                            Some(i) => (i + count - 1) % count,
                            None => count - 1,
                        });
                        keyboard_moved = true;
                        consumed_keyboard = true;
                    }
                    Key::Home if k.modifiers.is_none() => {
                        next_highlight = Some(0);
                        keyboard_moved = true;
                        consumed_keyboard = true;
                    }
                    Key::End if k.modifiers.is_none() => {
                        next_highlight = Some(count - 1);
                        keyboard_moved = true;
                        consumed_keyboard = true;
                    }
                    Key::Enter | Key::Tab if k.modifiers.is_none() && !k.repeat => {
                        if let Some(idx) = next_highlight.or(state.highlighted) {
                            let meta = &selectable[idx];
                            activated = Some(meta.id);
                            if meta.has_submenu {
                                submenu_requested = Some((meta.id, meta.screen_rect));
                            }
                            consumed_keyboard = true;
                        }
                    }
                    Key::ArrowRight if k.modifiers.is_none() && !k.repeat => {
                        if let Some(idx) = next_highlight.or(state.highlighted) {
                            let meta = &selectable[idx];
                            if meta.has_submenu {
                                submenu_requested = Some((meta.id, meta.screen_rect));
                                consumed_keyboard = true;
                            }
                        }
                    }
                    Key::ArrowLeft if k.modifiers.is_none() && !k.repeat => {
                        back_requested = true;
                        consumed_keyboard = true;
                    }
                    _ => {}
                }
            }

            if let Some(next_idx) = next_highlight {
                state.highlighted = Some(next_idx);
                let meta = &selectable[next_idx];
                state.scroll.scroll_into_view(meta.top, meta.bottom, viewport_h, content_h);
                // Anchor pointer position so a stationary cursor never steals highlight back.
                state.last_pointer_pos = input.pointer.pos;
                effects.request_repaint();
            }
            if consumed_keyboard {
                effects.request_repaint();
            }
        } else if props.keyboard_active && input.key_pressed(Key::ArrowLeft) {
            back_requested = true;
            consumed_keyboard = true;
            effects.request_repaint();
        }

        // 2. Pointer hover & click arbitration (skipped while dragging scrollbar).
        if !scroll_out.consumed_pointer {
            let over_idx = layout.zip(input.pointer.pos).and_then(|(lay, pos)| {
                if !lay.rect.contains(pos) {
                    return None;
                }
                let content_pos = lay.scroll.to_content_pos(pos);
                lay.selectable_rows
                    .iter()
                    .enumerate()
                    .find_map(|(sel_idx, &row_idx)| {
                        lay.rows[row_idx].rect.contains(content_pos).then_some(sel_idx)
                    })
            });

            if over_idx.is_some() {
                effects.set_cursor(CursorIcon::PointingHand);
            }

            let pointer_moved = match (input.pointer.pos, state.last_pointer_pos) {
                (Some(pos), Some(prev)) => (pos - prev).length_sq() > POINTER_MOVE_EPS_SQ,
                (Some(_), None) => {
                    input.pointer.delta.length_sq() > POINTER_MOVE_EPS_SQ
                        || state.highlighted.is_none()
                }
                (None, _) => false,
            };

            if !keyboard_moved {
                if pointer_moved {
                    state.last_pointer_pos = input.pointer.pos;
                    if let Some(sel_idx) = over_idx {
                        if state.highlighted != Some(sel_idx) {
                            state.highlighted = Some(sel_idx);
                            effects.request_repaint();
                        }
                    }
                } else if state.last_pointer_pos.is_none() && input.pointer.pos.is_some() {
                    // Record initial resting pointer position without stealing an existing highlight.
                    state.last_pointer_pos = input.pointer.pos;
                }
            }

            let prev_hovered = state.hovered_row;
            state.hovered_row = over_idx;
            if state.hovered_row != prev_hovered {
                effects.request_repaint();
            }

            // Hovering a submenu row after genuine pointer motion requests its submenu.
            if !keyboard_moved && pointer_moved {
                if let Some(sel_idx) = over_idx {
                    let meta = &selectable[sel_idx];
                    if meta.has_submenu {
                        submenu_requested = Some((meta.id, meta.screen_rect));
                    }
                }
            }

            if input.pointer.primary_pressed {
                state.pressed_row = over_idx;
                if let Some(sel_idx) = over_idx {
                    state.highlighted = Some(sel_idx);
                    effects.request_repaint();
                }
            }

            if input.pointer.primary_released {
                if let (Some(pressed), Some(over)) = (state.pressed_row, over_idx) {
                    if pressed == over {
                        let meta = &selectable[over];
                        activated = Some(meta.id);
                        if meta.has_submenu {
                            submenu_requested = Some((meta.id, meta.screen_rect));
                        }
                        effects.request_repaint();
                    }
                }
                state.pressed_row = None;
            } else if !input.pointer.primary_down {
                state.pressed_row = None;
            }
        } else {
            state.pressed_row = None;
        }

        let highlighted_id = state
            .highlighted
            .and_then(|idx| selectable.get(idx))
            .map(|m| m.id);

        Output {
            activated,
            highlighted: highlighted_id,
            submenu_requested,
            back_requested,
            consumed_keyboard,
            effects,
        }
    }

    /// **Phase 2a — Measure at origin `(0, 0)` (`&State`, `&Props`, pure)**.
    pub fn measure(state: &State, props: &Props<'_>, m: &MeasureCtx<'_>) -> Layout {
        layout(state, props, Pos2::ZERO, m)
    }

    /// **Phase 2b — Measure & place at `origin` (`&State`, `&Props`, pure)**.
    pub fn layout(state: &State, props: &Props<'_>, origin: Pos2, m: &MeasureCtx<'_>) -> Layout {
        build_layout(state, props, origin, props.width, props.max_height, m)
    }

    /// **Phase 2b — Place inside an explicit `rect` (`&State`, `&Props`, pure)**.
    pub fn layout_in(state: &State, props: &Props<'_>, rect: Rect, m: &MeasureCtx<'_>) -> Layout {
        build_layout(state, props, rect.min, rect.width(), rect.height(), m)
    }

    fn build_layout(
        state: &State,
        props: &Props<'_>,
        origin: Pos2,
        width: f32,
        max_height: f32,
        m: &MeasureCtx<'_>,
    ) -> Layout {
        let normalized = normalize_items(props.items);
        let has_icon_column = normalized
            .iter()
            .any(|it| matches!(it, Item::Option(r) if r.has_leading_visual()));

        let mut rows = Vec::with_capacity(normalized.len());
        let mut selectable_rows = Vec::new();
        let mut y = origin.y;

        for item in &normalized {
            match item {
                Item::Header(text) => {
                    let rect = Rect::from_min_size(pos2(origin.x, y), vec2(width, HEADER_HEIGHT));
                    let max_w = (width - ROW_PAD_X * 2.0).max(16.0);
                    let sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), text, max_w, 1);
                    let top = sh.metrics.box_top_for_optical_center(rect.center().y + 1.0);
                    rows.push(PlacedRow {
                        rect,
                        kind: PlacedRowKind::Header(sh, pos2(rect.left() + ROW_PAD_X, top)),
                    });
                    y += HEADER_HEIGHT;
                }
                Item::Separator => {
                    let rect =
                        Rect::from_min_size(pos2(origin.x, y), vec2(width, SEPARATOR_HEIGHT));
                    let line_y = rect.center().y.round();
                    rows.push(PlacedRow { rect, kind: PlacedRowKind::Separator(line_y) });
                    y += SEPARATOR_HEIGHT;
                }
                Item::Option(r) => {
                    let h = r.row_height(props.density);
                    let rect = Rect::from_min_size(pos2(origin.x, y), vec2(width, h));
                    let row_idx = rows.len();
                    let selectable_index = if !r.disabled {
                        let idx = selectable_rows.len();
                        selectable_rows.push(row_idx);
                        Some(idx)
                    } else {
                        None
                    };
                    let placed = place_option_row(r, rect, has_icon_column, selectable_index, m);
                    rows.push(PlacedRow { rect, kind: PlacedRowKind::Option(Box::new(placed)) });
                    y += h;
                }
            }
        }

        let (content_height, empty_label) = if normalized.is_empty() {
            let h = EMPTY_HEIGHT.min(max_height).max(24.0);
            let max_w = (width - ROW_PAD_X * 2.0).max(16.0);
            let sh = shape_role(m, TextRole::Body, None, props.empty_label, max_w, 1);
            let lx = origin.x + ((width - sh.width()) * 0.5).max(ROW_PAD_X);
            let ly = sh.metrics.box_top_for_optical_center(origin.y + h * 0.5);
            (h, Some((sh, pos2(lx, ly))))
        } else {
            ((y - origin.y).max(0.0), None)
        };

        let viewport_h = content_height.min(max_height).max(0.0);
        let viewport = Rect::from_min_size(origin, vec2(width, viewport_h));
        let scroll_props = scroll::Props::new(viewport_h, content_height);
        let scroll_lay = scroll::layout(&state.scroll, &scroll_props, viewport);

        Layout {
            rect: viewport,
            content_height,
            has_icon_column,
            scroll: scroll_lay,
            rows,
            selectable_rows,
            empty_label,
        }
    }

    fn place_option_row(
        row: &OptionRow<'_>,
        rect: Rect,
        has_icon_column: bool,
        selectable_index: Option<usize>,
        m: &MeasureCtx<'_>,
    ) -> PlacedOption {
        let cy = rect.center().y;
        let mut left_x = rect.left() + ROW_PAD_X;
        let leading_center = if has_icon_column {
            let c = pos2(left_x + ICON_SLOT_W * 0.5, cy);
            left_x += ICON_SLOT_W + ICON_GAP;
            Some(c)
        } else {
            None
        };

        // Measure trailing elements right-to-left so the primary label never overlaps them.
        let mut right_x = rect.right() - ROW_PAD_X;

        let submenu_center = if row.has_submenu {
            let c = pos2(right_x - 7.0, cy);
            right_x -= 14.0 + Space::S4.pts();
            Some(c)
        } else {
            None
        };

        let info_center = if row.info_hint.is_some() {
            let c = pos2(right_x - 7.0, cy);
            right_x -= 14.0 + Space::S4.pts();
            Some(c)
        } else {
            None
        };

        let trailing_badge = row.trailing_badge.map(|(text, tone)| {
            let bp = badge::Props::new(text, tone);
            let measured = badge::measure(&bp, m);
            let bw = measured.rect.width();
            let bh = measured.rect.height();
            let placed = measured.at(pos2(right_x - bw, cy - bh * 0.5));
            right_x -= bw + TRAILING_GAP;
            (placed, tone)
        });

        let trailing_keycap = row.trailing_keycap.map(|kc| {
            let sc = ShapedShortcut::shape(m, kc);
            let pill_w = (sc.width + KEYCAP_PAD_X * 2.0).ceil();
            let pill_rect =
                Rect::from_min_size(pos2(right_x - pill_w, cy - KEYCAP_H * 0.5), vec2(pill_w, KEYCAP_H));
            let text_left_x = pill_rect.left() + KEYCAP_PAD_X;
            right_x -= pill_w + TRAILING_GAP;
            (sc, pill_rect, text_left_x)
        });

        let trailing_detail = row.trailing_detail.map(|detail| {
            let sh = shape_role(m, TextRole::Caption, None, detail, 140.0, 1);
            let tx = right_x - sh.width();
            let ty = sh.metrics.box_top_for_optical_center(cy);
            right_x -= sh.width() + TRAILING_GAP;
            (sh, pos2(tx, ty))
        });

        let label_max_w = (right_x - left_x).max(24.0);
        let label_cy = if row.subtitle.is_some() {
            rect.top() + (rect.height() - TextRole::Caption.line_height() - SUBTITLE_GAP) * 0.5
        } else {
            cy
        };

        let label = shape_label_with_match(row.label, row.match_range, left_x, label_cy, label_max_w, m);

        let subtitle = row.subtitle.map(|sub| {
            let sh = shape_role(m, TextRole::Caption, None, sub, label_max_w, 1);
            let sub_cy = rect.bottom() - TextRole::Caption.line_height() * 0.5 - Space::Micro.pts();
            let sy = sh.metrics.box_top_for_optical_center(sub_cy);
            (sh, pos2(left_x, sy))
        });

        PlacedOption {
            id: row.id,
            selectable_index,
            icon: row.icon,
            swatch: row.swatch,
            checked: row.checked,
            selected: row.selected,
            has_submenu: row.has_submenu,
            info_hint: row.info_hint.is_some(),
            danger: row.danger,
            disabled: row.disabled,
            leading_center,
            label,
            subtitle,
            trailing_detail,
            trailing_keycap,
            trailing_badge,
            info_center,
            submenu_center,
        }
    }

    fn shape_label_with_match(
        label: &str,
        match_range: Option<(usize, usize)>,
        left_x: f32,
        center_y: f32,
        max_w: f32,
        m: &MeasureCtx<'_>,
    ) -> PlacedLabel {
        if let Some((start, end)) = match_range {
            if start < end
                && end <= label.len()
                && label.is_char_boundary(start)
                && label.is_char_boundary(end)
            {
                let mut x = left_x;
                let mut rem = max_w;

                let prefix = if start > 0 {
                    let sh = shape_role(m, TextRole::Body, Some(Weight::Regular), &label[..start], rem, 1);
                    let y = sh.metrics.box_top_for_optical_center(center_y);
                    let pos = pos2(x, y);
                    x += sh.width();
                    rem = (rem - sh.width()).max(16.0);
                    Some((sh, pos))
                } else {
                    None
                };

                let matched_sh = shape_role(
                    m,
                    TextRole::Body,
                    Some(Weight::Strong),
                    &label[start..end],
                    rem,
                    1,
                );
                let matched_y = matched_sh.metrics.box_top_for_optical_center(center_y);
                let matched_pos = pos2(x, matched_y);
                x += matched_sh.width();
                rem = (rem - matched_sh.width()).max(16.0);

                let suffix = if end < label.len() {
                    let sh = shape_role(m, TextRole::Body, Some(Weight::Regular), &label[end..], rem, 1);
                    let y = sh.metrics.box_top_for_optical_center(center_y);
                    Some((sh, pos2(x, y)))
                } else {
                    None
                };

                return PlacedLabel::Matched(Box::new(MatchedLabel {
                    prefix,
                    matched: (matched_sh, matched_pos),
                    suffix,
                }));
            }
        }

        let sh = shape_role(m, TextRole::Body, Some(Weight::Regular), label, max_w, 1);
        let top = sh.metrics.box_top_for_optical_center(center_y);
        PlacedLabel::Plain(sh, pos2(left_x, top))
    }

    /// **Phase 3 — Paint (`&State`, `&Props`, `&Layout`, pure)**.
    ///
    /// Paints normalized headers, separators, and option rows inside a clipped
    /// [`scroll`] viewport, followed by scroll edge fades and floating OnHover
    /// scrollbar chrome.
    pub fn paint(
        state: &State,
        props: &Props<'_>,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        let hc = cs.contrast == Contrast::High;

        scroll::paint_clipped(&layout.scroll, p, |p| {
            if let Some((sh, pos)) = &layout.empty_label {
                sh.paint_at(p, *pos, Ink::Tertiary.resolve(cs));
                return;
            }

            let visible_top = layout.rect.top() + layout.scroll.offset - 48.0;
            let visible_bottom = layout.rect.bottom() + layout.scroll.offset + 48.0;

            for row in &layout.rows {
                if row.rect.bottom() < visible_top || row.rect.top() > visible_bottom {
                    continue;
                }
                match &row.kind {
                    PlacedRowKind::Header(sh, pos) => {
                        sh.paint_at(p, *pos, Ink::Tertiary.resolve(cs));
                    }
                    PlacedRowKind::Separator(line_y) => {
                        let sep_col = if hc { cs.neutral.border } else { cs.neutral.border_subtle };
                        p.line_segment(
                            [
                                pos2(row.rect.left() + ROW_PAD_X, *line_y),
                                pos2(row.rect.right() - ROW_PAD_X, *line_y),
                            ],
                            Stroke::new(1.0, sep_col),
                        );
                    }
                    PlacedRowKind::Option(opt) => {
                        paint_option_row(state, opt, row.rect, cs, p);
                    }
                }
            }
        });

        let scroll_props = scroll::Props::new(layout.rect.height(), layout.content_height);
        scroll::paint_chrome(
            &state.scroll,
            &scroll_props,
            &layout.scroll,
            SurfaceGround::Elevated,
            cs,
            p,
        );
        let _ = props;
    }

    fn paint_option_row(
        state: &State,
        opt: &PlacedOption,
        rect: Rect,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        let hc = cs.contrast == Contrast::High;
        let is_highlighted =
            !opt.disabled && opt.selectable_index.is_some() && state.highlighted == opt.selectable_index;
        let is_pressed =
            !opt.disabled && opt.selectable_index.is_some() && state.pressed_row == opt.selectable_index;

        let wash_rect = rect.shrink(1.0);
        let wash_r = Radii::control(wash_rect.height());

        if is_pressed {
            let fill = if opt.danger { cs.danger().tint_active } else { cs.neutral.fill_active };
            p.rect_filled(wash_rect, wash_r, fill);
        } else if is_highlighted {
            let fill = if opt.danger { cs.danger().tint_hover } else { cs.neutral.fill_hover };
            p.rect_filled(wash_rect, wash_r, fill);
            if hc {
                let bdr = if opt.danger { cs.danger().border } else { cs.accent().border };
                p.rect_stroke(wash_rect, wash_r, Stroke::new(1.0, bdr), StrokeKind::Inside);
            }
        } else if opt.selected && !opt.disabled {
            p.rect_filled(wash_rect, wash_r, cs.accent().tint_bg);
        }

        let disabled_ink = if hc { cs.neutral.text_muted } else { cs.neutral.mid };
        let label_col = if opt.disabled {
            disabled_ink
        } else if opt.danger {
            Ink::Danger.resolve(cs)
        } else {
            Ink::Primary.resolve(cs)
        };
        let match_col = if opt.disabled {
            disabled_ink
        } else if opt.danger {
            Ink::Danger.resolve(cs)
        } else {
            cs.accent().ink
        };
        let icon_col = if opt.disabled {
            disabled_ink
        } else if opt.danger {
            Ink::Danger.resolve(cs)
        } else if opt.checked || opt.selected {
            cs.accent().ink
        } else {
            Ink::Secondary.resolve(cs)
        };
        let muted_col = if opt.disabled { disabled_ink } else { Ink::Tertiary.resolve(cs) };

        if let Some(center) = opt.leading_center {
            if let Some(swatch) = opt.swatch {
                let fill = if opt.disabled { disabled_ink } else { swatch };
                p.circle_filled(center, 5.0, fill);
                if hc {
                    p.circle_stroke(center, 5.0, Stroke::new(1.0, cs.neutral.border_strong));
                }
            } else if let Some(glyph) = opt.icon {
                paint_icon_centered(p, center, glyph, 16.0, IconVariant::Regular, icon_col);
            } else if opt.checked {
                paint_icon_centered(
                    p,
                    center,
                    phosphor::CHECK,
                    16.0,
                    IconVariant::Regular,
                    icon_col,
                );
            }
        }

        match &opt.label {
            PlacedLabel::Plain(sh, pos) => sh.paint_at(p, *pos, label_col),
            PlacedLabel::Matched(m) => {
                if let Some((sh, pos)) = &m.prefix {
                    sh.paint_at(p, *pos, label_col);
                }
                m.matched.0.paint_at(p, m.matched.1, match_col);
                if let Some((sh, pos)) = &m.suffix {
                    sh.paint_at(p, *pos, label_col);
                }
            }
        }

        if let Some((sh, pos)) = &opt.subtitle {
            sh.paint_at(p, *pos, muted_col);
        }

        if let Some((sh, pos)) = &opt.trailing_detail {
            sh.paint_at(p, *pos, muted_col);
        }

        if let Some((sc, pill_rect, text_left_x)) = &opt.trailing_keycap {
            p.rect_filled(*pill_rect, Radii::CHIP, cs.neutral.fill);
            let bdr = if hc { cs.neutral.border_strong } else { cs.neutral.border_subtle };
            p.rect_stroke(*pill_rect, Radii::CHIP, Stroke::new(1.0, bdr), StrokeKind::Inside);
            sc.paint_at_center_y(
                p,
                *text_left_x,
                pill_rect.center().y,
                if opt.disabled { disabled_ink } else { Ink::Secondary.resolve(cs) },
            );
        }

        if let Some((badge_lay, tone)) = &opt.trailing_badge {
            let dummy_props = badge::Props::new("", *tone);
            badge::paint(&dummy_props, badge_lay, cs, p);
        }

        if let Some(center) = opt.info_center {
            paint_icon_centered(p, center, phosphor::INFO, 14.0, IconVariant::Regular, muted_col);
        }

        if let Some(center) = opt.submenu_center {
            paint_icon_centered(
                p,
                center,
                phosphor::CARET_RIGHT,
                14.0,
                IconVariant::Regular,
                muted_col,
            );
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. Dialog / Sheet
// ─────────────────────────────────────────────────────────────────────────────

/// Modal dialog & touch bottom-sheet built on [`popover`] and Tier 1
/// [`crate::primitives::button`] with split-footer actions
/// (`dialog::{Props, State, Layout, Output}`).
pub mod dialog {
    use egui::{Key, Rect, pos2, vec2};

    use super::{paint_elevated_plate, popover, scrim_color};
    use crate::core::{
        FrameEffects, FrameInput, Insets, MeasureCtx, PaintCtx, Presence, PresenceStyle, Size, pad,
    };
    use crate::primitives::button;
    use crate::tokens::{
        ColorSystem, Ink, Radii, ShapedText, Space, TextRole, Weight, shape_role,
    };

    const DEFAULT_MAX_WIDTH: f32 = 420.0;
    const MIN_DIALOG_WIDTH: f32 = 240.0;
    const SHEET_HANDLE_W: f32 = 36.0;
    const SHEET_HANDLE_H: f32 = 4.0;

    /// Declarative configuration for a modal dialog or bottom sheet (`dialog::Props`).
    #[derive(Clone, Copy, Debug)]
    pub struct Props<'a> {
        pub title: &'a str,
        pub subtitle: Option<&'a str>,
        pub confirm_label: &'a str,
        pub cancel_label: Option<&'a str>,
        pub danger: bool,
        pub max_width: f32,
        /// Touch adaptation anchored to the bottom of `viewport` with a subtle
        /// grab handle indicator.
        pub bottom_sheet: bool,
        pub viewport: Rect,
        pub close_on_scrim: bool,
        pub close_on_escape: bool,
    }

    impl<'a> Props<'a> {
        pub const fn new(title: &'a str, confirm_label: &'a str, viewport: Rect) -> Self {
            Self {
                title,
                subtitle: None,
                confirm_label,
                cancel_label: Some("Cancel"),
                danger: false,
                max_width: DEFAULT_MAX_WIDTH,
                bottom_sheet: false,
                viewport,
                close_on_scrim: true,
                close_on_escape: true,
            }
        }

        pub const fn subtitle(mut self, subtitle: &'a str) -> Self {
            self.subtitle = Some(subtitle);
            self
        }

        pub const fn cancel_label(mut self, label: Option<&'a str>) -> Self {
            self.cancel_label = label;
            self
        }

        pub const fn danger(mut self, danger: bool) -> Self {
            self.danger = danger;
            self
        }

        pub const fn max_width(mut self, max_width: f32) -> Self {
            self.max_width = max_width;
            self
        }

        pub const fn bottom_sheet(mut self, bottom_sheet: bool) -> Self {
            self.bottom_sheet = bottom_sheet;
            self
        }

        pub const fn close_on_scrim(mut self, close: bool) -> Self {
            self.close_on_scrim = close;
            self
        }

        pub const fn close_on_escape(mut self, close: bool) -> Self {
            self.close_on_escape = close;
            self
        }

        fn confirm_button_props(&self) -> button::Props<'a> {
            if self.danger {
                button::Props::primary_danger(self.confirm_label)
            } else {
                button::Props::primary(self.confirm_label)
            }
        }

        fn cancel_button_props(&self) -> Option<button::Props<'a>> {
            self.cancel_label.map(button::Props::ghost)
        }
    }

    /// Retained modal dialog state (`dialog::State`).
    #[derive(Clone, Copy, Debug)]
    pub struct State {
        pub presence: Presence,
        pub confirm_btn: button::State,
        pub cancel_btn: button::State,
        was_open: bool,
    }

    impl Default for State {
        fn default() -> Self {
            Self::new()
        }
    }

    impl State {
        pub const fn new() -> Self {
            Self {
                presence: Presence::new(false, PresenceStyle::FADE_SMOOTH),
                confirm_btn: button::State::new(),
                cancel_btn: button::State::new(),
                was_open: false,
            }
        }

        pub const fn bottom_sheet() -> Self {
            Self {
                presence: Presence::new(false, PresenceStyle::from_bottom(12.0)),
                confirm_btn: button::State::new(),
                cancel_btn: button::State::new(),
                was_open: false,
            }
        }

        pub fn open(&mut self, now: f64) {
            self.presence.set_open(true, now);
        }

        pub fn open_instant(&mut self) {
            self.presence.snap_open(true);
        }

        pub fn close(&mut self, now: f64) {
            self.presence.set_open(false, now);
        }

        pub fn close_instant(&mut self) {
            self.presence.snap_open(false);
        }

        #[inline]
        pub const fn is_open(&self) -> bool {
            self.presence.is_open()
        }

        #[inline]
        pub fn is_visible(&self, now: f64) -> bool {
            self.presence.is_open() || self.presence.pose(now).visible
        }
    }

    /// Output emitted by [`handle_input`].
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Output {
        pub confirmed: bool,
        pub cancelled: bool,
        pub dismissed: bool,
        /// True on the exact frame the dialog transitions open -> closed so
        /// callers restore their previous `FocusTarget`.
        pub restore_focus: bool,
        pub occludes_pointer: bool,
        pub consumed_keyboard: bool,
        pub effects: FrameEffects,
    }

    /// Placed modal dialog geometry produced by [`layout`] / [`layout_with_body`].
    #[derive(Clone)]
    pub struct Layout {
        pub viewport: Rect,
        pub panel_rect: Rect,
        pub handle_rect: Option<Rect>,
        pub title: (ShapedText, Rect, f32),
        pub subtitle: Option<(ShapedText, Rect, f32)>,
        pub body_rect: Rect,
        pub footer_rect: Rect,
        pub cancel_btn: Option<button::Layout>,
        pub confirm_btn: button::Layout,
        pub radius: f32,
    }

    /// **Phase 1 — Input (`&mut State`)**.
    ///
    /// Handles confirm/cancel button clicks, `Enter` confirm, `Esc` / scrim
    /// click dismissal, full modal pointer/keyboard occlusion, and
    /// `restore_focus` signaling.
    pub fn handle_input(
        state: &mut State,
        props: &Props<'_>,
        layout: Option<&Layout>,
        input: &FrameInput,
    ) -> Output {
        let mut effects = FrameEffects::default();
        let open_at_entry = state.is_open();

        if !open_at_entry {
            let restore_focus = state.was_open;
            state.was_open = false;
            if restore_focus {
                effects.request_repaint();
            }
            return Output {
                confirmed: false,
                cancelled: false,
                dismissed: false,
                restore_focus,
                occludes_pointer: false,
                consumed_keyboard: false,
                effects,
            };
        }

        let confirm_props = props.confirm_button_props();
        let confirm_out = button::handle_input(
            &mut state.confirm_btn,
            &confirm_props,
            layout.map(|l| &l.confirm_btn),
            input,
        );
        effects.merge(confirm_out.effects);

        let cancel_clicked = if let Some(cancel_props) = props.cancel_button_props() {
            let cancel_out = button::handle_input(
                &mut state.cancel_btn,
                &cancel_props,
                layout.and_then(|l| l.cancel_btn.as_ref()),
                input,
            );
            effects.merge(cancel_out.effects);
            cancel_out.clicked
        } else {
            false
        };

        let mut confirmed = false;
        let mut cancelled = false;
        let mut dismissed = false;

        if props.close_on_escape && input.key_pressed(Key::Escape) {
            cancelled = true;
            dismissed = true;
            state.close(input.time);
            effects.request_repaint();
        } else if input.key_pressed(Key::Enter) || confirm_out.clicked {
            confirmed = true;
            state.close(input.time);
            effects.request_repaint();
        } else if cancel_clicked {
            cancelled = true;
            dismissed = true;
            state.close(input.time);
            effects.request_repaint();
        } else if props.close_on_scrim && input.pointer.primary_pressed {
            let outside = input
                .pointer
                .pos
                .zip(layout)
                .is_some_and(|(pos, lay)| !lay.panel_rect.contains(pos));
            if outside {
                cancelled = true;
                dismissed = true;
                state.close(input.time);
                effects.request_repaint();
            }
        }

        let restore_focus = (state.was_open || open_at_entry) && !state.is_open();
        state.was_open = state.is_open();

        Output {
            confirmed,
            cancelled,
            dismissed,
            restore_focus,
            occludes_pointer: true,
            consumed_keyboard: true,
            effects,
        }
    }

    /// **Phase 2 — Layout (`&Props`, pure)** with zero custom body height.
    pub fn layout(props: &Props<'_>, m: &MeasureCtx<'_>) -> Layout {
        layout_with_body(props, 0.0, m)
    }

    /// **Phase 2 — Layout (`&Props`, pure)** reserving `body_height` logical
    /// points between the header and the split footer for custom content.
    pub fn layout_with_body(props: &Props<'_>, body_height: f32, m: &MeasureCtx<'_>) -> Layout {
        let padding = Insets::uniform(Space::S24.pts());
        let avail_w = (props.viewport.width() - Space::S32.pts()).max(MIN_DIALOG_WIDTH);
        let panel_w = props.max_width.min(avail_w).max(MIN_DIALOG_WIDTH.min(props.viewport.width()));
        let inner_w = (panel_w - padding.horizontal()).max(48.0);

        let title_sh = shape_role(m, TextRole::Heading, Some(Weight::Strong), props.title, inner_w, 2);
        let sub_sh = props
            .subtitle
            .map(|sub| shape_role(m, TextRole::Body, None, sub, inner_w, 4));

        let confirm_props = props.confirm_button_props();
        let confirm_measured = button::measure(&confirm_props, m);
        let cancel_measured = props
            .cancel_button_props()
            .map(|cp| button::measure(&cp, m));

        let footer_h = confirm_measured
            .rect
            .height()
            .max(cancel_measured.as_ref().map_or(0.0, |c| c.rect.height()));

        let handle_block = if props.bottom_sheet { SHEET_HANDLE_H + Space::S12.pts() } else { 0.0 };
        let sub_block = sub_sh
            .as_ref()
            .map_or(0.0, |s| Space::S8.pts() + s.height());
        let body_block = if body_height > 0.0 { Space::S16.pts() + body_height } else { 0.0 };
        let inner_h =
            handle_block + title_sh.height() + sub_block + body_block + Space::S24.pts() + footer_h;

        let panel_rect = if props.bottom_sheet {
            let panel_h = (inner_h + padding.vertical())
                .min((props.viewport.height() - Space::S16.pts()).max(0.0));
            let x = (props.viewport.center().x - panel_w * 0.5).round();
            let y = (props.viewport.bottom() - panel_h - Space::S8.pts())
                .max(props.viewport.top() + Space::S8.pts())
                .round();
            Rect::from_min_size(pos2(x, y), vec2(panel_w, panel_h))
        } else {
            let pop_props = popover::Props::new(
                popover::Anchor::Center,
                Size::new(inner_w, inner_h),
                props.viewport,
            )
            .padding(padding)
            .scrim(true);
            popover::layout(&pop_props).panel_rect
        };

        let inner = pad(panel_rect, padding);
        let mut y = inner.top();

        let handle_rect = if props.bottom_sheet {
            let hr = Rect::from_center_size(
                pos2(panel_rect.center().x, y + SHEET_HANDLE_H * 0.5),
                vec2(SHEET_HANDLE_W, SHEET_HANDLE_H),
            );
            y += handle_block;
            Some(hr)
        } else {
            None
        };

        let title_rect = Rect::from_min_size(pos2(inner.left(), y), title_sh.size().to_vec2());
        let title_base = title_sh.metrics.baseline_y_from_top(y);
        y += title_sh.height();

        let subtitle = sub_sh.map(|sh| {
            y += Space::S8.pts();
            let r = Rect::from_min_size(pos2(inner.left(), y), sh.size().to_vec2());
            let base = sh.metrics.baseline_y_from_top(y);
            y += sh.height();
            (sh, r, base)
        });

        let body_rect = if body_height > 0.0 {
            y += Space::S16.pts();
            let r = Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), body_height));
            y += body_height;
            r
        } else {
            Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), 0.0))
        };

        let footer_top = (inner.bottom() - footer_h).max(y + Space::S16.pts());
        let footer_rect =
            Rect::from_min_size(pos2(inner.left(), footer_top), vec2(inner.width(), footer_h));

        // Split footer: Cancel ghost on the left, Confirm primary/danger on the right.
        let confirm_x = (footer_rect.right() - confirm_measured.rect.width()).max(footer_rect.left());
        let confirm_y = footer_rect.center().y - confirm_measured.rect.height() * 0.5;
        let confirm_btn = confirm_measured.at(pos2(confirm_x, confirm_y));

        let cancel_btn = cancel_measured.map(|c| {
            let cy = footer_rect.center().y - c.rect.height() * 0.5;
            c.at(pos2(footer_rect.left(), cy))
        });

        Layout {
            viewport: props.viewport,
            panel_rect,
            handle_rect,
            title: (title_sh, title_rect, title_base),
            subtitle,
            body_rect,
            footer_rect,
            cancel_btn,
            confirm_btn,
            radius: Radii::SURFACE,
        }
    }

    /// **Phase 3 — Paint (`&State`, `&Props`, `&Layout`, pure)** with no custom body.
    pub fn paint(
        state: &State,
        props: &Props<'_>,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        paint_with_body(state, props, layout, cs, p, |_| {});
    }

    /// **Phase 3 — Paint (`&State`, `&Props`, `&Layout`, pure)** with an
    /// optional custom body closure drawn into `layout.body_rect`.
    pub fn paint_with_body(
        state: &State,
        props: &Props<'_>,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
        body: impl FnOnce(&mut PaintCtx<'_>),
    ) {
        let pose = p.sample_presence(&state.presence);
        if !pose.visible || pose.alpha <= 0.001 {
            return;
        }

        p.rect_filled(layout.viewport, 0.0, scrim_color(cs.mode).gamma_multiply(pose.alpha));

        p.with_transform(pose.alpha, pose.offset, |p| {
            paint_elevated_plate(p, layout.panel_rect, layout.radius, cs);

            if let Some(hr) = layout.handle_rect {
                p.rect_filled(hr, SHEET_HANDLE_H * 0.5, cs.neutral.border_strong);
            }

            layout.title.0.paint_at(p, layout.title.1.min, Ink::Primary.resolve(cs));
            if let Some((sh, r, _)) = &layout.subtitle {
                sh.paint_at(p, r.min, Ink::Secondary.resolve(cs));
            }

            if layout.body_rect.height() > 0.0 {
                body(p);
            }

            if let (Some(cp), Some(clay)) = (props.cancel_button_props(), &layout.cancel_btn) {
                button::paint(&state.cancel_btn, &cp, clay, cs, p);
            }
            let confirm_props = props.confirm_button_props();
            button::paint(&state.confirm_btn, &confirm_props, &layout.confirm_btn, cs, p);
        });
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 4. Tooltip
// ─────────────────────────────────────────────────────────────────────────────

/// Quiet delayed hover tooltip (`0.45s` dwell via `PaintCtx::invalid_after`,
/// automatic above/below flip, optional muted shortcut badge).
pub mod tooltip {
    use egui::{Key, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};

    use super::popover::VIEWPORT_MARGIN;
    use crate::core::{
        FrameEffects, FrameInput, Insets, MeasureCtx, MotionToken, PaintCtx, Presence,
        PresenceStyle, pad,
    };
    use crate::tokens::{
        ColorSystem, Contrast, Ink, Radii, ShapedShortcut, ShapedText, Space, SurfaceGround,
        TextRole, contact_shadow, shape_role,
    };

    /// Standard hover dwell before revealing a tooltip (`450ms`).
    pub const HOVER_DELAY_SECS: f64 = 0.45;
    /// Gap between tooltip pill and anchor rect (`4pt`).
    pub const ANCHOR_GAP: f32 = Space::S4.pts();
    const PAD_X: f32 = Space::S8.pts();
    const PAD_Y: f32 = Space::S4.pts();
    const SHORTCUT_GAP: f32 = Space::S8.pts();
    const MAX_LABEL_W: f32 = 260.0;

    /// Declarative configuration for a delayed hover tooltip (`tooltip::Props`).
    #[derive(Clone, Copy, Debug)]
    pub struct Props<'a> {
        pub label: &'a str,
        pub shortcut: Option<&'a str>,
        pub anchor: Rect,
        pub viewport: Rect,
        pub prefer_above: bool,
        pub delay_secs: f64,
    }

    impl<'a> Props<'a> {
        pub const fn new(label: &'a str, anchor: Rect, viewport: Rect) -> Self {
            Self {
                label,
                shortcut: None,
                anchor,
                viewport,
                prefer_above: true,
                delay_secs: HOVER_DELAY_SECS,
            }
        }

        pub const fn shortcut(mut self, shortcut: &'a str) -> Self {
            self.shortcut = Some(shortcut);
            self
        }

        pub const fn prefer_above(mut self, prefer_above: bool) -> Self {
            self.prefer_above = prefer_above;
            self
        }

        pub const fn delay_secs(mut self, delay_secs: f64) -> Self {
            self.delay_secs = delay_secs;
            self
        }
    }

    /// Retained hover dwell & fade state (`tooltip::State`).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct State {
        pub hovered_since: Option<f64>,
        pub presence: Presence,
    }

    impl Default for State {
        fn default() -> Self {
            Self::new()
        }
    }

    impl State {
        pub const fn new() -> Self {
            Self { hovered_since: None, presence: Presence::new(false, PresenceStyle::FADE) }
        }

        /// True once hover has lasted at least `delay_secs` at timestamp `now`.
        #[inline]
        pub fn is_showing_at(&self, delay_secs: f64, now: f64) -> bool {
            self.hovered_since.is_some_and(|since| now - since >= delay_secs)
                || self.presence.is_open()
        }

        /// Timestamp when a pending hover dwell finishes (`None` if not waiting).
        #[inline]
        pub fn wake_at(&self, delay_secs: f64, now: f64) -> Option<f64> {
            let since = self.hovered_since?;
            let at = since + delay_secs;
            (now < at).then_some(at)
        }
    }

    /// Output emitted by [`handle_input`].
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Output {
        pub showing: bool,
        pub effects: FrameEffects,
    }

    /// Placed tooltip geometry produced by [`layout`].
    #[derive(Clone)]
    pub struct Layout {
        pub rect: Rect,
        pub placed_above: bool,
        pub label: (ShapedText, Pos2),
        pub shortcut: Option<(ShapedShortcut, f32)>,
        pub radius: f32,
    }

    /// **Phase 1 — Input (`&mut State`)**.
    ///
    /// Tracks hover dwell over `props.anchor`; dismisses immediately on pointer
    /// exit, primary press, or `Escape`.
    pub fn handle_input(state: &mut State, props: &Props<'_>, input: &FrameInput) -> Output {
        let mut effects = FrameEffects::default();
        let over_anchor = input.pointer.pos.is_some_and(|p| props.anchor.contains(p));
        let suppressed = input.pointer.primary_down
            || input.pointer.primary_pressed
            || input.key_pressed(Key::Escape);

        if over_anchor && !suppressed {
            match state.hovered_since {
                None => {
                    state.hovered_since = Some(input.time);
                    effects.request_repaint();
                }
                Some(since) => {
                    if input.time - since >= props.delay_secs && !state.presence.is_open() {
                        state.presence.set_open(true, input.time);
                        effects.request_repaint();
                    }
                }
            }
        } else {
            let was_armed = state.hovered_since.take();
            if let Some(since) = was_armed {
                // If paint revealed the tooltip via timer wake before handle_input saw it,
                // ensure exit starts from visible so fade-out stays smooth.
                if input.time - since >= props.delay_secs && !state.presence.is_open() {
                    state.presence.snap_open(true);
                }
                effects.request_repaint();
            }
            if state.presence.is_open() {
                state.presence.set_open(false, input.time);
                effects.request_repaint();
            }
        }

        let showing = state.is_showing_at(props.delay_secs, input.time);
        Output { showing, effects }
    }

    /// **Phase 2 — Layout (`&Props`, pure)**.
    ///
    /// Flips above/below `props.anchor` based on room in `props.viewport`, then
    /// clamps horizontally inside [`VIEWPORT_MARGIN`].
    pub fn layout(props: &Props<'_>, m: &MeasureCtx<'_>) -> Layout {
        let label_sh = shape_role(m, TextRole::Caption, None, props.label, MAX_LABEL_W, 2);
        let sc_sh = props.shortcut.map(|sc| ShapedShortcut::shape(m, sc));

        let mut inner_w = label_sh.width();
        let mut inner_h = label_sh.height();
        if let Some(sc) = &sc_sh {
            inner_w += SHORTCUT_GAP + sc.width;
            inner_h = inner_h.max(sc.height);
        }

        let box_w = (inner_w + PAD_X * 2.0).ceil();
        let box_h = (inner_h + PAD_Y * 2.0).ceil();

        let bounds = pad(props.viewport, Insets::uniform(VIEWPORT_MARGIN));
        let room_above = (props.anchor.top() - ANCHOR_GAP) - bounds.top();
        let room_below = bounds.bottom() - (props.anchor.bottom() + ANCHOR_GAP);

        let placed_above = if props.prefer_above {
            room_above >= box_h || room_above >= room_below
        } else {
            !(room_below >= box_h || room_below >= room_above)
        };

        let raw_y = if placed_above {
            props.anchor.top() - ANCHOR_GAP - box_h
        } else {
            props.anchor.bottom() + ANCHOR_GAP
        };
        let raw_x = props.anchor.center().x - box_w * 0.5;

        let max_x = (bounds.right() - box_w).max(bounds.left());
        let max_y = (bounds.bottom() - box_h).max(bounds.top());
        let rect = Rect::from_min_size(
            pos2(raw_x.clamp(bounds.left(), max_x).round(), raw_y.clamp(bounds.top(), max_y).round()),
            vec2(box_w, box_h),
        );

        let cy = rect.center().y;
        let label_pos = pos2(
            rect.left() + PAD_X,
            label_sh.metrics.box_top_for_optical_center(cy),
        );
        let shortcut = sc_sh.map(|sc| {
            let sx = rect.left() + PAD_X + label_sh.width() + SHORTCUT_GAP;
            (sc, sx)
        });

        Layout {
            rect,
            placed_above,
            label: (label_sh, label_pos),
            shortcut,
            radius: Radii::CHIP,
        }
    }

    /// **Phase 3 — Paint (`&State`, `&Props`, `&Layout`, pure)**.
    ///
    /// Sleeps cleanly via `PaintCtx::invalid_after` during the `0.45s` dwell
    /// (zero CPU while waiting), then fades in and paints strictly from
    /// [`ColorSystem`] roles.
    pub fn paint(
        state: &State,
        props: &Props<'_>,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        let alpha = if let Some(since) = state.hovered_since {
            let show_at = since + props.delay_secs;
            if p.time < show_at {
                // Idle wait until hover dwell completes — zero CPU while waiting.
                p.invalid_after(show_at);
                return;
            }
            if state.presence.is_open() {
                p.sample_presence(&state.presence).alpha
            } else {
                // Timer woke paint before a new input event arrived: fade in purely from `show_at`.
                let dur = MotionToken::Quick.duration() as f64;
                let elapsed = (p.time - show_at).max(0.0);
                if elapsed < dur {
                    p.needs_next_frame();
                    crate::core::motion::ease_out_quart((elapsed / dur) as f32)
                } else {
                    1.0
                }
            }
        } else {
            let pose = p.sample_presence(&state.presence);
            if !pose.visible {
                return;
            }
            pose.alpha
        };

        if alpha <= 0.001 {
            return;
        }

        p.with_opacity(alpha, |p| {
            p.shadow(layout.rect, layout.radius, contact_shadow(cs.mode));
            p.rect_filled(layout.rect, layout.radius, SurfaceGround::Elevated.fill(cs));
            if cs.contrast == Contrast::High {
                p.rect_stroke(
                    layout.rect,
                    layout.radius,
                    Stroke::new(1.0, cs.neutral.border_strong),
                    StrokeKind::Inside,
                );
            }
            layout.label.0.paint_at(p, layout.label.1, Ink::Primary.resolve(cs));
            if let Some((sc, left_x)) = &layout.shortcut {
                sc.paint_at_center_y(p, *left_x, layout.rect.center().y, Ink::Tertiary.resolve(cs));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use egui::{Key, Modifiers, Rect, pos2, vec2};
    use workspace_rs::style::phosphor;
    use workspace_rs::theme::palette_v2::Mode;

    use super::*;
    use crate::core::{FrameInput, MeasureCtx, PaintCtx, Size};
    use crate::tokens::{ColorSystem, ThemeSeed};

    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        let _ = workspace_rs::register_font_system(&ctx);
        ctx
    }

    // ── Popover tests ────────────────────────────────────────────────────

    #[test]
    fn popover_flips_above_near_bottom_and_flips_below_near_top_and_clamps() {
        let viewport = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let content = Size::new(200.0, 140.0);

        // Anchor near bottom preferring Below -> flips Above.
        let near_bottom = Rect::from_min_size(pos2(100.0, 540.0), vec2(120.0, 32.0));
        let p_bot = popover::Props::new(popover::Anchor::below(near_bottom), content, viewport);
        let lay_bot = popover::layout(&p_bot);
        assert_eq!(lay_bot.resolved_placement, Some(popover::Placement::Above));
        assert!(lay_bot.panel_rect.bottom() <= near_bottom.top());

        // Anchor near top preferring Above -> flips Below.
        let near_top = Rect::from_min_size(pos2(100.0, 20.0), vec2(120.0, 32.0));
        let p_top = popover::Props::new(popover::Anchor::above(near_top), content, viewport);
        let lay_top = popover::layout(&p_top);
        assert_eq!(lay_top.resolved_placement, Some(popover::Placement::Below));
        assert!(lay_top.panel_rect.top() >= near_top.bottom());

        // Anchor near right edge -> clamps horizontally within Space::S8 (8pt) margin.
        let near_right = Rect::from_min_size(pos2(740.0, 200.0), vec2(40.0, 32.0));
        let p_right = popover::Props::new(popover::Anchor::below(near_right), content, viewport);
        let lay_right = popover::layout(&p_right);
        assert!(lay_right.panel_rect.right() <= viewport.right() - popover::VIEWPORT_MARGIN + 0.5);
        assert!(lay_right.panel_rect.left() >= viewport.left() + popover::VIEWPORT_MARGIN - 0.5);

        // Top-weighted command palette sits around 20% from viewport top.
        let p_cmd = popover::Props::new(popover::Anchor::command_palette(), content, viewport);
        let lay_cmd = popover::layout(&p_cmd);
        assert_eq!(lay_cmd.resolved_placement, None);
        assert!((lay_cmd.panel_rect.top() - 120.0).abs() <= 1.0);
    }

    #[test]
    fn popover_escape_and_outside_click_dismiss_and_signal_restore_focus() {
        let viewport = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let anchor = Rect::from_min_size(pos2(100.0, 100.0), vec2(120.0, 32.0));
        let props = popover::Props::new(popover::Anchor::below(anchor), Size::new(200.0, 120.0), viewport);
        let lay = popover::layout(&props);

        // Escape closes and signals restore_focus on that frame only.
        let mut st = popover::State::new();
        st.open(1.0);
        let idle = FrameInput::idle(1.05, 0.016, viewport.size());
        let o0 = popover::handle_input(&mut st, &props, Some(&lay), &idle);
        assert!(!o0.dismissed && !o0.restore_focus && st.is_open());

        let esc = FrameInput::idle(1.1, 0.016, viewport.size()).with_key(Key::Escape, Modifiers::NONE);
        let o1 = popover::handle_input(&mut st, &props, Some(&lay), &esc);
        assert!(o1.dismissed);
        assert!(o1.consumed_keyboard);
        assert!(o1.restore_focus);
        assert!(!st.is_open());

        // Subsequent frame does NOT re-fire restore_focus.
        let o2 = popover::handle_input(&mut st, &props, Some(&lay), &idle);
        assert!(!o2.restore_focus);

        // Inside click keeps popover open; outside click dismisses + restores focus.
        st.open(2.0);
        let click_in = FrameInput::idle(2.05, 0.016, viewport.size())
            .with_primary_down(lay.panel_rect.center(), true);
        let o_in = popover::handle_input(&mut st, &props, Some(&lay), &click_in);
        assert!(!o_in.dismissed && o_in.occludes_pointer && st.is_open());

        let click_out = FrameInput::idle(2.1, 0.016, viewport.size())
            .with_primary_down(pos2(700.0, 500.0), true);
        let o_out = popover::handle_input(&mut st, &props, Some(&lay), &click_out);
        assert!(o_out.dismissed);
        assert!(o_out.restore_focus);
        assert!(!st.is_open());
    }

    #[test]
    fn safe_triangle_tracks_inside_outside_and_expiry() {
        let root = Rect::from_min_size(pos2(100.0, 100.0), vec2(200.0, 200.0));
        let sub = Rect::from_min_size(pos2(304.0, 120.0), vec2(180.0, 160.0));
        let mut tri = popover::SafeTriangle::new();
        tri.arm(pos2(220.0, 140.0), 10.0);

        // Point directly on diagonal corridor toward submenu left edge -> aiming!
        assert!(tri.is_aiming(pos2(270.0, 180.0), root, sub, 10.10));
        // Point far above corridor -> NOT aiming!
        assert!(!tri.is_aiming(pos2(240.0, 105.0), root, sub, 10.10));
        // Point already inside submenu -> NOT aiming (pointer arrived).
        assert!(!tri.is_aiming(pos2(320.0, 180.0), root, sub, 10.10));
        // Expired after SAFE_TRIANGLE_SECS (0.30s) -> NOT aiming!
        assert!(!tri.is_aiming(pos2(270.0, 180.0), root, sub, 10.35));
    }

    // ── Option List tests ────────────────────────────────────────────────

    #[test]
    fn option_list_normalizes_separators_and_auto_collapses_icon_column() {
        use option_list::{Item, OptionRow};

        let items = [
            Item::Separator,
            Item::Separator,
            Item::Option(OptionRow::new(1, "Rename")),
            Item::Separator,
            Item::Separator,
            Item::Option(OptionRow::new(2, "Delete").danger(true)),
            Item::Separator,
        ];
        let norm = option_list::normalize_items(&items);
        assert_eq!(norm.len(), 3);
        assert!(matches!(norm[0], Item::Option(r) if r.id == 1));
        assert!(matches!(norm[1], Item::Separator));
        assert!(matches!(norm[2], Item::Option(r) if r.id == 2));

        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let st = option_list::State::new();

        // No icons/swatches/checks -> icon column collapses.
        let lay_no_icons = option_list::measure(&st, &option_list::Props::new(&items), &m);
        assert!(!lay_no_icons.has_icon_column);

        // Adding a single icon activates the aligned icon column.
        let with_icon = [
            Item::Option(OptionRow::new(1, "Rename").icon(phosphor::CHECK)),
            Item::Option(OptionRow::new(2, "Delete")),
        ];
        let lay_icons = option_list::measure(&st, &option_list::Props::new(&with_icon), &m);
        assert!(lay_icons.has_icon_column);
    }

    #[test]
    fn option_list_keyboard_skips_headers_and_disabled_and_arbitrates_pointer() {
        use option_list::{Item, OptionRow};

        let items = [
            Item::Header("Actions"),
            Item::Option(OptionRow::new(10, "Open")),
            Item::Option(OptionRow::new(20, "Locked").disabled(true)),
            Item::Separator,
            Item::Option(OptionRow::new(30, "Share")),
            Item::Option(OptionRow::new(40, "Move to...").has_submenu(true)),
        ];
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let props = option_list::Props::new(&items).max_height(260.0);
        let mut st = option_list::State::new();
        let lay = option_list::layout(&st, &props, pos2(20.0, 20.0), &m);
        assert_eq!(lay.selectable_rows.len(), 3);

        // Pointer sits on row 0 ("Open").
        let row0_center = lay.selectable_screen_rect(0).unwrap().center();
        let row2_center = lay.selectable_screen_rect(2).unwrap().center();

        let p0 = FrameInput::idle(1.0, 0.016, vec2(800.0, 600.0)).with_pointer(row0_center);
        let o0 = option_list::handle_input(&mut st, &props, Some(&lay), &p0);
        assert_eq!(st.highlighted, Some(0));
        assert_eq!(o0.highlighted, Some(10));

        // ArrowDown skips disabled row 20 and lands on row 30 ("Share"), while mouse stays at row 0.
        let down = FrameInput::idle(1.1, 0.016, vec2(800.0, 600.0))
            .with_pointer(row0_center)
            .with_key(Key::ArrowDown, Modifiers::NONE);
        let o1 = option_list::handle_input(&mut st, &props, Some(&lay), &down);
        assert_eq!(st.highlighted, Some(1));
        assert_eq!(o1.highlighted, Some(30));
        assert!(o1.consumed_keyboard);

        // Stationary mouse on row 0 on the next frame MUST NOT steal highlight back!
        let still = FrameInput::idle(1.2, 0.016, vec2(800.0, 600.0)).with_pointer(row0_center);
        let o2 = option_list::handle_input(&mut st, &props, Some(&lay), &still);
        assert_eq!(st.highlighted, Some(1));
        assert_eq!(o2.highlighted, Some(30));

        // Moving the mouse to row 2 ("Move to...") DOES update highlight and requests submenu.
        let moved = FrameInput::idle(1.3, 0.016, vec2(800.0, 600.0)).with_pointer(row2_center);
        let o3 = option_list::handle_input(&mut st, &props, Some(&lay), &moved);
        assert_eq!(st.highlighted, Some(2));
        assert_eq!(o3.highlighted, Some(40));
        assert_eq!(o3.submenu_requested.map(|(id, _)| id), Some(40));

        // Enter activates the highlighted item.
        let enter = FrameInput::idle(1.4, 0.016, vec2(800.0, 600.0))
            .with_pointer(row2_center)
            .with_key(Key::Enter, Modifiers::NONE);
        let o4 = option_list::handle_input(&mut st, &props, Some(&lay), &enter);
        assert_eq!(o4.activated, Some(40));
    }

    #[test]
    fn option_list_scrolls_into_view_on_keyboard_navigation() {
        use option_list::{Item, OptionRow};

        let items: Vec<Item<'_>> = (0..10)
            .map(|i| Item::Option(OptionRow::new(i, "Item")))
            .collect();
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        // 3 rows visible (3 * 32 = 96pt) out of 10 rows (320pt).
        let props = option_list::Props::new(&items).max_height(96.0);
        let mut st = option_list::State::new();

        // Press End -> jumps to last row (id 9) and scrolls viewport to bottom.
        let lay = option_list::measure(&st, &props, &m);
        let end_key = FrameInput::idle(1.0, 0.016, vec2(800.0, 600.0))
            .with_key(Key::End, Modifiers::NONE);
        let out = option_list::handle_input(&mut st, &props, Some(&lay), &end_key);
        assert_eq!(out.highlighted, Some(9));
        assert_eq!(st.scroll.offset, 320.0 - 96.0);

        // Press Home -> jumps back to row 0 and scrolls viewport back to top.
        let lay2 = option_list::measure(&st, &props, &m);
        let home_key = FrameInput::idle(1.1, 0.016, vec2(800.0, 600.0))
            .with_key(Key::Home, Modifiers::NONE);
        let out2 = option_list::handle_input(&mut st, &props, Some(&lay2), &home_key);
        assert_eq!(out2.highlighted, Some(0));
        assert_eq!(st.scroll.offset, 0.0);
    }

    // ── Dialog tests ─────────────────────────────────────────────────────

    #[test]
    fn dialog_handles_confirm_cancel_and_escape_with_restore_focus() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let viewport = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let props = dialog::Props::new("Delete note?", "Delete", viewport)
            .subtitle("This moves the note to Trash.")
            .danger(true);
        let lay = dialog::layout(&props, &m);

        // Enter confirms and restores focus.
        let mut st = dialog::State::new();
        st.open(1.0);
        let enter = FrameInput::idle(1.1, 0.016, viewport.size())
            .with_key(Key::Enter, Modifiers::NONE);
        let o_ok = dialog::handle_input(&mut st, &props, Some(&lay), &enter);
        assert!(o_ok.confirmed && !o_ok.cancelled && o_ok.restore_focus && !st.is_open());

        // Clicking Cancel cancels & dismisses.
        st.open(2.0);
        let cancel_center = lay.cancel_btn.as_ref().unwrap().rect.center();
        let down = FrameInput::idle(2.05, 0.016, viewport.size())
            .with_primary_down(cancel_center, true);
        let _ = dialog::handle_input(&mut st, &props, Some(&lay), &down);
        let up = FrameInput::idle(2.1, 0.016, viewport.size()).with_primary_release(cancel_center);
        let o_cancel = dialog::handle_input(&mut st, &props, Some(&lay), &up);
        assert!(o_cancel.cancelled && o_cancel.dismissed && o_cancel.restore_focus && !st.is_open());

        // Escape dismisses.
        st.open(3.0);
        let esc = FrameInput::idle(3.1, 0.016, viewport.size())
            .with_key(Key::Escape, Modifiers::NONE);
        let o_esc = dialog::handle_input(&mut st, &props, Some(&lay), &esc);
        assert!(o_esc.dismissed && o_esc.cancelled && o_esc.restore_focus && !st.is_open());
    }

    // ── Tooltip tests ────────────────────────────────────────────────────

    #[test]
    fn tooltip_delays_045s_and_schedules_zero_cpu_wake() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let viewport = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let anchor = Rect::from_min_size(pos2(200.0, 200.0), vec2(32.0, 32.0));
        let props = tooltip::Props::new("Toggle sidebar", anchor, viewport).shortcut("⌘\\");
        let lay = tooltip::layout(&props, &m);
        assert!(lay.placed_above);

        let mut st = tooltip::State::new();
        // Start hovering at t = 1.0 -> not showing yet.
        let hover_start = FrameInput::idle(1.0, 0.016, viewport.size()).with_pointer(anchor.center());
        let o1 = tooltip::handle_input(&mut st, &props, &hover_start);
        assert!(!o1.showing);
        assert_eq!(st.wake_at(props.delay_secs, 1.0), Some(1.45));

        // Paint during dwell schedules invalid_after(1.45) and draws zero shapes!
        let cs = ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Light);
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("tip_test")));
        let mut p = PaintCtx::new(painter.clone(), 1.1);
        tooltip::paint(&st, &props, &lay, &cs, &mut p);
        assert_eq!(p.stats.total(), 0);
        assert_eq!(p.valid_until, Some(1.45));

        // At t = 1.46 (>= 1.45) -> tooltip shows!
        let hover_ready = FrameInput::idle(1.46, 0.016, viewport.size()).with_pointer(anchor.center());
        let o2 = tooltip::handle_input(&mut st, &props, &hover_ready);
        assert!(o2.showing);
        assert!(st.presence.is_open());

        // Leaving anchor closes tooltip.
        let leave = FrameInput::idle(1.6, 0.016, viewport.size()).with_pointer(pos2(10.0, 10.0));
        let o3 = tooltip::handle_input(&mut st, &props, &leave);
        assert!(!o3.showing);
        assert!(!st.presence.is_open());

        // Anchor near top of viewport flips tooltip below.
        let top_anchor = Rect::from_min_size(pos2(200.0, 6.0), vec2(32.0, 24.0));
        let p_flip = tooltip::Props::new("Back", top_anchor, viewport);
        let lay_flip = tooltip::layout(&p_flip, &m);
        assert!(!lay_flip.placed_above);
        assert!(lay_flip.rect.top() >= top_anchor.bottom());
    }

    #[test]
    fn popover_caret_flips_and_page_slide_cross_slides_and_stabilizes_width() {
        let viewport = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let caret_low = Rect::from_min_size(pos2(720.0, 540.0), vec2(2.0, 20.0));
        let p = popover::Props::new(popover::Anchor::Caret(caret_low), Size::new(220.0, 140.0), viewport);
        let lay = popover::layout(&p);
        assert_eq!(lay.resolved_placement, Some(popover::Placement::Above));
        assert!(lay.panel_rect.bottom() <= caret_low.top());
        assert!(lay.panel_rect.right() <= viewport.right() - popover::VIEWPORT_MARGIN + 0.5);

        let mut slide = popover::PageSlide::new(0);
        assert_eq!(slide.stabilize_width(180.0), 180.0);
        assert_eq!(slide.stabilize_width(140.0), 180.0);
        assert!(slide.set_page(1, 120.0, 200.0, 1.0));
        assert!(slide.slide_x.sample(1.0) > 0.0);
        assert_eq!(slide.slide_x.sample(2.0), 0.0);
        assert_eq!(slide.height.sample(2.0), 200.0);
        assert!(slide.set_page(0, 200.0, 120.0, 3.0));
        assert!(slide.slide_x.sample(3.0) < 0.0);
    }

    #[test]
    fn option_list_match_range_click_and_dialog_bottom_sheet_scrim() {
        use option_list::{Density, Item, OptionRow};

        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let items = [
            Item::Option(
                OptionRow::new(7, "Toggle Sidebar")
                    .subtitle("Show or hide vault tree")
                    .trailing_keycap("⌘\\")
                    .trailing_badge("View", crate::primitives::status::Tone::Neutral)
                    .match_range(7, 14),
            ),
        ];
        let props = option_list::Props::new(&items).density(Density::Compact);
        let mut st = option_list::State::new();
        let lay = option_list::layout(&st, &props, pos2(10.0, 10.0), &m);
        assert!(matches!(
            &lay.rows[0].kind,
            option_list::PlacedRowKind::Option(o) if matches!(o.label, option_list::PlacedLabel::Matched(_))
        ));

        // Pointer click activates row 7.
        let center = lay.selectable_screen_rect(0).unwrap().center();
        let down = FrameInput::idle(1.0, 0.016, vec2(800.0, 600.0)).with_primary_down(center, true);
        let _ = option_list::handle_input(&mut st, &props, Some(&lay), &down);
        let up = FrameInput::idle(1.05, 0.016, vec2(800.0, 600.0)).with_primary_release(center);
        let out = option_list::handle_input(&mut st, &props, Some(&lay), &up);
        assert_eq!(out.activated, Some(7));

        // Bottom-sheet dialog anchors near bottom and dismisses on scrim click.
        let viewport = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 800.0));
        let d_props = dialog::Props::new("Archive folder", "Archive", viewport).bottom_sheet(true);
        let d_lay = dialog::layout(&d_props, &m);
        assert!(d_lay.handle_rect.is_some());
        assert!(d_lay.panel_rect.bottom() >= viewport.bottom() - 16.0);

        let mut d_st = dialog::State::bottom_sheet();
        d_st.open(1.0);
        let scrim_click = FrameInput::idle(1.1, 0.016, viewport.size())
            .with_primary_down(pos2(200.0, 40.0), true);
        let d_out = dialog::handle_input(&mut d_st, &d_props, Some(&d_lay), &scrim_click);
        assert!(d_out.dismissed && d_out.cancelled && d_out.restore_focus && !d_st.is_open());
    }
}
