//! Core 3-phase runtime primitives: input, focus & actions, measure/layout, paint, and motion.

pub mod focus;
pub mod input;
pub mod layout;
pub mod motion;
pub mod paint;

pub use focus::{
    ActionCatalog, ActionId, ActionSpec, FocusAxis, FocusDir, FocusPath, FocusSlot, FocusStep,
    KeyChord, ScopeBuilder, ScopeEntry, ScopeId, arrow_direction, is_activate_key, tab_direction,
};
pub use input::{FrameEffects, FrameInput, KeyPress, PointerInput};
pub use layout::{Insets, Size, Slot, center_in, col_place, pad, row_place};
pub use motion::{
    AnimChannel, MotionToken, Presence, PresencePose, PresenceStyle, SPINNER_DELAY_SECS,
    earliest_time,
};
pub use paint::{MeasureCtx, PaintCtx, PaintStats};
