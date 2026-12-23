//! Lockbook's own agent. Given a store holding a `.thread` document, a
//! provider (Anthropic API key, Sign in with ChatGPT OAuth, or Apple models),
//! and a toolset, it runs turns: each finished completion and each returned
//! tool call is appended to the document as a settled line; nothing in flight
//! is ever written. The driver has no UI; a tab, a CLI, or a daemon drives it
//! through commands and watches it through events.

pub mod chatgpt;
pub mod codemode;
mod context;
mod driver;
mod fetch;
mod models;
mod provider;
mod search;
mod store;
mod tools;
pub mod wire;

#[cfg(test)]
mod mock;

pub use driver::{HARNESS, HostOptions, host, host_with_options};
pub use models::ModelInfo;
pub use provider::Provider;
pub use tools::{ToolFuture, ToolOutcome, Tools, shown};
pub use wire::apple;
pub use wire::{Call, Media, PDF, ToolSchema};
