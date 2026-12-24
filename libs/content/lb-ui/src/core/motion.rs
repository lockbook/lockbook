//! Three zero-bounce spring speeds, two presence styles, and composable paint transforms.
//!
//! # Goals & Challenges
//!
//! Motion has two jobs: confirming an action and showing where things came from
//! or went. When every widget picks its own timing, the app feels uneven, and
//! simple curves snap awkwardly when you reverse them mid-flight.
//!
//! Motion also needs to stay out of your way—keyboard shortcuts, folder
//! switches, and lists should cut instantly—while letting any parent fade or
//! reveal any child without modifying the child.
//!
//! # Alternatives Considered
//!
//! Fixed ease-out curves are simple, but reversing mid-flight snaps velocity
//! backward and leaves a mechanical kink.
//!
//! Staggered list cascades and dropping paper exits look lively in demos, but
//! add lag to everyday keyboard work and feel dated on desktop.
//!
//! Closed-form zero-bounce springs with two presence styles stay calm, reverse
//! smoothly, and keep idle phases asleep.
//!
//! # Approach
//!
//! Every animated change uses one of three critically damped (zero-bounce)
//! spring speeds: Quick (120ms) for hover-in, press, and fast exits; Smooth
//! (220ms) for hover settle, anchored surfaces, and sliding thumbs; and Gentle
//! (320ms) for larger moves like sidebars and camera glides. Keyboard actions,
//! folder switches, and tree expansion stay instant (0ms), and spinners wait
//! 160ms before appearing.
//!
//! Showing and hiding uses two styles: Fade (opacity in place for hover chrome,
//! tooltips, modals, and presence avatars) and Anchored (a 4–6pt slide from its
//! trigger or screen edge on enter, then a quick in-place fade on exit). The
//! paint context carries nested opacity and offset so any parent wraps any child
//! transparently.
//!
//! # Implementation
//!
//! Each channel stores a closed-form spring rule updated only on real input
//! events, preserving velocity on reversals. Paint evaluates rules at the frame
//! clock, applies nested opacity and offset across child shapes and text, and
//! reports valid_until so input and layout stay asleep while visuals animate.
//!
//! ```ignore
//! // Input (runs only on events):
//! state.toast.set_open(true, input.time); // or snap_open(true) for 0ms keyboard
//! // Paint (abstract parent-to-child composition):
//! p.with_presence(&state.toast, |p| {
//!     badge::paint(&badge_props, &layout.badge, cs, p);
//!     button::paint(&state.undo, &btn_props, &layout.undo, cs, p);
//! });
//! ```

use std::f32::consts::TAU;

use egui::{Vec2, vec2};

/// Lockbook's 3-token rhythmic motion scale (critically damped, zero bounce).
///
/// Parameterized by perceptual duration (`ω = 2π / duration`), matching Apple's
/// `.spring(duration:bounce: 0)` model: reaches ~98.6% at `duration` with zero
/// overshoot and smooth velocity continuity when interrupted mid-flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MotionToken {
    /// ~120ms — hover-in, press, fast exits, and hover-revealed micro-chrome.
    Quick,
    /// ~220ms — hover-out settle, anchored enters (menus/toasts), sliding thumbs.
    Smooth,
    /// ~320ms — larger spatial moves (sidebar slide, sheets, camera fit/glide).
    Gentle,
}

impl MotionToken {
    /// Perceptual settle duration in seconds (~98.6% complete at `t = duration`).
    #[inline]
    pub const fn duration(self) -> f32 {
        match self {
            Self::Quick => 0.120,
            Self::Smooth => 0.220,
            Self::Gentle => 0.320,
        }
    }

    /// Critically damped angular frequency `ω = 2π / duration`.
    #[inline]
    pub const fn omega(self) -> f32 {
        TAU / self.duration()
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Quick => "Quick",
            Self::Smooth => "Smooth",
            Self::Gentle => "Gentle",
        }
    }
}

/// Delay before revealing a loading spinner so fast local operations never flash.
pub const SPINNER_DELAY_SECS: f32 = 0.160;

/// Quartic ease-out (`1 - (1 - u)^4`) used for fixed-window micro-feedback (e.g. copy check).
#[inline]
pub fn ease_out_quart(u: f32) -> f32 {
    let inv = 1.0 - u.clamp(0.0, 1.0);
    1.0 - inv * inv * inv * inv
}

/// Earliest of two optional invalidation timestamps (`None` = valid indefinitely).
#[inline]
pub fn earliest_time(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

/// Closed-form critically damped spring (`bounce = 0`) evaluated purely at `now`.
///
/// Solution to `x'' + 2ωx' + ω²(x - to) = 0`:
/// `x(t) = to + (c1 + c2 · t) · e^(-ωt)`, where `c1 = from - to` and `c2 = v0 + ω·c1`.
///
/// Mutated **only** when an input event calls [`set_target`](Self::set_target)
/// or [`snap`](Self::snap). Paint (or layout) calls [`sample`](Self::sample)
/// and [`valid_until`](Self::valid_until) on `&self` without waking `handle_input`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnimChannel {
    from: f32,
    to: f32,
    v0: f32,
    start_time: f64,
    duration: f32,
}

impl AnimChannel {
    pub const fn settled(value: f32) -> Self {
        Self { from: value, to: value, v0: 0.0, start_time: 0.0, duration: 0.0 }
    }

    #[inline]
    pub const fn target(self) -> f32 {
        self.to
    }

    /// Jump immediately to `value` with zero velocity and no animation in flight.
    pub fn snap(&mut self, value: f32) {
        self.from = value;
        self.to = value;
        self.v0 = 0.0;
        self.start_time = 0.0;
        self.duration = 0.0;
    }

    /// Start or redirect toward `target` using one of the 3 [`MotionToken`] speeds.
    ///
    /// Captures both `sample(now)` and `velocity(now)` so mid-flight reversals
    /// keep C¹ velocity continuity with zero snap or bounce.
    pub fn set_target(&mut self, target: f32, now: f64, token: MotionToken) {
        self.set_target_secs(target, now, token.duration());
    }

    /// Start or redirect toward `target` over a perceptual `duration` (seconds).
    pub fn set_target_secs(&mut self, target: f32, now: f64, duration: f32) {
        if (target - self.to).abs() <= 1e-4 {
            return;
        }
        let cur = self.sample(now);
        let vel = self.velocity(now);
        let delta = (target - cur).abs();
        if duration <= 0.001 || (delta <= 1e-4 && vel.abs() <= 1e-3) {
            self.snap(target);
            return;
        }
        self.from = cur;
        self.to = target;
        self.v0 = vel;
        self.start_time = now;
        self.duration = duration;
    }

    #[inline]
    fn omega(self) -> f32 {
        TAU / self.duration.max(0.001)
    }

    #[inline]
    fn settle_tolerance(self) -> f32 {
        let span = (self.to - self.from).abs().max(1.0);
        0.001 * span
    }

    #[inline]
    fn eval_raw(self, elapsed: f32) -> (f32, f32) {
        let w = self.omega();
        let c1 = self.from - self.to;
        let c2 = self.v0 + w * c1;
        let decay = (-w * elapsed).exp();
        let disp = (c1 + c2 * elapsed) * decay;
        let vel = (c2 - w * (c1 + c2 * elapsed)) * decay;
        (self.to + disp, vel)
    }

    #[inline]
    fn is_settled_at(self, now: f64) -> bool {
        if self.duration <= 0.001 {
            return true;
        }
        if (self.to - self.from).abs() <= 1e-4 && self.v0.abs() <= 1e-3 {
            return true;
        }
        let elapsed = (now - self.start_time) as f32;
        if elapsed < 0.0 {
            return false;
        }
        if elapsed >= self.duration * 2.0 {
            return true;
        }
        let (x, v) = self.eval_raw(elapsed);
        let tol = self.settle_tolerance();
        (x - self.to).abs() <= tol && v.abs() <= tol * self.omega()
    }

    /// Purely evaluate the spring's position at timestamp `now` (seconds).
    #[inline]
    pub fn sample(self, now: f64) -> f32 {
        if self.duration <= 0.001 {
            return self.to;
        }
        let elapsed = (now - self.start_time) as f32;
        if elapsed <= 0.0 {
            return self.from;
        }
        if self.is_settled_at(now) {
            return self.to;
        }
        self.eval_raw(elapsed).0
    }

    /// Purely evaluate the spring's velocity (`units/sec`) at timestamp `now`.
    #[inline]
    pub fn velocity(self, now: f64) -> f32 {
        if self.duration <= 0.001 {
            return 0.0;
        }
        let elapsed = (now - self.start_time) as f32;
        if elapsed <= 0.0 {
            return self.v0;
        }
        if self.is_settled_at(now) {
            return 0.0;
        }
        self.eval_raw(elapsed).1
    }

    /// When a frame drawn at `now` stops being valid:
    /// - `None` if settled (sleep until next input event),
    /// - `Some(start_time)` if scheduled to begin in the future,
    /// - `Some(now)` if actively moving (draw again on next display refresh).
    #[inline]
    pub fn valid_until(self, now: f64) -> Option<f64> {
        if self.is_settled_at(now) {
            return None;
        }
        if now < self.start_time {
            Some(self.start_time)
        } else {
            Some(now)
        }
    }
}

/// How a [`Presence`] surface appears and disappears.
///
/// Two primitives cover Lockbook's entire surface vocabulary:
/// - **Fade** ([`Self::FADE`], [`Self::FADE_SMOOTH`]): pure opacity in place (`0pt` travel)
///   for hover-revealed chrome, tooltips, modals/scrim, and live presence avatars.
/// - **Anchored** ([`Self::MENU`], [`Self::TOAST`], [`Self::from_top`], etc.): `Smooth`
///   fade + subtle `4–6pt` directional slide from the anchor/screen edge on enter,
///   and a crisp `Quick` fade in place on exit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PresenceStyle {
    /// Spring speed when entering.
    pub enter: MotionToken,
    /// Spring speed when exiting (typically `Quick` so dismissal stays out of the way).
    pub exit: MotionToken,
    /// Starting offset on enter (logical pts), settling to `Vec2::ZERO` at rest.
    pub enter_offset: Vec2,
}

impl PresenceStyle {
    /// Pure opacity fade in place (`Quick` in / `Quick` out, `0pt` travel).
    pub const FADE: Self = Self {
        enter: MotionToken::Quick,
        exit: MotionToken::Quick,
        enter_offset: Vec2::ZERO,
    };

    /// Calmer in-place fade (`Smooth` in / `Quick` out, `0pt` travel) for modals/scrims.
    pub const FADE_SMOOTH: Self = Self {
        enter: MotionToken::Smooth,
        exit: MotionToken::Quick,
        enter_offset: Vec2::ZERO,
    };

    /// Popover or menu anchored below its trigger (`Smooth` 4pt drop-in, `Quick` fade-out).
    pub const MENU: Self = Self::from_top(4.0);

    /// Toast anchored to the bottom edge (`Smooth` 6pt rise-in, `Quick` fade-out).
    pub const TOAST: Self = Self::from_bottom(6.0);

    /// Directional reveal starting at `enter_offset` and settling to `(0, 0)`.
    pub const fn anchored(enter_offset: Vec2) -> Self {
        Self { enter: MotionToken::Smooth, exit: MotionToken::Quick, enter_offset }
    }

    /// Starts `dist` pt above rest and settles downward (menus below a button).
    pub const fn from_top(dist: f32) -> Self {
        Self::anchored(vec2(0.0, -dist))
    }

    /// Starts `dist` pt below rest and rises into place (toasts, bottom popovers).
    pub const fn from_bottom(dist: f32) -> Self {
        Self::anchored(vec2(0.0, dist))
    }

    /// Starts `dist` pt left of rest and slides right into place.
    pub const fn from_left(dist: f32) -> Self {
        Self::anchored(vec2(-dist, 0.0))
    }

    /// Starts `dist` pt right of rest and slides left into place.
    pub const fn from_right(dist: f32) -> Self {
        Self::anchored(vec2(dist, 0.0))
    }
}

/// Visual pose sampled from a [`Presence`] rule at timestamp `now`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PresencePose {
    /// Opacity in `0.0..=1.0`.
    pub alpha: f32,
    /// Translation offset in logical pts (settles to `Vec2::ZERO` at rest).
    pub offset: Vec2,
    /// `true` while visible (`alpha > 0.001`).
    pub visible: bool,
    /// When this pose stops being valid (`None` = settled, `Some(now)` = moving).
    pub valid_until: Option<f64>,
}

/// Composable enter/exit rule built directly on [`AnimChannel`] springs.
///
/// Mutated **only** when visibility changes (`set_open` for spring transitions,
/// `snap_open` for `0ms` keyboard cuts). Evaluated purely at `now` during `paint()`
/// via [`PaintCtx::with_presence`](crate::core::PaintCtx::with_presence).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Presence {
    open: bool,
    style: PresenceStyle,
    alpha: AnimChannel,
    slide: AnimChannel,
}

impl Default for Presence {
    fn default() -> Self {
        Self::new(false, PresenceStyle::FADE)
    }
}

impl Presence {
    pub const fn new(open: bool, style: PresenceStyle) -> Self {
        Self {
            open,
            style,
            alpha: AnimChannel::settled(if open { 1.0 } else { 0.0 }),
            slide: AnimChannel::settled(if open { 0.0 } else { 1.0 }),
        }
    }

    pub const fn fade(open: bool) -> Self {
        Self::new(open, PresenceStyle::FADE)
    }

    pub const fn anchored(open: bool, offset: Vec2) -> Self {
        Self::new(open, PresenceStyle::anchored(offset))
    }

    #[inline]
    pub const fn is_open(self) -> bool {
        self.open
    }

    #[inline]
    pub const fn style(self) -> PresenceStyle {
        self.style
    }

    /// Start or reverse an enter/exit transition at `now` (no-op if unchanged).
    pub fn set_open(&mut self, open: bool, now: f64) {
        if open == self.open {
            return;
        }
        let cur_alpha = self.alpha.sample(now);
        self.open = open;
        if open {
            if self.style.enter_offset != Vec2::ZERO {
                if cur_alpha <= 0.001 {
                    self.slide.snap(1.0);
                }
                self.slide.set_target(0.0, now, self.style.enter);
            } else {
                self.slide.snap(0.0);
            }
            self.alpha.set_target(1.0, now, self.style.enter);
        } else {
            // Fast fade in place on exit — never drops awkwardly downward.
            self.alpha.set_target(0.0, now, self.style.exit);
        }
    }

    /// Immediately show or hide with zero animation (e.g. `0ms` keyboard-triggered menus).
    pub fn snap_open(&mut self, open: bool) {
        self.open = open;
        self.alpha.snap(if open { 1.0 } else { 0.0 });
        self.slide.snap(if open { 0.0 } else { 1.0 });
    }

    /// Purely evaluate opacity, directional offset, and `valid_until` at `now`.
    pub fn pose(self, now: f64) -> PresencePose {
        let alpha = self.alpha.sample(now).clamp(0.0, 1.0);
        let visible = alpha > 0.001;
        let offset = if self.style.enter_offset == Vec2::ZERO {
            Vec2::ZERO
        } else {
            self.style.enter_offset * self.slide.sample(now)
        };
        let slide_valid = if visible && self.style.enter_offset != Vec2::ZERO {
            self.slide.valid_until(now)
        } else {
            None
        };
        PresencePose {
            alpha,
            offset,
            visible,
            valid_until: earliest_time(self.alpha.valid_until(now), slide_valid),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anim_channel_is_pure_rule_with_exact_valid_until() {
        let mut ch = AnimChannel::settled(0.0);
        assert_eq!(ch.valid_until(1.0), None);

        // Input starts the critically damped spring once; never overshoots from rest.
        ch.set_target(1.0, 1.0, MotionToken::Quick);
        assert_eq!(ch.sample(1.0), 0.0);
        assert_eq!(ch.valid_until(1.0), Some(1.0));

        for step in 1..=20 {
            let t = 1.0 + step as f64 * 0.01;
            let v = ch.sample(t);
            assert!((0.0..=1.0).contains(&v), "overshot at t={t}: {v}");
        }
        assert!(ch.sample(1.06) > 0.75);
        assert_eq!(ch.sample(1.30), 1.0);
        assert_eq!(ch.valid_until(1.30), None);
    }

    #[test]
    fn anim_channel_reverses_mid_flight_with_c1_velocity_continuity() {
        let mut ch = AnimChannel::settled(0.0);
        ch.set_target(1.0, 0.0, MotionToken::Smooth);
        let mid_x = ch.sample(0.06);
        let mid_v = ch.velocity(0.06);
        assert!(mid_v > 0.0);

        ch.set_target(0.0, 0.06, MotionToken::Smooth);
        assert!((ch.sample(0.06) - mid_x).abs() < 1e-5);
        assert!((ch.velocity(0.06) - mid_v).abs() < 1e-4);
        assert_eq!(ch.valid_until(0.06), Some(0.06));
        assert_eq!(ch.sample(0.60), 0.0);
        assert_eq!(ch.valid_until(0.60), None);
    }

    #[test]
    fn presence_fade_stays_in_place_and_settles() {
        let mut fade = Presence::fade(false);
        assert!(!fade.pose(0.0).visible);
        assert_eq!(fade.pose(0.0).valid_until, None);

        fade.set_open(true, 1.0);
        let mid = fade.pose(1.05);
        assert!(mid.visible && mid.alpha > 0.4 && mid.alpha < 1.0);
        assert_eq!(mid.offset, Vec2::ZERO);
        assert_eq!(mid.valid_until, Some(1.05));

        let settled = fade.pose(1.35);
        assert!(settled.visible && settled.alpha == 1.0 && settled.offset == Vec2::ZERO);
        assert_eq!(settled.valid_until, None);

        // Keyboard instant snap settles immediately with zero repaints.
        fade.snap_open(false);
        let snapped = fade.pose(1.35);
        assert!(!snapped.visible && snapped.alpha == 0.0 && snapped.valid_until.is_none());
    }

    #[test]
    fn presence_anchored_slides_from_edge_on_enter_and_fades_in_place_on_exit() {
        let mut toast = Presence::new(false, PresenceStyle::TOAST);
        toast.set_open(true, 1.0);

        // Enters from below (+6pt -> 0pt) using Smooth spring.
        let mid_in = toast.pose(1.08);
        assert!(mid_in.visible && mid_in.alpha > 0.0 && mid_in.alpha < 1.0);
        assert!(mid_in.offset.y > 0.0 && mid_in.offset.y < 6.0);
        assert_eq!(mid_in.valid_until, Some(1.08));

        let open = toast.pose(1.50);
        assert!(open.visible && open.alpha == 1.0 && open.offset == Vec2::ZERO);
        assert_eq!(open.valid_until, None);

        // Exits quickly in place (zero downward drop-out).
        toast.set_open(false, 2.0);
        let mid_out = toast.pose(2.05);
        assert!(mid_out.visible && mid_out.alpha < 0.6);
        assert_eq!(mid_out.offset, Vec2::ZERO);
        assert_eq!(mid_out.valid_until, Some(2.05));

        let gone = toast.pose(2.30);
        assert!(!gone.visible && gone.valid_until.is_none());
    }
}
