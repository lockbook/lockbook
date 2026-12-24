//! Switch, RaisedThumb segmented control, discrete step slider, semantic chips, and rebindable keycaps.
//!
//! # Goals & Challenges
//!
//! Settings panes, toolbars, filter bars, and agent model menus all edit compact
//! discrete values—on/off switches, view-mode tabs, reasoning-effort steps,
//! removable tag pills, and keyboard shortcut bindings. Each control needs
//! immediate spring feedback, full keyboard stepping, and clear boundaries in
//! both Standard and High Contrast.
//!
//! # Alternatives Considered
//!
//! Wrapping generic framework sliders and toggle widgets splits styling across
//! ad-hoc color overrides and breaks our strict input/layout/paint split.
//!
//! Authoring five focused submodules—switch, segmented, slider, chip, and
//! keycap—keeps every value editor on shared Interact springs, Focus Halo, and
//! pre-baked ColorSystem roles.
//!
//! # Approach
//!
//! Switch pairs a 36×20pt pill track with a spring-animated thumb that subtly
//! stretches on press. Segmented places a raised elevated thumb sliding across
//! equal or natural-width tabs. Slider snaps across discrete labeled steps with
//! a live value readout and an optional inline toggle action (like Reasoning
//! Effort + Ultrafast). Chips separate body selection from dismiss clicks, and
//! Keycap supports both static display and a pulsing capture state for
//! rebinding.
//!
//! # Implementation
//!
//! Every submodule exposes unqualified Props, State, Layout, and Output plus
//! handle_input_focused, measure/layout/layout_in, and paint. Closed-form
//! AnimChannel springs animate thumbs without busy-looping when settled.
//!
//! ```ignore
//! let props = slider::Props::new("Reasoning effort", &["Low", "Medium", "High", "Max"])
//!     .selected(effort)
//!     .action(phosphor::LIGHTNING, "Ultrafast", ultrafast);
//! let out = slider::handle_input(&mut sl, &props, lay.as_ref(), input);
//! slider::paint(&sl, &props, &lay, cs, p);
//! ```

/// Animated pill toggle switch (`36×20pt` track, `16pt` thumb).
pub mod switch {
    use egui::{Color32, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
    use workspace_rs::theme::palette_v2::Mode;

    use crate::core::{
        AnimChannel, FrameEffects, FrameInput, MeasureCtx, MotionToken, PaintCtx, Size as BoxSize,
        is_activate_key,
    };
    use crate::primitives::interact::Interact;
    use crate::tokens::{
        ColorSystem, Contrast, Radii, ShapedText, Space, TextRole, lerp_color, paint_focus_halo,
        shape_role, tactile_shadow,
    };

    pub const TRACK_W: f32 = 36.0;
    pub const TRACK_H: f32 = 20.0;
    pub const THUMB_SIZE: f32 = 16.0;
    pub const THUMB_INSET: f32 = 2.0;
    pub const LABEL_GAP: f32 = Space::S8.pts();
    pub const ROW_HEIGHT: f32 = Space::S24.pts();

    #[derive(Clone, Copy, Debug)]
    pub struct Props<'a> {
        pub on: bool,
        pub label: Option<&'a str>,
        pub disabled: bool,
        pub text_role: TextRole,
    }

    impl<'a> Props<'a> {
        pub const fn new(on: bool) -> Self {
            Self { on, label: None, disabled: false, text_role: TextRole::Body }
        }

        pub const fn label(mut self, label: &'a str) -> Self {
            self.label = Some(label);
            self
        }

        pub const fn disabled(mut self, disabled: bool) -> Self {
            self.disabled = disabled;
            self
        }

        pub const fn text_role(mut self, role: TextRole) -> Self {
            self.text_role = role;
            self
        }
    }

    #[derive(Clone, Copy, Debug, Default)]
    pub struct State {
        pub interact: Interact,
        pub thumb_anim: AnimChannel,
        last_on: Option<bool>,
        show_focus_ring: bool,
    }

    impl State {
        pub const fn new() -> Self {
            Self {
                interact: Interact::new(),
                thumb_anim: AnimChannel::settled(0.0),
                last_on: None,
                show_focus_ring: false,
            }
        }

        pub const fn settled(on: bool) -> Self {
            Self {
                interact: Interact::new(),
                thumb_anim: AnimChannel::settled(if on { 1.0 } else { 0.0 }),
                last_on: Some(on),
                show_focus_ring: false,
            }
        }

        pub const fn preview(on: bool, hover: f32, press: f32, show_focus_ring: bool) -> Self {
            Self {
                interact: Interact::preview(hover, press),
                thumb_anim: AnimChannel::settled(if on { 1.0 } else { 0.0 }),
                last_on: Some(on),
                show_focus_ring,
            }
        }

        fn sync(&mut self, on: bool, now: f64) -> bool {
            let target = if on { 1.0 } else { 0.0 };
            match self.last_on {
                None => {
                    self.last_on = Some(on);
                    self.thumb_anim.snap(target);
                    false
                }
                Some(prev) if prev == on => false,
                Some(_) => {
                    self.last_on = Some(on);
                    self.thumb_anim.set_target(target, now, MotionToken::Quick);
                    true
                }
            }
        }
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Output {
        pub toggled: bool,
        pub next_on: bool,
        pub pressed_down: bool,
        pub hovered: bool,
        pub effects: FrameEffects,
    }

    #[derive(Clone)]
    pub struct Layout {
        pub rect: Rect,
        pub track_rect: Rect,
        pub label: Option<(ShapedText, Rect, f32)>,
    }

    impl Layout {
        #[inline]
        pub fn size(&self) -> BoxSize {
            BoxSize::new(self.rect.width(), self.rect.height())
        }

        pub fn at(mut self, origin: Pos2) -> Self {
            let delta = origin - self.rect.min;
            self.rect = self.rect.translate(delta);
            self.track_rect = self.track_rect.translate(delta);
            if let Some((_, r, base)) = &mut self.label {
                *r = r.translate(delta);
                *base += delta.y;
            }
            self
        }
    }

    pub fn handle_input(
        state: &mut State,
        props: &Props<'_>,
        layout: Option<&Layout>,
        input: &FrameInput,
    ) -> Output {
        handle_input_focused(state, props, layout, false, false, input)
    }

    pub fn handle_input_focused(
        state: &mut State,
        props: &Props<'_>,
        layout: Option<&Layout>,
        focused: bool,
        keyboard_activate: bool,
        input: &FrameInput,
    ) -> Output {
        let interactive = !props.disabled;
        let hit_rect = layout.map(|l| l.rect);
        let res = state.interact.handle_input(hit_rect, interactive, focused, input);
        let mut effects = res.effects;

        if state.sync(props.on, input.time) {
            effects.request_repaint();
        }

        if state.show_focus_ring != res.show_focus_ring {
            state.show_focus_ring = res.show_focus_ring;
            effects.request_repaint();
        }

        let key_toggle = focused && (keyboard_activate || is_activate_key(input));
        let toggled = interactive && (res.clicked || key_toggle);
        let next_on = if toggled { !props.on } else { props.on };
        if toggled {
            state.last_on = Some(next_on);
            state.thumb_anim.set_target(
                if next_on { 1.0 } else { 0.0 },
                input.time,
                MotionToken::Quick,
            );
            effects.request_repaint();
        }

        Output {
            toggled,
            next_on,
            pressed_down: res.pressed_down,
            hovered: res.hovered,
            effects,
        }
    }

    pub fn measure(props: &Props<'_>, m: &MeasureCtx<'_>) -> Layout {
        build_layout(props, Pos2::ZERO, None, m)
    }

    pub fn layout(props: &Props<'_>, origin: Pos2, m: &MeasureCtx<'_>) -> Layout {
        build_layout(props, origin, None, m)
    }

    pub fn layout_in(props: &Props<'_>, rect: Rect, m: &MeasureCtx<'_>) -> Layout {
        build_layout(props, rect.min, Some(BoxSize::new(rect.width(), rect.height())), m)
    }

    fn build_layout(
        props: &Props<'_>,
        origin: Pos2,
        exact: Option<BoxSize>,
        m: &MeasureCtx<'_>,
    ) -> Layout {
        let label_shaped = props.label.map(|txt| {
            let max_w = exact
                .map_or(320.0, |s| (s.w - TRACK_W - LABEL_GAP).max(16.0));
            shape_role(m, props.text_role, None, txt, max_w, 1)
        });

        let natural_w = match &label_shaped {
            Some(sh) => (TRACK_W + LABEL_GAP + sh.width()).ceil(),
            None => TRACK_W,
        };
        let natural_h = match &label_shaped {
            Some(sh) => ROW_HEIGHT.max(sh.height().ceil()),
            None => ROW_HEIGHT,
        };
        let final_w = exact.map_or(natural_w, |s| s.w.max(TRACK_W));
        let final_h = exact.map_or(natural_h, |s| s.h.max(TRACK_H));
        let rect = Rect::from_min_size(origin, vec2(final_w, final_h));
        let cy = rect.center().y;
        let track_x = if label_shaped.is_some() {
            rect.left()
        } else {
            (rect.center().x - TRACK_W * 0.5).round()
        };
        let track_y = (cy - TRACK_H * 0.5).round();
        let track_rect = Rect::from_min_size(pos2(track_x, track_y), vec2(TRACK_W, TRACK_H));

        let label = label_shaped.map(|sh| {
            let x = track_rect.right() + LABEL_GAP;
            let top = sh.metrics.box_top_for_optical_center(cy);
            let base = sh.metrics.baseline_y_from_top(top);
            let r = Rect::from_min_size(pos2(x, top), sh.size().to_vec2());
            (sh, r, base)
        });

        Layout { rect, track_rect, label }
    }

    pub fn paint(
        state: &State,
        props: &Props<'_>,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        let t = p.sample(&state.thumb_anim).clamp(0.0, 1.0);
        let hover_e = p.sample(state.interact.hover_channel());
        let press_e = p.sample(state.interact.press_channel());
        let hc = cs.contrast == Contrast::High;
        let acc = cs.accent();

        let track_r = Radii::pill(TRACK_H);
        let (track_fill, track_border, thumb_fill, label_ink) = if props.disabled {
            let muted = if hc { cs.neutral.text_muted } else { cs.neutral.mid };
            (
                lerp_color(cs.neutral.fill, cs.neutral.fill_active, t),
                hc.then_some(cs.neutral.border_subtle),
                muted,
                muted,
            )
        } else {
            let off_track = lerp_color(cs.neutral.fill_active, cs.neutral.border, hover_e * 0.6);
            let on_track =
                lerp_color(lerp_color(acc.solid, acc.solid_hover, hover_e), acc.solid_active, press_e);
            let off_thumb = match cs.mode {
                Mode::Light => cs.neutral.canvas,
                Mode::Dark => cs.neutral.text_primary,
            };
            let track_fill = lerp_color(off_track, on_track, t);
            let track_border =
                hc.then(|| lerp_color(cs.neutral.border_strong, acc.border_strong, t));
            let thumb_fill = lerp_color(off_thumb, acc.on_solid, t);
            (track_fill, track_border, thumb_fill, cs.neutral.text_primary)
        };

        p.rect_filled(layout.track_rect, track_r, track_fill);
        if let Some(bdr) = track_border {
            p.rect_stroke(layout.track_rect, track_r, Stroke::new(1.0, bdr), StrokeKind::Inside);
        }

        // Thumb slides smoothly across the track with subtle tactile press elongation.
        let stretch = if props.disabled { 0.0 } else { press_e * 2.5 };
        let thumb_w = THUMB_SIZE + stretch;
        let travel = (TRACK_W - THUMB_INSET * 2.0 - thumb_w).max(0.0);
        let thumb_x = layout.track_rect.left() + THUMB_INSET + travel * t;
        let thumb_y = layout.track_rect.center().y - THUMB_SIZE * 0.5;
        let thumb_rect = Rect::from_min_size(pos2(thumb_x, thumb_y), vec2(thumb_w, THUMB_SIZE));
        let thumb_r = Radii::pill(THUMB_SIZE);

        if !props.disabled {
            p.shadow(thumb_rect, thumb_r, tactile_shadow(cs.mode, press_e));
        }
        p.rect_filled(thumb_rect, thumb_r, thumb_fill);
        if hc && !props.disabled {
            let stroke_col = if cs.mode == Mode::Light {
                cs.neutral.border
            } else {
                Color32::TRANSPARENT
            };
            p.rect_stroke(thumb_rect, thumb_r, Stroke::new(1.0, stroke_col), StrokeKind::Inside);
        }

        if state.show_focus_ring {
            paint_focus_halo(p, layout.track_rect, track_r, cs);
        }

        if let Some((sh, lr, _)) = &layout.label {
            sh.paint_at(p, lr.min, label_ink);
        }
    }
}

/// `RaisedThumb` segmented control with animated sliding thumb.
pub mod segmented {
    use egui::{Pos2, Rect, Stroke, StrokeKind, pos2, vec2};

    use crate::core::{
        AnimChannel, FocusAxis, FocusDir, FrameEffects, FrameInput, MeasureCtx, MotionToken,
        PaintCtx, Size as BoxSize, arrow_direction,
    };
    use crate::primitives::interact::Interact;
    use crate::tokens::{
        ColorSystem, Contrast, IconVariant, Radii, ShapedText, Space, SurfaceGround, TextRole,
        Weight, lerp_color, measure_icon, paint_focus_halo, paint_icon_centered, shape_role,
        tactile_shadow,
    };

    pub const HEIGHT_DEFAULT: f32 = 34.0;
    pub const HEIGHT_COMPACT: f32 = 30.0;
    pub const TRACK_INSET: f32 = 3.0;
    const ICON_SIZE: f32 = 14.0;

    #[derive(Clone, Copy, Debug)]
    pub struct Props<'a> {
        pub items: &'a [&'a str],
        pub icons: Option<&'a [Option<&'static str>]>,
        pub selected: usize,
        pub compact: bool,
        pub disabled: bool,
    }

    impl<'a> Props<'a> {
        pub const fn new(items: &'a [&'a str]) -> Self {
            Self { items, icons: None, selected: 0, compact: false, disabled: false }
        }

        pub const fn icons(mut self, icons: &'a [Option<&'static str>]) -> Self {
            self.icons = Some(icons);
            self
        }

        pub const fn selected(mut self, selected: usize) -> Self {
            self.selected = selected;
            self
        }

        pub const fn compact(mut self, compact: bool) -> Self {
            self.compact = compact;
            self
        }

        pub const fn disabled(mut self, disabled: bool) -> Self {
            self.disabled = disabled;
            self
        }

        #[inline]
        pub const fn height(&self) -> f32 {
            if self.compact { HEIGHT_COMPACT } else { HEIGHT_DEFAULT }
        }

        #[inline]
        fn icon_at(&self, idx: usize) -> Option<&'static str> {
            self.icons.and_then(|arr| arr.get(idx).copied().flatten())
        }
    }

    #[derive(Clone, Debug, Default)]
    pub struct State {
        pub items: Vec<Interact>,
        pub thumb_anim: AnimChannel,
        last_selected: Option<usize>,
        show_focus_ring: bool,
    }

    impl State {
        pub const fn new() -> Self {
            Self {
                items: Vec::new(),
                thumb_anim: AnimChannel::settled(0.0),
                last_selected: None,
                show_focus_ring: false,
            }
        }

        pub const fn settled(selected: usize) -> Self {
            Self {
                items: Vec::new(),
                thumb_anim: AnimChannel::settled(selected as f32),
                last_selected: Some(selected),
                show_focus_ring: false,
            }
        }

        fn sync(&mut self, selected: usize, count: usize, now: f64) -> bool {
            let clamped = if count == 0 { 0 } else { selected.min(count - 1) };
            match self.last_selected {
                None => {
                    self.last_selected = Some(clamped);
                    self.thumb_anim.snap(clamped as f32);
                    false
                }
                Some(prev) if prev == clamped => false,
                Some(_) => {
                    self.last_selected = Some(clamped);
                    self.thumb_anim.set_target(clamped as f32, now, MotionToken::Smooth);
                    true
                }
            }
        }
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Output {
        pub changed: bool,
        pub selected: usize,
        pub pressed_down: bool,
        pub effects: FrameEffects,
    }

    #[derive(Clone)]
    pub struct SegmentLayout {
        pub rect: Rect,
        pub icon_center: Option<Pos2>,
        pub label: (ShapedText, Rect, f32),
    }

    #[derive(Clone)]
    pub struct Layout {
        pub rect: Rect,
        pub track_radius: f32,
        pub thumb_radius: f32,
        pub segments: Vec<SegmentLayout>,
    }

    impl Layout {
        #[inline]
        pub fn size(&self) -> BoxSize {
            BoxSize::new(self.rect.width(), self.rect.height())
        }

        pub fn at(mut self, origin: Pos2) -> Self {
            let delta = origin - self.rect.min;
            self.rect = self.rect.translate(delta);
            for seg in &mut self.segments {
                seg.rect = seg.rect.translate(delta);
                if let Some(c) = &mut seg.icon_center {
                    *c += delta;
                }
                seg.label.1 = seg.label.1.translate(delta);
                seg.label.2 += delta.y;
            }
            self
        }
    }

    pub fn handle_input(
        state: &mut State,
        props: &Props<'_>,
        layout: Option<&Layout>,
        input: &FrameInput,
    ) -> Output {
        handle_input_focused(state, props, layout, false, input)
    }

    pub fn handle_input_focused(
        state: &mut State,
        props: &Props<'_>,
        layout: Option<&Layout>,
        focused: bool,
        input: &FrameInput,
    ) -> Output {
        let n = props.items.len();
        if n == 0 {
            return Output::default();
        }
        if state.items.len() != n {
            state.items.resize(n, Interact::new());
        }

        let current = props.selected.min(n - 1);
        let mut next = current;
        let mut changed = false;
        let mut pressed_down = false;
        let mut effects = FrameEffects::default();

        if state.sync(current, n, input.time) {
            effects.request_repaint();
        }

        let interactive = !props.disabled;
        let show_ring = interactive && focused && input.keyboard_focus_visible;
        if state.show_focus_ring != show_ring {
            state.show_focus_ring = show_ring;
            effects.request_repaint();
        }

        for (i, item_state) in state.items.iter_mut().enumerate() {
            let seg_rect = layout.and_then(|l| l.segments.get(i)).map(|s| s.rect);
            let res = item_state.handle_input(seg_rect, interactive, focused && i == current, input);
            effects.merge(res.effects);
            pressed_down |= res.pressed_down;
            if res.clicked && i != current {
                next = i;
                changed = true;
            }
        }

        if interactive && focused {
            if let Some(dir) = arrow_direction(input, FocusAxis::Horizontal) {
                let candidate = match dir {
                    FocusDir::Prev => current.saturating_sub(1),
                    FocusDir::Next => (current + 1).min(n - 1),
                };
                if candidate != current {
                    next = candidate;
                    changed = true;
                }
            }
        }

        if changed {
            state.last_selected = Some(next);
            state.thumb_anim.set_target(next as f32, input.time, MotionToken::Smooth);
            effects.request_repaint();
        }

        Output { changed, selected: next, pressed_down, effects }
    }

    pub fn measure(props: &Props<'_>, m: &MeasureCtx<'_>) -> Layout {
        build_layout(props, Pos2::ZERO, None, m)
    }

    pub fn layout(props: &Props<'_>, origin: Pos2, m: &MeasureCtx<'_>) -> Layout {
        build_layout(props, origin, None, m)
    }

    pub fn layout_in(props: &Props<'_>, rect: Rect, m: &MeasureCtx<'_>) -> Layout {
        build_layout(props, rect.min, Some(BoxSize::new(rect.width(), rect.height())), m)
    }

    fn build_layout(
        props: &Props<'_>,
        origin: Pos2,
        exact: Option<BoxSize>,
        m: &MeasureCtx<'_>,
    ) -> Layout {
        let h = exact.map_or(props.height(), |s| s.h).max(22.0);
        let track_radius = Radii::control(h);
        let thumb_radius = Radii::inner(track_radius, TRACK_INSET);
        let inner_h = (h - TRACK_INSET * 2.0).max(16.0);
        let pad_x = if props.compact { Space::S8.pts() } else { Space::S12.pts() };
        let icon_gap = Space::S4.pts();

        let n = props.items.len();
        if n == 0 {
            return Layout {
                rect: Rect::from_min_size(origin, vec2(exact.map_or(0.0, |s| s.w), h)),
                track_radius,
                thumb_radius,
                segments: Vec::new(),
            };
        }

        let mut measured: Vec<(ShapedText, Option<f32>, f32)> = Vec::with_capacity(n);
        for (i, &label) in props.items.iter().enumerate() {
            let weight = if i == props.selected { Weight::Strong } else { Weight::Regular };
            let sh = shape_role(m, TextRole::Body, Some(weight), label, 200.0, 1);
            let iw = props
                .icon_at(i)
                .map(|g| measure_icon(m, g, ICON_SIZE, IconVariant::Regular));
            let content_w = sh.width() + iw.map_or(0.0, |w| w + icon_gap);
            let seg_w = (pad_x * 2.0 + content_w).ceil().max(inner_h);
            measured.push((sh, iw, seg_w));
        }

        let natural_inner_w: f32 = measured.iter().map(|(_, _, w)| *w).sum();
        let natural_w = natural_inner_w + TRACK_INSET * 2.0;
        let final_w = exact.map_or(natural_w, |s| s.w.max(TRACK_INSET * 2.0));
        let inner_w = (final_w - TRACK_INSET * 2.0).max(0.0);

        // When stretched via `layout_in`, distribute equal widths; otherwise use natural widths.
        let equal_w = exact.is_some();
        let seg_eq_w = if n > 0 { inner_w / n as f32 } else { 0.0 };

        let rect = Rect::from_min_size(origin, vec2(final_w, h));
        let cy = rect.center().y;
        let top_y = origin.y + TRACK_INSET;

        let mut x = origin.x + TRACK_INSET;
        let mut segments = Vec::with_capacity(n);
        for (sh, iw, nat_w) in measured {
            let sw = if equal_w { seg_eq_w } else { nat_w };
            let seg_rect = Rect::from_min_size(pos2(x, top_y), vec2(sw, inner_h));
            let content_w = sh.width() + iw.map_or(0.0, |w| w + icon_gap);
            let mut cx = seg_rect.center().x - content_w * 0.5;
            let icon_center = iw.map(|w| {
                let c = pos2(cx + w * 0.5, cy);
                cx += w + icon_gap;
                c
            });
            let top = sh.metrics.box_top_for_optical_center(cy);
            let base = sh.metrics.baseline_y_from_top(top);
            let label_rect = Rect::from_min_size(pos2(cx, top), sh.size().to_vec2());
            segments.push(SegmentLayout { rect: seg_rect, icon_center, label: (sh, label_rect, base) });
            x += sw;
        }

        Layout { rect, track_radius, thumb_radius, segments }
    }

    pub fn paint(
        state: &State,
        props: &Props<'_>,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        let hc = cs.contrast == Contrast::High;
        let track_fill = cs.neutral.subtle;
        p.rect_filled(layout.rect, layout.track_radius, track_fill);
        if hc {
            let bdr = if props.disabled { cs.neutral.border_subtle } else { cs.neutral.border_strong };
            p.rect_stroke(layout.rect, layout.track_radius, Stroke::new(1.0, bdr), StrokeKind::Inside);
        }

        let n = layout.segments.len();
        let pos_f = if n > 0 {
            p.sample(&state.thumb_anim).clamp(0.0, (n - 1) as f32)
        } else {
            0.0
        };
        if n > 0 {
            let lo = (pos_f.floor() as usize).min(n - 1);
            let hi = (pos_f.ceil() as usize).min(n - 1);
            let frac = (pos_f - lo as f32).clamp(0.0, 1.0);
            let r_lo = layout.segments[lo].rect;
            let r_hi = layout.segments[hi].rect;
            let thumb_rect = Rect::from_min_max(
                pos2(
                    r_lo.min.x + (r_hi.min.x - r_lo.min.x) * frac,
                    r_lo.min.y + (r_hi.min.y - r_lo.min.y) * frac,
                ),
                pos2(
                    r_lo.max.x + (r_hi.max.x - r_lo.max.x) * frac,
                    r_lo.max.y + (r_hi.max.y - r_lo.max.y) * frac,
                ),
            );

            let thumb_fill = if props.disabled {
                cs.neutral.fill
            } else {
                SurfaceGround::Elevated.fill(cs)
            };
            if !props.disabled {
                p.shadow(thumb_rect, layout.thumb_radius, tactile_shadow(cs.mode, 0.0));
            }
            p.rect_filled(thumb_rect, layout.thumb_radius, thumb_fill);
            if hc {
                let bdr = if props.disabled { cs.neutral.border_subtle } else { cs.neutral.border };
                p.rect_stroke(thumb_rect, layout.thumb_radius, Stroke::new(1.0, bdr), StrokeKind::Inside);
            }
        }

        for (i, seg) in layout.segments.iter().enumerate() {
            let hover_e = state.items.get(i).map_or(0.0, |it| p.sample(it.hover_channel()));
            let active_e = (1.0 - (pos_f - i as f32).abs()).clamp(0.0, 1.0);
            let ink = if props.disabled {
                if hc { cs.neutral.text_muted } else { cs.neutral.mid }
            } else {
                lerp_color(cs.neutral.text_secondary, cs.neutral.text_primary, active_e.max(hover_e))
            };

            if let (Some(glyph), Some(center)) = (props.icon_at(i), seg.icon_center) {
                paint_icon_centered(p, center, glyph, ICON_SIZE, IconVariant::Regular, ink);
            }
            seg.label.0.paint_at(p, seg.label.1.min, ink);
        }

        if state.show_focus_ring {
            paint_focus_halo(p, layout.rect, layout.track_radius, cs);
        }
    }
}

/// Discrete step slider with live step readout and optional trailing toggle action
/// (inspired by Lockbook's model-effort / speed slider with `Ultrafast` ⚡ toggle).
pub mod slider {
    use egui::{CursorIcon, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
    use workspace_rs::theme::palette_v2::Mode;

    use crate::core::{
        AnimChannel, FocusAxis, FocusDir, FrameEffects, FrameInput, MeasureCtx, MotionToken,
        PaintCtx, Size as BoxSize, arrow_direction,
    };
    use crate::primitives::interact::Interact;
    use crate::tokens::{
        ColorSystem, Contrast, IconVariant, Radii, ShapedText, Space, TextRole, Weight,
        lerp_color, measure_icon, paint_focus_halo, paint_icon_centered, shape_role,
        tactile_shadow,
    };

    pub const DEFAULT_WIDTH: f32 = 240.0;
    pub const TOTAL_HEIGHT: f32 = 56.0;
    pub const TRACK_HEIGHT: f32 = 6.0;
    pub const THUMB_RADIUS: f32 = 7.0;
    const ACTION_HEIGHT: f32 = 22.0;
    const ACTION_ICON_SIZE: f32 = 14.0;

    #[derive(Clone, Copy, Debug)]
    pub struct Props<'a> {
        pub label: &'a str,
        pub steps: &'a [&'a str],
        pub selected: usize,
        pub action_icon: Option<&'static str>,
        pub action_label: Option<&'a str>,
        pub action_active: bool,
        pub disabled: bool,
    }

    impl<'a> Props<'a> {
        pub const fn new(label: &'a str, steps: &'a [&'a str]) -> Self {
            Self {
                label,
                steps,
                selected: 0,
                action_icon: None,
                action_label: None,
                action_active: false,
                disabled: false,
            }
        }

        pub const fn selected(mut self, selected: usize) -> Self {
            self.selected = selected;
            self
        }

        pub const fn action_icon(mut self, icon: &'static str) -> Self {
            self.action_icon = Some(icon);
            self
        }

        pub const fn action_label(mut self, label: &'a str) -> Self {
            self.action_label = Some(label);
            self
        }

        pub const fn action_active(mut self, active: bool) -> Self {
            self.action_active = active;
            self
        }

        pub const fn action(mut self, icon: &'static str, label: &'a str, active: bool) -> Self {
            self.action_icon = Some(icon);
            self.action_label = Some(label);
            self.action_active = active;
            self
        }

        pub const fn disabled(mut self, disabled: bool) -> Self {
            self.disabled = disabled;
            self
        }

        #[inline]
        fn has_action(&self) -> bool {
            self.action_icon.is_some() || self.action_label.is_some()
        }
    }

    #[derive(Clone, Copy, Debug, Default)]
    pub struct State {
        pub interact: Interact,
        pub action_interact: Interact,
        pub dragging: bool,
        pub thumb_anim: AnimChannel,
        last_selected: Option<usize>,
        show_focus_ring: bool,
    }

    impl State {
        pub const fn new() -> Self {
            Self {
                interact: Interact::new(),
                action_interact: Interact::new(),
                dragging: false,
                thumb_anim: AnimChannel::settled(0.0),
                last_selected: None,
                show_focus_ring: false,
            }
        }

        pub const fn settled(selected: usize) -> Self {
            Self {
                interact: Interact::new(),
                action_interact: Interact::new(),
                dragging: false,
                thumb_anim: AnimChannel::settled(selected as f32),
                last_selected: Some(selected),
                show_focus_ring: false,
            }
        }

        fn sync(&mut self, selected: usize, count: usize, now: f64) -> bool {
            let clamped = if count == 0 { 0 } else { selected.min(count - 1) };
            match self.last_selected {
                None => {
                    self.last_selected = Some(clamped);
                    self.thumb_anim.snap(clamped as f32);
                    false
                }
                Some(prev) if prev == clamped => false,
                Some(_) => {
                    self.last_selected = Some(clamped);
                    self.thumb_anim.set_target(clamped as f32, now, MotionToken::Quick);
                    true
                }
            }
        }
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Output {
        pub changed: bool,
        pub selected: usize,
        pub action_toggled: bool,
        pub pressed_down: bool,
        pub effects: FrameEffects,
    }

    #[derive(Clone)]
    pub struct Layout {
        pub rect: Rect,
        pub label: (ShapedText, Rect, f32),
        pub value_label: Option<(ShapedText, Rect, f32)>,
        pub action_rect: Option<Rect>,
        pub action_icon_center: Option<Pos2>,
        pub action_label: Option<(ShapedText, Rect, f32)>,
        pub track_hit_rect: Rect,
        pub track_rect: Rect,
        pub step_xs: Vec<f32>,
    }

    impl Layout {
        #[inline]
        pub fn size(&self) -> BoxSize {
            BoxSize::new(self.rect.width(), self.rect.height())
        }

        pub fn at(mut self, origin: Pos2) -> Self {
            let delta = origin - self.rect.min;
            self.rect = self.rect.translate(delta);
            self.label.1 = self.label.1.translate(delta);
            self.label.2 += delta.y;
            if let Some((_, r, b)) = &mut self.value_label {
                *r = r.translate(delta);
                *b += delta.y;
            }
            if let Some(r) = &mut self.action_rect {
                *r = r.translate(delta);
            }
            if let Some(c) = &mut self.action_icon_center {
                *c += delta;
            }
            if let Some((_, r, b)) = &mut self.action_label {
                *r = r.translate(delta);
                *b += delta.y;
            }
            self.track_hit_rect = self.track_hit_rect.translate(delta);
            self.track_rect = self.track_rect.translate(delta);
            for x in &mut self.step_xs {
                *x += delta.x;
            }
            self
        }

        pub fn nearest_step(&self, x: f32) -> usize {
            if self.step_xs.len() <= 1 {
                return 0;
            }
            let mut best = 0usize;
            let mut best_d = f32::INFINITY;
            for (i, &sx) in self.step_xs.iter().enumerate() {
                let d = (sx - x).abs();
                if d < best_d {
                    best_d = d;
                    best = i;
                }
            }
            best
        }
    }

    pub fn handle_input(
        state: &mut State,
        props: &Props<'_>,
        layout: Option<&Layout>,
        input: &FrameInput,
    ) -> Output {
        handle_input_focused(state, props, layout, false, input)
    }

    pub fn handle_input_focused(
        state: &mut State,
        props: &Props<'_>,
        layout: Option<&Layout>,
        focused: bool,
        input: &FrameInput,
    ) -> Output {
        let n = props.steps.len();
        let current = if n == 0 { 0 } else { props.selected.min(n - 1) };
        let mut next = current;
        let mut changed = false;
        let mut action_toggled = false;
        let mut pressed_down = false;
        let mut effects = FrameEffects::default();

        if state.sync(current, n, input.time) {
            effects.request_repaint();
        }

        let interactive = !props.disabled;
        let action_rect = layout.and_then(|l| l.action_rect);
        if props.has_action() {
            let a_res = state.action_interact.handle_input(action_rect, interactive, false, input);
            effects.merge(a_res.effects);
            if a_res.clicked {
                action_toggled = true;
                effects.request_repaint();
            }
        }

        let hit_rect = layout.map(|l| l.track_hit_rect);
        let inter = state.interact.handle_input(hit_rect, interactive, focused, input);
        effects.merge(inter.effects);
        if state.show_focus_ring != inter.show_focus_ring {
            state.show_focus_ring = inter.show_focus_ring;
            effects.request_repaint();
        }

        if !interactive {
            state.dragging = false;
            return Output { changed: false, selected: current, action_toggled: false, pressed_down: false, effects };
        }

        if inter.pressed_down {
            state.dragging = true;
            pressed_down = true;
        }
        if input.pointer.primary_released || !input.pointer.primary_down {
            state.dragging = false;
        }

        if state.dragging {
            effects.set_cursor(CursorIcon::Grabbing);
            if let (Some(lay), Some(pos)) = (layout, input.pointer.pos) {
                let candidate = lay.nearest_step(pos.x);
                if candidate != current {
                    next = candidate;
                    changed = true;
                }
            }
        } else if inter.hovered {
            effects.set_cursor(CursorIcon::Grab);
        }

        if focused && n > 1 {
            if let Some(dir) = arrow_direction(input, FocusAxis::Horizontal) {
                let candidate = match dir {
                    FocusDir::Prev => current.saturating_sub(1),
                    FocusDir::Next => (current + 1).min(n - 1),
                };
                if candidate != current {
                    next = candidate;
                    changed = true;
                }
            }
        }

        if changed {
            state.last_selected = Some(next);
            state.thumb_anim.set_target(next as f32, input.time, MotionToken::Quick);
            effects.request_repaint();
        }

        Output { changed, selected: next, action_toggled, pressed_down, effects }
    }

    pub fn measure(props: &Props<'_>, m: &MeasureCtx<'_>) -> Layout {
        build_layout(props, Pos2::ZERO, DEFAULT_WIDTH, None, m)
    }

    pub fn measure_width(props: &Props<'_>, width: f32, m: &MeasureCtx<'_>) -> Layout {
        build_layout(props, Pos2::ZERO, width, None, m)
    }

    pub fn layout(props: &Props<'_>, origin: Pos2, width: f32, m: &MeasureCtx<'_>) -> Layout {
        build_layout(props, origin, width, None, m)
    }

    pub fn layout_in(props: &Props<'_>, rect: Rect, m: &MeasureCtx<'_>) -> Layout {
        build_layout(props, rect.min, rect.width(), Some(rect.height()), m)
    }

    fn build_layout(
        props: &Props<'_>,
        origin: Pos2,
        width: f32,
        assigned_h: Option<f32>,
        m: &MeasureCtx<'_>,
    ) -> Layout {
        let w = width.max(96.0);
        let h = assigned_h.unwrap_or(TOTAL_HEIGHT).max(TOTAL_HEIGHT);
        let rect = Rect::from_min_size(origin, vec2(w, h));
        let top_cy = rect.top() + 14.0;

        let lbl_sh = shape_role(m, TextRole::Body, Some(Weight::Regular), props.label, w * 0.55, 1);
        let lbl_top = lbl_sh.metrics.box_top_for_optical_center(top_cy);
        let lbl_base = lbl_sh.metrics.baseline_y_from_top(lbl_top);
        let lbl_rect = Rect::from_min_size(pos2(rect.left(), lbl_top), lbl_sh.size().to_vec2());

        let mut right_cursor = rect.right();

        let active_step = props
            .steps
            .get(props.selected.min(props.steps.len().saturating_sub(1)))
            .copied();
        let value_label = active_step.map(|txt| {
            let sh = shape_role(m, TextRole::Body, Some(Weight::Strong), txt, w * 0.4, 1);
            let x = right_cursor - sh.width();
            let top = sh.metrics.box_top_for_optical_center(top_cy);
            let base = sh.metrics.baseline_y_from_top(top);
            let r = Rect::from_min_size(pos2(x, top), sh.size().to_vec2());
            right_cursor = x - Space::S8.pts();
            (sh, r, base)
        });

        let (action_rect, action_icon_center, action_label) = if props.has_action() {
            let iw = props
                .action_icon
                .map(|g| measure_icon(m, g, ACTION_ICON_SIZE, IconVariant::Regular));
            let al_sh = props
                .action_label
                .map(|t| shape_role(m, TextRole::Caption, Some(Weight::Strong), t, 120.0, 1));
            let pad_x = if al_sh.is_some() { 6.0 } else { 0.0 };
            let gap = if iw.is_some() && al_sh.is_some() { Space::S4.pts() } else { 0.0 };
            let inner_w = iw.unwrap_or(0.0) + gap + al_sh.as_ref().map_or(0.0, ShapedText::width);
            let btn_w = (inner_w + pad_x * 2.0).ceil().max(ACTION_HEIGHT);
            let btn_rect = Rect::from_center_size(
                pos2(right_cursor - btn_w * 0.5, top_cy),
                vec2(btn_w, ACTION_HEIGHT),
            );
            let mut cx = btn_rect.center().x - inner_w * 0.5;
            let ic = iw.map(|icon_w| {
                let c = pos2(cx + icon_w * 0.5, top_cy);
                cx += icon_w + gap;
                c
            });
            let al = al_sh.map(|sh| {
                let top = sh.metrics.box_top_for_optical_center(top_cy);
                let base = sh.metrics.baseline_y_from_top(top);
                let r = Rect::from_min_size(pos2(cx, top), sh.size().to_vec2());
                (sh, r, base)
            });
            (Some(btn_rect), ic, al)
        } else {
            (None, None, None)
        };

        // Bottom track & discrete stops.
        let track_cy = rect.bottom() - 14.0;
        let track_left = rect.left() + THUMB_RADIUS;
        let track_right = (rect.right() - THUMB_RADIUS).max(track_left + 1.0);
        let track_rect = Rect::from_min_max(
            pos2(track_left, track_cy - TRACK_HEIGHT * 0.5),
            pos2(track_right, track_cy + TRACK_HEIGHT * 0.5),
        );
        let track_hit_rect = Rect::from_min_max(
            pos2(rect.left(), track_cy - 11.0),
            pos2(rect.right(), track_cy + 11.0),
        );

        let n = props.steps.len();
        let dot_inset = TRACK_HEIGHT * 0.5 + 1.5;
        let step_left = track_left + dot_inset;
        let step_right = (track_right - dot_inset).max(step_left);
        let step_xs: Vec<f32> = if n == 0 {
            Vec::new()
        } else if n == 1 {
            vec![(step_left + step_right) * 0.5]
        } else {
            let max_i = (n - 1) as f32;
            (0..n)
                .map(|i| step_left + (i as f32 / max_i) * (step_right - step_left))
                .collect()
        };

        Layout {
            rect,
            label: (lbl_sh, lbl_rect, lbl_base),
            value_label,
            action_rect,
            action_icon_center,
            action_label,
            track_hit_rect,
            track_rect,
            step_xs,
        }
    }

    pub fn paint(
        state: &State,
        props: &Props<'_>,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        let hc = cs.contrast == Contrast::High;
        let acc = cs.accent();
        let muted = if hc { cs.neutral.text_muted } else { cs.neutral.mid };

        // Header row: label, optional trailing toggle action, live step value.
        layout
            .label
            .0
            .paint_at(p, layout.label.1.min, if props.disabled { muted } else { cs.neutral.text_secondary });

        if let Some((sh, vr, _)) = &layout.value_label {
            sh.paint_at(p, vr.min, if props.disabled { muted } else { cs.neutral.text_primary });
        }

        if let Some(ar) = layout.action_rect {
            let a_hov = p.sample(state.action_interact.hover_channel());
            let a_pre = p.sample(state.action_interact.press_channel());
            let eng = a_hov.max(a_pre);
            let r = Radii::CHIP;
            let (fill, border, ink) = if props.disabled {
                (cs.neutral.fill, hc.then_some(cs.neutral.border_subtle), muted)
            } else if props.action_active {
                (
                    lerp_color(acc.tint_fill, acc.tint_hover, eng),
                    hc.then_some(acc.border),
                    acc.ink,
                )
            } else {
                (
                    lerp_color(cs.neutral.fill, cs.neutral.fill_hover, eng),
                    hc.then_some(cs.neutral.border),
                    lerp_color(cs.neutral.text_secondary, cs.neutral.text_primary, eng),
                )
            };
            p.rect_filled(ar, r, fill);
            if let Some(bdr) = border {
                p.rect_stroke(ar, r, Stroke::new(1.0, bdr), StrokeKind::Inside);
            }
            if let (Some(glyph), Some(c)) = (props.action_icon, layout.action_icon_center) {
                paint_icon_centered(p, c, glyph, ACTION_ICON_SIZE, IconVariant::Regular, ink);
            }
            if let Some((sh, lr, _)) = &layout.action_label {
                sh.paint_at(p, lr.min, ink);
            }
        }

        // Track background.
        let track_r = Radii::pill(TRACK_HEIGHT);
        p.rect_filled(layout.track_rect, track_r, cs.neutral.fill);
        if hc {
            let bdr = if props.disabled { cs.neutral.border_subtle } else { cs.neutral.border_strong };
            p.rect_stroke(layout.track_rect, track_r, Stroke::new(1.0, bdr), StrokeKind::Inside);
        }

        let n = layout.step_xs.len();
        if n > 0 {
            let pos_f = p.sample(&state.thumb_anim).clamp(0.0, (n - 1) as f32);
            let lo = (pos_f.floor() as usize).min(n - 1);
            let hi = (pos_f.ceil() as usize).min(n - 1);
            let frac = (pos_f - lo as f32).clamp(0.0, 1.0);
            let thumb_x = layout.step_xs[lo] + (layout.step_xs[hi] - layout.step_xs[lo]) * frac;
            let cy = layout.track_rect.center().y;

            // Active fill portion.
            let fill_col = if props.disabled { cs.neutral.border } else { acc.solid };
            if thumb_x > layout.track_rect.left() + 1.0 {
                let fill_rect = Rect::from_min_max(
                    layout.track_rect.min,
                    pos2(thumb_x.min(layout.track_rect.right()), layout.track_rect.max.y),
                );
                p.rect_filled(fill_rect, track_r, fill_col);
            }

            // Step stop tick dots.
            for (i, &sx) in layout.step_xs.iter().enumerate() {
                let active = (i as f32) <= pos_f + 0.01;
                let dot_col = if props.disabled {
                    cs.neutral.border_subtle
                } else if active {
                    acc.on_solid.gamma_multiply(0.55)
                } else {
                    cs.neutral.mid
                };
                p.circle_filled(pos2(sx, cy), 1.5, dot_col);
            }

            // Raised thumb dot.
            let hover_e = p.sample(state.interact.hover_channel());
            let press_e = if state.dragging { 1.0 } else { p.sample(state.interact.press_channel()) };
            let thumb_center = pos2(thumb_x, cy);
            let thumb_r = THUMB_RADIUS + if props.disabled { 0.0 } else { hover_e * 0.5 };
            let thumb_rect = Rect::from_center_size(thumb_center, vec2(thumb_r * 2.0, thumb_r * 2.0));
            if !props.disabled {
                p.shadow(thumb_rect, thumb_r, tactile_shadow(cs.mode, press_e));
            }
            let thumb_fill = if props.disabled {
                cs.neutral.fill_active
            } else {
                match cs.mode {
                    Mode::Light => cs.neutral.canvas,
                    Mode::Dark => cs.neutral.text_primary,
                }
            };
            p.circle_filled(thumb_center, thumb_r, thumb_fill);
            let ring_col = if props.disabled {
                cs.neutral.border
            } else if hc {
                acc.border_strong
            } else {
                lerp_color(cs.neutral.border_strong, acc.solid, hover_e.max(press_e))
            };
            p.circle_stroke(thumb_center, thumb_r, Stroke::new(1.5, ring_col));
        }

        if state.show_focus_ring {
            paint_focus_halo(p, layout.track_hit_rect, Radii::CHIP, cs);
        }
    }
}

/// Interactive semantic pill / tag (`chip::{Props, State, Layout, Output}`).
pub mod chip {
    use egui::{Key, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
    use workspace_rs::style::phosphor;

    use crate::core::{
        FrameEffects, FrameInput, MeasureCtx, PaintCtx, Size as BoxSize, is_activate_key,
    };
    use crate::primitives::{interact::Interact, status::Tone};
    use crate::tokens::{
        ColorSystem, Contrast, Hue, IconVariant, Radii, ShapedText, Space, TextRole, Weight,
        lerp_color, measure_icon, paint_focus_halo, paint_icon_centered, shape_role,
    };

    pub const HEIGHT: f32 = Space::S24.pts();
    const ICON_SIZE: f32 = 12.0;
    const DISMISS_SIZE: f32 = 16.0;

    #[derive(Clone, Copy, Debug)]
    pub struct Props<'a> {
        pub label: &'a str,
        pub tone: Tone,
        pub dot: bool,
        pub icon: Option<&'static str>,
        pub selected: bool,
        pub dismissible: bool,
        pub clickable: bool,
        pub disabled: bool,
    }

    impl<'a> Props<'a> {
        pub const fn new(label: &'a str) -> Self {
            Self {
                label,
                tone: Tone::Neutral,
                dot: false,
                icon: None,
                selected: false,
                dismissible: false,
                clickable: false,
                disabled: false,
            }
        }

        pub const fn tone(mut self, tone: Tone) -> Self {
            self.tone = tone;
            self
        }

        pub const fn dot(mut self, dot: bool) -> Self {
            self.dot = dot;
            self
        }

        pub const fn icon(mut self, icon: &'static str) -> Self {
            self.icon = Some(icon);
            self
        }

        pub const fn selected(mut self, selected: bool) -> Self {
            self.selected = selected;
            self
        }

        pub const fn dismissible(mut self, dismissible: bool) -> Self {
            self.dismissible = dismissible;
            self
        }

        pub const fn clickable(mut self, clickable: bool) -> Self {
            self.clickable = clickable;
            self
        }

        pub const fn disabled(mut self, disabled: bool) -> Self {
            self.disabled = disabled;
            self
        }
    }

    #[derive(Clone, Copy, Debug, Default)]
    pub struct State {
        pub interact: Interact,
        pub dismiss_interact: Interact,
        show_focus_ring: bool,
    }

    impl State {
        pub const fn new() -> Self {
            Self {
                interact: Interact::new(),
                dismiss_interact: Interact::new(),
                show_focus_ring: false,
            }
        }
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Output {
        pub clicked: bool,
        pub dismissed: bool,
        pub pressed_down: bool,
        pub hovered: bool,
        pub effects: FrameEffects,
    }

    #[derive(Clone)]
    pub struct Layout {
        pub rect: Rect,
        pub dot_center: Option<Pos2>,
        pub icon_center: Option<Pos2>,
        pub label: (ShapedText, Rect, f32),
        pub dismiss_rect: Option<Rect>,
    }

    impl Layout {
        #[inline]
        pub fn size(&self) -> BoxSize {
            BoxSize::new(self.rect.width(), self.rect.height())
        }

        pub fn at(mut self, origin: Pos2) -> Self {
            let delta = origin - self.rect.min;
            self.rect = self.rect.translate(delta);
            if let Some(c) = &mut self.dot_center {
                *c += delta;
            }
            if let Some(c) = &mut self.icon_center {
                *c += delta;
            }
            self.label.1 = self.label.1.translate(delta);
            self.label.2 += delta.y;
            if let Some(r) = &mut self.dismiss_rect {
                *r = r.translate(delta);
            }
            self
        }
    }

    pub fn handle_input(
        state: &mut State,
        props: &Props<'_>,
        layout: Option<&Layout>,
        input: &FrameInput,
    ) -> Output {
        handle_input_focused(state, props, layout, false, false, input)
    }

    pub fn handle_input_focused(
        state: &mut State,
        props: &Props<'_>,
        layout: Option<&Layout>,
        focused: bool,
        keyboard_activate: bool,
        input: &FrameInput,
    ) -> Output {
        let mut effects = FrameEffects::default();
        let mut dismissed = false;

        let dismiss_rect = layout.and_then(|l| l.dismiss_rect);
        let over_dismiss = dismiss_rect
            .zip(input.pointer.pos)
            .is_some_and(|(r, p)| r.contains(p));

        if props.dismissible {
            let d_res =
                state.dismiss_interact.handle_input(dismiss_rect, !props.disabled, false, input);
            effects.merge(d_res.effects);
            if d_res.clicked {
                dismissed = true;
                effects.request_repaint();
            }
        }

        let body_interactive = props.clickable && !props.disabled;
        let body_input = if over_dismiss { input.occlude_pointer() } else { input.clone() };
        let res = state
            .interact
            .handle_input(layout.map(|l| l.rect), body_interactive, focused, &body_input);
        effects.merge(res.effects);

        if state.show_focus_ring != res.show_focus_ring {
            state.show_focus_ring = res.show_focus_ring;
            effects.request_repaint();
        }

        let key_click = body_interactive && focused && (keyboard_activate || is_activate_key(input));
        let key_dismiss = !props.disabled
            && props.dismissible
            && focused
            && input
                .keys
                .iter()
                .any(|k| k.modifiers.is_none() && matches!(k.key, Key::Backspace | Key::Delete));

        let clicked = !dismissed && (res.clicked || key_click);
        dismissed |= key_dismiss;
        if clicked || dismissed {
            effects.request_repaint();
        }

        Output {
            clicked,
            dismissed,
            pressed_down: res.pressed_down,
            hovered: res.hovered || over_dismiss,
            effects,
        }
    }

    pub fn measure(props: &Props<'_>, m: &MeasureCtx<'_>) -> Layout {
        build_layout(props, Pos2::ZERO, m)
    }

    pub fn layout(props: &Props<'_>, origin: Pos2, m: &MeasureCtx<'_>) -> Layout {
        build_layout(props, origin, m)
    }

    pub fn layout_in(props: &Props<'_>, rect: Rect, m: &MeasureCtx<'_>) -> Layout {
        let lay = measure(props, m);
        let pos = pos2(rect.left(), rect.center().y - lay.rect.height() * 0.5);
        lay.at(pos)
    }

    fn build_layout(props: &Props<'_>, origin: Pos2, m: &MeasureCtx<'_>) -> Layout {
        let h = HEIGHT;
        let pad_l = Space::S8.pts();
        let pad_r = if props.dismissible { Space::S4.pts() } else { Space::S8.pts() };
        let sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), props.label, 240.0, 1);
        let icon_w = props.icon.map(|g| measure_icon(m, g, ICON_SIZE, IconVariant::Regular));

        let mut x = origin.x + pad_l;
        let cy = origin.y + h * 0.5;

        let dot_center = if props.dot {
            let c = pos2(x + 3.0, cy);
            x += 6.0 + Space::S4.pts();
            Some(c)
        } else {
            None
        };

        let icon_center = icon_w.map(|iw| {
            let c = pos2(x + iw * 0.5, cy);
            x += iw + Space::S4.pts();
            c
        });

        let top = sh.metrics.box_top_for_optical_center(cy);
        let base = sh.metrics.baseline_y_from_top(top);
        let label_rect = Rect::from_min_size(pos2(x, top), sh.size().to_vec2());
        x += sh.width();

        let dismiss_rect = if props.dismissible {
            x += Space::S4.pts();
            let dr = Rect::from_center_size(
                pos2(x + DISMISS_SIZE * 0.5, cy),
                vec2(DISMISS_SIZE, DISMISS_SIZE),
            );
            x += DISMISS_SIZE;
            Some(dr)
        } else {
            None
        };

        let total_w = (x - origin.x + pad_r).ceil();
        Layout {
            rect: Rect::from_min_size(origin, vec2(total_w, h)),
            dot_center,
            icon_center,
            label: (sh, label_rect, base),
            dismiss_rect,
        }
    }

    pub fn paint(
        state: &State,
        props: &Props<'_>,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        let hover_e = p.sample(state.interact.hover_channel());
        let press_e = p.sample(state.interact.press_channel());
        let dismiss_hov = p.sample(state.dismiss_interact.hover_channel());
        let hc = cs.contrast == Contrast::High;
        let r = Radii::pill(layout.rect.height());

        let (fill, border, ink, dot_col) = if props.disabled {
            let muted = if hc { cs.neutral.text_muted } else { cs.neutral.mid };
            (cs.neutral.fill, hc.then_some(cs.neutral.border_subtle), muted, muted)
        } else if props.selected {
            let pal = match props.tone {
                Tone::Neutral | Tone::Accent => cs.accent(),
                Tone::Success => cs.success(),
                Tone::Warning => cs.warning(),
                Tone::Danger => cs.danger(),
                Tone::Info => cs.hue(Hue::Blue),
            };
            let f = lerp_color(lerp_color(pal.solid, pal.solid_hover, hover_e), pal.solid_active, press_e);
            (f, hc.then_some(pal.border_strong), pal.on_solid, pal.on_solid)
        } else {
            let (tint, bdr, text_ink, solid) = props.tone.colors(cs);
            let hover_fill = match props.tone {
                Tone::Neutral => cs.neutral.fill_hover,
                Tone::Accent => cs.accent().tint_hover,
                Tone::Success => cs.success().tint_hover,
                Tone::Warning => cs.warning().tint_hover,
                Tone::Danger => cs.danger().tint_hover,
                Tone::Info => cs.hue(Hue::Blue).tint_hover,
            };
            let active_fill = match props.tone {
                Tone::Neutral => cs.neutral.fill_active,
                Tone::Accent => cs.accent().tint_active,
                Tone::Success => cs.success().tint_active,
                Tone::Warning => cs.warning().tint_active,
                Tone::Danger => cs.danger().tint_active,
                Tone::Info => cs.hue(Hue::Blue).tint_active,
            };
            let f = lerp_color(lerp_color(tint, hover_fill, hover_e), active_fill, press_e);
            (f, hc.then_some(bdr), text_ink, solid)
        };

        p.rect_filled(layout.rect, r, fill);
        if let Some(bdr) = border {
            p.rect_stroke(layout.rect, r, Stroke::new(1.0, bdr), StrokeKind::Inside);
        }

        if let Some(c) = layout.dot_center {
            p.circle_filled(c, 3.0, dot_col);
        }

        if let (Some(glyph), Some(c)) = (props.icon, layout.icon_center) {
            paint_icon_centered(p, c, glyph, ICON_SIZE, IconVariant::Regular, ink);
        }

        layout.label.0.paint_at(p, layout.label.1.min, ink);

        if let Some(dr) = layout.dismiss_rect {
            if dismiss_hov > 0.01 && !props.disabled {
                let wash = if props.selected {
                    ink.gamma_multiply(0.20 * dismiss_hov)
                } else {
                    cs.neutral.fill_active.gamma_multiply(dismiss_hov)
                };
                p.rect_filled(dr, Radii::pill(dr.height()), wash);
            }
            paint_icon_centered(p, dr.center(), phosphor::X, 10.5, IconVariant::Regular, ink);
        }

        if state.show_focus_ring {
            paint_focus_halo(p, layout.rect, r, cs);
        }
    }
}

/// Canonical keyboard shortcut badge (`keycap::{Props, State, Layout, Output}`)
/// supporting static display, interactive click-to-rebind, and live `"Press keys…"`
/// accent-pulsing capture mode.
pub mod keycap {
    use egui::{Color32, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};

    use crate::core::{
        FrameEffects, FrameInput, MeasureCtx, PaintCtx, Size as BoxSize, is_activate_key,
    };
    use crate::primitives::interact::Interact;
    use crate::tokens::{
        ColorSystem, Contrast, Radii, ShapedShortcut, ShapedText, Space, TextRole, Weight,
        lerp_color, paint_focus_halo, shape_role,
    };

    pub const HEIGHT: f32 = 22.0;
    pub const CAPTURE_LABEL: &str = "Press keys…";
    const PAD_X: f32 = 6.0;

    #[derive(Clone, Copy, Debug)]
    pub struct Props<'a> {
        pub label: &'a str,
        pub interactive: bool,
        pub capturing: bool,
        pub muted: bool,
    }

    impl<'a> Props<'a> {
        pub const fn new(label: &'a str) -> Self {
            Self { label, interactive: false, capturing: false, muted: false }
        }

        pub const fn interactive(mut self, interactive: bool) -> Self {
            self.interactive = interactive;
            self
        }

        pub const fn capturing(mut self, capturing: bool) -> Self {
            self.capturing = capturing;
            self
        }

        pub const fn muted(mut self, muted: bool) -> Self {
            self.muted = muted;
            self
        }

        #[inline]
        fn display_text(&self) -> &'a str {
            if self.capturing { CAPTURE_LABEL } else { self.label }
        }
    }

    #[derive(Clone, Copy, Debug, Default)]
    pub struct State {
        pub interact: Interact,
        show_focus_ring: bool,
        capture_started: Option<f64>,
    }

    impl State {
        pub const fn new() -> Self {
            Self {
                interact: Interact::new(),
                show_focus_ring: false,
                capture_started: None,
            }
        }
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Output {
        pub clicked: bool,
        pub pressed_down: bool,
        pub hovered: bool,
        pub effects: FrameEffects,
    }

    #[derive(Clone)]
    pub enum LabelKind {
        Capturing(ShapedText, Rect, f32),
        Shortcut(ShapedShortcut, f32),
    }

    #[derive(Clone)]
    pub struct Layout {
        pub rect: Rect,
        pub radius: f32,
        pub label: LabelKind,
    }

    impl Layout {
        #[inline]
        pub fn size(&self) -> BoxSize {
            BoxSize::new(self.rect.width(), self.rect.height())
        }

        pub fn at(mut self, origin: Pos2) -> Self {
            let delta = origin - self.rect.min;
            self.rect = self.rect.translate(delta);
            match &mut self.label {
                LabelKind::Capturing(_, r, base) => {
                    *r = r.translate(delta);
                    *base += delta.y;
                }
                LabelKind::Shortcut(_, left_x) => {
                    *left_x += delta.x;
                }
            }
            self
        }
    }

    pub fn handle_input(
        state: &mut State,
        props: &Props<'_>,
        layout: Option<&Layout>,
        input: &FrameInput,
    ) -> Output {
        handle_input_focused(state, props, layout, false, false, input)
    }

    pub fn handle_input_focused(
        state: &mut State,
        props: &Props<'_>,
        layout: Option<&Layout>,
        focused: bool,
        keyboard_activate: bool,
        input: &FrameInput,
    ) -> Output {
        let mut effects = FrameEffects::default();

        if props.capturing {
            if state.capture_started.is_none() {
                state.capture_started = Some(input.time);
                effects.request_repaint();
            }
        } else if state.capture_started.take().is_some() {
            effects.request_repaint();
        }

        let res = state
            .interact
            .handle_input(layout.map(|l| l.rect), props.interactive, focused, input);
        effects.merge(res.effects);

        if state.show_focus_ring != res.show_focus_ring {
            state.show_focus_ring = res.show_focus_ring;
            effects.request_repaint();
        }

        let key_click = props.interactive && focused && (keyboard_activate || is_activate_key(input));
        let clicked = res.clicked || key_click;
        if clicked {
            effects.request_repaint();
        }

        Output {
            clicked,
            pressed_down: res.pressed_down,
            hovered: res.hovered,
            effects,
        }
    }

    pub fn measure(props: &Props<'_>, m: &MeasureCtx<'_>) -> Layout {
        build_layout(props, Pos2::ZERO, m)
    }

    pub fn layout(props: &Props<'_>, origin: Pos2, m: &MeasureCtx<'_>) -> Layout {
        build_layout(props, origin, m)
    }

    pub fn layout_in(props: &Props<'_>, rect: Rect, m: &MeasureCtx<'_>) -> Layout {
        let lay = measure(props, m);
        let top = rect.center().y - lay.rect.height() * 0.5;
        lay.at(pos2(rect.left(), top))
    }

    fn build_layout(props: &Props<'_>, origin: Pos2, m: &MeasureCtx<'_>) -> Layout {
        if props.capturing {
            let sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), props.display_text(), 180.0, 1);
            let pad_x = Space::S8.pts();
            let w = (sh.width() + pad_x * 2.0).ceil().max(HEIGHT);
            let rect = Rect::from_min_size(origin, vec2(w, HEIGHT));
            let top = sh.metrics.box_top_for_optical_center(rect.center().y);
            let base = sh.metrics.baseline_y_from_top(top);
            let label_rect = Rect::from_min_size(
                pos2(rect.center().x - sh.width() * 0.5, top),
                sh.size().to_vec2(),
            );
            Layout { rect, radius: Radii::CHIP, label: LabelKind::Capturing(sh, label_rect, base) }
        } else {
            let sc = ShapedShortcut::shape(m, props.display_text());
            let w = (sc.width + PAD_X * 2.0).ceil().max(HEIGHT);
            let rect = Rect::from_min_size(origin, vec2(w, HEIGHT));
            let left_x = rect.center().x - sc.width * 0.5;
            Layout { rect, radius: Radii::CHIP, label: LabelKind::Shortcut(sc, left_x) }
        }
    }

    pub fn paint(
        state: &State,
        props: &Props<'_>,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        let hover_e = p.sample(state.interact.hover_channel());
        let press_e = p.sample(state.interact.press_channel());
        let hc = cs.contrast == Contrast::High;

        let (fill, border, ink) = if props.capturing {
            let acc = cs.accent();
            let started = state.capture_started.unwrap_or(0.0);
            let pulse = ((((p.time - started) * 3.6).sin() * 0.5 + 0.5) as f32).clamp(0.0, 1.0);
            p.needs_next_frame();
            (
                lerp_color(acc.tint_fill, acc.tint_hover, pulse),
                Some(lerp_color(acc.border, acc.border_strong, pulse)),
                acc.ink,
            )
        } else if props.muted {
            (
                if hc { cs.neutral.subtle } else { Color32::TRANSPARENT },
                hc.then_some(cs.neutral.border_subtle),
                cs.neutral.text_muted,
            )
        } else {
            let eng = hover_e.max(press_e);
            let f = lerp_color(
                lerp_color(cs.neutral.fill, cs.neutral.fill_hover, hover_e),
                cs.neutral.fill_active,
                press_e,
            );
            let bdr = if hc {
                Some(lerp_color(cs.neutral.border, cs.neutral.border_strong, eng))
            } else {
                None
            };
            let ink = lerp_color(cs.neutral.text_secondary, cs.neutral.text_primary, eng);
            (f, bdr, ink)
        };

        p.rect_filled(layout.rect, layout.radius, fill);
        if let Some(bdr) = border {
            p.rect_stroke(layout.rect, layout.radius, Stroke::new(1.0, bdr), StrokeKind::Inside);
        }
        match &layout.label {
            LabelKind::Capturing(sh, label_rect, _) => sh.paint_at(p, label_rect.min, ink),
            LabelKind::Shortcut(sc, left_x) => sc.paint_at_center_y(p, *left_x, layout.rect.center().y, ink),
        }

        if state.show_focus_ring {
            paint_focus_halo(p, layout.rect, layout.radius, cs);
        }
    }
}

#[cfg(test)]
mod tests {
    use egui::{Key, LayerId, Modifiers, Order, Vec2, pos2};
    use workspace_rs::style::phosphor;
    use workspace_rs::theme::palette_v2::Mode;

    use super::*;
    use crate::core::{FrameInput, MeasureCtx, PaintCtx};
    use crate::primitives::status::Tone;
    use crate::tokens::{ColorSystem, Contrast, ThemeSeed};

    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        workspace_rs::register_fonts(&mut fonts);
        crate::tokens::register_icon_fonts(&mut fonts);
        ctx.set_fonts(fonts);
        let _fs = workspace_rs::register_font_system(&ctx);
        ctx.begin_pass(egui::RawInput::default());
        ctx.end_pass().textures_delta.clear();
        ctx
    }

    #[test]
    fn switch_toggles_via_click_and_keyboard_and_animates_to_idle() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let props = switch::Props::new(false).label("Offline sync");
        let lay = switch::layout(&props, pos2(10.0, 10.0), &m);
        assert_eq!(lay.track_rect.width(), switch::TRACK_W);
        assert_eq!(lay.track_rect.height(), switch::TRACK_H);
        assert!(lay.label.is_some());

        let mut st = switch::State::settled(false);
        let center = lay.rect.center();
        let down = FrameInput::idle(1.0, 0.016, Vec2::ZERO).with_primary_down(center, true);
        switch::handle_input(&mut st, &props, Some(&lay), &down);
        let up = FrameInput::idle(1.05, 0.016, Vec2::ZERO).with_primary_release(center);
        let out = switch::handle_input(&mut st, &props, Some(&lay), &up);
        assert!(out.toggled);
        assert!(out.next_on);

        // Mid-flight anim schedules repaint; settled schedules None.
        let cs = ColorSystem::derive_with_contrast(ThemeSeed::mnemonic(), Mode::Dark, Contrast::High);
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::unique("sw_test")));
        let mut p_mid = PaintCtx::new(painter.clone(), 1.09);
        switch::paint(&st, &switch::Props::new(true), &lay, &cs, &mut p_mid);
        assert!(p_mid.valid_until.is_some());

        let mut p_done = PaintCtx::new(painter, 1.80);
        switch::paint(&st, &switch::Props::new(true), &lay, &cs, &mut p_done);
        assert_eq!(p_done.valid_until, None);

        // Space toggles when focused
        let space = FrameInput::idle(2.0, 0.016, Vec2::ZERO).with_key(Key::Space, Modifiers::NONE);
        let k_out = switch::handle_input_focused(&mut st, &switch::Props::new(true), Some(&lay), true, false, &space);
        assert!(k_out.toggled);
        assert!(!k_out.next_on);
    }

    #[test]
    fn segmented_navigates_with_click_and_arrows_and_slides_thumb() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let items = ["Light", "Dark", "System"];
        let props = segmented::Props::new(&items).selected(0).compact(true);
        let lay = segmented::layout(&props, pos2(0.0, 0.0), &m);
        assert_eq!(lay.segments.len(), 3);
        assert_eq!(lay.rect.height(), segmented::HEIGHT_COMPACT);

        let mut st = segmented::State::settled(0);
        // Click third segment
        let c2 = lay.segments[2].rect.center();
        let down = FrameInput::idle(1.0, 0.016, Vec2::ZERO).with_primary_down(c2, true);
        segmented::handle_input(&mut st, &props, Some(&lay), &down);
        let up = FrameInput::idle(1.05, 0.016, Vec2::ZERO).with_primary_release(c2);
        let out = segmented::handle_input(&mut st, &props, Some(&lay), &up);
        assert!(out.changed);
        assert_eq!(out.selected, 2);
        assert!(st.thumb_anim.sample(1.10) > 0.1 && st.thumb_anim.sample(1.10) < 2.0);
        assert_eq!(st.thumb_anim.valid_until(2.0), None);

        // ArrowLeft moves back to 1 when focused
        let left = FrameInput::idle(2.1, 0.016, Vec2::ZERO).with_key(Key::ArrowLeft, Modifiers::NONE);
        let out_k = segmented::handle_input_focused(&mut st, &props.selected(2), Some(&lay), true, &left);
        assert!(out_k.changed);
        assert_eq!(out_k.selected, 1);

        // Paint in both Standard & High Contrast
        for contrast in [Contrast::Standard, Contrast::High] {
            let cs = ColorSystem::derive_with_contrast(ThemeSeed::mnemonic(), Mode::Light, contrast);
            let painter = ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::unique("seg")));
            let mut p = PaintCtx::new(painter, 3.0);
            segmented::paint(&st, &props.selected(1), &lay, &cs, &mut p);
            assert_eq!(p.valid_until, None);
        }
    }

    #[test]
    fn slider_drags_across_steps_navigates_keys_and_toggles_action() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let steps = ["Low", "Medium", "High", "Max"];
        let props = slider::Props::new("Reasoning effort", &steps)
            .selected(1)
            .action(phosphor::LIGHTNING, "Ultrafast", false);
        let lay = slider::layout(&props, pos2(10.0, 10.0), 260.0, &m);
        assert_eq!(lay.step_xs.len(), 4);
        assert!(lay.action_rect.is_some());
        assert!(lay.value_label.is_some());

        let mut st = slider::State::settled(1);
        // Click & drag to final step
        let start = pos2(lay.step_xs[1], lay.track_rect.center().y);
        let end = pos2(lay.step_xs[3], lay.track_rect.center().y);
        slider::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(1.0, 0.016, Vec2::ZERO).with_primary_down(start, true));
        assert!(st.dragging);
        let drag_out = slider::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(1.04, 0.016, Vec2::ZERO).with_primary_down(end, false));
        assert!(drag_out.changed);
        assert_eq!(drag_out.selected, 3);

        // Release ends drag
        slider::handle_input(&mut st, &props.selected(3), Some(&lay), &FrameInput::idle(1.08, 0.016, Vec2::ZERO).with_primary_release(end));
        assert!(!st.dragging);

        // ArrowLeft steps down
        let left = FrameInput::idle(1.2, 0.016, Vec2::ZERO).with_key(Key::ArrowLeft, Modifiers::NONE);
        let k_out = slider::handle_input_focused(&mut st, &props.selected(3), Some(&lay), true, &left);
        assert!(k_out.changed);
        assert_eq!(k_out.selected, 2);

        // Action button toggle
        let ac = lay.action_rect.unwrap().center();
        slider::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(1.3, 0.016, Vec2::ZERO).with_primary_down(ac, true));
        let a_out = slider::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(1.35, 0.016, Vec2::ZERO).with_primary_release(ac));
        assert!(a_out.action_toggled);

        let cs = ColorSystem::derive_with_contrast(ThemeSeed::mnemonic(), Mode::Dark, Contrast::High);
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::unique("sl")));
        let mut p = PaintCtx::new(painter, 3.0);
        slider::paint(&st, &props.action_active(true), &lay, &cs, &mut p);
        assert_eq!(p.valid_until, None);
    }

    #[test]
    fn chip_separates_body_click_from_dismiss_click() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let props = chip::Props::new("rust")
            .tone(Tone::Accent)
            .dot(true)
            .clickable(true)
            .dismissible(true);
        let lay = chip::layout(&props, pos2(0.0, 0.0), &m);
        assert!(lay.dot_center.is_some());
        assert!(lay.dismiss_rect.is_some());

        let mut st = chip::State::new();
        // Clicking dismiss button only emits dismissed, not clicked
        let dc = lay.dismiss_rect.unwrap().center();
        chip::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(1.0, 0.016, Vec2::ZERO).with_primary_down(dc, true));
        let o_dis = chip::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(1.05, 0.016, Vec2::ZERO).with_primary_release(dc));
        assert!(o_dis.dismissed);
        assert!(!o_dis.clicked);

        // Clicking body label emits clicked
        let bc = lay.label.1.center();
        chip::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(1.2, 0.016, Vec2::ZERO).with_primary_down(bc, true));
        let o_clk = chip::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(1.25, 0.016, Vec2::ZERO).with_primary_release(bc));
        assert!(o_clk.clicked);
        assert!(!o_clk.dismissed);
    }

    #[test]
    fn keycap_supports_static_interactive_and_capturing_pulse() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let props = keycap::Props::new("⌘K").interactive(true);
        let lay = keycap::layout(&props, pos2(4.0, 4.0), &m);
        assert_eq!(lay.rect.height(), keycap::HEIGHT);

        let mut st = keycap::State::new();
        let c = lay.rect.center();
        keycap::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(1.0, 0.016, Vec2::ZERO).with_primary_down(c, true));
        let out = keycap::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(1.05, 0.016, Vec2::ZERO).with_primary_release(c));
        assert!(out.clicked);

        let cs = ColorSystem::derive_with_contrast(ThemeSeed::mnemonic(), Mode::Dark, Contrast::Standard);
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::unique("kc")));

        // Resting keycap schedules zero repaints
        let mut p_idle = PaintCtx::new(painter.clone(), 2.0);
        keycap::paint(&st, &props, &lay, &cs, &mut p_idle);
        assert_eq!(p_idle.valid_until, None);

        // Capturing keycap renders "Press keys…" and animates pulse
        let cap_props = props.capturing(true);
        let cap_lay = keycap::layout(&cap_props, pos2(4.0, 4.0), &m);
        assert!(cap_lay.rect.width() > lay.rect.width());
        keycap::handle_input(&mut st, &cap_props, Some(&cap_lay), &FrameInput::idle(2.1, 0.016, Vec2::ZERO));
        let mut p_cap = PaintCtx::new(painter, 2.2);
        keycap::paint(&st, &cap_props, &cap_lay, &cs, &mut p_cap);
        assert!(p_cap.valid_until.is_some());

        // Multi-modifier shortcut splits into tracked tokens so `⇧` and `⌘` never overlap
        let chord_lay = keycap::layout(&keycap::Props::new("⇧⌘P"), pos2(0.0, 0.0), &m);
        match &chord_lay.label {
            keycap::LabelKind::Shortcut(sc, _) => {
                assert_eq!(sc.tokens.len(), 3);
                assert!(chord_lay.rect.width() > lay.rect.width());
            }
            keycap::LabelKind::Capturing(..) => panic!("expected Shortcut label"),
        }
    }

    #[test]
    fn value_controls_disabled_layout_in_and_high_contrast_coverage() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);

        // Disabled switch does not toggle on click or Enter
        let sw_props = switch::Props::new(false).disabled(true);
        let sw_lay = switch::layout_in(
            &sw_props,
            egui::Rect::from_min_size(pos2(10.0, 10.0), egui::vec2(60.0, 32.0)),
            &m,
        );
        let mut sw_st = switch::State::settled(false);
        let enter = FrameInput::idle(1.0, 0.016, Vec2::ZERO).with_key(Key::Enter, Modifiers::NONE);
        let sw_out = switch::handle_input_focused(&mut sw_st, &sw_props, Some(&sw_lay), true, false, &enter);
        assert!(!sw_out.toggled);

        // Segmented with icons + equal-width `layout_in`
        let labels = ["List", "Grid"];
        let icons = [Some(phosphor::LIST), Some(phosphor::FOLDERS)];
        let seg_props = segmented::Props::new(&labels).icons(&icons).selected(1);
        let seg_rect = egui::Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(206.0, 34.0));
        let seg_lay = segmented::layout_in(&seg_props, seg_rect, &m);
        assert_eq!(seg_lay.segments.len(), 2);
        assert!(seg_lay.segments[0].icon_center.is_some());
        assert!((seg_lay.segments[0].rect.width() - seg_lay.segments[1].rect.width()).abs() < 1e-3);

        // Chip keyboard Backspace dismiss + selected paint in Standard & High Contrast
        let chip_props = chip::Props::new("Pinned")
            .tone(Tone::Success)
            .icon(phosphor::PUSH_PIN)
            .selected(true)
            .clickable(true)
            .dismissible(true);
        let chip_lay = chip::layout(&chip_props, pos2(8.0, 8.0), &m);
        let mut chip_st = chip::State::new();
        let bs = FrameInput::idle(1.0, 0.016, Vec2::ZERO).with_key(Key::Backspace, Modifiers::NONE);
        let c_out = chip::handle_input_focused(&mut chip_st, &chip_props, Some(&chip_lay), true, false, &bs);
        assert!(c_out.dismissed);

        for mode in [Mode::Light, Mode::Dark] {
            for contrast in [Contrast::Standard, Contrast::High] {
                let cs = ColorSystem::derive_with_contrast(ThemeSeed::mnemonic(), mode, contrast);
                let painter = ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::unique(("vc", mode as u8, contrast as u8))));
                let mut p = PaintCtx::new(painter, 3.0);
                switch::paint(&sw_st, &sw_props, &sw_lay, &cs, &mut p);
                segmented::paint(&segmented::State::settled(1), &seg_props, &seg_lay, &cs, &mut p);
                chip::paint(&chip_st, &chip_props, &chip_lay, &cs, &mut p);
                assert_eq!(p.valid_until, None);
            }
        }
    }
}
