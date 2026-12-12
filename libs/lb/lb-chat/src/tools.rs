//! What the model may call. The driver advertises `schemas()` and dispatches
//! each call through `call()`; the vault toolset lives with the territory
//! rules, this module only fixes the shape.

pub use lb_rs::tools::{Outcome as ToolOutcome, shown};

use crate::wire::{Call, Media, ToolSchema};

pub trait Tools {
    fn schemas(&self) -> Vec<ToolSchema>;
    /// Called before each completion with what people said and tools
    /// returned in the thread as it stands.
    fn prepare(&mut self, _working_dir: &str, _given: Vec<String>) {}
    fn call(&mut self, call: &Call) -> ToolOutcome;
    /// The `AGENTS.md` of each folder from the root down to `working_dir`,
    /// as (path, text): the user's standing instructions for work there.
    fn instructions(&mut self, _working_dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    /// The picture or PDF at `path` as a model is shown it, a picture
    /// brought down in size; nothing when it is gone or out of reach.
    fn media(&mut self, _path: &str) -> Option<Media> {
        None
    }
}
