//! Tier 2 — Inputs, Value Controls, and Callout/Feedback Controls.
//!
//! Built strictly on Tier 0 Foundations (`tokens`) and Tier 1 Primitives
//! (`core`, `primitives`) following Lockbook's 3-phase architecture:
//! - [`text_input`]: Single-line Glyphon text input + pill search bar variant.
//! - [`value`]: Discrete & interactive value controls (`switch`, `segmented`,
//!   `slider`, `chip`, `keycap`).
//! - [`callout`]: Inline feedback & quiet surfaces (`callout`, `empty_state`,
//!   `toast`, `property_sheet`).

pub mod callout;
pub mod text_input;
pub mod value;

pub use callout::{empty_state, property_sheet, toast};
pub use value::{chip, keycap, segmented, slider, switch};
