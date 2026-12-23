//! Tier 1 — Core interactive and status primitives.
//!
//! Each component is module-scoped (`button::Layout`, `badge::Layout`,
//! `interact::Output`) rather than repeating type prefixes.

pub mod button;
pub mod checkbox;
pub mod interact;
pub mod status;

pub use checkbox::CheckState;
pub use interact::Interact;
pub use status::badge;
