//! Tier 4 — Product Compositions.
//!
//! - [`composer`] (`ComponentId::Composer`): Thread prompt composer breaking out
//!   surface plate, attachment chips, draft input, model/effort picker, dedicated
//!   Tools/Capabilities switch popover, Permissions/Workspace trigger, live
//!   `keycap` shortcut cue, and unified Send / Stop / Queue action cluster.
//! - [`tool_activity`] (`ComponentId::ToolActivity`): Tool-call execution and
//!   parallel batch activity trace with independent per-call status lanes,
//!   collapsible verb-counted summaries, and structured `run_script` inspectors.

pub mod composer;
pub mod tool_activity;
