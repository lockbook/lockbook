//! What the model may call. The driver advertises `schemas()` and dispatches
//! each call through `call()`; whoever hosts the driver brings the toolset.

use std::future::Future;
use std::pin::Pin;

use lb_thread::Wanted;

use crate::wire::{Call, Media, ToolSchema};

/// Boxed `Send` future returned by [`Tools::call_async`] for concurrent tool execution.
pub type ToolFuture = Pin<Box<dyn Future<Output = ToolOutcome> + Send + 'static>>;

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
    /// Whether `call` is read-only / independent and safe to execute
    /// concurrently with other concurrent-safe calls in the same assistant turn.
    /// Defaults to `false` (conservative sequential execution).
    fn is_concurrent_safe(&self, _call: &Call) -> bool {
        false
    }
    /// Optional async execution path for concurrent-safe calls. When
    /// [`Self::is_concurrent_safe`] returns `true` and this returns `Some`, the
    /// driver runs the returned future concurrently alongside other
    /// concurrent-safe calls in the same contiguous batch. Returning `None`
    /// falls back to [`Self::call`].
    fn call_async(&mut self, _call: &Call) -> Option<ToolFuture> {
        None
    }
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
    [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".svg", ".pdf"]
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
