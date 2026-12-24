//! Accent-rail callouts, empty states, Presence-animated toasts, and tonal property sheets.
//!
//! # Goals & Challenges
//!
//! Status notices, blank views, transient confirmations, and file-metadata
//! tables need to communicate clearly without looking like heavy alert boxes or
//! interrupting reading flow. Narrow containers also need callout actions to
//! wrap cleanly instead of crushing prose.
//!
//! # Approach
//!
//! Inline callouts use a tinted surface anchored by a 3pt solid tone rail and
//! automatically stack their action button below body copy when width drops
//! below 200pt. EmptyState centers an icon plate, heading, description, and
//! primary action inside any viewport. Toast wraps an elevated pill with
//! Presence entrance/exit, Undo action, and optional progress bar. PropertySheet
//! renders a quiet tonal key/value card with click-to-copy checkmark feedback.
//!
//! # Implementation
//!
//! Four composable submodules (callout, empty_state, toast, property_sheet)
//! reuse Tier 1 Button, Status Tone, and Presence while maintaining zero-CPU
//! idle invalidation.
//!
//! ```ignore
//! let props = callout::Props::new(Tone::Warning, "Offline changes pending")
//!     .body("3 notes will sync automatically.").with_default_icon().action_label("Retry");
//! let lay = callout::layout(&props, origin, width, m);
//! callout::paint(&state, &props, &lay, cs, p);
//! ```

pub use self::callout::{
    Layout, Output, Props, State, empty_state, handle_input, handle_input_focused, layout,
    layout_in, measure_width, paint,
};

/// Accent-rail inline callout + structured [`empty_state`] placeholder.
#[allow(clippy::module_inception)]
pub mod callout {
    use egui::{Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
    use workspace_rs::style::phosphor;

    use crate::core::{FrameEffects, FrameInput, MeasureCtx, PaintCtx, Size as BoxSize};
    use crate::primitives::{button, status::Tone};
    use crate::tokens::{
        ColorSystem, Contrast, IconVariant, Radii, ShapedText, Space, TextRole, Weight,
        paint_icon_centered, shape_role,
    };

    const RAIL_W: f32 = 3.0;
    const ICON_SIZE: f32 = 16.0;

    /// Canonical default Phosphor glyph for each semantic callout tone.
    pub const fn default_icon(tone: Tone) -> &'static str {
        match tone {
            Tone::Neutral | Tone::Info => phosphor::INFO,
            Tone::Accent => phosphor::LIGHTBULB,
            Tone::Success => phosphor::CHECK_CIRCLE,
            Tone::Warning => phosphor::WARNING,
            Tone::Danger => phosphor::WARNING_CIRCLE,
        }
    }

    #[derive(Clone, Copy, Debug)]
    pub struct Props<'a> {
        pub tone: Tone,
        pub title: &'a str,
        pub body: Option<&'a str>,
        pub icon: Option<&'static str>,
        pub action_label: Option<&'a str>,
    }

    impl<'a> Props<'a> {
        pub const fn new(tone: Tone, title: &'a str) -> Self {
            Self { tone, title, body: None, icon: None, action_label: None }
        }

        pub const fn body(mut self, body: &'a str) -> Self {
            self.body = Some(body);
            self
        }

        pub const fn icon(mut self, icon: &'static str) -> Self {
            self.icon = Some(icon);
            self
        }

        pub const fn with_default_icon(mut self) -> Self {
            self.icon = Some(default_icon(self.tone));
            self
        }

        pub const fn action_label(mut self, label: &'a str) -> Self {
            self.action_label = Some(label);
            self
        }
    }

    #[derive(Clone, Copy, Debug, Default)]
    pub struct State {
        pub action_btn: button::State,
    }

    impl State {
        pub const fn new() -> Self {
            Self { action_btn: button::State::new() }
        }
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Output {
        pub action_clicked: bool,
        pub effects: FrameEffects,
    }

    #[derive(Clone)]
    pub struct Layout {
        pub rect: Rect,
        pub radius: f32,
        pub rail_rect: Rect,
        pub icon_center: Option<Pos2>,
        pub title: (ShapedText, Rect),
        pub body: Option<(ShapedText, Rect)>,
        pub action_btn: Option<button::Layout>,
    }

    impl Layout {
        #[inline]
        pub fn size(&self) -> BoxSize {
            BoxSize::new(self.rect.width(), self.rect.height())
        }

        pub fn at(mut self, origin: Pos2) -> Self {
            let delta = origin - self.rect.min;
            self.rect = self.rect.translate(delta);
            self.rail_rect = self.rail_rect.translate(delta);
            if let Some(c) = &mut self.icon_center {
                *c += delta;
            }
            self.title.1 = self.title.1.translate(delta);
            if let Some((_, r)) = &mut self.body {
                *r = r.translate(delta);
            }
            if let Some(btn) = self.action_btn.take() {
                let next = btn.rect.min + delta;
                self.action_btn = Some(btn.at(next));
            }
            self
        }
    }

    fn action_props<'a>(label: &'a str) -> button::Props<'a> {
        button::Props::secondary(label).compact()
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
        let Some(label) = props.action_label else {
            return Output::default();
        };
        let btn_props = action_props(label);
        let btn_lay = layout.and_then(|l| l.action_btn.as_ref());
        let res = button::handle_input_focused(
            &mut state.action_btn,
            &btn_props,
            btn_lay,
            focused,
            keyboard_activate,
            input,
        );
        Output { action_clicked: res.clicked, effects: res.effects }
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
        let w = width.max(120.0);
        let pad_y = Space::S12.pts();
        let pad_l = Space::S16.pts();
        let pad_r = Space::S12.pts();

        let btn_measured = props.action_label.map(|lbl| button::measure(&action_props(lbl), m));
        let inline_action = btn_measured.as_ref().is_some_and(|b| w >= b.rect.width() + 200.0);

        let mut text_left = origin.x + pad_l;
        let icon_w = props.icon.map(|_| ICON_SIZE);
        if icon_w.is_some() {
            text_left += ICON_SIZE + Space::S8.pts();
        }

        let text_right = origin.x + w - pad_r
            - if inline_action {
                btn_measured.as_ref().map_or(0.0, |b| b.rect.width() + Space::S12.pts())
            } else {
                0.0
            };
        let text_w = (text_right - text_left).max(40.0);

        let title_sh = shape_role(m, TextRole::Body, Some(Weight::Strong), props.title, text_w, 2);
        let mut y = origin.y + pad_y;
        let title_rect = Rect::from_min_size(pos2(text_left, y), title_sh.size().to_vec2());
        let icon_center = icon_w.map(|_| {
            pos2(origin.x + pad_l + ICON_SIZE * 0.5, title_rect.top() + TextRole::Body.line_height() * 0.5)
        });
        y = title_rect.bottom();

        let body = props.body.filter(|b| !b.is_empty()).map(|txt| {
            y += Space::S4.pts();
            let sh = shape_role(m, TextRole::Body, Some(Weight::Regular), txt, text_w, 6);
            let br = Rect::from_min_size(pos2(text_left, y), sh.size().to_vec2());
            y = br.bottom();
            (sh, br)
        });

        let mut action_btn = None;
        if let Some(bm) = btn_measured {
            if !inline_action {
                y += Space::S12.pts();
                let placed = bm.at(pos2(text_left, y));
                y = placed.rect.bottom();
                action_btn = Some(placed);
            } else {
                let min_h = (y - origin.y + pad_y).max(bm.rect.height() + pad_y * 2.0);
                let final_h = assigned_h.map_or(min_h, |ah| ah.max(min_h));
                let bx = origin.x + w - pad_r - bm.rect.width();
                let by = origin.y + (final_h - bm.rect.height()) * 0.5;
                action_btn = Some(bm.at(pos2(bx, by)));
                y = origin.y + final_h - pad_y;
            }
        }

        let natural_h = (y - origin.y + pad_y).ceil();
        let final_h = assigned_h.map_or(natural_h, |ah| ah.max(natural_h));
        let rect = Rect::from_min_size(origin, vec2(w, final_h));
        let rail_inset_y = Space::S8.pts();
        let rail_rect = Rect::from_min_max(
            pos2(rect.left() + Space::S4.pts(), rect.top() + rail_inset_y),
            pos2(rect.left() + Space::S4.pts() + RAIL_W, (rect.bottom() - rail_inset_y).max(rect.top() + rail_inset_y + 4.0)),
        );

        Layout {
            rect,
            radius: 8.0,
            rail_rect,
            icon_center,
            title: (title_sh, title_rect),
            body,
            action_btn,
        }
    }

    pub fn paint(
        state: &State,
        props: &Props<'_>,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        let (tint_fill, border, ink, solid) = props.tone.colors(cs);
        p.rect_filled(layout.rect, layout.radius, tint_fill);
        if cs.contrast == Contrast::High {
            p.rect_stroke(layout.rect, layout.radius, Stroke::new(1.0, border), StrokeKind::Inside);
        }

        p.rect_filled(layout.rail_rect, Radii::pill(RAIL_W), solid);

        if let (Some(glyph), Some(center)) = (props.icon, layout.icon_center) {
            paint_icon_centered(p, center, glyph, ICON_SIZE, IconVariant::Regular, ink);
        }

        layout.title.0.paint_at(p, layout.title.1.min, cs.neutral.text_primary);
        if let Some((sh, br)) = &layout.body {
            sh.paint_at(p, br.min, cs.neutral.text_secondary);
        }

        if let (Some(lbl), Some(btn_lay)) = (props.action_label, &layout.action_btn) {
            button::paint(&state.action_btn, &action_props(lbl), btn_lay, cs, p);
        }
    }

    /// Structured centered empty / error state placeholder (`empty_state::{Props, State, Layout, Output}`).
    pub mod empty_state {
        use egui::{Pos2, Rect, Stroke, StrokeKind, pos2, vec2};

        use crate::core::{FrameEffects, FrameInput, MeasureCtx, PaintCtx, Size as BoxSize};
        use crate::primitives::{button, status::Tone};
        use crate::tokens::{
            ColorSystem, Contrast, IconVariant, Radii, ShapedText, Space, TextRole, Weight,
            paint_icon_centered, shape_role,
        };

        const ICON_PLATE_SIZE: f32 = 44.0;
        const ICON_SIZE: f32 = 20.0;
        const MAX_DESC_W: f32 = 340.0;

        #[derive(Clone, Copy, Debug)]
        pub struct Props<'a> {
            pub icon: Option<&'static str>,
            pub heading: &'a str,
            pub description: Option<&'a str>,
            pub action_label: Option<&'a str>,
            pub tone: Tone,
        }

        impl<'a> Props<'a> {
            pub const fn new(heading: &'a str) -> Self {
                Self {
                    icon: None,
                    heading,
                    description: None,
                    action_label: None,
                    tone: Tone::Neutral,
                }
            }

            pub const fn icon(mut self, icon: &'static str) -> Self {
                self.icon = Some(icon);
                self
            }

            pub const fn description(mut self, description: &'a str) -> Self {
                self.description = Some(description);
                self
            }

            pub const fn action_label(mut self, label: &'a str) -> Self {
                self.action_label = Some(label);
                self
            }

            pub const fn tone(mut self, tone: Tone) -> Self {
                self.tone = tone;
                self
            }
        }

        #[derive(Clone, Copy, Debug, Default)]
        pub struct State {
            pub action_btn: button::State,
        }

        impl State {
            pub const fn new() -> Self {
                Self { action_btn: button::State::new() }
            }
        }

        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct Output {
            pub action_clicked: bool,
            pub effects: FrameEffects,
        }

        #[derive(Clone)]
        pub struct Layout {
            pub rect: Rect,
            pub icon_plate: Option<Rect>,
            pub heading: (ShapedText, Rect),
            pub description: Option<(ShapedText, Rect)>,
            pub action_btn: Option<button::Layout>,
        }

        impl Layout {
            #[inline]
            pub fn size(&self) -> BoxSize {
                BoxSize::new(self.rect.width(), self.rect.height())
            }

            pub fn at(mut self, origin: Pos2) -> Self {
                let delta = origin - self.rect.min;
                self.rect = self.rect.translate(delta);
                if let Some(r) = &mut self.icon_plate {
                    *r = r.translate(delta);
                }
                self.heading.1 = self.heading.1.translate(delta);
                if let Some((_, r)) = &mut self.description {
                    *r = r.translate(delta);
                }
                if let Some(btn) = self.action_btn.take() {
                    let next = btn.rect.min + delta;
                    self.action_btn = Some(btn.at(next));
                }
                self
            }
        }

        fn action_props<'a>(label: &'a str) -> button::Props<'a> {
            button::Props::primary(label)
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
            let Some(label) = props.action_label else {
                return Output::default();
            };
            let res = button::handle_input_focused(
                &mut state.action_btn,
                &action_props(label),
                layout.and_then(|l| l.action_btn.as_ref()),
                focused,
                keyboard_activate,
                input,
            );
            Output { action_clicked: res.clicked, effects: res.effects }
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
            let w = width.max(160.0);
            let pad = Space::S24.pts();
            let text_max = (w - pad * 2.0).clamp(80.0, MAX_DESC_W);

            let head_sh = shape_role(m, TextRole::Heading, Some(Weight::Strong), props.heading, text_max, 2);
            let desc_sh = props.description.filter(|d| !d.is_empty()).map(|d| {
                shape_role(m, TextRole::Body, Some(Weight::Regular), d, text_max, 4)
            });
            let btn_m = props.action_label.map(|l| button::measure(&action_props(l), m));

            let mut content_h = 0.0_f32;
            if props.icon.is_some() {
                content_h += ICON_PLATE_SIZE + Space::S12.pts();
            }
            content_h += head_sh.height();
            if let Some(d) = &desc_sh {
                content_h += Space::S8.pts() + d.height();
            }
            if let Some(b) = &btn_m {
                content_h += Space::S16.pts() + b.rect.height();
            }

            let natural_h = (content_h + pad * 2.0).ceil();
            let final_h = assigned_h.map_or(natural_h, |ah| ah.max(natural_h));
            let rect = Rect::from_min_size(origin, vec2(w, final_h));
            let cx = rect.center().x;
            let mut y = rect.center().y - content_h * 0.5;

            let icon_plate = props.icon.map(|_| {
                let r = Rect::from_min_size(
                    pos2(cx - ICON_PLATE_SIZE * 0.5, y),
                    vec2(ICON_PLATE_SIZE, ICON_PLATE_SIZE),
                );
                y = r.bottom() + Space::S12.pts();
                r
            });

            let head_rect = Rect::from_min_size(pos2(cx - head_sh.width() * 0.5, y), head_sh.size().to_vec2());
            y = head_rect.bottom();

            let description = desc_sh.map(|sh| {
                y += Space::S8.pts();
                let r = Rect::from_min_size(pos2(cx - sh.width() * 0.5, y), sh.size().to_vec2());
                y = r.bottom();
                (sh, r)
            });

            let action_btn = btn_m.map(|bm| {
                y += Space::S16.pts();
                let bw = bm.rect.width();
                bm.at(pos2(cx - bw * 0.5, y))
            });

            Layout {
                rect,
                icon_plate,
                heading: (head_sh, head_rect),
                description,
                action_btn,
            }
        }

        pub fn paint(
            state: &State,
            props: &Props<'_>,
            layout: &Layout,
            cs: &ColorSystem,
            p: &mut PaintCtx<'_>,
        ) {
            let (tint_fill, border, ink, _) = props.tone.colors(cs);

            if let (Some(glyph), Some(plate)) = (props.icon, layout.icon_plate) {
                let r = Radii::SURFACE;
                p.rect_filled(plate, r, tint_fill);
                if cs.contrast == Contrast::High {
                    p.rect_stroke(plate, r, Stroke::new(1.0, border), StrokeKind::Inside);
                }
                paint_icon_centered(p, plate.center(), glyph, ICON_SIZE, IconVariant::Regular, ink);
            }

            layout.heading.0.paint_at(p, layout.heading.1.min, cs.neutral.text_primary);
            if let Some((sh, dr)) = &layout.description {
                sh.paint_at(p, dr.min, cs.neutral.text_muted);
            }
            if let (Some(lbl), Some(btn_lay)) = (props.action_label, &layout.action_btn) {
                button::paint(&state.action_btn, &action_props(lbl), btn_lay, cs, p);
            }
        }
    }
}

/// Floating notice pill (`toast::{Props, State, Layout, Output}`) with
/// `Presence` entrance/exit animation, optional action & dismiss buttons,
/// and optional remaining-time bar.
pub mod toast {
    use egui::{Pos2, Rect, pos2, vec2};
    use workspace_rs::style::phosphor;

    use crate::core::{
        FrameEffects, FrameInput, MeasureCtx, PaintCtx, Presence, PresenceStyle, Size as BoxSize,
    };
    use crate::primitives::{
        button,
        status::{Tone, paint_status_dot},
    };
    use crate::tokens::{
        ColorSystem, IconVariant, Radii, ShapedText, Space, SurfaceGround, TextRole, Weight,
        paint_card, paint_icon_centered, shape_role,
    };

    pub const HEIGHT: f32 = 40.0;
    const ICON_SIZE: f32 = 16.0;
    const DISMISS_SIZE: f32 = 24.0;
    const PROGRESS_H: f32 = 2.0;

    #[derive(Clone, Copy, Debug)]
    pub struct Props<'a> {
        pub tone: Tone,
        pub message: &'a str,
        pub icon: Option<&'static str>,
        pub action_label: Option<&'a str>,
        pub dismissible: bool,
        /// Optional remaining duration fraction (`0.0..=1.0`) rendered as a thin
        /// progress bar along the bottom edge of the toast pill.
        pub remaining: Option<f32>,
    }

    impl<'a> Props<'a> {
        pub const fn new(tone: Tone, message: &'a str) -> Self {
            Self {
                tone,
                message,
                icon: None,
                action_label: None,
                dismissible: true,
                remaining: None,
            }
        }

        pub const fn icon(mut self, icon: &'static str) -> Self {
            self.icon = Some(icon);
            self
        }

        pub const fn action_label(mut self, label: &'a str) -> Self {
            self.action_label = Some(label);
            self
        }

        pub const fn dismissible(mut self, dismissible: bool) -> Self {
            self.dismissible = dismissible;
            self
        }

        pub const fn remaining(mut self, fraction: f32) -> Self {
            self.remaining = Some(fraction);
            self
        }
    }

    #[derive(Clone, Copy, Debug)]
    pub struct State {
        pub presence: Presence,
        pub action_btn: button::State,
        pub dismiss_btn: button::State,
    }

    impl Default for State {
        fn default() -> Self {
            Self::new(false)
        }
    }

    impl State {
        pub const fn new(open: bool) -> Self {
            Self {
                presence: Presence::new(open, PresenceStyle::TOAST),
                action_btn: button::State::new(),
                dismiss_btn: button::State::new(),
            }
        }

        pub const fn open() -> Self {
            Self::new(true)
        }

        pub const fn closed() -> Self {
            Self::new(false)
        }

        pub fn show(&mut self, now: f64) {
            self.presence.set_open(true, now);
        }

        pub fn hide(&mut self, now: f64) {
            self.presence.set_open(false, now);
        }

        pub fn snap_open(&mut self, open: bool) {
            self.presence.snap_open(open);
        }

        #[inline]
        pub const fn is_open(&self) -> bool {
            self.presence.is_open()
        }
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Output {
        pub action_clicked: bool,
        pub dismissed: bool,
        pub effects: FrameEffects,
    }

    #[derive(Clone)]
    pub struct Layout {
        pub rect: Rect,
        pub radius: f32,
        pub indicator_center: Option<Pos2>,
        pub message: (ShapedText, Rect, f32),
        pub action_btn: Option<button::Layout>,
        pub dismiss_btn: Option<button::Layout>,
        pub progress_rect: Option<Rect>,
    }

    impl Layout {
        #[inline]
        pub fn size(&self) -> BoxSize {
            BoxSize::new(self.rect.width(), self.rect.height())
        }

        pub fn at(mut self, origin: Pos2) -> Self {
            let delta = origin - self.rect.min;
            self.rect = self.rect.translate(delta);
            if let Some(c) = &mut self.indicator_center {
                *c += delta;
            }
            self.message.1 = self.message.1.translate(delta);
            self.message.2 += delta.y;
            if let Some(b) = self.action_btn.take() {
                let next = b.rect.min + delta;
                self.action_btn = Some(b.at(next));
            }
            if let Some(b) = self.dismiss_btn.take() {
                let next = b.rect.min + delta;
                self.dismiss_btn = Some(b.at(next));
            }
            if let Some(r) = &mut self.progress_rect {
                *r = r.translate(delta);
            }
            self
        }
    }

    fn action_props<'a>(label: &'a str) -> button::Props<'a> {
        button::Props::ghost(label).compact()
    }

    fn dismiss_props() -> button::Props<'static> {
        button::Props::icon_only(button::Variant::Ghost, phosphor::X)
            .compact()
            .pill(true)
    }

    pub fn handle_input(
        state: &mut State,
        props: &Props<'_>,
        layout: Option<&Layout>,
        input: &FrameInput,
    ) -> Output {
        if !state.presence.is_open() {
            return Output::default();
        }
        let mut effects = FrameEffects::default();
        let mut action_clicked = false;
        let mut dismissed = false;

        if let Some(lbl) = props.action_label {
            let out = button::handle_input(
                &mut state.action_btn,
                &action_props(lbl),
                layout.and_then(|l| l.action_btn.as_ref()),
                input,
            );
            effects.merge(out.effects);
            if out.clicked {
                action_clicked = true;
            }
        }

        if props.dismissible {
            let out = button::handle_input(
                &mut state.dismiss_btn,
                &dismiss_props(),
                layout.and_then(|l| l.dismiss_btn.as_ref()),
                input,
            );
            effects.merge(out.effects);
            if out.clicked {
                dismissed = true;
                state.presence.set_open(false, input.time);
                effects.request_repaint();
            }
        }

        Output { action_clicked, dismissed, effects }
    }

    pub fn measure(props: &Props<'_>, m: &MeasureCtx<'_>) -> Layout {
        build_layout(props, Pos2::ZERO, None, m)
    }

    pub fn measure_max_width(props: &Props<'_>, max_w: f32, m: &MeasureCtx<'_>) -> Layout {
        build_layout(props, Pos2::ZERO, Some(max_w), m)
    }

    pub fn layout(props: &Props<'_>, origin: Pos2, m: &MeasureCtx<'_>) -> Layout {
        build_layout(props, origin, None, m)
    }

    pub fn layout_in(props: &Props<'_>, rect: Rect, m: &MeasureCtx<'_>) -> Layout {
        let lay = build_layout(props, Pos2::ZERO, Some(rect.width()), m);
        let origin = pos2(
            rect.center().x - lay.rect.width() * 0.5,
            rect.center().y - lay.rect.height() * 0.5,
        );
        lay.at(origin)
    }

    fn build_layout(
        props: &Props<'_>,
        origin: Pos2,
        max_w: Option<f32>,
        m: &MeasureCtx<'_>,
    ) -> Layout {
        let h = HEIGHT;
        let pad_l = Space::S12.pts();
        let pad_r = if props.dismissible || props.action_label.is_some() {
            Space::S8.pts()
        } else {
            Space::S12.pts()
        };

        let has_indicator = props.icon.is_some() || props.tone != Tone::Neutral;
        let indicator_w = if props.icon.is_some() {
            ICON_SIZE
        } else if has_indicator {
            8.0
        } else {
            0.0
        };

        let action_m = props.action_label.map(|l| button::measure(&action_props(l), m));
        let dismiss_w = if props.dismissible { DISMISS_SIZE } else { 0.0 };

        let reserved = pad_l
            + pad_r
            + if has_indicator { indicator_w + Space::S8.pts() } else { 0.0 }
            + action_m.as_ref().map_or(0.0, |b| Space::S8.pts() + b.rect.width())
            + if props.dismissible { Space::S4.pts() + dismiss_w } else { 0.0 };

        let msg_max = match max_w {
            Some(mw) if mw.is_finite() => (mw - reserved).max(48.0),
            _ => 360.0,
        };
        let msg_sh = shape_role(m, TextRole::Body, Some(Weight::Regular), props.message, msg_max, 1);

        let total_w = (reserved + msg_sh.width()).ceil();
        let rect = Rect::from_min_size(origin, vec2(total_w, h));
        let cy = rect.center().y;

        let mut x = origin.x + pad_l;
        let indicator_center = if has_indicator {
            let c = pos2(x + indicator_w * 0.5, cy);
            x += indicator_w + Space::S8.pts();
            Some(c)
        } else {
            None
        };

        let top = msg_sh.metrics.box_top_for_optical_center(cy);
        let base = msg_sh.metrics.baseline_y_from_top(top);
        let msg_rect = Rect::from_min_size(pos2(x, top), msg_sh.size().to_vec2());
        x += msg_sh.width();

        let action_btn = action_m.map(|bm| {
            x += Space::S8.pts();
            let bh = bm.rect.height();
            let placed = bm.at(pos2(x, cy - bh * 0.5));
            x += placed.rect.width();
            placed
        });

        let dismiss_btn = if props.dismissible {
            x += Space::S4.pts();
            let dr = Rect::from_center_size(
                pos2(x + DISMISS_SIZE * 0.5, cy),
                vec2(DISMISS_SIZE, DISMISS_SIZE),
            );
            Some(button::layout_in(&dismiss_props(), dr, m))
        } else {
            None
        };

        let progress_rect = props.remaining.map(|_| {
            Rect::from_min_max(
                pos2(rect.left() + Space::S12.pts(), rect.bottom() - PROGRESS_H - 1.0),
                pos2(rect.right() - Space::S12.pts(), rect.bottom() - 1.0),
            )
        });

        Layout {
            rect,
            radius: Radii::SURFACE,
            indicator_center,
            message: (msg_sh, msg_rect, base),
            action_btn,
            dismiss_btn,
            progress_rect,
        }
    }

    pub fn paint(
        state: &State,
        props: &Props<'_>,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        p.with_presence(&state.presence, |p| {
            paint_card(p, layout.rect, layout.radius, SurfaceGround::Elevated.fill(cs), cs);

            let (_, _, ink, solid) = props.tone.colors(cs);
            if let Some(c) = layout.indicator_center {
                if let Some(glyph) = props.icon {
                    paint_icon_centered(p, c, glyph, ICON_SIZE, IconVariant::Regular, ink);
                } else {
                    paint_status_dot(p, c, 3.5, props.tone, cs);
                }
            }

            layout.message.0.paint_at(p, layout.message.1.min, cs.neutral.text_primary);

            if let (Some(lbl), Some(btn_lay)) = (props.action_label, &layout.action_btn) {
                button::paint(&state.action_btn, &action_props(lbl), btn_lay, cs, p);
            }
            if let Some(btn_lay) = &layout.dismiss_btn {
                button::paint(&state.dismiss_btn, &dismiss_props(), btn_lay, cs, p);
            }

            if let (Some(frac), Some(pr)) = (props.remaining, layout.progress_rect) {
                let r = Radii::pill(PROGRESS_H);
                p.rect_filled(pr, r, cs.neutral.fill);
                let fill_w = (pr.width() * frac.clamp(0.0, 1.0)).round();
                if fill_w > 0.0 {
                    let fr = Rect::from_min_size(pr.min, vec2(fill_w, pr.height()));
                    p.rect_filled(fr, r, solid);
                }
            }
        });
    }
}

/// Direction A Tonal Property Sheet (`property_sheet::{Row, Props, State, Layout, Output}`):
/// quiet tonal card, muted label column, primary value column, subtle hairlines,
/// optional section headers, and click-to-copy row feedback.
pub mod property_sheet {
    use egui::{Color32, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
    use workspace_rs::style::phosphor;

    use crate::core::{FrameEffects, FrameInput, MeasureCtx, PaintCtx, Size as BoxSize};
    use crate::primitives::{button::FEEDBACK_SECS, interact::Interact, status::Tone};
    use crate::tokens::{
        ColorSystem, Contrast, IconVariant, Radii, ShapedText, Space, TextRole, Weight, hairline,
        lerp_color, paint_icon_centered, shape_role,
    };

    pub const ROW_HEIGHT_DEFAULT: f32 = 36.0;
    pub const ROW_HEIGHT_COMPACT: f32 = 32.0;
    const SECTION_HEIGHT: f32 = 28.0;
    const COPY_ICON_SIZE: f32 = 14.0;
    const COPY_SLOT_W: f32 = 24.0;

    #[derive(Clone, Copy, Debug)]
    pub struct Row<'a> {
        pub label: &'a str,
        pub value: &'a str,
        pub tone: Option<Tone>,
        pub copyable: bool,
        pub section: Option<&'a str>,
    }

    impl<'a> Row<'a> {
        pub const fn new(label: &'a str, value: &'a str) -> Self {
            Self { label, value, tone: None, copyable: false, section: None }
        }

        pub const fn tone(mut self, tone: Tone) -> Self {
            self.tone = Some(tone);
            self
        }

        pub const fn copyable(mut self, copyable: bool) -> Self {
            self.copyable = copyable;
            self
        }

        pub const fn section(mut self, section: &'a str) -> Self {
            self.section = Some(section);
            self
        }
    }

    #[derive(Clone, Copy, Debug)]
    pub struct Props<'a> {
        pub rows: &'a [Row<'a>],
        pub label_width: Option<f32>,
        pub compact: bool,
    }

    impl<'a> Props<'a> {
        pub const fn new(rows: &'a [Row<'a>]) -> Self {
            Self { rows, label_width: None, compact: false }
        }

        pub const fn label_width(mut self, width: f32) -> Self {
            self.label_width = Some(width);
            self
        }

        pub const fn compact(mut self, compact: bool) -> Self {
            self.compact = compact;
            self
        }

        #[inline]
        const fn row_height(&self) -> f32 {
            if self.compact { ROW_HEIGHT_COMPACT } else { ROW_HEIGHT_DEFAULT }
        }
    }

    #[derive(Clone, Debug, Default)]
    pub struct State {
        pub row_interacts: Vec<Interact>,
        copied_row: Option<(usize, f64)>,
    }

    impl State {
        pub const fn new() -> Self {
            Self { row_interacts: Vec::new(), copied_row: None }
        }

        pub fn copied_row_at(&self, now: f64) -> Option<usize> {
            let (idx, started) = self.copied_row?;
            let elapsed = now - started;
            ((0.0..FEEDBACK_SECS).contains(&elapsed)).then_some(idx)
        }
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Output {
        pub copied_index: Option<usize>,
        pub hovered_index: Option<usize>,
        pub effects: FrameEffects,
    }

    #[derive(Clone)]
    pub struct RowLayout {
        pub section_header: Option<(ShapedText, Rect)>,
        pub row_rect: Rect,
        pub label: (ShapedText, Rect, f32),
        pub value: (ShapedText, Rect, f32),
        pub copy_icon_center: Option<Pos2>,
        pub divider_y: Option<f32>,
    }

    #[derive(Clone)]
    pub struct Layout {
        pub rect: Rect,
        pub radius: f32,
        pub rows: Vec<RowLayout>,
    }

    impl Layout {
        #[inline]
        pub fn size(&self) -> BoxSize {
            BoxSize::new(self.rect.width(), self.rect.height())
        }

        pub fn at(mut self, origin: Pos2) -> Self {
            let delta = origin - self.rect.min;
            self.rect = self.rect.translate(delta);
            for r in &mut self.rows {
                if let Some((_, sr)) = &mut r.section_header {
                    *sr = sr.translate(delta);
                }
                r.row_rect = r.row_rect.translate(delta);
                r.label.1 = r.label.1.translate(delta);
                r.label.2 += delta.y;
                r.value.1 = r.value.1.translate(delta);
                r.value.2 += delta.y;
                if let Some(c) = &mut r.copy_icon_center {
                    *c += delta;
                }
                if let Some(dy) = &mut r.divider_y {
                    *dy += delta.y;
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
        let n = props.rows.len();
        if state.row_interacts.len() != n {
            state.row_interacts.resize(n, Interact::new());
        }

        let mut effects = FrameEffects::default();
        let mut copied_index = None;
        let mut hovered_index = None;

        for (i, (row, inter)) in props.rows.iter().zip(state.row_interacts.iter_mut()).enumerate() {
            let r_rect = layout.and_then(|l| l.rows.get(i)).map(|rl| rl.row_rect);
            let res = inter.handle_input(r_rect, row.copyable, false, input);
            effects.merge(res.effects);
            if res.hovered {
                hovered_index = Some(i);
            }
            if res.clicked && row.copyable {
                copied_index = Some(i);
                state.copied_row = Some((i, input.time));
                effects.request_repaint();
            }
        }

        Output { copied_index, hovered_index, effects }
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
        let w = width.max(160.0);
        let pad_x = Space::S16.pts();
        let pad_y = Space::S4.pts();
        let col_gap = Space::S12.pts();
        let inner_w = (w - pad_x * 2.0).max(64.0);
        let label_col_w = props
            .label_width
            .unwrap_or_else(|| (inner_w * 0.36).clamp(80.0, 160.0))
            .min(inner_w * 0.55);
        let row_h = props.row_height();

        let mut y = origin.y + pad_y;
        let mut rows = Vec::with_capacity(props.rows.len());

        for (i, row) in props.rows.iter().enumerate() {
            let section_header = row.section.map(|sec| {
                if i > 0 {
                    y += Space::S4.pts();
                }
                let sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), sec, inner_w, 1);
                let top = sh.metrics.box_top_for_optical_center(y + SECTION_HEIGHT * 0.5);
                let sr = Rect::from_min_size(pos2(origin.x + pad_x, top), sh.size().to_vec2());
                y += SECTION_HEIGHT;
                (sh, sr)
            });

            let divider_y = if i > 0 && section_header.is_none() { Some(y) } else { None };
            let row_rect = Rect::from_min_size(pos2(origin.x, y), vec2(w, row_h));
            let cy = row_rect.center().y;

            let lbl_sh = shape_role(m, TextRole::Body, Some(Weight::Regular), row.label, label_col_w, 1);
            let lbl_top = lbl_sh.metrics.box_top_for_optical_center(cy);
            let lbl_base = lbl_sh.metrics.baseline_y_from_top(lbl_top);
            let lbl_rect = Rect::from_min_size(pos2(origin.x + pad_x, lbl_top), lbl_sh.size().to_vec2());

            let val_left = origin.x + pad_x + label_col_w + col_gap;
            let copy_reserve = if row.copyable { COPY_SLOT_W + Space::S4.pts() } else { 0.0 };
            let val_max_w = (origin.x + w - pad_x - copy_reserve - val_left).max(32.0);
            let val_sh = shape_role(m, TextRole::Body, Some(Weight::Regular), row.value, val_max_w, 1);
            let val_top = val_sh.metrics.box_top_for_optical_center(cy);
            let val_base = val_sh.metrics.baseline_y_from_top(val_top);
            let val_rect = Rect::from_min_size(pos2(val_left, val_top), val_sh.size().to_vec2());

            let copy_icon_center = row.copyable.then(|| {
                pos2(origin.x + w - pad_x - COPY_SLOT_W * 0.5, cy)
            });

            rows.push(RowLayout {
                section_header,
                row_rect,
                label: (lbl_sh, lbl_rect, lbl_base),
                value: (val_sh, val_rect, val_base),
                copy_icon_center,
                divider_y,
            });
            y += row_h;
        }

        let natural_h = (y - origin.y + pad_y).ceil().max(row_h);
        let final_h = assigned_h.map_or(natural_h, |ah| ah.max(natural_h));
        Layout {
            rect: Rect::from_min_size(origin, vec2(w, final_h)),
            radius: Radii::SURFACE,
            rows,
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
        p.rect_filled(layout.rect, layout.radius, cs.neutral.subtle);
        if hc {
            p.rect_stroke(
                layout.rect,
                layout.radius,
                Stroke::new(1.0, cs.neutral.border),
                StrokeKind::Inside,
            );
        }

        let inset_x = Space::S16.pts();
        for (i, (row, rl)) in props.rows.iter().zip(layout.rows.iter()).enumerate() {
            if let Some((sec_sh, sec_r)) = &rl.section_header {
                sec_sh.paint_at(p, sec_r.min, cs.neutral.text_muted);
            }

            if let Some(dy) = rl.divider_y {
                p.line_segment(
                    [pos2(layout.rect.left() + inset_x, dy), pos2(layout.rect.right() - inset_x, dy)],
                    hairline(cs),
                );
            }

            let hover_e = state.row_interacts.get(i).map_or(0.0, |it| p.sample(it.hover_channel()));
            let press_e = state.row_interacts.get(i).map_or(0.0, |it| p.sample(it.press_channel()));

            if row.copyable && hover_e.max(press_e) > 0.005 {
                let wash = lerp_color(
                    lerp_color(Color32::TRANSPARENT, cs.neutral.fill, hover_e),
                    cs.neutral.fill_active,
                    press_e,
                );
                let hover_rect = rl.row_rect.shrink2(vec2(Space::S4.pts(), 1.0));
                p.rect_filled(hover_rect, Radii::inner(layout.radius, Space::S4.pts()), wash);
            }

            rl.label.0.paint_at(p, rl.label.1.min, cs.neutral.text_muted);

            let val_ink = row
                .tone
                .map_or(cs.neutral.text_primary, |t| t.colors(cs).2);
            rl.value.0.paint_at(p, rl.value.1.min, val_ink);

            if let Some(c) = rl.copy_icon_center {
                let active_copy = state.copied_row.and_then(|(idx, started)| {
                    if idx == i && (0.0..FEEDBACK_SECS).contains(&(p.time - started)) {
                        Some(started)
                    } else {
                        None
                    }
                });
                if let Some(started) = active_copy {
                    p.invalid_after(started + FEEDBACK_SECS);
                    paint_icon_centered(
                        p,
                        c,
                        phosphor::CHECK,
                        COPY_ICON_SIZE,
                        IconVariant::Regular,
                        cs.success().ink,
                    );
                } else {
                    let ink = lerp_color(cs.neutral.text_muted, cs.neutral.text_primary, hover_e);
                    paint_icon_centered(
                        p,
                        c,
                        phosphor::COPY,
                        COPY_ICON_SIZE,
                        IconVariant::Regular,
                        ink.gamma_multiply(0.55 + 0.45 * hover_e),
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use egui::{LayerId, Order, Vec2, pos2};
    use workspace_rs::style::phosphor;
    use workspace_rs::theme::palette_v2::Mode;

    use super::*;
    use crate::core::{FrameInput, MeasureCtx, PaintCtx};
    use crate::primitives::{button::FEEDBACK_SECS, status::Tone};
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
    fn callout_layout_action_click_and_contrast_paint() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let props = callout::Props::new(Tone::Warning, "Offline changes pending")
            .body("3 notes will sync automatically once your connection returns.")
            .with_default_icon()
            .action_label("Retry");
        let lay = callout::layout(&props, pos2(12.0, 20.0), 420.0, &m);
        assert!(lay.icon_center.is_some());
        assert!(lay.body.is_some());
        assert!(lay.action_btn.is_some());
        assert!(lay.rail_rect.left() >= lay.rect.left());
        assert!(lay.rail_rect.height() > 0.0);

        let mut st = callout::State::new();
        let btn_c = lay.action_btn.as_ref().unwrap().rect.center();
        callout::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(1.0, 0.016, Vec2::ZERO).with_primary_down(btn_c, true));
        let out = callout::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(1.05, 0.016, Vec2::ZERO).with_primary_release(btn_c));
        assert!(out.action_clicked);

        for contrast in [Contrast::Standard, Contrast::High] {
            let cs = ColorSystem::derive_with_contrast(ThemeSeed::mnemonic(), Mode::Dark, contrast);
            let painter = ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::unique("co")));
            let mut p = PaintCtx::new(painter, 2.0);
            callout::paint(&st, &props, &lay, &cs, &mut p);
            assert_eq!(p.valid_until, None);
        }
    }

    #[test]
    fn empty_state_centers_content_and_triggers_primary_action() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let props = empty_state::Props::new("No matching notes")
            .icon(phosphor::SEARCH)
            .description("Try a broader keyword or clear active tag filters.")
            .action_label("Clear filters")
            .tone(Tone::Accent);
        let bounds = egui::Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(480.0, 320.0));
        let lay = empty_state::layout_in(&props, bounds, &m);
        assert_eq!(lay.rect, bounds);
        assert!(lay.icon_plate.is_some());
        assert!(lay.action_btn.is_some());
        // Heading is horizontally centered
        let hc = lay.heading.1.center().x;
        assert!((hc - bounds.center().x).abs() < 2.0);

        let mut st = empty_state::State::new();
        let bc = lay.action_btn.as_ref().unwrap().rect.center();
        empty_state::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(1.0, 0.016, Vec2::ZERO).with_primary_down(bc, true));
        let out = empty_state::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(1.05, 0.016, Vec2::ZERO).with_primary_release(bc));
        assert!(out.action_clicked);
    }

    #[test]
    fn toast_presence_animates_actions_fire_and_dismiss_closes() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let props = toast::Props::new(Tone::Success, "Moved note to Archive")
            .action_label("Undo")
            .dismissible(true)
            .remaining(0.65);
        let lay = toast::layout(&props, pos2(40.0, 400.0), &m);
        assert!(lay.indicator_center.is_some());
        assert!(lay.action_btn.is_some());
        assert!(lay.dismiss_btn.is_some());
        assert!(lay.progress_rect.is_some());

        let mut st = toast::State::closed();
        st.show(1.0);
        let cs = ColorSystem::derive_with_contrast(ThemeSeed::mnemonic(), Mode::Light, Contrast::High);
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::unique("toast")));

        // Mid-entrance schedules next frame
        let mut p_in = PaintCtx::new(painter.clone(), 1.05);
        toast::paint(&st, &props, &lay, &cs, &mut p_in);
        assert!(p_in.valid_until.is_some());

        // Settled open schedules zero repaints
        let mut p_settled = PaintCtx::new(painter.clone(), 2.0);
        toast::paint(&st, &props, &lay, &cs, &mut p_settled);
        assert_eq!(p_settled.valid_until, None);

        // Action button click
        let ac = lay.action_btn.as_ref().unwrap().rect.center();
        toast::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(2.1, 0.016, Vec2::ZERO).with_primary_down(ac, true));
        let o_act = toast::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(2.15, 0.016, Vec2::ZERO).with_primary_release(ac));
        assert!(o_act.action_clicked);
        assert!(!o_act.dismissed);

        // Dismiss button click triggers Presence exit
        let dc = lay.dismiss_btn.as_ref().unwrap().rect.center();
        toast::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(2.2, 0.016, Vec2::ZERO).with_primary_down(dc, true));
        let o_dis = toast::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(2.25, 0.016, Vec2::ZERO).with_primary_release(dc));
        assert!(o_dis.dismissed);
        assert!(!st.is_open());

        // Closed toast settles back to zero repaints
        let mut p_gone = PaintCtx::new(painter, 3.0);
        toast::paint(&st, &props, &lay, &cs, &mut p_gone);
        assert_eq!(p_gone.valid_until, None);
    }

    #[test]
    fn property_sheet_layout_copy_feedback_and_idle_invalidation() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);
        let rows = [
            property_sheet::Row::new("Status", "Synced").tone(Tone::Success).section("VAULT"),
            property_sheet::Row::new("File ID", "f8a2-9c10").copyable(true),
            property_sheet::Row::new("Path", "/notes/roadmap.md").copyable(true),
        ];
        let props = property_sheet::Props::new(&rows);
        let lay = property_sheet::layout(&props, pos2(10.0, 10.0), 340.0, &m);
        assert_eq!(lay.rows.len(), 3);
        assert!(lay.rows[0].section_header.is_some());
        assert!(lay.rows[0].divider_y.is_none());
        assert!(lay.rows[1].divider_y.is_some());
        assert!(lay.rows[1].copy_icon_center.is_some());
        assert!(lay.rows[0].copy_icon_center.is_none());

        let mut st = property_sheet::State::new();
        // Click row 1 to copy
        let r1c = lay.rows[1].row_rect.center();
        property_sheet::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(1.0, 0.016, Vec2::ZERO).with_primary_down(r1c, true));
        let out = property_sheet::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(1.05, 0.016, Vec2::ZERO).with_primary_release(r1c));
        assert_eq!(out.copied_index, Some(1));
        assert_eq!(st.copied_row_at(1.2), Some(1));

        // Once hover/press springs settle during checkmark hold, paint schedules wake
        // strictly at feedback end (no busy-looping).
        let cs = ColorSystem::derive_with_contrast(ThemeSeed::mnemonic(), Mode::Dark, Contrast::High);
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::unique("ps")));
        let mut p_fb = PaintCtx::new(painter.clone(), 1.6);
        property_sheet::paint(&st, &props, &lay, &cs, &mut p_fb);
        assert!(
            p_fb.valid_until.is_some_and(|t| (t - (1.05 + FEEDBACK_SECS)).abs() < 1e-6),
            "expected wake at {}, got {:?}",
            1.05 + FEEDBACK_SECS,
            p_fb.valid_until
        );

        // After feedback window and hover settle, paint is completely idle.
        property_sheet::handle_input(&mut st, &props, Some(&lay), &FrameInput::idle(2.0, 0.016, Vec2::ZERO));
        let mut p_idle = PaintCtx::new(painter, 4.0);
        property_sheet::paint(&st, &props, &lay, &cs, &mut p_idle);
        assert_eq!(p_idle.valid_until, None);
    }

    #[test]
    fn narrow_callout_stacks_action_and_non_copyable_sheet_row_ignores_clicks() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 0.0);

        // Narrow callout stacks action button below body instead of overlapping
        let props = callout::Props::new(Tone::Danger, "Sync conflict")
            .body("A newer version exists on the server.")
            .action_label("Inspect diff");
        let lay = callout::layout(&props, pos2(0.0, 0.0), 200.0, &m);
        let body_rect = lay.body.as_ref().unwrap().1;
        let btn_rect = lay.action_btn.as_ref().unwrap().rect;
        assert!(btn_rect.top() >= body_rect.bottom());

        // Non-copyable property_sheet row ignores clicks
        let rows = [property_sheet::Row::new("Version", "26.12.21")];
        let ps_props = property_sheet::Props::new(&rows).compact(true);
        let ps_lay = property_sheet::layout(&ps_props, pos2(0.0, 0.0), 280.0, &m);
        assert_eq!(ps_lay.rows[0].row_rect.height(), property_sheet::ROW_HEIGHT_COMPACT);
        let mut ps_st = property_sheet::State::new();
        let c = ps_lay.rows[0].row_rect.center();
        property_sheet::handle_input(&mut ps_st, &ps_props, Some(&ps_lay), &FrameInput::idle(1.0, 0.016, Vec2::ZERO).with_primary_down(c, true));
        let out = property_sheet::handle_input(&mut ps_st, &ps_props, Some(&ps_lay), &FrameInput::idle(1.05, 0.016, Vec2::ZERO).with_primary_release(c));
        assert_eq!(out.copied_index, None);
    }
}
