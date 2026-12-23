//! Tier 3 — Containers & Overlays.
//!
//! - [`disclosure`] (`ComponentId::Disclosure`): collapsible section header +
//!   indented body container with optional status atom, guide rail, and metadata.
//! - [`scroll`] (`ComponentId::ScrollView`): 1:1 vertical wheel/trackpad scroll
//!   container with open-edge fade masks, OnHover floating scrollbar, and
//!   `scroll_into_view` for roving keyboard navigation.
//! - [`overlay`] (`ComponentId::Overlay`): floating elevated surfaces —
//!   [`overlay::popover`], [`overlay::option_list`], [`overlay::dialog`], and
//!   [`overlay::tooltip`].
//! - [`picker`] (`ComponentId::Picker`): composable selection pickers —
//!   [`picker::select`], [`picker::combobox`], and [`picker::inline`].

pub mod disclosure;
pub mod overlay;
pub mod picker;
pub mod scroll;

pub use overlay::{dialog, option_list, popover, tooltip};
pub use picker::{combobox, inline, select};
