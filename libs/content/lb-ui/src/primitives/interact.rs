//! Leaf pointer hover, press capture, drag-off cancel, and spring feel.
//!
//! # Goals & Challenges
//!
//! Buttons, list rows, tabs, and icon toggles all need the exact same pointer
//! feel: pressing then dragging off must cancel a click, hovering or releasing
//! should ease smoothly without mutating state during paint, and hover physics
//! must stay isolated from the action surface so multiple controls can bind to
//! one action independently.
//!
//! # Approach
//!
//! Keep Interact strictly leaf-scoped with a clean commit boundary: it owns
//! pointer hover, press capture, cursor hints, and two closed-form spring
//! channels (Quick on hover-in/press, Smooth on hover-out), while knowing
//! nothing about ActionIds, shortcuts, or modals. Only two tiny signals cross
//! the seam: interactive (!disabled) and read-only focused flow down, while
//! pressed_down (focus claim) and clicked (semantic commit) flow up.
//!
//! # Implementation
//!
//! handle_input runs strictly in the input phase against the previous frame's
//! Rect (respecting occluded pointer snapshots from overlays) and returns a
//! plain interact::Output. Hover and canceled drags stay local; only clicked
//! crosses into ActionId dispatch.
//!
//! ```ignore
//! let out = state.interact.handle_input(rect, interactive, focused, input);
//! if out.pressed_down { focus_slot.focus(id); }
//! if out.clicked { dispatch(action_id); }
//! ```

use egui::{CursorIcon, Rect};

use crate::core::{AnimChannel, FrameEffects, FrameInput, MotionToken};

/// Retained per-instance pointer interaction state owned by a leaf control.
///
/// Focus ownership lives in the enclosing container's [`crate::core::FocusSlot`],
/// not here; parents pass `focused: bool` into [`Interact::handle_input`] so
/// this leaf can report `:focus-visible` without owning or duplicating focus state.
#[derive(Clone, Copy, Debug, Default)]
pub struct Interact {
    hovered: bool,
    pressed: bool,
    hover_anim: AnimChannel,
    press_anim: AnimChannel,
}

/// Output of one frame's [`Interact::handle_input`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Output {
    /// True on the frame a captured primary pointer released inside `rect`.
    pub clicked: bool,
    /// True on the frame primary pointer transitioned up → down inside `rect`.
    /// Enclosing containers read this to move their [`crate::core::FocusSlot`] here.
    pub pressed_down: bool,
    pub hovered: bool,
    pub pressed: bool,
    /// True when the parent reports `focused` and the latest navigation was
    /// keyboard-driven (`:focus-visible`).
    pub show_focus_ring: bool,
    pub effects: FrameEffects,
}

impl Interact {
    pub const fn new() -> Self {
        Self {
            hovered: false,
            pressed: false,
            hover_anim: AnimChannel::settled(0.0),
            press_anim: AnimChannel::settled(0.0),
        }
    }

    /// Construct a static preview state (for component-library state matrices).
    pub const fn preview(hover: f32, press: f32) -> Self {
        Self {
            hovered: hover > 0.5,
            pressed: press > 0.5,
            hover_anim: AnimChannel::settled(hover),
            press_anim: AnimChannel::settled(press),
        }
    }

    #[inline]
    pub const fn hover_channel(&self) -> &AnimChannel {
        &self.hover_anim
    }

    #[inline]
    pub const fn press_channel(&self) -> &AnimChannel {
        &self.press_anim
    }

    #[inline]
    pub fn hover_at(&self, now: f64) -> f32 {
        self.hover_anim.sample(now)
    }

    #[inline]
    pub fn press_at(&self, now: f64) -> f32 {
        self.press_anim.sample(now)
    }

    #[inline]
    pub const fn hovered(self) -> bool {
        self.hovered
    }

    #[inline]
    pub const fn pressed(self) -> bool {
        self.pressed
    }

    /// Run the **input** phase against `rect` (from the previous frame's layout).
    ///
    /// `focused` is supplied read-only from the enclosing container's focus path;
    /// keyboard activation (`Enter`/`Space`) and shortcuts are routed by
    /// [`crate::core::focus`] rather than sniffed directly by leaves.
    pub fn handle_input(
        &mut self,
        rect: Option<Rect>,
        interactive: bool,
        focused: bool,
        input: &FrameInput,
    ) -> Output {
        let mut effects = FrameEffects::default();

        if !interactive {
            let changed = self.hovered || self.pressed;
            self.hovered = false;
            self.pressed = false;
            let prev_h = self.hover_anim.target();
            let prev_p = self.press_anim.target();
            self.hover_anim.set_target(0.0, input.time, MotionToken::Smooth);
            self.press_anim.set_target(0.0, input.time, MotionToken::Quick);
            if changed || prev_h != 0.0 || prev_p != 0.0 {
                effects.request_repaint();
            }
            return Output {
                clicked: false,
                pressed_down: false,
                hovered: false,
                pressed: false,
                show_focus_ring: false,
                effects,
            };
        }

        let over = rect
            .zip(input.pointer.pos)
            .is_some_and(|(r, p)| r.contains(p));
        self.hovered = over;

        if over {
            effects.set_cursor(CursorIcon::PointingHand);
        }

        let pressed_down = input.pointer.primary_pressed && over;
        if input.pointer.primary_pressed {
            self.pressed = over;
        }

        let mut clicked = false;
        if input.pointer.primary_released {
            if self.pressed && over {
                clicked = true;
            }
            self.pressed = false;
        } else if !input.pointer.primary_down {
            self.pressed = false;
        }

        let hover_target = if self.hovered || self.pressed { 1.0 } else { 0.0 };
        let press_target = if self.pressed && over { 1.0 } else { 0.0 };

        let prev_h = self.hover_anim.target();
        let prev_p = self.press_anim.target();
        let h_tok = if hover_target > prev_h {
            MotionToken::Quick
        } else {
            MotionToken::Smooth
        };
        let p_tok = MotionToken::Quick;

        self.hover_anim.set_target(hover_target, input.time, h_tok);
        self.press_anim.set_target(press_target, input.time, p_tok);
        if clicked || pressed_down || prev_h != hover_target || prev_p != press_target {
            effects.request_repaint();
        }

        Output {
            clicked,
            pressed_down,
            hovered: self.hovered,
            pressed: self.pressed && over,
            show_focus_ring: focused && input.keyboard_focus_visible,
            effects,
        }
    }
}

#[cfg(test)]
mod tests {
    use egui::{Vec2, pos2, vec2};

    use super::*;

    #[test]
    fn pointer_press_and_release_inside_emits_click_and_pressed_down() {
        let mut inter = Interact::new();
        let rect = Some(Rect::from_min_size(pos2(10.0, 10.0), vec2(100.0, 34.0)));
        let inside = pos2(40.0, 24.0);

        let o1 = inter.handle_input(
            rect,
            true,
            false,
            &FrameInput::idle(0.1, 0.016, Vec2::ZERO).with_primary_down(inside, true),
        );
        assert!(!o1.clicked);
        assert!(o1.pressed_down);
        assert!(o1.pressed);

        let o2 = inter.handle_input(
            rect,
            true,
            false,
            &FrameInput::idle(0.15, 0.016, Vec2::ZERO).with_primary_release(inside),
        );
        assert!(o2.clicked);
        assert!(!o2.pressed_down);
        assert!(!o2.pressed);
    }

    #[test]
    fn pointer_drag_outside_cancels_click() {
        let mut inter = Interact::new();
        let rect = Some(Rect::from_min_size(pos2(10.0, 10.0), vec2(100.0, 34.0)));
        let inside = pos2(40.0, 24.0);
        let outside = pos2(200.0, 200.0);

        inter.handle_input(
            rect,
            true,
            false,
            &FrameInput::idle(0.1, 0.016, Vec2::ZERO).with_primary_down(inside, true),
        );
        let o2 = inter.handle_input(
            rect,
            true,
            false,
            &FrameInput::idle(0.15, 0.016, Vec2::ZERO).with_primary_release(outside),
        );
        assert!(!o2.clicked);
    }

    #[test]
    fn occluded_pointer_cancels_in_flight_press_cleanly() {
        let mut inter = Interact::new();
        let rect = Some(Rect::from_min_size(pos2(10.0, 10.0), vec2(100.0, 34.0)));
        let inside = pos2(40.0, 24.0);

        inter.handle_input(
            rect,
            true,
            false,
            &FrameInput::idle(0.1, 0.016, Vec2::ZERO).with_primary_down(inside, true),
        );
        assert!(inter.pressed());

        // An overlay opens on top and occludes the pointer on release.
        let release_occluded =
            FrameInput::idle(0.15, 0.016, Vec2::ZERO).with_primary_release(inside).occlude_pointer();
        let o2 = inter.handle_input(rect, true, false, &release_occluded);
        assert!(!o2.clicked);
        assert!(!o2.pressed);
        assert!(!inter.pressed());
    }

    #[test]
    fn focus_ring_follows_parent_focus_and_keyboard_visibility() {
        let mut inter = Interact::new();
        let mut input = FrameInput::idle(0.2, 0.016, Vec2::ZERO);
        input.keyboard_focus_visible = true;

        let out_focused = inter.handle_input(None, true, true, &input);
        assert!(out_focused.show_focus_ring);

        input.keyboard_focus_visible = false;
        let out_pointer_mode = inter.handle_input(None, true, true, &input);
        assert!(!out_pointer_mode.show_focus_ring);
    }
}
