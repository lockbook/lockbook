//! Tier 4 — Product Compositions.
//!
//! - [`composer`] (`ComponentId::Composer`): Thread prompt composer breaking out
//!   surface plate, attachment chips, draft input, model/effort picker, dedicated
//!   Tools/Capabilities switch popover, Permissions/Workspace trigger, live
//!   `keycap` shortcut cue, and unified Send / Stop / Queue action cluster.
//! - [`tool_activity`] (`ComponentId::ToolActivity`): Tool-call execution and
//!   parallel batch activity trace with independent per-call status lanes,
//!   collapsible verb-counted summaries, and structured `run_script` inspectors.
//! - [`tool_permissions`] (`ComponentId::ToolPermissions`): Grouped 3-way
//!   (`Allow` / `Ask` / `Deny`) policy matrix for Lockbook's `lb.*` TypeScript
//!   API with mixed-group summary triggers, mobile-first stacking, and admin gate.
//! - [`thread`]: Host-agnostic thread transcript compositions —
//!   [`thread::message_bubble`], [`thread::work_trace`],
//!   [`thread::assistant_reply`], [`thread::turn_minimap`],
//!   [`thread::approval_deck`], and [`thread::status_banner`].

pub mod composer;
pub mod thread;
pub mod tool_activity;
pub mod tool_permissions;
