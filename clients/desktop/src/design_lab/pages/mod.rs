//! The lab's pages, in reading order. A page uses only what the pages before
//! it introduced, so the lab reads front to back:
//!
//! - **Foundations** — type and space, color, then the elements every
//!   component inherits.
//! - **Components** — buttons, inputs, files, scroll views, controls,
//!   feedback & status, overlays: each built from foundations and the
//!   components before it.
//! - **Compositions** — the file tree, the sidebar, settings: several
//!   components working together, each on the page that comes after all of
//!   its parts.
//!
//! An option lives on the earliest page whose subject it is, and appears once.

pub mod scaffold;

pub mod color_page;
pub mod elements_page;
pub mod type_page;

pub mod button_page;
pub mod controls_page;
pub mod feedback_page;
pub mod files_page;
pub mod inputs_page;
pub mod overlays_page;
pub mod scroll_page;

pub mod dnd_page;
pub mod file_tree_page;
pub mod settings_page;
pub mod sidebar_page;
pub mod sticky_page;
