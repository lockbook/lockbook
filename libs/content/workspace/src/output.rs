use crate::tab::SessionId;
use lb_rs::Uuid;
use lb_rs::model::file::File;
use std::path::PathBuf;

/// A clipboard image or file paste delegated to the host so attachment IO runs off the UI thread.
#[derive(Debug, Clone)]
pub enum PastedAttachment {
    Bytes { doc_id: Uuid, name: Option<String>, data: Vec<u8> },
    Paths { doc_id: Uuid, paths: Vec<PathBuf> },
}

// todo: dirty docs
#[derive(Debug, Default, Clone)]
pub struct Response {
    /// What file the workspace is currently showing
    pub selected_file: Option<Uuid>,
    /// Current session/tab instance. Distinct from `selected_file`.
    pub selected_session: Option<SessionId>,
    pub file_created: Option<Result<File, String>>,
    pub file_renamed: Option<(Uuid, String)>,
    pub file_moved: Option<(Uuid, Uuid)>,
    pub file_deleted: Option<Uuid>,
    pub new_folder_clicked: bool,

    pub selected_folder_changed: bool,
    pub tab_title_clicked: bool,

    // acknowledging the need for a better pattern here, but there are some editor-specific outputs that need
    // to make their way across FFI and it's cleaner to put them in this transient data structure than to maintain them
    // as persistent editor state
    pub markdown_editor_text_updated: bool,
    pub markdown_editor_selection_updated: bool,
    pub markdown_editor_scroll_updated: bool,
    /// Screen rect (egui points) for the native iOS text-interaction overlay.
    pub text_interaction_rect: Option<egui::Rect>,
    pub mobile_toolbar_shown: bool,
    /// A popup is painted over the caret: a platform that draws its own
    /// caret above the editor hides it.
    pub caret_covered: bool,
    /// A long press lifted something to drag: a touch platform buzzes.
    pub lifted: bool,

    pub tabs_changed: bool,

    pub failure_messages: Vec<String>, // shown as toasts in egui client

    pub open_camera: bool,
    pub open_search: bool,
    pub open_import: bool,

    pub file_cache_updated: bool,

    /// Clipboard image/file pastes delegated to the host when `Workspace::delegate_clip_attachments` is set.
    pub pasted_attachments: Vec<PastedAttachment>,
}
