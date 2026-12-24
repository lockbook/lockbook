//! Pure frame input snapshot and frame-level effects.
//!
//! Components receive `&FrameInput` during the **input** phase and never read
//! global UI context state directly. That makes headless unit tests, scripted
//! screen recordings, and live egui windows drive the exact same code path.

use egui::{CursorIcon, ImeEvent, Key, Modifiers, Pos2, Rect, Vec2};

/// A single key press delivered during this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyPress {
    pub key: Key,
    pub modifiers: Modifiers,
    pub repeat: bool,
}

/// Pointer snapshot for one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PointerInput {
    /// Current pointer position in logical points, if inside the window.
    pub pos: Option<Pos2>,
    /// Pointer movement delta since the previous frame.
    pub delta: Vec2,
    /// Primary button is currently held down.
    pub primary_down: bool,
    /// Primary button transitioned up -> down this frame.
    pub primary_pressed: bool,
    /// Primary button transitioned down -> up this frame.
    pub primary_released: bool,
    /// Click count completed on the primary button this frame (`0` = none,
    /// `1` = single, `2` = double-click, `3` = triple-click).
    pub primary_click_count: u8,
    /// Secondary button transitioned up -> down this frame.
    pub secondary_pressed: bool,
    /// Scroll wheel / trackpad delta in logical points.
    pub wheel_delta: Vec2,
    /// Pinch-to-zoom factor (`1.0` when idle).
    pub zoom_delta: f32,
}

/// Immutable input snapshot for one frame's **input** call tree.
#[derive(Clone, Debug, Default)]
pub struct FrameInput {
    /// Monotonic frame timestamp in seconds.
    pub time: f64,
    /// Elapsed seconds since previous frame (clamped for stability).
    pub dt: f32,
    /// Logical viewport size in points.
    pub viewport_size: Vec2,
    pub pointer: PointerInput,
    pub modifiers: Modifiers,
    pub keys: Vec<KeyPress>,
    pub text: String,
    /// Clipboard copy shortcut (`Event::Copy`) delivered during this frame.
    pub copy: bool,
    /// Clipboard cut shortcut (`Event::Cut`) delivered during this frame.
    pub cut: bool,
    /// Clipboard paste payload (`Event::Paste`) delivered during this frame.
    pub paste: Option<String>,
    /// Platform IME composition events (`Enabled`, `Preedit`, `Commit`, `Disabled`)
    /// delivered during this frame.
    pub ime: Vec<ImeEvent>,
    /// True when the user's most recent navigation gesture was keyboard-driven
    /// (`Tab` / arrows), so focus rings obey `:focus-visible`.
    pub keyboard_focus_visible: bool,
}

impl FrameInput {
    pub fn idle(time: f64, dt: f32, viewport_size: Vec2) -> Self {
        Self {
            time,
            dt,
            viewport_size,
            pointer: PointerInput { zoom_delta: 1.0, ..PointerInput::default() },
            ..Self::default()
        }
    }

    pub fn with_pointer(mut self, pos: Pos2) -> Self {
        self.pointer.pos = Some(pos);
        self
    }

    pub fn with_primary_down(mut self, pos: Pos2, pressed: bool) -> Self {
        self.pointer.pos = Some(pos);
        self.pointer.primary_down = true;
        self.pointer.primary_pressed = pressed;
        self
    }

    pub fn with_primary_release(mut self, pos: Pos2) -> Self {
        self.pointer.pos = Some(pos);
        self.pointer.primary_down = false;
        self.pointer.primary_released = true;
        self
    }

    pub fn with_primary_click_count(mut self, count: u8) -> Self {
        self.pointer.primary_click_count = count;
        self
    }

    pub fn with_primary_click(mut self, pos: Pos2, count: u8) -> Self {
        self.pointer.pos = Some(pos);
        self.pointer.primary_down = false;
        self.pointer.primary_released = true;
        self.pointer.primary_click_count = count;
        self
    }

    pub fn with_wheel(mut self, delta: Vec2) -> Self {
        self.pointer.wheel_delta = delta;
        self
    }

    pub fn with_key(mut self, key: Key, modifiers: Modifiers) -> Self {
        self.keys.push(KeyPress { key, modifiers, repeat: false });
        self
    }

    pub fn with_ime(mut self, event: ImeEvent) -> Self {
        self.ime.push(event);
        self
    }

    pub fn with_copy(mut self) -> Self {
        self.copy = true;
        self
    }

    pub fn with_cut(mut self) -> Self {
        self.cut = true;
        self
    }

    pub fn with_paste(mut self, text: impl Into<String>) -> Self {
        self.paste = Some(text.into());
        self
    }

    pub fn key_pressed(&self, key: Key) -> bool {
        self.keys.iter().any(|k| k.key == key && k.modifiers.is_none())
    }

    pub fn chord_pressed(&self, modifiers: Modifiers, key: Key) -> bool {
        self.keys.iter().any(|k| k.key == key && k.modifiers.matches_logically(modifiers))
    }

    pub fn has_key_navigation(&self) -> bool {
        self.keys.iter().any(|k| {
            matches!(
                k.key,
                Key::Tab | Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight
            )
        })
    }

    /// Return a copy of this frame input with pointer hover, presses, wheel,
    /// and zoom masked out because an upper layer (popover, drawer, modal)
    /// sits in front of the caller.
    ///
    /// `primary_down` and `primary_released` are preserved so any control
    /// underneath that already captured a press cleanly cancels on release
    /// instead of sticking pressed.
    pub fn occlude_pointer(&self) -> Self {
        let mut masked = self.clone();
        masked.pointer.pos = None;
        masked.pointer.delta = Vec2::ZERO;
        masked.pointer.primary_pressed = false;
        masked.pointer.primary_click_count = 0;
        masked.pointer.secondary_pressed = false;
        masked.pointer.wheel_delta = Vec2::ZERO;
        masked.pointer.zoom_delta = 1.0;
        masked
    }

    /// Return a copy of this frame input with keyboard presses, text, clipboard,
    /// and IME input cleared because a higher scope or focused text field consumed them.
    pub fn occlude_keyboard(&self) -> Self {
        let mut masked = self.clone();
        masked.keys.clear();
        masked.text.clear();
        masked.copy = false;
        masked.cut = false;
        masked.paste = None;
        masked.ime.clear();
        masked
    }

    /// Return a copy of this frame input with both pointer and keyboard events
    /// occluded (for layers sitting behind a modal overlay).
    pub fn occlude_all(&self) -> Self {
        self.occlude_pointer().occlude_keyboard()
    }

    /// Occlude the pointer if it lies outside `viewport` (for clipped regions
    /// like `ScrollView` so scrolled-off rows can never receive hover or clicks
    /// through headers or footers).
    pub fn occlude_outside(&self, viewport: Rect) -> Self {
        if self.pointer.pos.is_some_and(|p| viewport.contains(p)) {
            self.clone()
        } else {
            self.occlude_pointer()
        }
    }

    /// Return a copy of this frame input with plain typing text and bare
    /// printable/editing keys removed while preserving `Escape`, function keys,
    /// and `Cmd`/`Alt` chords — used when a `TextInput` has focus so typing
    /// never triggers bare single-key shortcuts.
    pub fn without_text_keys(&self) -> Self {
        let mut masked = self.clone();
        masked.text.clear();
        masked.copy = false;
        masked.cut = false;
        masked.paste = None;
        masked.ime.clear();
        masked.keys.retain(|k| {
            k.modifiers.command
                || k.modifiers.alt
                || matches!(
                    k.key,
                    Key::Escape
                        | Key::Tab
                        | Key::F1
                        | Key::F2
                        | Key::F3
                        | Key::F4
                        | Key::F5
                        | Key::F6
                        | Key::F7
                        | Key::F8
                        | Key::F9
                        | Key::F10
                        | Key::F11
                        | Key::F12
                )
        });
        masked
    }

    /// Snapshot the current egui frame's input into a pure `FrameInput`.
    ///
    /// This is the single boundary where `egui::InputState` enters `lb-ui`.
    pub fn from_egui(
        ctx: &egui::Context,
        viewport_size: Vec2,
        prev_keyboard_focus_visible: bool,
    ) -> Self {
        ctx.input(|i| {
            let mut keys = Vec::new();
            let mut text = String::new();
            let mut copy = false;
            let mut cut = false;
            let mut paste: Option<String> = None;
            let mut ime = Vec::new();
            for ev in &i.events {
                match ev {
                    egui::Event::Key { key, pressed: true, repeat, modifiers, .. } => {
                        keys.push(KeyPress { key: *key, modifiers: *modifiers, repeat: *repeat });
                    }
                    egui::Event::Text(t) => text.push_str(t),
                    egui::Event::Copy => copy = true,
                    egui::Event::Cut => cut = true,
                    egui::Event::Paste(s) => match &mut paste {
                        Some(existing) => existing.push_str(s),
                        None => paste = Some(s.clone()),
                    },
                    egui::Event::Ime(ev) => ime.push(ev.clone()),
                    _ => {}
                }
            }
            let primary_pressed = i.pointer.primary_pressed();
            let primary_click_count =
                if i.pointer.button_triple_clicked(egui::PointerButton::Primary) {
                    3
                } else if i.pointer.button_double_clicked(egui::PointerButton::Primary) {
                    2
                } else if i.pointer.primary_clicked() {
                    1
                } else {
                    0
                };
            let key_nav = keys.iter().any(|k| {
                matches!(
                    k.key,
                    Key::Tab | Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight
                )
            });
            let keyboard_focus_visible = if key_nav {
                true
            } else if primary_pressed {
                false
            } else {
                prev_keyboard_focus_visible
            };

            Self {
                time: i.time,
                dt: i.stable_dt.clamp(0.0, 0.1),
                viewport_size,
                pointer: PointerInput {
                    pos: i.pointer.hover_pos().or_else(|| i.pointer.interact_pos()),
                    delta: i.pointer.delta(),
                    primary_down: i.pointer.primary_down(),
                    primary_pressed,
                    primary_released: i.pointer.primary_released(),
                    primary_click_count,
                    secondary_pressed: i.pointer.secondary_pressed(),
                    wheel_delta: i.smooth_scroll_delta,
                    zoom_delta: i.zoom_delta(),
                },
                modifiers: i.modifiers,
                keys,
                text,
                copy,
                cut,
                paste,
                ime,
                keyboard_focus_visible,
            }
        })
    }
}

/// Host-level effects bubbled up out of the **input** call tree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FrameEffects {
    pub cursor: Option<CursorIcon>,
    pub needs_repaint: bool,
    pub clipboard_copy: Option<String>,
}

impl FrameEffects {
    pub fn merge(&mut self, other: Self) {
        if other.cursor.is_some() {
            self.cursor = other.cursor;
        }
        self.needs_repaint |= other.needs_repaint;
        if other.clipboard_copy.is_some() {
            self.clipboard_copy = other.clipboard_copy;
        }
    }

    pub fn set_cursor(&mut self, icon: CursorIcon) {
        self.cursor = Some(icon);
    }

    pub fn request_repaint(&mut self) {
        self.needs_repaint = true;
    }

    pub fn copy_text(&mut self, text: impl Into<String>) {
        self.clipboard_copy = Some(text.into());
    }

    /// Forward host-level effects (cursor icon, clipboard copy) to an egui context.
    pub fn apply_to_egui(&self, ctx: &egui::Context) {
        if let Some(icon) = self.cursor {
            ctx.set_cursor_icon(icon);
        }
        if let Some(ref text) = self.clipboard_copy {
            ctx.copy_text(text.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_and_multi_click_occlusion_and_effects_merge() {
        let inp = FrameInput::idle(1.0, 0.016, Vec2::new(800.0, 600.0))
            .with_primary_click(Pos2::new(10.0, 20.0), 2)
            .with_copy()
            .with_cut()
            .with_paste("hello");
        assert!(inp.copy);
        assert!(inp.cut);
        assert_eq!(inp.paste.as_deref(), Some("hello"));
        assert_eq!(inp.pointer.primary_click_count, 2);

        let occ_kb = inp.occlude_keyboard();
        assert!(!occ_kb.copy);
        assert!(!occ_kb.cut);
        assert_eq!(occ_kb.paste, None);

        let no_text = inp.without_text_keys();
        assert!(!no_text.copy);
        assert!(!no_text.cut);
        assert_eq!(no_text.paste, None);

        let occ_ptr = inp.occlude_pointer();
        assert_eq!(occ_ptr.pointer.primary_click_count, 0);

        let mut a = FrameEffects::default();
        a.copy_text("first");
        let mut b = FrameEffects::default();
        b.set_cursor(CursorIcon::Text);
        a.merge(b);
        assert_eq!(a.cursor, Some(CursorIcon::Text));
        assert_eq!(a.clipboard_copy.as_deref(), Some("first"));

        let mut c = FrameEffects::default();
        c.copy_text("second");
        a.merge(c);
        assert_eq!(a.clipboard_copy.as_deref(), Some("second"));
    }
}
