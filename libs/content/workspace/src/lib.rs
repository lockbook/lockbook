pub mod document_preview;
pub(crate) mod egress;
pub mod file_cache;
pub use lb_ui::font;
pub mod front_matter;
pub mod history_swipe;
pub mod import;
pub mod landing;
pub mod link_plan;
pub mod link_preview;
pub mod links;
pub mod mcp;
#[cfg(not(target_family = "wasm"))]
pub mod mind_map;
pub mod note_index;
pub mod open_guard;
pub mod output;
#[cfg(not(target_family = "wasm"))]
pub mod preview;
pub mod resolvers;
pub mod safe_area;
pub mod search;
pub mod seq;
pub mod show;
pub mod space_inspector;
pub mod spelling;
pub mod style;
pub mod syntax;
pub mod tab;
pub mod task_manager;
pub mod theme;
pub mod widgets;
pub mod workspace;

#[cfg(test)]
mod file_cache_participant_tests;
#[cfg(test)]
mod file_cache_prop_tests;
#[cfg(test)]
mod test_utils;

pub use output::Response;
pub use tab::Event;
pub use workspace::SendShortcut;

pub use lb_ui::{
    GlyphonRenderCallbackResources, GlyphonRendererCallback, Printing, TextBufferArea, paint_text,
    printing, register_font_system, register_fonts, register_render_callback_resources,
};

static NATIVE_FILE_DIALOG_COUNT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Tracks an in-flight OS file/folder picker (`NSOpenPanel` / `NSSavePanel` / `rfd`).
///
/// On macOS, cancelling a modal panel can synthesize `WindowEvent::CloseRequested`
/// on the host window; hosts check [`native_file_dialog_open`] to ignore that spurious close.
#[derive(Debug)]
pub struct NativeFileDialogGuard(());

impl NativeFileDialogGuard {
    pub fn new() -> Self {
        NATIVE_FILE_DIALOG_COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(())
    }
}

impl Default for NativeFileDialogGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for NativeFileDialogGuard {
    fn drop(&mut self) {
        NATIVE_FILE_DIALOG_COUNT.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// True while any native OS file/folder dialog is open across the workspace or host.
pub fn native_file_dialog_open() -> bool {
    NATIVE_FILE_DIALOG_COUNT.load(std::sync::atomic::Ordering::SeqCst) > 0
}

#[cfg(test)]
mod native_dialog_tests {
    use super::*;

    #[test]
    fn guard_refcounts_overlapping_native_dialogs() {
        let g1 = NativeFileDialogGuard::new();
        assert!(native_file_dialog_open());
        let g2 = NativeFileDialogGuard::new();
        assert!(native_file_dialog_open());
        drop(g1);
        assert!(native_file_dialog_open());
        drop(g2);
        assert!(!native_file_dialog_open());
    }
}
