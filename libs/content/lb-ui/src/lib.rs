//! Lockbook Desktop UI component library (`lb-ui`).
//!
//! # Architecture
//!
//! - **Strict 3-phase split**: `handle_input(&mut)` → `measure`/`layout(&)` →
//!   `paint(&, &Layout)`. No mutation during layout or paint, no UI-thread IO,
//!   and idle frames sleep (`valid_until = None`).
//! - **Module-scoped vocabulary**: each component lives in its own module
//!   (`button`, `badge`, `disclosure`, `tool_permissions`) and names recurring
//!   types unqualified — `Props`, `State`, `Layout`, `Output` — alongside phase
//!   functions (`handle_input`, `measure`/`layout`, `paint`). Prefer
//!   `button::Layout` over `ButtonLayout`.
//! - [`tokens`]: Tier 0 Foundations (12-step OKLCH+APCA color, 4pt space & Soft
//!   radii, Glyphon typography, Phosphor Regular/Duotone icons, Surface/Focus Halo).
//! - [`core`]: Runtime & Tier 1 core primitives (`input`, `layout`, `focus`, `motion`, `paint`).
//! - [`primitives`]: Tier 1 interactive & status primitives (`interact`, `button`, `checkbox`, `status`/`badge`).
//! - [`controls`]: Tier 2 inputs, value editors, callouts, toasts, and property sheets.
//! - [`containers`]: Tier 3 disclosure, scroll views, overlays, and pickers.
//! - [`compositions`]: Tier 4 multi-control decks (`composer`, `tool_activity`, `tool_permissions`).
//! - [`registry`]: Programmatic component dependency graph powering the
//!   `component-library` app.
//! - [`host`]: Windowed (winit+wgpu) and headless (offscreen PNG / 60fps
//!   scripted recording) runners.
//!
//! # Component Authoring Invariants
//!
//! Follow these rules when building or editing any component in `lb-ui`:
//!
//! 1. **Borderless in Standard, `1pt` borders in High Contrast.** Cards,
//!    floating plates, and tonal controls rely on stepped [`tokens::SurfaceGround`]
//!    fills and [`tokens::paint_card`] Contact shadows — never box cards with
//!    `hairline(cs)` in Standard mode. `paint_card` adds a crisp `1pt` border
//!    automatically under `Contrast::High`. Reserve `hairline(cs)` for structural
//!    pane seams and interior row dividers.
//! 2. **Pure `ColorSystem` roles & unmultiplied color blends.** Never hardcode
//!    RGBs or mix premultiplied `Color32` channels manually; resolve every color
//!    through [`tokens::ColorSystem`], [`tokens::Ink`], or [`tokens::SurfaceGround`]
//!    and interpolate via [`tokens::lerp_color`] (which un-premultiplies alpha
//!    and preserves RGB when fading to/from `TRANSPARENT`).
//! 3. **Concentric radii & clipped inner washes.** Nested plates shrink their
//!    radius by padding (`Radii::inner(outer, pad)`). Full-bleed hover/press row
//!    fills inside a rounded card must match the outer card's corners on the
//!    first and last row (`egui::CornerRadius { nw, ne, sw, se }`) so fills
//!    never bleed past rounded corners.
//! 4. **Scannable 1-line copy & unified triggers.** Prefer crisp 1-line labels
//!    over stacked title + subtitle boilerplate. Status dots or icons belonging
//!    to a pill trigger belong **inside** the pill's hit area so hover/press
//!    washes wrap the entire affordance.
//! 5. **Module `//!` docs are the single source of truth.** Every built
//!    component's tagline, Goals & Challenges, Alternatives Considered, Approach,
//!    Implementation, and usage snippet live in its module-level `//!` doc
//!    comments and are compiled directly into [`registry::CATALOG`] (and the
//!    `component-library` dossier) by `build.rs`.

pub mod compositions;
pub mod containers;
pub mod controls;
pub mod core;
pub mod font;
pub mod glyphon_cache;
pub mod glyphon_label;
pub mod glyphon_render;
#[cfg(feature = "host")]
pub mod host;
pub mod palette_v2;
pub mod phosphor;
pub mod primitives;
pub mod registry;
pub mod tokens;
pub mod type_role;

pub use font::register_fonts;
pub use glyphon_label::{GlyphonLabel, ShapedLabel, TextOverflow};
pub use glyphon_render::{
    GlyphonRenderCallbackResources, GlyphonRendererCallback, Printing, TextBufferArea, paint_text,
    printing, register_font_system, register_render_callback_resources,
};
pub use primitives::checkbox;
