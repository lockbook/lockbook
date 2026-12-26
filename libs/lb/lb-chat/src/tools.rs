//! What the model may call. The driver advertises `schemas()` and dispatches
//! each call through `call()`; whoever hosts the driver brings the toolset.

use lb_thread::Wanted;

use crate::wire::{Call, Media, ToolSchema};

#[derive(Clone, Debug, PartialEq)]
pub enum ToolOutcome {
    Done {
        text: String,
        ok: bool,
    },
    /// Ends the turn instead of answering the model.
    Abort {
        text: String,
    },
}

impl ToolOutcome {
    pub fn ok(text: impl Into<String>) -> Self {
        Self::Done { text: text.into(), ok: true }
    }

    pub fn err(text: impl Into<String>) -> Self {
        Self::Done { text: text.into(), ok: false }
    }
}

pub trait Tools {
    fn schemas(&self) -> Vec<ToolSchema>;
    /// Called before each completion with the folder the thread works in.
    fn prepare(&mut self, _working_dir: &str) {}
    fn call(&mut self, call: &Call) -> ToolOutcome;
    fn wants(&mut self, _call: &Call) -> Option<Wanted> {
        None
    }
    /// The `AGENTS.md` of each folder from the root down to `working_dir`,
    /// as (path, text): the user's standing instructions for work there.
    fn instructions(&mut self, _working_dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn thread(&mut self) -> Option<String> {
        None
    }
    /// The picture or PDF at `path` as a model is shown it, a picture
    /// brought down in size; nothing when it is gone or out of reach.
    fn media(&mut self, _path: &str) -> Option<Media> {
        None
    }
}

/// Whether `path` names a picture or a PDF: what a model is shown, not told.
pub fn shown(path: &str) -> bool {
    let name = path.to_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".heic", ".heif", ".svg", ".pdf"]
        .iter()
        .any(|ext| name.ends_with(ext))
}

pub(crate) fn normalize(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    let mut s = format!("/{}", out.join("/"));
    if path.ends_with('/') && s.len() > 1 {
        s.push('/');
    }
    s
}
