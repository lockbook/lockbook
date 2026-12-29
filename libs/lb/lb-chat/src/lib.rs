//! Lockbook's own agent. Given a store holding a `.thread` document, an
//! Anthropic or OpenAI key, and a toolset, it runs turns: each finished completion and
//! each returned tool call is appended to the document as a settled line;
//! nothing in flight is ever written. The driver has no UI; a tab, a CLI, or
//! a daemon drives it through commands and watches it through events.

mod context;
mod driver;
mod models;
mod provider;
mod store;
mod tools;
mod wire;

#[cfg(test)]
mod mock;

pub use driver::{HARNESS, host};
pub use models::ModelInfo;
pub use provider::{Kind, Provider};
pub use tools::{ToolOutcome, Tools, shown};
pub use wire::apple;
pub use wire::{Call, Media, PDF, ToolSchema};
