//! App-shaped surfaces that still belong in the component library
//! (multi-caller product chrome — sticky trees, pins, tabs, sync footer, …).

pub mod activity_view;
pub mod attachments;
pub mod command_palette;
pub mod comments;
pub mod file_history_view;
pub mod folder_view;
pub mod footer;
pub mod import_card;
pub mod nudge_card;
pub mod object_bar;
pub mod pins;
pub mod settings_plate;
pub mod sidebar_resize;
pub mod sync_dots;
pub mod tabs;
pub mod thread_view;
pub mod tree;
pub mod view_switcher;

pub use footer::show as show_sync_footer;
pub use tree::show_tree;
