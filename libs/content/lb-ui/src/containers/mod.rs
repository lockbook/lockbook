//! Tier 3 — Containers & Overlays.
//!
//! - [`scroll`] (`ComponentId::ScrollView`): 1:1 vertical wheel/trackpad scroll
//!   container with open-edge fade masks, OnHover floating scrollbar, and
//!   `scroll_into_view` for roving keyboard navigation.
//! - [`overlay`] (`ComponentId::Overlay`): floating elevated surfaces —
//!   [`overlay::popover`], [`overlay::option_list`], [`overlay::dialog`], and
//!   [`overlay::tooltip`].

pub mod overlay;
pub mod scroll;

pub use overlay::{dialog, option_list, popover, tooltip};
