//! Host-agnostic Tier 4 compositions for agent thread transcripts: bubbles, work traces, replies, minimap, approvals, and status banners.
//!
//! # Overview
//!
//! Every module in [`thread`](self) follows `lb-ui`'s strict 3-phase split
//! (`handle_input` -> `layout` -> `paint`) and accepts pre-measured content
//! slots (`content_size: Vec2` / `content_height: f32` / `code_preview_height`)
//! so `tab/thread` can compose live `MdEdit` prose and code blocks directly
//! with zero width bisection or UI-thread IO:
//!
//! - [`message_bubble`] (`ComponentId::MessageBubble`): Right-aligned tonal
//!   user prompt bubble with hover/touch `Copy`, `Edit`, and `Fork` actions.
//! - [`work_trace`] (`ComponentId::WorkTrace`): Collapsible turn work trace
//!   combining live spinner header, tool call rows, subagent delegation rows,
//!   and intermediate remark slots.
//! - [`assistant_reply`] (`ComponentId::AssistantReply`): Full-width assistant
//!   prose frame with optional danger `callout` and hover/touch `Copy` / `Fork`
//!   bar.
//! - [`turn_minimap`] (`ComponentId::TurnMinimap`): Right-edge proportional
//!   tick rail with radial magnification (`MARK_REACH = 3`) and borderless
//!   hover preview popover.
//! - [`approval_deck`] (`ComponentId::ApprovalDeck`): Floating elevated tool /
//!   permission approval card with queue badge (`1 of 3`), optional code slot,
//!   and keyboard-hinted `Allow` / `Allow always` / `Deny` actions.
//! - [`status_banner`] (`ComponentId::StatusBanner`): Queued-message strip
//!   (`Queued · Send now · Remove`), error/offline/auth notice banners, and
//!   centered `session_divider` rules.

//! - [`machine`] (`ComponentId::Threads`): Pure, IO-free deterministic state
//!   machine (`ThreadMachine::apply`) governing per-turn fold isolation,
//!   sticky scroll modes, streaming phases, approval queues, and command
//!   derivation.

pub mod approval_deck;
pub mod assistant_reply;
pub mod machine;
pub mod message_bubble;
pub mod status_banner;
pub mod turn_minimap;
pub mod work_trace;
