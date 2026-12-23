//! Lockbook Desktop UI component library (`lb-ui`).
//!
//! Architecture:
//! - Strictly separated **input (`&mut`) → measure/layout (`&`) → paint
//!   (`&`, `&Layout`)** call trees.
//! - **Module-scoped component vocabulary**: each component lives in its own
//!   module (`button`, `badge`, `editor`, `sidebar`) and names its recurring
//!   types unqualified — `Props`, `State`, `Layout`, `Output` — alongside phase
//!   functions (`handle_input`, `measure`/`layout`, `paint`). Prefer
//!   `editor::Layout` over `EditorLayout`.
//! - [`tokens`]: Tier 0 Foundations (12-step OKLCH+APCA color, 4pt space & Soft
//!   radii, Glyphon typography, Phosphor Regular/Duotone icons, Surface/Focus Halo).
//! - [`core`]: Runtime & Tier 1 core primitives (`input`, `layout`, `focus`, `motion`, `paint`).
//! - [`primitives`]: Tier 1 interactive & status primitives (`interact`, `button`, `checkbox`, `status`/`badge`).
//! - [`registry`]: Programmatic component dependency graph powering the
//!   `component-library` app.
//! - [`host`]: Windowed (winit+wgpu) and headless (offscreen PNG / 60fps
//!   scripted recording) runners.

pub mod compositions;
pub mod containers;
pub mod controls;
pub mod core;
pub mod host;
pub mod primitives;
pub mod registry;
pub mod tokens;

pub use primitives::checkbox;
