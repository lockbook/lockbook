//! `U1` Document & Thread Comments + Unified Multi-Mode Right Sidecar (`Outline | Comments`).
//!
//! - Append-only `.thread` JSONL storage: each comment thread is stored as
//!   `.comment-<uuid>.thread` inside the subject file's companion attachment folder
//!   (so `lb-rs` sync automatically merges concurrent replies via `thread::Buffer::merge`!),
//!   with graceful read fallback & upgrade for legacy `.comment-<uuid>.lbcomment` files.
//! - Zero UI-thread IO: off-thread [`CommentsCache`] loads/parses comment threads and
//!   appends new `Line`s via `Buffer::merge` asynchronously while updating optimistic state.
//! - W3C Text-Fragment anchors (`Fragment::TextFragment`) for Markdown docs and permanent
//!   turn anchors (`CommentTarget::ThreadMessage` / `Fragment::Message`) for `.thread` files,
//!   with `ShadowHistoryStore` fallback for `created_at_seq` on v1 vaults.
//! - `U1` GitHub Pure-Whitespace Aside: zero wall, zero tint, zero boxed cards — separated from
//!   prose by a `48pt` horizontal whitespace gutter (falling back to a `24pt`-inset `1px`
//!   vertical breath-rule only when too narrow for a `32pt` gutter).

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{SystemTime, UNIX_EPOCH};

use egui::{
    Area, Color32, CornerRadius, CursorIcon, Id, Key, Modifiers, Order, Pos2, Rect, Sense, Shape,
    Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use lb::Uuid;
use lb::blocking::Lb;
use lb::model::file::File;
use lb::model::file_metadata::FileType;
use lb::model::thread::{Body as ThreadBody, Buffer as ThreadBuffer, CommentTarget, Line as ThreadLine};
use serde::{Deserialize, Serialize};
use workspace_rs::tab::markdown_editor::{CommentSpanHighlight, MdEdit, OutlineHeading};
use workspace_rs::tab::{Fragment, TextFragmentSpec, build_text_fragment, resolve_text_fragment};
use workspace_rs::theme::palette_v2::{Mode, Palette, ThemeExt as _, username_color};

use crate::components::domain::attachments;
use crate::components::ds::{
    self, DesktopDs,
    kit::button::{Button, ButtonSize, Emphasis, SurfaceGround, activated},
    kit::color::Hue,
    kit::elements::paint_icon_centered,
    kit::file_row::PresenceAvatar,
    kit::scroll::{Edge, Extent, ScrollView},
    kit::text::{TextRole, Weight, paint_on_baseline, prepare_custom},
};
use crate::components::{STROKE_HAIRLINE, phosphor};
use crate::shell::ShellApp;
use crate::shell::action::{Action, Action as A};
use crate::shell::shadow_history::ShadowHistoryStore;

pub const COMMENT_FILE_PREFIX: &str = ".comment-";
pub const COMMENT_FILE_EXT: &str = ".thread";
pub const LEGACY_COMMENT_FILE_EXT: &str = ".lbcomment";
/// Minimum canvas width (in logical pts) for showing the `U1` right sidecar beside a `.thread`.
/// Below this width, comments render inline under each turn (`TC4`).
pub const THREAD_SIDECAR_MIN_W: f32 = 840.0;

const SIDECAR_TARGET_W: f32 = 312.0;
const SIDECAR_MIN_W: f32 = 256.0;
const SIDECAR_RIGHT_PAD: f32 = 24.0;
const IDEAL_GUTTER: f32 = 48.0;
const MIN_PURE_GUTTER: f32 = 32.0;
const NARROW_GUTTER: f32 = 16.0;
const BREATH_RULE_INSET_Y: f32 = 24.0;

const SELF_BUBBLE_CORNERS: CornerRadius = CornerRadius { nw: 12, ne: 12, sw: 12, se: 4 };
const OTHER_BUBBLE_CORNERS: CornerRadius = CornerRadius { nw: 12, ne: 12, sw: 4, se: 12 };

// ---------------------------------------------------------------------------
// Data Model & Pure Anchor / Sorting Helpers
// ---------------------------------------------------------------------------

/// Strip raw inline Markdown syntax (backticks, `**`, `*`, `~~`, `[label](url)`)
/// so quote chips and work-trace reasoning previews read as clean prose (`L19`, `L20`).
pub fn strip_inline_markdown(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let n = chars.len();
    let mut i = 0;

    while i < n {
        // Inline link `[label](url)` -> `label` (or image `![alt](url)` -> `alt`).
        if chars[i] == '[' || (chars[i] == '!' && i + 1 < n && chars[i + 1] == '[') {
            if let Some((label, next_idx)) = parse_inline_md_link(&chars, i) {
                out.push_str(&strip_inline_markdown(&label));
                i = next_idx;
                continue;
            }
        }
        // Backticks (single or fenced inline code spans).
        if chars[i] == '`' {
            i += 1;
            continue;
        }
        // Bold / italic asterisks (`***`, `**`, `*`).
        if chars[i] == '*' {
            i += 1;
            continue;
        }
        // Strikethrough (`~~`).
        if chars[i] == '~' && i + 1 < n && chars[i + 1] == '~' {
            i += 2;
            continue;
        }
        // Double underscore bold (`__`) at non-alphanumeric boundaries (preserve snake_case).
        if chars[i] == '_' && i + 1 < n && chars[i + 1] == '_' {
            let prev_alnum = i > 0 && chars[i - 1].is_alphanumeric();
            let next_alnum = i + 2 < n && chars[i + 2].is_alphanumeric();
            if !(prev_alnum && next_alnum) {
                i += 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }

    out
}

fn parse_inline_md_link(chars: &[char], start: usize) -> Option<(String, usize)> {
    let open_bracket = if chars[start] == '!' { start + 1 } else { start };
    if chars.get(open_bracket) != Some(&'[') {
        return None;
    }
    let mut j = open_bracket + 1;
    while j < chars.len() && chars[j] != ']' {
        if chars[j] == '\n' {
            return None;
        }
        j += 1;
    }
    if j >= chars.len() || chars.get(j + 1) != Some(&'(') {
        return None;
    }
    let label: String = chars[open_bracket + 1..j].iter().collect();
    let mut k = j + 2;
    while k < chars.len() && chars[k] != ')' {
        if chars[k] == '\n' {
            return None;
        }
        k += 1;
    }
    if k >= chars.len() {
        return None;
    }
    Some((label, k + 1))
}

/// Canonical filename for a comment thread inside a subject file's companion attachment folder.
pub fn comment_attachment_filename(thread_id: Uuid) -> String {
    format!("{COMMENT_FILE_PREFIX}{thread_id}{COMMENT_FILE_EXT}")
}

/// True when `name` is an internal comment thread file (`.comment-*.thread` or
/// legacy `*.lbcomment`) that must be hidden from user-facing `[📎 N]` media attachments.
pub fn is_comment_attachment_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(LEGACY_COMMENT_FILE_EXT)
        || (lower.starts_with(COMMENT_FILE_PREFIX) && lower.ends_with(COMMENT_FILE_EXT))
}

fn is_legacy_comment_name(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(LEGACY_COMMENT_FILE_EXT)
}

fn parse_comment_thread_id_from_name(name: &str) -> Option<Uuid> {
    let rest = name
        .strip_prefix(COMMENT_FILE_PREFIX)
        .or_else(|| name.strip_prefix(".COMMENT-"))?;
    let stem = rest
        .strip_suffix(COMMENT_FILE_EXT)
        .or_else(|| rest.strip_suffix(LEGACY_COMMENT_FILE_EXT))?;
    Uuid::parse_str(stem).ok()
}

fn local_device_name() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "desktop".to_string())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommentAnchor {
    /// W3C Text-Fragment anchor inside a Markdown document.
    TextFragment {
        prefix: Option<String>,
        text_start: String,
        text_end: Option<String>,
        suffix: Option<String>,
        display_quote: String,
    },
    /// Turn (or W3C Text-Fragment range within a turn) anchor inside a `.thread` conversation.
    ThreadMessage {
        turn: Uuid,
        quote_offset: Option<usize>,
        display_quote: String,
        prefix: Option<String>,
        text_start: Option<String>,
        text_end: Option<String>,
        suffix: Option<String>,
    },
}

impl CommentAnchor {
    /// Capture a disambiguated W3C Text-Fragment anchor and concise display quote
    /// from `range` (UTF-8 byte range) inside `doc`.
    pub fn from_doc_range(doc: &str, range: Range<usize>) -> Option<Self> {
        let start = floor_char_boundary(doc, range.start.min(range.end));
        let end = ceil_char_boundary(doc, range.start.max(range.end));
        let selected = doc.get(start..end)?;
        let display_quote = compact_quote(selected, 120);
        if display_quote.is_empty() {
            return None;
        }
        match build_text_fragment(doc, start..end) {
            Fragment::TextFragment { prefix, text_start, text_end, suffix }
                if !text_start.is_empty() =>
            {
                Some(Self::TextFragment { prefix, text_start, text_end, suffix, display_quote })
            }
            _ => None,
        }
    }

    /// Capture a disambiguated W3C Text-Fragment anchor inside a `.thread` turn's text
    /// (prompt or agent answer) from UTF-8 byte `range`.
    pub fn from_thread_range(turn: Uuid, text: &str, range: Range<usize>) -> Option<Self> {
        let start = floor_char_boundary(text, range.start.min(range.end));
        let end = ceil_char_boundary(text, range.start.max(range.end));
        let selected = text.get(start..end)?;
        let display_quote = compact_quote(selected, 120);
        if display_quote.is_empty() {
            return None;
        }
        let spec = TextFragmentSpec::from_doc_range(text, start..end)?;
        Some(Self::ThreadMessage {
            turn,
            quote_offset: Some(start),
            display_quote,
            prefix: spec.prefix,
            text_start: Some(spec.text_start),
            text_end: spec.text_end,
            suffix: spec.suffix,
        })
    }

    /// Anchor a comment thread to a specific turn (`Start.turn`) in a `.thread` file.
    pub fn for_thread_turn(turn: Uuid, raw_quote: &str, quote_offset: Option<usize>) -> Self {
        Self::ThreadMessage {
            turn,
            quote_offset,
            display_quote: compact_quote(raw_quote, 120),
            prefix: None,
            text_start: None,
            text_end: None,
            suffix: None,
        }
    }

    /// W3C Text-Fragment specifier carried by this anchor, if it targets a text range.
    pub fn text_fragment_spec(&self) -> Option<TextFragmentSpec> {
        match self {
            Self::TextFragment { prefix, text_start, text_end, suffix, .. }
                if !text_start.is_empty() =>
            {
                Some(TextFragmentSpec {
                    prefix: prefix.clone(),
                    text_start: text_start.clone(),
                    text_end: text_end.clone(),
                    suffix: suffix.clone(),
                })
            }
            Self::ThreadMessage { prefix, text_start: Some(text_start), text_end, suffix, .. }
                if !text_start.is_empty() =>
            {
                Some(TextFragmentSpec {
                    prefix: prefix.clone(),
                    text_start: text_start.clone(),
                    text_end: text_end.clone(),
                    suffix: suffix.clone(),
                })
            }
            _ => None,
        }
    }

    /// Resolve a range-anchored thread comment against one turn's prompt or answer text.
    /// Whole-turn anchors (without a Text-Fragment specifier) return `None`.
    pub fn resolve_in_thread_text(&self, text: &str) -> Option<Range<usize>> {
        match self {
            Self::ThreadMessage { .. } => self.text_fragment_spec()?.resolve(text),
            Self::TextFragment { .. } => None,
        }
    }

    /// Resolve a Markdown text-fragment anchor against current `doc` text into a UTF-8 byte range.
    /// Returns `None` for non-text anchors or when the anchored text was edited away or deleted.
    pub fn resolve(&self, doc: &str) -> Option<Range<usize>> {
        match self {
            Self::TextFragment { prefix, text_start, text_end, suffix, .. } => {
                resolve_text_fragment(
                    doc,
                    prefix.as_deref(),
                    text_start,
                    text_end.as_deref(),
                    suffix.as_deref(),
                )
            }
            Self::ThreadMessage { .. } => None,
        }
    }

    pub fn turn_id(&self) -> Option<Uuid> {
        match self {
            Self::ThreadMessage { turn, .. } => Some(*turn),
            Self::TextFragment { .. } => None,
        }
    }

    pub fn display_quote(&self) -> &str {
        match self {
            Self::TextFragment { display_quote, .. }
            | Self::ThreadMessage { display_quote, .. } => display_quote.as_str(),
        }
    }

    /// Plain-text quote with raw inline Markdown delimiters (`` ` ``, `**`, `*`, `~~`,
    /// inline links) stripped for quote chips (`L19`).
    pub fn clean_display_quote(&self) -> String {
        strip_inline_markdown(self.display_quote())
    }

    /// Convert back to a deep-link [`Fragment`] (`Fragment::TextFragment` or `Fragment::Message`).
    pub fn to_fragment(&self) -> Fragment {
        match self {
            Self::TextFragment { prefix, text_start, text_end, suffix, .. } => {
                Fragment::TextFragment {
                    prefix: prefix.clone(),
                    text_start: text_start.clone(),
                    text_end: text_end.clone(),
                    suffix: suffix.clone(),
                }
            }
            Self::ThreadMessage { turn, display_quote, .. } => {
                let text_fragment = self.text_fragment_spec();
                Fragment::Message {
                    id: turn.to_string(),
                    quote: (text_fragment.is_none() && !display_quote.is_empty())
                        .then(|| display_quote.clone()),
                    text_fragment,
                }
            }
        }
    }

    fn to_thread_target(&self) -> (CommentTarget, String) {
        match self {
            Self::TextFragment { prefix, text_start, text_end, suffix, display_quote } => (
                CommentTarget::TextFragment {
                    text_start: text_start.clone(),
                    text_end: text_end.clone(),
                    prefix: prefix.clone(),
                    suffix: suffix.clone(),
                },
                display_quote.clone(),
            ),
            Self::ThreadMessage {
                turn,
                quote_offset,
                display_quote,
                prefix,
                text_start,
                text_end,
                suffix,
            } => (
                CommentTarget::ThreadMessage {
                    turn: *turn,
                    quote_offset: *quote_offset,
                    prefix: prefix.clone(),
                    text_start: text_start.clone(),
                    text_end: text_end.clone(),
                    suffix: suffix.clone(),
                },
                display_quote.clone(),
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommentThread {
    pub id: Uuid,
    pub doc_id: Uuid,
    pub anchor: Option<CommentAnchor>,
    pub created_at_seq: Option<u64>,
    pub created_at_ms: i64,
    pub resolved: bool,
    pub messages: Vec<CommentMessage>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentMessage {
    pub id: Uuid,
    pub author: String,
    pub timestamp_ms: i64,
    pub body: String,
}

/// Legacy `.comment-<uuid>.lbcomment` single-JSON-blob schema kept for seamless read fallback.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct LegacyCommentAnchor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prefix: Option<String>,
    text_start: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text_end: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    suffix: Option<String>,
    display_quote: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct LegacyCommentThread {
    id: Uuid,
    doc_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    anchor: Option<LegacyCommentAnchor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_at_seq: Option<u64>,
    created_at_ms: i64,
    #[serde(default)]
    resolved: bool,
    #[serde(default)]
    messages: Vec<CommentMessage>,
}

impl From<LegacyCommentThread> for CommentThread {
    fn from(legacy: LegacyCommentThread) -> Self {
        Self {
            id: legacy.id,
            doc_id: legacy.doc_id,
            anchor: legacy.anchor.map(|a| CommentAnchor::TextFragment {
                prefix: a.prefix,
                text_start: a.text_start,
                text_end: a.text_end,
                suffix: a.suffix,
                display_quote: a.display_quote,
            }),
            created_at_seq: legacy.created_at_seq,
            created_at_ms: legacy.created_at_ms,
            resolved: legacy.resolved,
            messages: legacy.messages,
        }
    }
}

/// Encode a full [`CommentThread`] as append-only `.thread` JSONL lines (`Anchor`, `Message`..., optional `Resolved`).
pub fn encode_comment_thread_as_jsonl(
    thread: &CommentThread, author: &str, device: &str,
) -> Vec<u8> {
    let mut buf = ThreadBuffer::default();
    for line in thread_creation_lines(thread, author, device) {
        buf.push(line);
    }
    buf.serialize()
}

fn thread_creation_lines(thread: &CommentThread, author: &str, device: &str) -> Vec<ThreadLine> {
    let mut lines = Vec::with_capacity(thread.messages.len() + 2);
    let (target, quote) = match &thread.anchor {
        Some(a) => a.to_thread_target(),
        None => (CommentTarget::Document, String::new()),
    };
    let anchor_by = thread
        .messages
        .first()
        .map(|m| m.author.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(author)
        .to_string();
    lines.push(ThreadLine {
        id: thread.id,
        ts: thread.created_at_ms,
        by: anchor_by,
        device: device.to_string(),
        body: ThreadBody::Anchor {
            target,
            quote,
            created_at_seq: thread.created_at_seq,
        },
    });
    for msg in &thread.messages {
        lines.push(ThreadLine {
            id: msg.id,
            ts: msg.timestamp_ms,
            by: msg.author.clone(),
            device: device.to_string(),
            body: ThreadBody::Message { text: msg.body.clone() },
        });
    }
    if thread.resolved {
        lines.push(ThreadLine {
            id: Uuid::new_v4(),
            ts: thread
                .messages
                .last()
                .map(|m| m.timestamp_ms)
                .unwrap_or(thread.created_at_ms),
            by: author.to_string(),
            device: device.to_string(),
            body: ThreadBody::Resolved { resolved: true },
        });
    }
    lines
}

/// Append `new_lines` onto `existing_bytes` using `lb::model::thread::Buffer::merge` so
/// concurrent replies from other devices are never clobbered or duplicated.
pub fn merge_comment_lines(existing_bytes: &[u8], new_lines: &[ThreadLine]) -> Vec<u8> {
    let mut delta = ThreadBuffer::default();
    for line in new_lines {
        delta.push(line.clone());
    }
    ThreadBuffer::merge(b"", &delta.serialize(), existing_bytes)
}

/// Parse a comment attachment file (`.comment-<uuid>.thread` JSONL or legacy `.lbcomment` JSON).
pub fn parse_comment_bytes(doc_id: Uuid, filename: &str, bytes: &[u8]) -> Option<CommentThread> {
    if is_legacy_comment_name(filename) {
        return serde_json::from_slice::<LegacyCommentThread>(bytes)
            .ok()
            .map(|mut l| {
                if l.doc_id.is_nil() {
                    l.doc_id = doc_id;
                }
                CommentThread::from(l)
            });
    }

    let buf = ThreadBuffer::new(bytes);
    let anchor_line = buf.anchor();
    let msg_lines = buf.messages();
    if anchor_line.is_none() && msg_lines.is_empty() {
        // Fallback: if a `.thread` file somehow holds legacy JSON (unlikely), try it;
        // otherwise return None so ordinary agent `.thread` attachments are never misread.
        return None;
    }

    let id = parse_comment_thread_id_from_name(filename)
        .or_else(|| anchor_line.as_ref().map(|a| a.line.id))
        .or_else(|| msg_lines.first().map(|m| m.line.id))?;

    let (anchor, created_at_seq, created_at_ms) = match anchor_line {
        Some(a) => {
            let parsed_anchor = match a.target {
                CommentTarget::Document => None,
                CommentTarget::TextFragment { text_start, text_end, prefix, suffix } => {
                    Some(CommentAnchor::TextFragment {
                        prefix: prefix.clone(),
                        text_start: text_start.clone(),
                        text_end: text_end.clone(),
                        suffix: suffix.clone(),
                        display_quote: a.quote.to_string(),
                    })
                }
                CommentTarget::ThreadMessage {
                    turn,
                    quote_offset,
                    prefix,
                    text_start,
                    text_end,
                    suffix,
                } => Some(CommentAnchor::ThreadMessage {
                    turn: *turn,
                    quote_offset: *quote_offset,
                    display_quote: a.quote.to_string(),
                    prefix: prefix.clone(),
                    text_start: text_start.clone(),
                    text_end: text_end.clone(),
                    suffix: suffix.clone(),
                }),
            };
            (parsed_anchor, a.created_at_seq, a.line.ts)
        }
        None => (None, None, msg_lines.first().map(|m| m.line.ts).unwrap_or(0)),
    };

    let messages: Vec<CommentMessage> = msg_lines
        .into_iter()
        .map(|m| CommentMessage {
            id: m.line.id,
            author: m.line.by.clone(),
            timestamp_ms: m.line.ts,
            body: m.text.to_string(),
        })
        .collect();

    Some(CommentThread {
        id,
        doc_id,
        anchor,
        created_at_seq,
        created_at_ms,
        resolved: buf.is_resolved(),
        messages,
    })
}

/// Live anchor resolution state for a thread against the current document text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnchorState {
    /// Document-level / general comment with no text selection anchor.
    General,
    /// Anchored cleanly to a live UTF-8 byte range in the current document text.
    Anchored(Range<usize>),
    /// Anchor text was edited away or deleted (`resolve_text_fragment` returned `None`).
    Stale,
}

#[derive(Clone, Debug)]
pub struct ResolvedThread<'a> {
    pub thread: &'a CommentThread,
    pub state: AnchorState,
}

/// Resolve each thread's anchor against `doc_text` and sort top-to-bottom:
/// 1. General / doc-level comments first (chronological),
/// 2. Anchored threads ordered by resolved start offset ascending,
/// 3. Stale / unanchored threads last (chronological).
pub fn resolve_and_sort_threads<'a>(
    threads: &'a [CommentThread], doc_text: &str,
) -> Vec<ResolvedThread<'a>> {
    let mut resolved: Vec<ResolvedThread<'a>> = threads
        .iter()
        .map(|thread| {
            let state = match &thread.anchor {
                None => AnchorState::General,
                Some(anchor) => match anchor.resolve(doc_text) {
                    Some(range) => AnchorState::Anchored(range),
                    None => AnchorState::Stale,
                },
            };
            ResolvedThread { thread, state }
        })
        .collect();

    resolved.sort_by(|a, b| {
        let key = |r: &ResolvedThread<'_>| match &r.state {
            AnchorState::General => (0u8, 0usize, 0usize, r.thread.created_at_ms, r.thread.id),
            AnchorState::Anchored(range) => {
                (1u8, range.start, range.end, r.thread.created_at_ms, r.thread.id)
            }
            AnchorState::Stale => (2u8, usize::MAX, usize::MAX, r.thread.created_at_ms, r.thread.id),
        };
        key(a).cmp(&key(b))
    });

    resolved
}

fn compact_quote(raw: &str, max_chars: usize) -> String {
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = normalized.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}…", head.trim_end())
    } else {
        head
    }
}

fn floor_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn relative_time_short(ts_ms: i64, now_ms: i64) -> String {
    let diff_s = ((now_ms - ts_ms) / 1000).max(0);
    if diff_s < 60 {
        "now".to_string()
    } else if diff_s < 3600 {
        format!("{}m", diff_s / 60)
    } else if diff_s < 86_400 {
        format!("{}h", diff_s / 3600)
    } else if diff_s < 86_400 * 30 {
        format!("{}d", diff_s / 86_400)
    } else {
        format!("{}mo", (diff_s / (86_400 * 30)).max(1))
    }
}

fn format_participants_summary(messages: &[CommentMessage], current_user: &str) -> String {
    let mut names: Vec<String> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for m in messages {
        if seen.insert(m.author.as_str()) {
            if !current_user.is_empty() && m.author == current_user {
                names.push("you".to_string());
            } else {
                names.push(m.author.clone());
            }
        }
    }
    if names.len() > 3 {
        let extra = names.len() - 3;
        format!("{} + {extra}", names[..3].join(", "))
    } else {
        names.join(", ")
    }
}

// ---------------------------------------------------------------------------
// Off-Thread Comments Cache & Async Persistence (ZERO UI-Thread IO!)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct CachedDocComments {
    epoch: u64,
    loading: bool,
    threads: Vec<CommentThread>,
    /// `thread_id -> (attachment File.id, is_legacy_lbcomment)`.
    file_ids: HashMap<Uuid, (Uuid, bool)>,
    /// Optimistic thread states waiting for off-thread persistence to finish.
    pending_writes: HashMap<Uuid, CommentThread>,
}

/// Off-thread comment loader & optimistic state cache keyed by `(doc_id, files_epoch)`.
#[derive(Clone, Default)]
pub struct CommentsCache {
    docs: Arc<Mutex<HashMap<Uuid, CachedDocComments>>>,
}

impl CommentsCache {
    pub fn clear(&self) {
        self.docs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub fn invalidate_doc(&self, doc_id: Uuid) {
        let mut guard = self.docs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(&doc_id) {
            entry.epoch = u64::MAX;
        }
    }

    /// Snapshot currently cached threads for `doc_id` (merging any optimistic writes).
    /// Performs ZERO disk/core IO.
    pub fn threads_for(&self, doc_id: Uuid) -> Vec<CommentThread> {
        let guard = self.docs.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.get(&doc_id) else {
            return Vec::new();
        };
        merged_threads(&entry.threads, &entry.pending_writes)
    }

    /// Count of open (unresolved) comment threads for `doc_id` from in-memory cache.
    pub fn open_count(&self, doc_id: Uuid) -> usize {
        self.threads_for(doc_id)
            .into_iter()
            .filter(|t| !t.resolved)
            .count()
    }

    /// Existing attachment file id + legacy flag for `thread_id`, if already persisted.
    pub fn file_meta_for(&self, doc_id: Uuid, thread_id: Uuid) -> Option<(Uuid, bool)> {
        let guard = self.docs.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(&doc_id)
            .and_then(|e| e.file_ids.get(&thread_id).copied())
    }

    /// Apply an optimistic thread create/update immediately so the UI feels instant.
    pub fn apply_optimistic(&self, doc_id: Uuid, thread: CommentThread) {
        let mut guard = self.docs.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(doc_id).or_default();
        entry.pending_writes.insert(thread.id, thread);
    }

    /// Mark an optimistic write as persisted (or rolled back on error).
    fn finish_write(
        &self, doc_id: Uuid, thread_id: Uuid, persisted: Option<(Uuid, CommentThread)>,
    ) {
        let mut guard = self.docs.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(doc_id).or_default();
        if let Some((file_id, thread)) = persisted {
            entry.file_ids.insert(thread_id, (file_id, false));
            if let Some(existing) = entry.threads.iter_mut().find(|t| t.id == thread_id) {
                *existing = thread.clone();
            } else {
                entry.threads.push(thread.clone());
            }
            // Only clear pending if no newer optimistic edit superseded this write.
            if entry
                .pending_writes
                .get(&thread_id)
                .is_some_and(|p| p.messages.len() <= thread.messages.len() && p.resolved == thread.resolved)
            {
                entry.pending_writes.remove(&thread_id);
            }
        } else {
            entry.pending_writes.remove(&thread_id);
        }
    }

    /// Ensure comments for `doc_id` are loaded for the current `files_epoch`.
    /// Spawns a background worker when stale; NEVER performs IO on the UI thread.
    pub fn ensure_loaded(&self, app: &ShellApp, ctx: &egui::Context, doc_id: Uuid) {
        let Some(ready) = app.session.ready() else {
            return;
        };
        let epoch = ready.files_epoch;

        // Fast path: already loaded or in flight for this epoch (avoids acquiring `files.read()`).
        {
            let guard = self.docs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.get(&doc_id) {
                if entry.epoch == epoch || entry.loading {
                    return;
                }
            }
        }

        // Read candidate comment attachment file ids strictly from in-memory FileCache.
        let comment_files: Vec<(Uuid, String)> = {
            let files = ready.workspace.files.read().unwrap();
            files
                .attachment_files(doc_id)
                .into_iter()
                .filter(|f| {
                    is_comment_attachment_name(&f.name)
                        || f.name.to_ascii_lowercase().ends_with(COMMENT_FILE_EXT)
                })
                .map(|f| (f.id, f.name.clone()))
                .collect()
        };

        {
            let mut guard = self.docs.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.entry(doc_id).or_default();
            if entry.epoch == epoch {
                return;
            }
            if comment_files.is_empty() {
                entry.epoch = epoch;
                entry.loading = false;
                entry.threads.clear();
                entry.file_ids.clear();
                return;
            }
            if entry.loading {
                return;
            }
            entry.loading = true;
        }

        let core = ready.workspace.core.clone();
        let docs = Arc::clone(&self.docs);
        let ctx = ctx.clone();

        let spawned = std::thread::Builder::new()
            .name("comments-load".into())
            .spawn(move || {
                let mut by_id: HashMap<Uuid, (CommentThread, Uuid, bool)> = HashMap::new();
                for (file_id, name) in comment_files {
                    let is_legacy = is_legacy_comment_name(&name);
                    if let Ok(bytes) = core.read_document(file_id) {
                        if let Some(thread) = parse_comment_bytes(doc_id, &name, &bytes) {
                            // Prefer `.thread` over legacy `.lbcomment` if both exist during migration.
                            let replace = match by_id.get(&thread.id) {
                                None => true,
                                Some((_, _, existing_legacy)) => *existing_legacy && !is_legacy,
                            };
                            if replace {
                                by_id.insert(thread.id, (thread, file_id, is_legacy));
                            }
                        }
                    }
                }
                let mut loaded_threads = Vec::with_capacity(by_id.len());
                let mut file_ids = HashMap::with_capacity(by_id.len());
                for (tid, (thread, fid, is_legacy)) in by_id {
                    file_ids.insert(tid, (fid, is_legacy));
                    loaded_threads.push(thread);
                }
                {
                    let mut guard = docs.lock().unwrap_or_else(|e| e.into_inner());
                    let entry = guard.entry(doc_id).or_default();
                    entry.epoch = epoch;
                    entry.loading = false;
                    entry.threads = loaded_threads;
                    entry.file_ids = file_ids;
                }
                ctx.request_repaint();
            });

        if spawned.is_err() {
            let mut guard = self.docs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.get_mut(&doc_id) {
                entry.loading = false;
            }
        }
    }
}

fn merged_threads(
    persisted: &[CommentThread], pending: &HashMap<Uuid, CommentThread>,
) -> Vec<CommentThread> {
    let mut by_id: HashMap<Uuid, CommentThread> =
        persisted.iter().cloned().map(|t| (t.id, t)).collect();
    for (id, t) in pending {
        by_id.insert(*id, t.clone());
    }
    by_id.into_values().collect()
}

/// Append-only comment write operation persisted off-thread via `thread::Buffer::merge`.
#[derive(Clone, Debug)]
pub enum CommentWriteOp {
    Create {
        thread: CommentThread,
        author: String,
        device: String,
        capture_seq: bool,
    },
    AppendMessage {
        thread_id: Uuid,
        message: CommentMessage,
        device: String,
    },
    SetResolved {
        thread_id: Uuid,
        resolved: bool,
        author: String,
        device: String,
    },
}

impl CommentWriteOp {
    fn thread_id(&self) -> Uuid {
        match self {
            Self::Create { thread, .. } => thread.id,
            Self::AppendMessage { thread_id, .. } | Self::SetResolved { thread_id, .. } => {
                *thread_id
            }
        }
    }
}

/// Completion packet emitted by a background `"comments-write"` thread back to `ShellApp`.
pub struct CommentWriteResult {
    pub doc_id: Uuid,
    pub thread_id: Uuid,
    pub deleted_legacy_id: Option<Uuid>,
    pub result: Result<(File, File, CommentThread), String>,
}

/// Off-thread worker: append new `Line`s to `.comment-<uuid>.thread` inside `doc_id`'s
/// companion attachment folder via `thread::Buffer::merge` (never blindly overwriting
/// concurrent remote replies), upgrading any legacy `.lbcomment` file seamlessly.
///
/// Must ONLY be called off the UI thread.
fn persist_comment_op_off_thread(
    core: &Lb, shadow_store: &ShadowHistoryStore, doc_id: Uuid, op: CommentWriteOp,
    optimistic_fallback: CommentThread, existing_file: Option<(Uuid, bool)>,
    known_folder_id: Option<Uuid>,
) -> (Option<Uuid>, Result<(File, File, CommentThread), String>) {
    let doc = match core.get_file_by_id(doc_id) {
        Ok(d) => d,
        Err(e) => return (None, Err(format!("Could not find file for comment: {e}"))),
    };
    if !doc.is_document() {
        return (None, Err("Comments can only be added to documents".to_string()));
    }

    let (folder, _) = match attachments::resolve_or_create_attachment_folder(core, &doc, known_folder_id) {
        Ok(f) => f,
        Err(e) => return (None, Err(e)),
    };

    let thread_id = op.thread_id();
    let filename = comment_attachment_filename(thread_id);

    // If an existing file is already `.thread`, reuse it; if it was legacy `.lbcomment`,
    // migrate its lines into a new `.comment-<uuid>.thread` file and clean up the legacy blob.
    let (legacy_id_to_migrate, file) = match existing_file {
        Some((fid, false)) => match core.get_file_by_id(fid) {
            Ok(f) => (None, f),
            Err(_) => match find_or_create_comment_file(core, folder.id, &filename) {
                Ok(f) => (None, f),
                Err(e) => return (None, Err(e)),
            },
        },
        Some((legacy_fid, true)) => match find_or_create_comment_file(core, folder.id, &filename) {
            Ok(f) => (Some(legacy_fid), f),
            Err(e) => return (None, Err(e)),
        },
        None => match find_or_create_comment_file(core, folder.id, &filename) {
            Ok(f) => (None, f),
            Err(e) => return (None, Err(e)),
        },
    };

    // Read current bytes on disk so we merge append-only rather than blind-overwriting.
    let mut existing_bytes = core.read_document(file.id).unwrap_or_default();
    if existing_bytes.is_empty() {
        if let Some(legacy_fid) = legacy_id_to_migrate {
            if let Ok(legacy_bytes) = core.read_document(legacy_fid) {
                if let Some(legacy_thread) = parse_comment_bytes(doc_id, LEGACY_COMMENT_FILE_EXT, &legacy_bytes) {
                    let author = legacy_thread
                        .messages
                        .first()
                        .map(|m| m.author.as_str())
                        .unwrap_or("unknown");
                    existing_bytes = encode_comment_thread_as_jsonl(&legacy_thread, author, &local_device_name());
                }
            }
        }
    }

    let new_lines: Vec<ThreadLine> = match op {
        CommentWriteOp::Create { mut thread, author, device, capture_seq } => {
            if capture_seq && thread.created_at_seq.is_none() {
                thread.created_at_seq = core
                    .doc_history(doc_id)
                    .ok()
                    .and_then(|h| h.entries.last().map(|e| e.entry.seq))
                    .or_else(|| shadow_store.load_records(doc_id).last().map(|r| r.seq));
            }
            thread_creation_lines(&thread, &author, &device)
        }
        CommentWriteOp::AppendMessage { message, device, .. } => vec![ThreadLine {
            id: message.id,
            ts: message.timestamp_ms,
            by: message.author,
            device,
            body: ThreadBody::Message { text: message.body },
        }],
        CommentWriteOp::SetResolved { resolved, author, device, .. } => vec![ThreadLine {
            id: Uuid::new_v4(),
            ts: now_unix_ms(),
            by: author,
            device,
            body: ThreadBody::Resolved { resolved },
        }],
    };

    let merged_bytes = merge_comment_lines(&existing_bytes, &new_lines);
    if let Err(e) = core.write_document(file.id, &merged_bytes) {
        return (None, Err(format!("Could not save comment thread: {e}")));
    }

    let mut deleted_legacy_id = None;
    if let Some(legacy_fid) = legacy_id_to_migrate {
        if legacy_fid != file.id && core.delete_file(&legacy_fid).is_ok() {
            deleted_legacy_id = Some(legacy_fid);
        }
    }

    let persisted = parse_comment_bytes(doc_id, &filename, &merged_bytes)
        .unwrap_or(optimistic_fallback);
    (deleted_legacy_id, Ok((folder, file, persisted)))
}

fn find_or_create_comment_file(core: &Lb, folder_id: Uuid, filename: &str) -> Result<File, String> {
    if let Ok(children) = core.get_children(&folder_id) {
        if let Some(existing) = children
            .into_iter()
            .find(|f| f.is_document() && f.name == filename)
        {
            return Ok(existing);
        }
    }
    core.create_file(filename, &folder_id, FileType::Document)
        .map_err(|e| format!("Could not create comment file: {e}"))
}

// ---------------------------------------------------------------------------
// Sidecar UI State on ShellApp
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SidecarTab {
    Outline,
    #[default]
    Comments,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CommentsFilter {
    #[default]
    Open,
    Resolved,
}

/// A human comment staged inside a `.thread` `S3` composer via `Send to agent ↗` (`TC3`).
/// Never auto-sent — the user can edit their prompt, dismiss the chip with `×`, or press Send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedCommentQuote {
    pub comment_thread_id: Uuid,
    pub turn_id: Option<Uuid>,
    pub turn_num: Option<usize>,
    pub author: String,
    pub excerpt: String,
}

impl StagedCommentQuote {
    /// Header label rendered in warm amber inside the staged chip (e.g. `@parth on #4`).
    pub fn header_label(&self) -> String {
        let who = if self.author.is_empty() {
            "team".to_string()
        } else {
            format!("@{}", self.author)
        };
        match self.turn_num {
            Some(n) => format!("{who} on #{n}"),
            None => who,
        }
    }

    /// Clean Markdown blockquote prefix prepended to the outgoing prompt when the user sends.
    pub fn format_prompt_prefix(&self) -> String {
        let quote_body = compact_quote(&self.excerpt, 280);
        format!("> Context from team comment ({}): \"{}\"\n\n", self.header_label(), quote_body)
    }
}

#[derive(Default)]
pub struct CommentsState {
    pub cache: CommentsCache,
    pub sidecar_open: bool,
    pub active_tab: SidecarTab,
    pub filter: CommentsFilter,
    /// Active doc id the sidecar UI state (focused thread / draft) belongs to.
    pub active_doc: Option<Uuid>,
    /// Currently focused thread in the drill-down view (`None` = list view or new draft).
    pub focused_thread: Option<Uuid>,
    /// Active "new comment" composer mode (`Some(None)` = doc-level, `Some(Some(anchor))` = anchored).
    pub drafting_new: Option<Option<CommentAnchor>>,
    /// Draft text in the bottom hairline-top composer (shared across new-thread & reply).
    pub composer_text: String,
    /// Glyphon-backed multi-line editor for comment composers so color emojis,
    /// `:shortcode:` completions, wrapping, and macOS IME / dictation work cleanly.
    pub(crate) composer_edit: Option<MdEdit>,
    /// Focus the bottom composer on the next draw pass.
    pub composer_focus_requested: bool,
    /// Scroll the thread conversation to the newest message on the next draw pass.
    pub scroll_to_bottom: bool,
    /// In-flight off-thread comment persistence workers.
    pub write_workers: Vec<mpsc::Receiver<CommentWriteResult>>,
    /// Staged quote chips keyed by `.thread` document ID (`TC3` safe `Send to agent ↗`).
    pub staged_quotes: HashMap<Uuid, StagedCommentQuote>,
    /// Expanded turn ID for narrow-window (`< 840pt`) inline collapsible comments (`TC4`).
    pub inline_expanded_turn: Option<Uuid>,
    /// Turn ID whose comment reply strip or sidecar thread is currently hovered/active.
    pub hovered_turn_thread: Option<Uuid>,
    /// Focus the thread's main `S3` composer on the next draw pass (e.g. after `Send to agent ↗`).
    pub thread_composer_focus_requested: bool,
}

impl CommentsState {
    pub fn composer_id() -> Id {
        Id::unique("u1_comments_composer")
    }

    pub fn inline_composer_id() -> Id {
        Id::unique("tc4_inline_comments_composer")
    }

    pub fn is_outline_open(&self) -> bool {
        self.sidecar_open && self.active_tab == SidecarTab::Outline
    }

    pub fn is_comments_open(&self) -> bool {
        self.sidecar_open && self.active_tab == SidecarTab::Comments
    }

    pub fn close(&mut self) {
        self.sidecar_open = false;
        self.focused_thread = None;
        self.drafting_new = None;
        self.inline_expanded_turn = None;
        self.composer_focus_requested = false;
    }

    pub fn toggle_outline(&mut self) {
        if self.sidecar_open && self.active_tab == SidecarTab::Outline {
            self.sidecar_open = false;
        } else {
            self.sidecar_open = true;
            self.active_tab = SidecarTab::Outline;
        }
    }

    pub fn toggle_comments(&mut self) {
        if self.sidecar_open && self.active_tab == SidecarTab::Comments {
            self.sidecar_open = false;
        } else {
            self.sidecar_open = true;
            self.active_tab = SidecarTab::Comments;
        }
    }

    pub fn open_thread(&mut self, doc_id: Uuid, thread_id: Uuid) {
        self.sync_doc(doc_id);
        self.sidecar_open = true;
        self.active_tab = SidecarTab::Comments;
        self.drafting_new = None;
        if self.focused_thread != Some(thread_id) {
            self.composer_text.clear();
        }
        self.focused_thread = Some(thread_id);
        self.scroll_to_bottom = true;
    }

    pub fn start_new_comment(&mut self, doc_id: Uuid, anchor: Option<CommentAnchor>) {
        self.sync_doc(doc_id);
        self.sidecar_open = true;
        self.active_tab = SidecarTab::Comments;
        self.focused_thread = None;
        self.drafting_new = Some(anchor);
        self.composer_text.clear();
        self.composer_focus_requested = true;
    }

    /// Open an existing open comment thread for `turn_id`, or start a new draft anchored to it.
    pub fn open_or_start_turn_comment(
        &mut self, doc_id: Uuid, turn_id: Uuid, quote: &str, quote_offset: Option<usize>,
        wide: bool,
    ) {
        self.sync_doc(doc_id);
        let existing = self
            .cache
            .threads_for(doc_id)
            .into_iter()
            .find(|t| !t.resolved && t.anchor.as_ref().and_then(|a| a.turn_id()) == Some(turn_id));
        if let Some(t) = existing {
            self.open_thread(doc_id, t.id);
            self.composer_focus_requested = true;
        } else {
            let anchor = CommentAnchor::for_thread_turn(turn_id, quote, quote_offset);
            self.start_new_comment(doc_id, Some(anchor));
        }
        if !wide {
            self.inline_expanded_turn = Some(turn_id);
        }
    }

    /// Start a fresh comment draft anchored to a specific selected text range inside a thread turn.
    pub fn start_thread_range_comment(
        &mut self, doc_id: Uuid, anchor: CommentAnchor, wide: bool,
    ) {
        let turn_id = anchor.turn_id();
        self.start_new_comment(doc_id, Some(anchor));
        if !wide {
            self.inline_expanded_turn = turn_id;
        }
    }

    pub fn stage_quote(&mut self, doc_id: Uuid, quote: StagedCommentQuote) {
        self.staged_quotes.insert(doc_id, quote);
        self.thread_composer_focus_requested = true;
    }

    pub fn staged_quote(&self, doc_id: Uuid) -> Option<&StagedCommentQuote> {
        self.staged_quotes.get(&doc_id)
    }

    pub fn take_staged_quote(&mut self, doc_id: Uuid) -> Option<StagedCommentQuote> {
        self.staged_quotes.remove(&doc_id)
    }

    pub fn clear_staged_quote(&mut self, doc_id: Uuid) {
        self.staged_quotes.remove(&doc_id);
    }

    pub fn sync_doc(&mut self, doc_id: Uuid) {
        if self.active_doc != Some(doc_id) {
            self.active_doc = Some(doc_id);
            self.focused_thread = None;
            self.drafting_new = None;
            self.inline_expanded_turn = None;
            self.hovered_turn_thread = None;
            self.composer_text.clear();
            self.composer_focus_requested = false;
        }
    }

    pub fn composer_has_focus(&self, ctx: &egui::Context) -> bool {
        let sidecar_focused = self.sidecar_open
            && self.active_tab == SidecarTab::Comments
            && (self.focused_thread.is_some() || self.drafting_new.is_some())
            && ctx.memory(|m| m.has_focus(Self::composer_id()));
        let inline_focused = self.inline_expanded_turn.is_some()
            && ctx.memory(|m| m.has_focus(Self::inline_composer_id()));
        sidecar_focused || inline_focused
    }

    fn ensure_composer_edit(&mut self, ctx: &egui::Context) -> &mut MdEdit {
        let edit = self.composer_edit.get_or_insert_with(|| {
            let mut e = MdEdit::empty(ctx.clone());
            e.renderer.layout.row_height = TextRole::Ui.size();
            e.renderer.layout.row_spacing = 5.0;
            e
        });
        if edit.renderer.buffer.current.text != self.composer_text {
            edit.set_text(&self.composer_text);
            let end = edit.renderer.buffer.current.segs.last_cursor_position();
            edit.renderer.buffer.current.selection = (end, end);
        }
        edit
    }

    /// Run keyboard/IME input for the comment composer BEFORE height measurement so
    /// wrapped text, emojis, and `:shortcode:` completions settle in the same frame.
    /// Returns `true` when `Enter` (without Shift) or `Cmd+Enter` submits.
    pub(crate) fn process_composer_input(&mut self, ctx: &egui::Context, composer_id: Id) -> bool {
        use workspace_rs::show::InputStateExt as _;

        if std::mem::take(&mut self.composer_focus_requested) {
            ctx.memory_mut(|m| m.request_focus(composer_id));
        }

        let edit = self.ensure_composer_edit(ctx);
        let focused = ctx.memory(|m| m.has_focus(composer_id));
        let completing = edit.emoji_completions.active
            || edit.link_completions.active
            || edit.language_completions.active;
        let has_ime_event =
            ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Ime(_))));
        let composing = edit.renderer.ime_marked.is_some() || has_ime_event;

        let submit = focused
            && !composing
            && ctx.input_mut(|i| {
                i.consume_key(Modifiers::COMMAND, Key::Enter)
                    || (!completing && i.consume_key_exact(Modifiers::NONE, Key::Enter))
            });

        // Plain Enter submits, so Shift+Enter acts as this editor's newline.
        if focused {
            ctx.input_mut(|i| {
                for event in &mut i.events {
                    if let egui::Event::Key { key: Key::Enter, modifiers, .. } = event {
                        modifiers.shift = false;
                    }
                }
            });
        }

        let _ = edit.handle_input(ctx, composer_id);

        if let Some(edit) = self.composer_edit.as_ref() {
            if self.composer_text != edit.renderer.buffer.current.text {
                self.composer_text = edit.renderer.buffer.current.text.clone();
            }
        }

        submit
    }

    fn measure_composer_text_height(&mut self, ctx: &egui::Context, text_w: f32, max_h: f32) -> f32 {
        let edit = self.ensure_composer_edit(ctx);
        edit.measure_height(text_w.max(60.0))
            .clamp(edit.row_height(), max_h)
    }

    fn paint_composer_editor(
        &mut self, ui: &mut Ui, ds: &DesktopDs, text_rect: Rect, composer_id: Id, hint: &str,
    ) {
        let saved_theme = ui.ctx().get_lb_theme();
        let mut themed = saved_theme.clone();
        if ds.cs.seed.accent != ds::kit::color::Accent::Ink
            && !matches!(themed.accent_hue, Palette::Black | Palette::White)
        {
            let unified = ds.cs.accent().text_low();
            match themed.current {
                Mode::Light => *themed.dim.get_color_mut(themed.accent_hue) = unified,
                Mode::Dark => *themed.bright.get_color_mut(themed.accent_hue) = unified,
            }
        }
        ui.ctx().set_lb_theme(themed);

        let edit = self.ensure_composer_edit(ui.ctx());
        edit.show(ui, text_rect, composer_id);
        let is_empty = edit.renderer.buffer.current.text.is_empty();
        let row_h = edit.row_height();
        if is_empty {
            let (ph_sh, ph_m) = prepare_custom(
                ui.ctx(),
                hint,
                TextRole::Ui.size(),
                TextRole::Ui.line_height(),
                Weight::Regular,
                ds.cs.muted_text,
                text_rect.width().max(40.0),
                1,
                false,
                false,
            );
            paint_on_baseline(
                ui.painter(),
                ph_sh,
                ph_m,
                text_rect.left(),
                text_rect.top() + row_h * 0.5 + ph_m.ascender_h * 0.5,
            );
        }
        edit.show_completions(ui);

        ui.ctx().set_lb_theme(saved_theme);
    }
}

/// Spawn an off-thread append-only comment write job after applying optimistic state.
pub fn submit_comment_op(
    app: &mut ShellApp, ctx: &egui::Context, doc_id: Uuid, op: CommentWriteOp,
    optimistic: CommentThread,
) {
    let thread_id = op.thread_id();
    app.comments.cache.apply_optimistic(doc_id, optimistic.clone());

    let Some(ready) = app.session.ready() else {
        return;
    };
    let core = ready.workspace.core.clone();
    let shadow_store = app.shadow_history_store();
    let existing_file = app.comments.cache.file_meta_for(doc_id, thread_id);
    let known_folder_id = {
        let files = ready.workspace.files.read().unwrap();
        attachments::companion_attachment_folder(
            &files,
            &app.settings.local_attachment_folders,
            doc_id,
        )
    };

    let (tx, rx) = mpsc::channel();
    let ctx = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("comments-write".into())
        .spawn(move || {
            let (deleted_legacy_id, result) = persist_comment_op_off_thread(
                &core,
                &shadow_store,
                doc_id,
                op,
                optimistic,
                existing_file,
                known_folder_id,
            );
            let _ = tx.send(CommentWriteResult { doc_id, thread_id, deleted_legacy_id, result });
            ctx.request_repaint();
        });
    if spawned.is_ok() {
        app.comments.write_workers.push(rx);
    } else {
        app.comments.cache.finish_write(doc_id, thread_id, None);
        app.toasts.error("Could not start comment save");
    }
}

/// Poll finished off-thread comment writers, register companion folders in
/// `local_attachment_folders` + `FileCache` + `dev_sidecar`, and surface errors.
pub fn poll_comment_workers(app: &mut ShellApp, ctx: &egui::Context) {
    if app.comments.write_workers.is_empty() {
        return;
    }
    let mut completed = Vec::new();
    let mut still_running = Vec::new();
    for rx in app.comments.write_workers.drain(..) {
        match rx.try_recv() {
            Ok(res) => completed.push(res),
            Err(mpsc::TryRecvError::Empty) => still_running.push(rx),
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
    }
    app.comments.write_workers = still_running;

    let mut settings_changed = false;
    let mut sidecar_folders: Vec<(Uuid, Uuid)> = Vec::new();
    let mut created_files: Vec<File> = Vec::new();
    let mut deleted_legacy_ids: Vec<Uuid> = Vec::new();

    for packet in completed {
        if let Some(legacy_id) = packet.deleted_legacy_id {
            deleted_legacy_ids.push(legacy_id);
        }
        match packet.result {
            Ok((folder, file, thread)) => {
                if app
                    .settings
                    .local_attachment_folders
                    .insert(folder.id, packet.doc_id)
                    != Some(packet.doc_id)
                {
                    settings_changed = true;
                }
                if !sidecar_folders.contains(&(folder.id, packet.doc_id)) {
                    sidecar_folders.push((folder.id, packet.doc_id));
                }
                created_files.push(folder);
                created_files.push(file.clone());
                app.comments
                    .cache
                    .finish_write(packet.doc_id, packet.thread_id, Some((file.id, thread)));
            }
            Err(err) => {
                app.comments
                    .cache
                    .finish_write(packet.doc_id, packet.thread_id, None);
                app.toasts.error(err);
            }
        }
    }

    if settings_changed {
        let _ = app.settings.to_file();
    }
    if !sidecar_folders.is_empty() {
        app.sync_attachment_folders_to_cache();
        if let Some(sidecar) = &app.dev_sidecar {
            for (folder_id, owner_doc_id) in sidecar_folders {
                sidecar.send_overlay_update(crate::shell::dev_sidecar::DevMetaOverlayUpdateRequest {
                    file_id: folder_id,
                    color: None,
                    is_archived: None,
                    attachment_of: Some(Some(owner_doc_id)),
                });
            }
        }
    }
    if !created_files.is_empty() || !deleted_legacy_ids.is_empty() {
        if let Some(r) = app.session.ready_mut() {
            {
                let mut files = r.workspace.files.write().unwrap();
                for f in created_files {
                    files.insert_created_file(f);
                }
                if !deleted_legacy_ids.is_empty() {
                    let updated = files.after(&workspace_rs::file_cache::Change::Delete {
                        ids: deleted_legacy_ids,
                    });
                    files.replace(updated);
                }
            }
            crate::shell::ops::note_files_changed(r);
        }
        ctx.request_repaint();
    }
}

// ---------------------------------------------------------------------------
// Object Bar `[ 💬 N ]` Ghost Trigger
// ---------------------------------------------------------------------------

/// Paint the quiet `[ 💬 N ]` (or icon-only `[ 💬 ]` when `N == 0`) Object Bar
/// ghost trigger for Markdown documents. Activates in the effective folder accent
/// when the Comments sidecar is open.
#[allow(clippy::too_many_arguments)]
pub fn show_object_bar_control(
    app: &ShellApp, ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, right_x: &mut f32, cy: f32,
    gap: f32, queue: &mut Vec<Action>,
) -> bool {
    app.comments.cache.ensure_loaded(app, ui.ctx(), doc_id);
    let count = app.comments.cache.open_count(doc_id);
    let in_file_history = app.session.ready().is_some_and(|r| {
        matches!(
            r.workspace.current_dest(),
            Some(workspace_rs::tab::Destination::FileHistory { .. })
        )
    });
    let open = !in_file_history && app.comments.is_comments_open();

    let count_str = count.to_string();
    let btn = if count > 0 {
        Button::ghost(&ds.cs, &count_str)
            .style(ds.btn)
            .size(ButtonSize::Compact)
            .ground(SurfaceGround::Canvas)
            .icon(phosphor::CHAT)
            .selected(open)
            .icon_morph(true)
            .id(ui.make_persistent_id(("obj_comments_btn", doc_id)))
    } else {
        Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::CHAT)
            .style(ds.btn)
            .size(ButtonSize::Compact)
            .ground(SurfaceGround::Canvas)
            .selected(open)
            .icon_morph(true)
            .id(ui.make_persistent_id(("obj_comments_btn", doc_id)))
    };

    let sz = btn.measure_size(ui);
    let h = ButtonSize::Compact.height();
    let slot = Rect::from_center_size(pos2(*right_x - sz.x * 0.5, cy), vec2(sz.x, h));
    let resp = btn.show_in(ui, slot);
    let tip = if count == 0 {
        "Comments".to_string()
    } else if count == 1 {
        "1 open comment".to_string()
    } else {
        format!("{count} open comments")
    };
    ds::show_tooltip(ui.ctx(), ds, &resp, &tip, None);
    if activated(&resp) {
        queue.push(A::ToggleComments);
    }
    *right_x = slot.left() - gap;
    true
}

// ---------------------------------------------------------------------------
// Frame Layout Prep & Markdown Editor Bridge
// ---------------------------------------------------------------------------

/// Computed geometry for the active Markdown document + `U1` right sidecar.
#[derive(Clone, Copy, Debug)]
pub struct MarkdownSidecarLayout {
    pub full_rect: Rect,
    pub editor_rect: Rect,
    pub sidecar_rect: Option<Rect>,
    /// Outer drawer frame when presenting as an elevated overlay on narrow viewports (`M13`).
    pub drawer_rect: Option<Rect>,
    /// True when the viewport is narrower than `THREAD_SIDECAR_MIN_W` (`840pt`) and the
    /// sidecar floats as an elevated right-aligned overlay drawer instead of squishing the editor.
    pub is_overlay: bool,
    /// `Some(x)` only when the window is too narrow for a `32pt` pure-whitespace gutter.
    pub breath_rule_x: Option<f32>,
}

/// Prepare `workspace_rect` and synchronize `comment_spans` + `suppress_builtin_outline`
/// onto the active Markdown editor BEFORE `workspace.show(ui)` runs.
pub fn prepare_markdown_frame(
    app: &mut ShellApp, ui: &Ui, doc_id: Uuid, workspace_rect: Rect,
) -> MarkdownSidecarLayout {
    app.comments.sync_doc(doc_id);
    app.comments.cache.ensure_loaded(app, ui.ctx(), doc_id);

    let threads = app.comments.cache.threads_for(doc_id);
    let focused_id = if app.comments.is_comments_open() {
        app.comments.focused_thread
    } else {
        None
    };
    let draft_anchor = if app.comments.is_comments_open() {
        app.comments.drafting_new.as_ref().and_then(|a| a.as_ref())
    } else {
        None
    };

    if let Some(md) = app
        .session
        .ready_mut()
        .and_then(|r| r.workspace.current_tab_markdown_mut())
    {
        md.suppress_builtin_outline = true;
        let doc_text = &md.edit.renderer.buffer.current.text;
        let mut spans: Vec<CommentSpanHighlight> = Vec::new();
        for t in &threads {
            if t.resolved {
                continue;
            }
            if let Some(anchor) = &t.anchor {
                if let Some(range) = anchor.resolve(doc_text) {
                    spans.push(CommentSpanHighlight {
                        thread_id: t.id,
                        range,
                        active: focused_id == Some(t.id),
                    });
                }
            }
        }
        if let Some(anchor) = draft_anchor {
            if let Some(range) = anchor.resolve(doc_text) {
                spans.push(CommentSpanHighlight {
                    thread_id: Uuid::nil(),
                    range,
                    active: true,
                });
            }
        }
        md.edit.comment_spans = spans;
    }

    compute_sidecar_layout(workspace_rect, app.comments.sidecar_open)
}

fn compute_sidecar_layout(workspace_rect: Rect, sidecar_open: bool) -> MarkdownSidecarLayout {
    if !sidecar_open || workspace_rect.width() < 260.0 {
        return MarkdownSidecarLayout {
            full_rect: workspace_rect,
            editor_rect: workspace_rect,
            sidecar_rect: None,
            drawer_rect: None,
            is_overlay: false,
            breath_rule_x: None,
        };
    }

    // Narrow-window fallback (`M13`, matching `THREAD_SIDECAR_MIN_W = 840pt`): keep the
    // Markdown editor at full canvas width and present the sidecar as an elevated
    // right-aligned overlay drawer (`max_w ~312pt` clamped to viewport).
    if workspace_rect.width() < THREAD_SIDECAR_MIN_W {
        let drawer_w = SIDECAR_TARGET_W
            .min((workspace_rect.width() - 24.0).max(240.0))
            .min(workspace_rect.width());
        let drawer_rect = Rect::from_min_max(
            pos2(workspace_rect.right() - drawer_w, workspace_rect.top()),
            workspace_rect.max,
        );
        let pad_x = 16.0;
        let sidecar_rect = Rect::from_min_max(
            pos2(drawer_rect.left() + pad_x, drawer_rect.top()),
            pos2((drawer_rect.right() - pad_x).max(drawer_rect.left() + pad_x + 40.0), drawer_rect.bottom()),
        );
        return MarkdownSidecarLayout {
            full_rect: workspace_rect,
            editor_rect: workspace_rect,
            sidecar_rect: Some(sidecar_rect),
            drawer_rect: Some(drawer_rect),
            is_overlay: true,
            breath_rule_x: None,
        };
    }

    let sidecar_w = (workspace_rect.width() * 0.34).clamp(SIDECAR_MIN_W, SIDECAR_TARGET_W);
    let sidecar_right = workspace_rect.right() - SIDECAR_RIGHT_PAD;
    let sidecar_left = sidecar_right - sidecar_w;
    let avail_doc_and_gutter = sidecar_left - workspace_rect.left();

    let (gutter, breath_rule_x) = if avail_doc_and_gutter >= 480.0 + IDEAL_GUTTER {
        (IDEAL_GUTTER, None)
    } else if avail_doc_and_gutter >= 400.0 + MIN_PURE_GUTTER {
        let g = (avail_doc_and_gutter - 400.0).clamp(MIN_PURE_GUTTER, IDEAL_GUTTER);
        (g, None)
    } else {
        (NARROW_GUTTER, Some(sidecar_left - NARROW_GUTTER * 0.5))
    };

    let editor_right = (sidecar_left - gutter).max(workspace_rect.left() + 200.0);
    let editor_rect =
        Rect::from_min_max(workspace_rect.min, pos2(editor_right, workspace_rect.bottom()));
    let sidecar_rect = Rect::from_min_max(
        pos2(sidecar_left, workspace_rect.top()),
        pos2(sidecar_right, workspace_rect.bottom()),
    );

    MarkdownSidecarLayout {
        full_rect: workspace_rect,
        editor_rect,
        sidecar_rect: Some(sidecar_rect),
        drawer_rect: None,
        is_overlay: false,
        breath_rule_x,
    }
}

// ---------------------------------------------------------------------------
// Post-Editor Signal Consumption + Resting OL1 Micro-Rail + Open U1 Sidecar
// ---------------------------------------------------------------------------

/// Consume editor-emitted comment interactions (`clicked_comment_thread`,
/// `comment_requested_range`) and render either the resting `OL1` micro-rail
/// (when closed) or the open `U1` GitHub Pure-Whitespace Aside (`Outline | Comments`).
pub fn show_for_markdown(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid,
    layout: MarkdownSidecarLayout, queue: &mut Vec<Action>,
) {
    // 1. Drain clicks on highlighted comment spans and `SM4` `Comment ⌘⇧M` triggers.
    let (clicked_thread, requested_range, doc_text, headings, current_heading, current_user) = {
        let Some(ready) = app.session.ready_mut() else {
            return;
        };
        let username = ready.workspace.account.username.clone();
        let Some(md) = ready.workspace.current_tab_markdown_mut() else {
            return;
        };
        let clicked = md.edit.clicked_comment_thread.take();
        let requested = md.comment_requested_range.take();
        let text = md.edit.renderer.buffer.current.text.clone();
        let (headings, current_h) = md.headings();
        (clicked, requested, text, headings, current_h, username)
    };

    if let Some(range) = requested_range {
        if let Some(md) = app
            .session
            .ready_mut()
            .and_then(|r| r.workspace.current_tab_markdown_mut())
        {
            md.surrender_focus(ui.ctx());
        }
        let anchor = CommentAnchor::from_doc_range(&doc_text, range);
        app.comments.start_new_comment(doc_id, anchor);
        ui.ctx().request_repaint();
    } else if let Some(thread_id) = clicked_thread {
        if !thread_id.is_nil() {
            app.comments.open_thread(doc_id, thread_id);
            ui.ctx().request_repaint();
        }
    }

    let threads = app.comments.cache.threads_for(doc_id);
    let open_count = threads.iter().filter(|t| !t.resolved).count();

    // 2. Closed state: paint the ultra-quiet unframed `OL1` micro-rail in the right margin.
    let Some(sidecar_rect) = layout.sidecar_rect else {
        paint_resting_ol1_micro_rail(
            app,
            ui,
            ds,
            layout.full_rect,
            &headings,
            current_heading,
            open_count,
        );
        return;
    };

    let mut jump_to_range: Option<Range<usize>> = None;
    let mut jump_to_heading: Option<(String, (lb::model::text::offset_types::Grapheme, lb::model::text::offset_types::Grapheme))> = None;
    let mut pending_write: Option<(CommentWriteOp, CommentThread)> = None;

    let surface_bg = if layout.is_overlay {
        ds.el().surface.card_fill(&ds.cs)
    } else {
        ds.cs.neutral.app_bg()
    };

    let mut render_sidecar_body = |ui: &mut Ui| {
        ui.set_clip_rect(sidecar_rect.intersect(ui.clip_rect()));
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

        let focused_or_draft = app.comments.active_tab == SidecarTab::Comments
            && (app.comments.focused_thread.is_some() || app.comments.drafting_new.is_some());

        if focused_or_draft {
            paint_focused_thread_or_draft(
                app,
                ui,
                ds,
                doc_id,
                sidecar_rect,
                surface_bg,
                &threads,
                &doc_text,
                &current_user,
                &mut jump_to_range,
                &mut pending_write,
                queue,
            );
        } else {
            paint_sidecar_header(app, ui, ds, doc_id, sidecar_rect.width(), open_count);
            let body_top = ui.cursor().min.y;
            let body_rect = Rect::from_min_max(
                pos2(sidecar_rect.left(), body_top),
                sidecar_rect.max,
            );
            match app.comments.active_tab {
                SidecarTab::Outline => {
                    paint_outline_tab(
                        ui,
                        ds,
                        doc_id,
                        body_rect,
                        surface_bg,
                        &headings,
                        current_heading,
                        &mut jump_to_heading,
                    );
                }
                SidecarTab::Comments => {
                    paint_comments_list_tab(
                        app,
                        ui,
                        ds,
                        doc_id,
                        body_rect,
                        surface_bg,
                        &threads,
                        &doc_text,
                        &current_user,
                        &mut jump_to_range,
                        queue,
                    );
                }
            }
        }
    };

    if let (true, Some(drawer_rect)) = (layout.is_overlay, layout.drawer_rect) {
        // Narrow-window elevated overlay drawer (`M13`): `SurfaceShadow::Ambient` + crisp left hairline.
        let el = ds.el();
        Area::new(Id::unique(("u1_comments_overlay_drawer", doc_id)))
            .order(Order::Foreground)
            .fixed_pos(drawer_rect.min)
            .show(ui.ctx(), |ui| {
                let (dr, _) = ui.allocate_exact_size(drawer_rect.size(), Sense::click());
                ui.painter().add(Shape::Vec(vec![
                    el.surface.overlay_shadow_shape(dr, 0.0, &ds.cs),
                    Shape::rect_filled(dr, 0.0, surface_bg),
                ]));
                ui.painter().vline(
                    dr.left() + 0.5,
                    dr.top()..=dr.bottom(),
                    Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
                );
                ui.scope_builder(UiBuilder::new().max_rect(sidecar_rect), |ui| {
                    render_sidecar_body(ui);
                });
            });
    } else {
        // Wide open state (`U1` GitHub Pure-Whitespace Aside): paint `app_bg` over the gutter + aside.
        let aside_cover = Rect::from_min_max(
            pos2(layout.editor_rect.right(), layout.full_rect.top()),
            layout.full_rect.max,
        );
        ui.painter().rect_filled(aside_cover, 0.0, surface_bg);

        if let Some(rule_x) = layout.breath_rule_x {
            let top = (layout.full_rect.top() + BREATH_RULE_INSET_Y).min(layout.full_rect.center().y);
            let bot =
                (layout.full_rect.bottom() - BREATH_RULE_INSET_Y).max(layout.full_rect.center().y);
            ui.painter().vline(
                rule_x,
                top..=bot,
                Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
            );
        }

        ui.scope_builder(UiBuilder::new().max_rect(sidecar_rect), |ui| {
            render_sidecar_body(ui);
        });
    }

    // Apply post-render editor scroll jumps & off-thread comment writes.
    if let Some(range) = jump_to_range {
        if let Some(md) = app
            .session
            .ready_mut()
            .and_then(|r| r.workspace.current_tab_markdown_mut())
        {
            md.open_at_text(range);
        }
        ui.ctx().request_repaint();
    }
    if let Some((slug, span)) = jump_to_heading {
        if let Some(md) = app
            .session
            .ready_mut()
            .and_then(|r| r.workspace.current_tab_markdown_mut())
        {
            md.jump_to_outline_heading(&slug, span);
        }
        ui.ctx().request_repaint();
    }
    if let Some((op, optimistic)) = pending_write {
        submit_comment_op(app, ui.ctx(), doc_id, op, optimistic);
    }
}

// ---------------------------------------------------------------------------
// Resting `OL1` Micro-Rail (Sidecar Closed)
// ---------------------------------------------------------------------------

fn paint_resting_ol1_micro_rail(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, canvas: Rect, headings: &[OutlineHeading],
    current_heading: Option<usize>, open_comment_count: usize,
) {
    let visible: Vec<(usize, u8)> = headings
        .iter()
        .enumerate()
        .filter(|(_, h)| !h.hidden)
        .map(|(i, h)| (i, h.level))
        .collect();

    if (visible.is_empty() && open_comment_count == 0)
        || canvas.width() < 240.0
        || canvas.height() < 96.0
    {
        return;
    }

    let right_x = canvas.right() - 14.0;
    let mut y = canvas.top() + 92.0;

    // 1. Ultra-quiet unframed heading ticks.
    if !visible.is_empty() {
        let current_shown =
            current_heading.and_then(|c| visible.iter().rposition(|&(i, _)| i <= c));
        let max_ticks = (((canvas.height() - 180.0) / 8.0).floor().max(1.0) as usize).min(18);
        let count = visible.len().min(max_ticks);
        let step = 8.0_f32;
        let stack_h = (count as f32 - 1.0) * step + 2.0;
        let hit_rect = Rect::from_min_max(
            pos2(right_x - 24.0, y - 8.0),
            pos2(canvas.right() - 4.0, y + stack_h + 8.0),
        );
        let resp = ui.interact(hit_rect, Id::unique("ol1_micro_rail_headings"), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let idle_col = if resp.hovered() {
            ds.cs.neutral.text_low()
        } else {
            ds.cs.neutral.text_low().gamma_multiply(0.45)
        };
        let active_col = ds.cs.neutral.text_high();

        for (pos, &(_, level)) in visible.iter().take(count).enumerate() {
            let w = match level {
                1 => 16.0,
                2 => 11.0,
                _ => 7.0,
            };
            let ty = y + pos as f32 * step;
            let r = Rect::from_min_size(pos2(right_x - w, ty), vec2(w, 2.0));
            let col = if current_shown == Some(pos) { active_col } else { idle_col };
            ui.painter().rect_filled(r, 1.0, col);
        }

        ds::show_tooltip(ui.ctx(), ds, &resp, "Open outline", None);
        if resp.clicked() {
            app.comments.sidecar_open = true;
            app.comments.active_tab = SidecarTab::Outline;
            ui.ctx().request_repaint();
        }

        y += stack_h + 26.0;
    }

    // 2. Subtle comment count micro-trigger (`💬` + warm-amber dot + count) when `N > 0`.
    if open_comment_count > 0 && y + 36.0 < canvas.bottom() {
        let badge_rect = Rect::from_min_size(pos2(right_x - 22.0, y), vec2(26.0, 38.0));
        let resp = ui.interact(badge_rect, Id::unique("ol1_micro_rail_comments"), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            ui.painter()
                .rect_filled(badge_rect, CornerRadius::same(8), ds.cs.neutral.ui_bg_hover());
        }
        let icon_center = pos2(badge_rect.center().x, badge_rect.top() + 12.0);
        let ink = if resp.hovered() { ds.cs.neutral.text_high() } else { ds.cs.neutral.text_low() };
        paint_icon_centered(
            ui.painter(),
            icon_center,
            phosphor::CHAT,
            15.0,
            ds.el().icon_style,
            ink,
        );
        // Tiny warm-amber activity dot at top-right of the comment icon.
        let amber = warm_amber(ds);
        ui.painter()
            .circle_filled(pos2(icon_center.x + 6.0, icon_center.y - 5.5), 2.5, amber);

        let count_str = open_comment_count.to_string();
        let (sh, m) = prepare_custom(
            ui.ctx(),
            &count_str,
            11.0,
            14.0,
            Weight::Strong,
            ink,
            24.0,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            sh,
            m,
            badge_rect.center().x - m.box_rect.width() * 0.5,
            badge_rect.top() + 29.0 + m.ascender_h * 0.35,
        );

        let tip = if open_comment_count == 1 {
            "1 open comment".to_string()
        } else {
            format!("{open_comment_count} open comments")
        };
        ds::show_tooltip(ui.ctx(), ds, &resp, &tip, None);
        if resp.clicked() {
            app.comments.sidecar_open = true;
            app.comments.active_tab = SidecarTab::Comments;
            ui.ctx().request_repaint();
        }
    }
}

// ---------------------------------------------------------------------------
// Open `U1` Header: Borderless Inline Tabs (`Outline | Comments N`) + `+` / `×`
// ---------------------------------------------------------------------------

fn paint_sidecar_header(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, width: f32, open_count: usize,
) {
    ui.add_space(16.0);
    let header_h = 34.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, header_h), Sense::hover());
    let cy = rect.center().y - 2.0;

    // Bottom full-width 1px hairline.
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.bottom() - 0.5,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    // Right-aligned quiet `+` (new doc-level comment) and `×` (close sidecar).
    let btn_sz = 26.0;
    let mut rx = rect.right();

    let close_slot = Rect::from_center_size(pos2(rx - btn_sz * 0.5, cy), vec2(btn_sz, btn_sz));
    let close_resp = Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::X)
        .style(ds.btn)
        .size(ButtonSize::Compact)
        .ground(SurfaceGround::Canvas)
        .id(ui.make_persistent_id("u1_sidecar_close"))
        .show_in(ui, close_slot);
    ds::show_tooltip(ui.ctx(), ds, &close_resp, "Close sidecar", None);
    if activated(&close_resp) {
        app.comments.sidecar_open = false;
    }
    rx = close_slot.left() - 2.0;

    if app.comments.active_tab == SidecarTab::Comments {
        let plus_slot = Rect::from_center_size(pos2(rx - btn_sz * 0.5, cy), vec2(btn_sz, btn_sz));
        let plus_resp = Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::PLUS)
            .style(ds.btn)
            .size(ButtonSize::Compact)
            .ground(SurfaceGround::Canvas)
            .id(ui.make_persistent_id("u1_sidecar_new_comment"))
            .show_in(ui, plus_slot);
        ds::show_tooltip(ui.ctx(), ds, &plus_resp, "New document comment", None);
        if activated(&plus_resp) {
            app.comments.start_new_comment(doc_id, None);
        }
    }

    // Left inline tabs: `Outline` | `Comments N` with 2px accent underline on active tab.
    let mut x = rect.left();
    let outline_active = app.comments.active_tab == SidecarTab::Outline;
    let comments_active = app.comments.active_tab == SidecarTab::Comments;

    let outline_w = paint_inline_tab(
        ui,
        ds,
        pos2(x, rect.top()),
        header_h,
        "Outline",
        None,
        outline_active,
        Id::unique("u1_tab_outline"),
    );
    if outline_w.1 {
        app.comments.active_tab = SidecarTab::Outline;
    }
    x += outline_w.0 + 18.0;

    let count_badge = (open_count > 0).then(|| open_count.to_string());
    let comments_w = paint_inline_tab(
        ui,
        ds,
        pos2(x, rect.top()),
        header_h,
        "Comments",
        count_badge.as_deref(),
        comments_active,
        Id::unique("u1_tab_comments"),
    );
    if comments_w.1 {
        app.comments.active_tab = SidecarTab::Comments;
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_inline_tab(
    ui: &mut Ui, ds: &DesktopDs, origin: Pos2, height: f32, label: &str, count: Option<&str>,
    active: bool, id: Id,
) -> (f32, bool) {
    let weight = if active { Weight::Strong } else { Weight::Regular };
    let ink = if active { ds.cs.neutral.text_high() } else { ds.cs.neutral.text_low() };
    let (sh, m) = prepare_custom(
        ui.ctx(),
        label,
        13.5,
        18.0,
        weight,
        ink,
        140.0,
        1,
        false,
        false,
    );
    let count_prepared = count.map(|c| {
        prepare_custom(
            ui.ctx(),
            c,
            12.0,
            16.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            40.0,
            1,
            false,
            false,
        )
    });
    let total_w = m.box_rect.width()
        + count_prepared
            .as_ref()
            .map_or(0.0, |(_, cm)| 5.0 + cm.box_rect.width());
    let tab_rect = Rect::from_min_size(origin, vec2(total_w, height));
    let resp = ui.interact(tab_rect, id, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let cy = tab_rect.center().y - 2.0;
    paint_on_baseline(ui.painter(), sh, m, tab_rect.left(), cy + m.ascender_h * 0.5);
    if let Some((csh, cm)) = count_prepared {
        paint_on_baseline(
            ui.painter(),
            csh,
            cm,
            tab_rect.left() + m.box_rect.width() + 5.0,
            cy + cm.ascender_h * 0.5,
        );
    }

    if active {
        ui.painter().hline(
            tab_rect.left()..=tab_rect.right(),
            tab_rect.bottom() - 1.0,
            Stroke::new(2.0, ds.cs.accent().solid()),
        );
    }

    (total_w, resp.clicked())
}

// ---------------------------------------------------------------------------
// `Outline` Tab (Borderless Indented Heading List)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn paint_outline_tab(
    ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, rect: Rect, surface_bg: Color32,
    headings: &[OutlineHeading], current_heading: Option<usize>,
    jump_to_heading: &mut Option<(String, (lb::model::text::offset_types::Grapheme, lb::model::text::offset_types::Grapheme))>,
) {
    let visible: Vec<(usize, &OutlineHeading)> = headings
        .iter()
        .enumerate()
        .filter(|(_, h)| !h.hidden)
        .collect();

    if visible.is_empty() {
        ui.add_space(24.0);
        let (r, _) = ui.allocate_exact_size(vec2(rect.width(), 40.0), Sense::hover());
        let (sh, m) = prepare_custom(
            ui.ctx(),
            "No headings yet. Start a line with # to add one.",
            12.5,
            18.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            rect.width(),
            2,
            false,
            false,
        );
        sh.paint(ui.painter(), r.min);
        let _ = m;
        return;
    }

    let min_level = visible.iter().map(|(_, h)| h.level).min().unwrap_or(1);
    let scroll_id = Id::unique(("u1_outline_scroll", doc_id));
    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        ScrollView::vertical(&ds.cs, ds.el(), scroll_id)
            .extent(Extent::Fill)
            .cross(rect.width())
            .ground(surface_bg)
            .edges(Edge::Bare, Edge::Open)
            .tail(false)
            .show(ui, |ui, _| {
                ui.add_space(12.0);
                for (orig_idx, h) in &visible {
                    let depth = h.level.saturating_sub(min_level).min(4) as f32;
                    let indent = depth * 14.0;
                    let is_current = current_heading == Some(*orig_idx);
                    let row_h = 28.0;
                    let (row_rect, resp) =
                        ui.allocate_exact_size(vec2(rect.width(), row_h), Sense::click());
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        ui.painter().rect_filled(
                            row_rect,
                            CornerRadius::same(6),
                            ds.cs.neutral.ui_bg_hover(),
                        );
                    }
                    if is_current {
                        ui.painter().vline(
                            row_rect.left() + 1.0,
                            (row_rect.top() + 5.0)..=(row_rect.bottom() - 5.0),
                            Stroke::new(2.0, ds.cs.accent().solid()),
                        );
                    }
                    let ink = if is_current {
                        ds.cs.accent().text_high()
                    } else if resp.hovered() {
                        ds.cs.neutral.text_high()
                    } else {
                        ds.cs.neutral.text_low()
                    };
                    let weight = if is_current || h.level == 1 {
                        Weight::Strong
                    } else {
                        Weight::Regular
                    };
                    let text_x = row_rect.left() + 10.0 + indent;
                    let max_w = (row_rect.right() - text_x - 6.0).max(40.0);
                    let (sh, m) = prepare_custom(
                        ui.ctx(),
                        &h.text,
                        13.0,
                        18.0,
                        weight,
                        ink,
                        max_w,
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        sh,
                        m,
                        text_x,
                        row_rect.center().y + m.ascender_h * 0.5,
                    );
                    if resp.clicked() {
                        *jump_to_heading = Some((h.slug.clone(), h.span));
                    }
                }
                ui.add_space(16.0);
            });
    });
}

// ---------------------------------------------------------------------------
// `Comments` List View (Unboxed Hairline-Separated Rows)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn paint_comments_list_tab(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, rect: Rect,
    surface_bg: Color32, threads: &[CommentThread], doc_text: &str, current_user: &str,
    jump_to_range: &mut Option<Range<usize>>, queue: &mut Vec<Action>,
) {
    let resolved_all = resolve_and_sort_threads(threads, doc_text);
    let open_count = resolved_all.iter().filter(|r| !r.thread.resolved).count();
    let resolved_count = resolved_all.len() - open_count;

    let filter = app.comments.filter;
    let filtered: Vec<&ResolvedThread<'_>> = resolved_all
        .iter()
        .filter(|r| match filter {
            CommentsFilter::Open => !r.thread.resolved,
            CommentsFilter::Resolved => r.thread.resolved,
        })
        .collect();

    let now_ms = now_unix_ms();
    let scroll_id = Id::unique(("u1_comments_list_scroll", doc_id));
    let mut clicked_thread: Option<(Uuid, Option<Range<usize>>)> = None;

    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        ScrollView::vertical(&ds.cs, ds.el(), scroll_id)
            .extent(Extent::Fill)
            .cross(rect.width())
            .ground(surface_bg)
            .edges(Edge::Bare, Edge::Open)
            .tail(false)
            .show(ui, |ui, _| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(14.0);

                // Consistent inline `Open (N)` | `Resolved (N)` filter links (`L19`).
                let (filt_r, _) = ui.allocate_exact_size(vec2(rect.width(), 22.0), Sense::hover());
                let fcy = filt_r.center().y;
                let mut fx = filt_r.left();

                let open_active = app.comments.filter == CommentsFilter::Open;
                let open_lbl = format!("Open ({open_count})");
                let (o_w, o_clicked) = paint_filter_link(
                    ui,
                    ds,
                    pos2(fx, filt_r.top()),
                    22.0,
                    fcy,
                    &open_lbl,
                    open_active,
                    Id::unique("u1_filter_open"),
                );
                if o_clicked {
                    app.comments.filter = CommentsFilter::Open;
                }
                fx += o_w + 14.0;

                let res_active = app.comments.filter == CommentsFilter::Resolved;
                let res_lbl = format!("Resolved ({resolved_count})");
                let (_, r_clicked) = paint_filter_link(
                    ui,
                    ds,
                    pos2(fx, filt_r.top()),
                    22.0,
                    fcy,
                    &res_lbl,
                    res_active,
                    Id::unique("u1_filter_resolved"),
                );
                if r_clicked {
                    app.comments.filter = CommentsFilter::Resolved;
                }

                ui.add_space(14.0);

                if filtered.is_empty() {
                    let msg = match app.comments.filter {
                        CommentsFilter::Open => {
                            "No open comments yet. Select text and press ⌘⇧M, or click + above."
                        }
                        CommentsFilter::Resolved => "No resolved comments yet.",
                    };
                    let (er, _) =
                        ui.allocate_exact_size(vec2(rect.width(), 44.0), Sense::hover());
                    let (sh, _) = prepare_custom(
                        ui.ctx(),
                        msg,
                        12.5,
                        18.0,
                        Weight::Regular,
                        ds.cs.neutral.text_low(),
                        rect.width(),
                        3,
                        false,
                        false,
                    );
                    sh.paint(ui.painter(), er.min);
                    return;
                }

                for (idx, item) in filtered.iter().enumerate() {
                    if idx > 0 {
                        let (hr, _) =
                            ui.allocate_exact_size(vec2(rect.width(), 1.0), Sense::hover());
                        ui.painter().hline(
                            hr.left()..=hr.right(),
                            hr.center().y,
                            Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
                        );
                        ui.add_space(16.0);
                    }
                    if paint_comment_list_row(
                        ui,
                        ds,
                        doc_id,
                        rect.width(),
                        item,
                        current_user,
                        now_ms,
                        queue,
                    ) {
                        let range = match &item.state {
                            AnchorState::Anchored(r) => Some(r.clone()),
                            _ => None,
                        };
                        clicked_thread = Some((item.thread.id, range));
                    }
                    ui.add_space(16.0);
                }
            });
    });

    if let Some((thread_id, range)) = clicked_thread {
        app.comments.open_thread(doc_id, thread_id);
        if let Some(r) = range {
            *jump_to_range = Some(r);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_filter_link(
    ui: &mut Ui, ds: &DesktopDs, origin: Pos2, h: f32, cy: f32, label: &str, active: bool, id: Id,
) -> (f32, bool) {
    let weight = if active { Weight::Strong } else { Weight::Regular };
    let ink = if active { ds.cs.neutral.text_high() } else { ds.cs.neutral.text_low() };
    let (sh, m) = prepare_custom(
        ui.ctx(),
        label,
        12.5,
        16.0,
        weight,
        ink,
        140.0,
        1,
        false,
        false,
    );
    let r = Rect::from_min_size(origin, vec2(m.box_rect.width(), h));
    let resp = ui.interact(r, id, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    paint_on_baseline(ui.painter(), sh, m, r.left(), cy + m.ascender_h * 0.5);
    (r.width(), resp.clicked())
}

#[allow(clippy::too_many_arguments)]
fn paint_comment_list_row(
    ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, width: f32, item: &ResolvedThread<'_>,
    current_user: &str, now_ms: i64, queue: &mut Vec<Action>,
) -> bool {
    let thread = item.thread;
    let is_stale = matches!(item.state, AnchorState::Stale);
    let amber = warm_amber(ds);

    let start_pos = ui.cursor().min;

    // Pre-shape the optional body preview so we know the exact row height up front and
    // register the whole-row `ui.interact` BEFORE inner links (`M12`: `"View at #seq →"`
    // sits on top in egui hit order and fires `Action::OpenFileHistory` instead of opening
    // the thread).
    let body_prepared = thread.messages.first().map(|first| {
        prepare_custom(
            ui.ctx(),
            &first.body,
            13.0,
            19.0,
            Weight::Regular,
            ds.cs.neutral.text_high().gamma_multiply(0.92),
            width,
            2,
            false,
            false,
        )
    });
    let reply_count = thread.messages.len().saturating_sub(1);
    let mut est_h = 18.0; // quote row
    if is_stale {
        est_h += 6.0 + 18.0;
    }
    if let Some((_, ref bm)) = body_prepared {
        est_h += 9.0 + 18.0 + 6.0 + bm.box_rect.height().max(19.0);
    }
    if reply_count > 0 {
        est_h += 8.0 + 16.0;
    }
    let row_rect = Rect::from_min_size(start_pos, vec2(width, est_h));
    let row_resp = ui.interact(row_rect, Id::unique(("u1_thread_row", thread.id)), Sense::click());
    if row_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let mut history_clicked = false;

    // 1. Anchor quote row (`2px` warm-amber vertical rail + quoted span + subtle hover chevron).
    let (quote_r, _) = ui.allocate_exact_size(vec2(width, 18.0), Sense::hover());
    let qcy = quote_r.center().y;
    let rail_col = if is_stale { ds.cs.neutral.text_low().gamma_multiply(0.5) } else { amber };
    ui.painter().vline(
        quote_r.left() + 1.0,
        (quote_r.top() + 2.0)..=(quote_r.bottom() - 2.0),
        Stroke::new(2.0, rail_col),
    );
    let quote_text = match &thread.anchor {
        Some(a) => format!("\"{}\"", a.clean_display_quote()),
        None => "General comment".to_string(),
    };
    let quote_ink = if is_stale {
        ds.cs.neutral.text_low().gamma_multiply(0.75)
    } else {
        ds.cs.neutral.text_low()
    };
    let (q_sh, q_m) = prepare_custom(
        ui.ctx(),
        &quote_text,
        12.5,
        16.0,
        Weight::Regular,
        quote_ink,
        (width - 26.0).max(60.0),
        1,
        false,
        false,
    );
    let qx = quote_r.left() + 10.0;
    paint_on_baseline(ui.painter(), q_sh, q_m, qx, qcy + q_m.ascender_h * 0.5);
    if is_stale {
        ui.painter().hline(
            qx..=(qx + q_m.box_rect.width()),
            qcy + 0.5,
            Stroke::new(1.0, quote_ink),
        );
    }

    // 2. Stale anchor inline notice (`Original text changed · View at #seq →`).
    if is_stale {
        ui.add_space(6.0);
        let (st_r, _) = ui.allocate_exact_size(vec2(width, 18.0), Sense::hover());
        let scy = st_r.center().y;
        paint_icon_centered(
            ui.painter(),
            pos2(st_r.left() + 6.5, scy),
            phosphor::CLOCK,
            12.0,
            ds.el().icon_style,
            amber,
        );
        let (lead_sh, lead_m) = prepare_custom(
            ui.ctx(),
            "Original text changed · ",
            11.5,
            15.0,
            Weight::Regular,
            amber,
            width * 0.62,
            1,
            false,
            false,
        );
        let lead_x = st_r.left() + 16.0;
        paint_on_baseline(ui.painter(), lead_sh, lead_m, lead_x, scy + lead_m.ascender_h * 0.5);

        let link_lbl = match thread.created_at_seq {
            Some(seq) => format!("View at #{seq} →"),
            None => "View history →".to_string(),
        };
        let (lk_sh, lk_m) = prepare_custom(
            ui.ctx(),
            &link_lbl,
            11.5,
            15.0,
            Weight::Strong,
            ds.cs.accent().text_low(),
            (st_r.right() - (lead_x + lead_m.box_rect.width())).max(60.0),
            1,
            false,
            false,
        );
        let lk_x = lead_x + lead_m.box_rect.width();
        let lk_rect = Rect::from_min_size(pos2(lk_x, st_r.top()), vec2(lk_m.box_rect.width() + 4.0, 18.0));
        let lk_resp = ui.interact(lk_rect, Id::unique(("u1_stale_hist", thread.id)), Sense::click());
        if lk_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        paint_on_baseline(ui.painter(), lk_sh, lk_m, lk_x, scy + lk_m.ascender_h * 0.5);
        if lk_resp.clicked() {
            history_clicked = true;
            queue.push(A::OpenFileHistory { id: doc_id, from: None, to: thread.created_at_seq });
        }
    }

    // 3. Author header (`O1` ring avatar + `@author · time`).
    if let (Some(first), Some((b_sh, b_m))) = (thread.messages.first(), body_prepared) {
        ui.add_space(9.0);
        let (auth_r, _) = ui.allocate_exact_size(vec2(width, 18.0), Sense::hover());
        let acy = auth_r.center().y;
        paint_user_ring_avatar(ui, ds, pos2(auth_r.left() + 8.0, acy), 7.5, &first.author);

        let handle = format!("@{}", first.author);
        let (h_sh, h_m) = prepare_custom(
            ui.ctx(),
            &handle,
            12.5,
            16.0,
            Weight::Strong,
            ds.cs.neutral.text_high(),
            width * 0.6,
            1,
            false,
            false,
        );
        let hx = auth_r.left() + 22.0;
        paint_on_baseline(ui.painter(), h_sh, h_m, hx, acy + h_m.ascender_h * 0.5);

        let ago = format!(" · {}", relative_time_short(first.timestamp_ms, now_ms));
        let (t_sh, t_m) = prepare_custom(
            ui.ctx(),
            &ago,
            11.5,
            16.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            width * 0.35,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            t_sh,
            t_m,
            hx + h_m.box_rect.width(),
            acy + t_m.ascender_h * 0.5,
        );

        // 4. 2-line body preview.
        ui.add_space(6.0);
        let (body_r, _) =
            ui.allocate_exact_size(vec2(width, b_m.box_rect.height().max(19.0)), Sense::hover());
        b_sh.paint(ui.painter(), body_r.min);
    }

    // 5. Reply count + participants (`2 replies · parth, you, smail`).
    if reply_count > 0 {
        ui.add_space(8.0);
        let (rep_r, _) = ui.allocate_exact_size(vec2(width, 16.0), Sense::hover());
        let rcy = rep_r.center().y;
        let reply_str = if reply_count == 1 {
            "1 reply".to_string()
        } else {
            format!("{reply_count} replies")
        };
        let (r_sh, r_m) = prepare_custom(
            ui.ctx(),
            &reply_str,
            12.0,
            16.0,
            Weight::Strong,
            ds.cs.accent().text_low(),
            width * 0.4,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), r_sh, r_m, rep_r.left(), rcy + r_m.ascender_h * 0.5);

        let who = format!(" · {}", format_participants_summary(&thread.messages, current_user));
        let (w_sh, w_m) = prepare_custom(
            ui.ctx(),
            &who,
            12.0,
            16.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            (width - r_m.box_rect.width()).max(40.0),
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            w_sh,
            w_m,
            rep_r.left() + r_m.box_rect.width(),
            rcy + w_m.ascender_h * 0.5,
        );
    }

    if row_resp.hovered() {
        paint_icon_centered(
            ui.painter(),
            pos2(quote_r.right() - 6.0, qcy),
            phosphor::CARET_RIGHT,
            11.0,
            ds.el().icon_style,
            ds.cs.accent().solid(),
        );
    }

    row_resp.clicked() && !history_clicked
}

// ---------------------------------------------------------------------------
// Focused Thread Drill-Down & New Comment Draft View
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn paint_focused_thread_or_draft(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, rect: Rect,
    surface_bg: Color32, threads: &[CommentThread], doc_text: &str, current_user: &str,
    jump_to_range: &mut Option<Range<usize>>, pending_write: &mut Option<(CommentWriteOp, CommentThread)>,
    queue: &mut Vec<Action>,
) {
    let width = rect.width();
    let resolved_all = resolve_and_sort_threads(threads, doc_text);
    let open_ordered: Vec<&ResolvedThread<'_>> =
        resolved_all.iter().filter(|r| !r.thread.resolved).collect();

    let is_draft = app.comments.drafting_new.is_some();
    let active_resolved = app
        .comments
        .focused_thread
        .and_then(|id| resolved_all.iter().find(|r| r.thread.id == id));

    // If focused thread disappeared (e.g. deleted remotely), return gracefully to list.
    if !is_draft && active_resolved.is_none() {
        app.comments.focused_thread = None;
        return;
    }

    // Escape cancels draft or returns from thread drill-down to list.
    if ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        app.comments.drafting_new = None;
        app.comments.focused_thread = None;
        app.comments.composer_text.clear();
        return;
    }

    // ── 1. Drill-down Header (`← Comments` + `‹` `›` steppers | `✓ Resolve` / `Reopen`) ──
    ui.add_space(16.0);
    let header_h = 34.0;
    let (hdr_r, _) = ui.allocate_exact_size(vec2(width, header_h), Sense::hover());
    let hcy = hdr_r.center().y - 2.0;

    ui.painter().hline(
        hdr_r.left()..=hdr_r.right(),
        hdr_r.bottom() - 0.5,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    // Back button (`← Comments`)
    let back_btn = Button::ghost(&ds.cs, "Comments")
        .style(ds.btn)
        .size(ButtonSize::Compact)
        .ground(SurfaceGround::Canvas)
        .icon(phosphor::ARROW_LEFT)
        .id(ui.make_persistent_id("u1_thread_back"));
    let back_sz = back_btn.measure_size(ui);
    let back_slot = Rect::from_min_size(
        pos2(hdr_r.left() - 6.0, hcy - ButtonSize::Compact.height() * 0.5),
        vec2(back_sz.x, ButtonSize::Compact.height()),
    );
    let back_resp = back_btn.show_in(ui, back_slot);
    if activated(&back_resp) {
        app.comments.drafting_new = None;
        app.comments.focused_thread = None;
        app.comments.composer_text.clear();
        return;
    }

    // Quiet `‹` `›` prev/next thread steppers (walking open threads in document order).
    if let Some(cur) = active_resolved {
        if open_ordered.len() > 1 {
            if let Some(pos) = open_ordered.iter().position(|r| r.thread.id == cur.thread.id) {
                let mut sx = back_slot.right() + 4.0;
                let step_sz = 24.0;

                let prev_slot = Rect::from_center_size(pos2(sx + step_sz * 0.5, hcy), vec2(step_sz, step_sz));
                let prev_resp = Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::CARET_LEFT)
                    .style(ds.btn)
                    .size(ButtonSize::Compact)
                    .ground(SurfaceGround::Canvas)
                    .id(ui.make_persistent_id("u1_thread_prev"))
                    .show_in(ui, prev_slot);
                ds::show_tooltip(ui.ctx(), ds, &prev_resp, "Previous open thread", None);
                if activated(&prev_resp) {
                    let prev_idx = if pos == 0 { open_ordered.len() - 1 } else { pos - 1 };
                    let target = open_ordered[prev_idx];
                    app.comments.open_thread(doc_id, target.thread.id);
                    if let AnchorState::Anchored(r) = &target.state {
                        *jump_to_range = Some(r.clone());
                    }
                    return;
                }
                sx = prev_slot.right() + 1.0;

                let next_slot = Rect::from_center_size(pos2(sx + step_sz * 0.5, hcy), vec2(step_sz, step_sz));
                let next_resp = Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::CARET_RIGHT)
                    .style(ds.btn)
                    .size(ButtonSize::Compact)
                    .ground(SurfaceGround::Canvas)
                    .id(ui.make_persistent_id("u1_thread_next"))
                    .show_in(ui, next_slot);
                ds::show_tooltip(ui.ctx(), ds, &next_resp, "Next open thread", None);
                if activated(&next_resp) {
                    let next_idx = (pos + 1) % open_ordered.len();
                    let target = open_ordered[next_idx];
                    app.comments.open_thread(doc_id, target.thread.id);
                    if let AnchorState::Anchored(r) = &target.state {
                        *jump_to_range = Some(r.clone());
                    }
                    return;
                }
            }
        }
    }

    // Right side of header: `✓ Resolve` / `Reopen` (or `New` caption for draft).
    if let Some(cur) = active_resolved {
        let is_resolved = cur.thread.resolved;
        let lbl = if is_resolved { "Reopen" } else { "Resolve" };
        let icon = if is_resolved {
            phosphor::ARROW_COUNTER_CLOCKWISE
        } else {
            phosphor::CHECK_CIRCLE
        };
        let res_btn = Button::ghost(&ds.cs, lbl)
            .style(ds.btn)
            .size(ButtonSize::Compact)
            .ground(SurfaceGround::Canvas)
            .icon(icon)
            .id(ui.make_persistent_id(("u1_thread_resolve", cur.thread.id)));
        let rsz = res_btn.measure_size(ui);
        let rslot = Rect::from_min_size(
            pos2(hdr_r.right() - rsz.x, hcy - ButtonSize::Compact.height() * 0.5),
            vec2(rsz.x, ButtonSize::Compact.height()),
        );
        let rresp = res_btn.show_in(ui, rslot);
        if activated(&rresp) {
            let mut updated = cur.thread.clone();
            updated.resolved = !updated.resolved;
            let author = if current_user.is_empty() {
                "you".to_string()
            } else {
                current_user.to_string()
            };
            let op = CommentWriteOp::SetResolved {
                thread_id: updated.id,
                resolved: updated.resolved,
                author,
                device: local_device_name(),
            };
            *pending_write = Some((op, updated));
            if !is_resolved {
                // Resolving an open thread returns cleanly to the list.
                app.comments.focused_thread = None;
                app.comments.composer_text.clear();
            }
            return;
        }
    } else {
        let (sh, m) = prepare_custom(
            ui.ctx(),
            "New thread",
            12.0,
            16.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            96.0,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            sh,
            m,
            hdr_r.right() - m.box_rect.width(),
            hcy + m.ascender_h * 0.5,
        );
    }

    // ── 2. Pinned Anchor Quote Strip (`2px` amber rail + italic quote + `Jump ↗` / `View at #seq →`) ──
    let (anchor_opt, anchor_state, created_at_seq) = if let Some(cur) = active_resolved {
        (cur.thread.anchor.as_ref(), cur.state.clone(), cur.thread.created_at_seq)
    } else {
        let draft_a = app.comments.drafting_new.as_ref().and_then(|a| a.as_ref());
        let st = match draft_a {
            Some(a) => match a.resolve(doc_text) {
                Some(r) => AnchorState::Anchored(r),
                None => AnchorState::Stale,
            },
            None => AnchorState::General,
        };
        (draft_a, st, None)
    };

    ui.add_space(12.0);
    let (qstrip_r, _) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
    let qcy = qstrip_r.center().y;
    let amber = warm_amber(ds);
    let is_stale = matches!(anchor_state, AnchorState::Stale);

    // Right-aligned action (`Jump ↗` or `View at #seq →`).
    let mut quote_right = qstrip_r.right();
    match &anchor_state {
        AnchorState::Anchored(range) => {
            let (j_sh, j_m) = prepare_custom(
                ui.ctx(),
                "Jump ↗",
                12.5,
                16.0,
                Weight::Strong,
                ds.cs.accent().text_low(),
                72.0,
                1,
                false,
                false,
            );
            let jr = Rect::from_min_size(
                pos2(qstrip_r.right() - j_m.box_rect.width() - 4.0, qstrip_r.top()),
                vec2(j_m.box_rect.width() + 4.0, 24.0),
            );
            let jresp = ui.interact(jr, Id::unique("u1_quote_jump"), Sense::click());
            if jresp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            paint_on_baseline(ui.painter(), j_sh, j_m, jr.left() + 2.0, qcy + j_m.ascender_h * 0.5);
            if jresp.clicked() {
                *jump_to_range = Some(range.clone());
            }
            quote_right = jr.left() - 8.0;
        }
        AnchorState::Stale => {
            let lbl = match created_at_seq {
                Some(seq) => format!("View at #{seq} →"),
                None => "View history →".to_string(),
            };
            let (h_sh, h_m) = prepare_custom(
                ui.ctx(),
                &lbl,
                12.0,
                16.0,
                Weight::Strong,
                ds.cs.accent().text_low(),
                120.0,
                1,
                false,
                false,
            );
            let hr = Rect::from_min_size(
                pos2(qstrip_r.right() - h_m.box_rect.width() - 4.0, qstrip_r.top()),
                vec2(h_m.box_rect.width() + 4.0, 24.0),
            );
            let hresp = ui.interact(hr, Id::unique("u1_quote_stale_history"), Sense::click());
            if hresp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            paint_on_baseline(ui.painter(), h_sh, h_m, hr.left() + 2.0, qcy + h_m.ascender_h * 0.5);
            if hresp.clicked() {
                queue.push(A::OpenFileHistory { id: doc_id, from: None, to: created_at_seq });
            }
            quote_right = hr.left() - 8.0;
        }
        AnchorState::General => {}
    }

    let rail_col = if is_stale { ds.cs.neutral.text_low().gamma_multiply(0.5) } else { amber };
    ui.painter().vline(
        qstrip_r.left() + 1.0,
        (qstrip_r.top() + 3.0)..=(qstrip_r.bottom() - 3.0),
        Stroke::new(2.0, rail_col),
    );
    let q_str = match anchor_opt {
        Some(a) => format!("\"{}\"", a.clean_display_quote()),
        None => "General comment".to_string(),
    };
    let q_ink = ds.cs.neutral.text_low();
    let qx = qstrip_r.left() + 10.0;
    let q_max_w = (quote_right - qx).max(40.0);
    let (q_sh, q_m) = prepare_custom(
        ui.ctx(),
        &q_str,
        12.5,
        16.0,
        Weight::Regular,
        q_ink,
        q_max_w,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), q_sh, q_m, qx, qcy + q_m.ascender_h * 0.5);
    if is_stale {
        ui.painter().hline(
            qx..=(qx + q_m.box_rect.width()),
            qcy + 0.5,
            Stroke::new(1.0, q_ink),
        );
    }

    ui.add_space(12.0);
    let (qhr, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
    ui.painter().hline(
        qhr.left()..=qhr.right(),
        qhr.center().y,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    // ── 3. Process Composer Input First, Then Measure & Reserve Bottom Composer ──
    let has_anchor = anchor_opt.is_some();
    let send_d = 28.0;
    let composer_text_w = (rect.width() - send_d - 10.0).max(80.0);
    let submitted_by_key = app
        .comments
        .process_composer_input(ui.ctx(), CommentsState::composer_id());
    let text_h = app
        .comments
        .measure_composer_text_height(ui.ctx(), composer_text_w, 108.0);
    let composer_h = (text_h + 24.0).clamp(52.0, 140.0);
    let composer_top = (rect.bottom() - composer_h - 10.0).max(qhr.bottom() + 60.0);
    let conv_rect =
        Rect::from_min_max(pos2(rect.left(), qhr.bottom() + 1.0), pos2(rect.right(), composer_top));
    let composer_rect = Rect::from_min_max(
        pos2(rect.left(), composer_top),
        pos2(rect.right(), rect.bottom() - 8.0),
    );

    // Scrollable conversation (mirrored ~80% `S3` chat bubbles).
    let now_ms = now_unix_ms();
    let to_bottom = std::mem::take(&mut app.comments.scroll_to_bottom);
    let conv_scroll_id = Id::unique((
        "u1_thread_conv_scroll",
        active_resolved.map(|r| r.thread.id).unwrap_or_else(Uuid::nil),
    ));

    ui.scope_builder(UiBuilder::new().max_rect(conv_rect), |ui| {
        ui.set_clip_rect(conv_rect.intersect(ui.clip_rect()));
        ScrollView::vertical(&ds.cs, ds.el(), conv_scroll_id)
            .extent(Extent::Fill)
            .cross(conv_rect.width())
            .ground(surface_bg)
            .edges(Edge::Bare, Edge::Open)
            .tail(false)
            .stick_end(true)
            .scroll_to(to_bottom.then_some(f32::INFINITY))
            .show(ui, |ui, _| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(16.0);

                if let Some(cur) = active_resolved {
                    for (idx, msg) in cur.thread.messages.iter().enumerate() {
                        if idx > 0 {
                            ui.add_space(16.0);
                        }
                        paint_comment_bubble(ui, ds, conv_rect.width(), msg, current_user, now_ms);
                    }
                } else {
                    let prompt = if has_anchor {
                        "Start a thread on this selection."
                    } else {
                        "Add a comment to this note."
                    };
                    let (er, _) =
                        ui.allocate_exact_size(vec2(conv_rect.width(), 32.0), Sense::hover());
                    let (sh, _) = prepare_custom(
                        ui.ctx(),
                        prompt,
                        12.5,
                        18.0,
                        Weight::Regular,
                        ds.cs.neutral.text_low(),
                        conv_rect.width(),
                        2,
                        false,
                        false,
                    );
                    sh.paint(ui.painter(), er.min);
                }

                ui.add_space(16.0);
            });
    });

    // ── 4. Single Borderless Hairline-Top Composer Pinned at Bottom ──
    let hint = if is_draft { "Add a comment…" } else { "Reply…" };
    let submitted = paint_bottom_composer(app, ui, ds, composer_rect, hint, submitted_by_key);
    if submitted {
        let body = app.comments.composer_text.trim().to_string();
        if !body.is_empty() {
            let author = if current_user.is_empty() {
                "you".to_string()
            } else {
                current_user.to_string()
            };
            let ts = now_unix_ms();
            let msg = CommentMessage { id: Uuid::new_v4(), author, timestamp_ms: ts, body };

            if let Some(cur) = active_resolved {
                let mut updated = cur.thread.clone();
                updated.messages.push(msg.clone());
                let op = CommentWriteOp::AppendMessage {
                    thread_id: updated.id,
                    message: msg,
                    device: local_device_name(),
                };
                *pending_write = Some((op, updated));
                app.comments.composer_text.clear();
                app.comments.scroll_to_bottom = true;
            } else if let Some(draft_anchor) = app.comments.drafting_new.take() {
                let new_id = Uuid::new_v4();
                let author = msg.author.clone();
                let new_thread = CommentThread {
                    id: new_id,
                    doc_id,
                    anchor: draft_anchor,
                    created_at_seq: None,
                    created_at_ms: ts,
                    resolved: false,
                    messages: vec![msg],
                };
                let op = CommentWriteOp::Create {
                    thread: new_thread.clone(),
                    author,
                    device: local_device_name(),
                    capture_seq: true,
                };
                *pending_write = Some((op, new_thread));
                app.comments.focused_thread = Some(new_id);
                app.comments.composer_text.clear();
                app.comments.scroll_to_bottom = true;
            }
        }
    }
}

/// Paint one message bubble using mirrored ~80% `S3` chat bubbles.
pub(crate) fn paint_comment_bubble(
    ui: &mut Ui, ds: &DesktopDs, col_w: f32, msg: &CommentMessage, current_user: &str, now_ms: i64,
) {
    let is_self = !current_user.is_empty() && msg.author == current_user;
    let ago = relative_time_short(msg.timestamp_ms, now_ms);

    // Attribution line above bubble.
    let (meta_r, _) = ui.allocate_exact_size(vec2(col_w, 18.0), Sense::hover());
    let mcy = meta_r.center().y;

    if is_self {
        let lbl = format!("you · {ago}");
        let (sh, m) = prepare_custom(
            ui.ctx(),
            &lbl,
            11.5,
            15.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            col_w * 0.7,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            sh,
            m,
            meta_r.right() - m.box_rect.width() - 2.0,
            mcy + m.ascender_h * 0.5,
        );
    } else {
        paint_user_ring_avatar(ui, ds, pos2(meta_r.left() + 8.0, mcy), 7.5, &msg.author);
        let handle = format!("@{}", msg.author);
        let (h_sh, h_m) = prepare_custom(
            ui.ctx(),
            &handle,
            12.5,
            16.0,
            Weight::Strong,
            ds.cs.neutral.text_high(),
            col_w * 0.6,
            1,
            false,
            false,
        );
        let hx = meta_r.left() + 22.0;
        paint_on_baseline(ui.painter(), h_sh, h_m, hx, mcy + h_m.ascender_h * 0.5);

        let ago_str = format!(" · {ago}");
        let (t_sh, t_m) = prepare_custom(
            ui.ctx(),
            &ago_str,
            11.5,
            15.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            col_w * 0.35,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            t_sh,
            t_m,
            hx + h_m.box_rect.width(),
            mcy + t_m.ascender_h * 0.5,
        );
    }

    ui.add_space(6.0);

    // Content-sized mirrored bubble (~80% max width).
    let pad_x = 12.0;
    let pad_y = 9.0;
    let max_bubble_w = (col_w * 0.84).max(120.0).min(col_w);
    let max_text_w = (max_bubble_w - pad_x * 2.0).max(60.0);

    let (b_sh, b_m) = prepare_custom(
        ui.ctx(),
        &msg.body,
        TextRole::Ui.size(),
        20.0,
        Weight::Regular,
        ds.cs.neutral.text_high(),
        max_text_w,
        40,
        false,
        false,
    );
    let bubble_w = (b_m.box_rect.width().ceil() + pad_x * 2.0).clamp(64.0, max_bubble_w);
    let bubble_h = pad_y * 2.0 + b_m.box_rect.height().max(20.0);

    let (row_r, _) = ui.allocate_exact_size(vec2(col_w, bubble_h), Sense::hover());
    let bubble_r = if is_self {
        Rect::from_min_max(pos2(row_r.right() - bubble_w, row_r.top()), row_r.max)
    } else {
        Rect::from_min_size(row_r.min, vec2(bubble_w, bubble_h))
    };

    let (fill, corners) = if is_self {
        (ds.cs.accent().ui_bg(), SELF_BUBBLE_CORNERS)
    } else {
        (ds.cs.neutral.subtle_bg(), OTHER_BUBBLE_CORNERS)
    };
    ui.painter().rect_filled(bubble_r, corners, fill);
    if is_self {
        ui.painter().rect_stroke(
            bubble_r,
            corners,
            Stroke::new(STROKE_HAIRLINE, ds.cs.accent().border_subtle()),
            StrokeKind::Inside,
        );
    }

    b_sh.paint(ui.painter(), pos2(bubble_r.left() + pad_x, bubble_r.top() + pad_y));
}

/// Borderless hairline-top bottom composer: `Enter` submits, `Shift+Enter` inserts newline.
fn paint_bottom_composer(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, rect: Rect, hint: &str,
    submitted_by_key: bool,
) -> bool {
    // Top hairline separator.
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.top() + 0.5,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    let composer_id = CommentsState::composer_id();
    let mut submit = submitted_by_key;

    let send_d = 28.0;
    let content_top = rect.top() + 10.0;
    let text_rect = Rect::from_min_max(
        pos2(rect.left(), content_top),
        pos2((rect.right() - send_d - 10.0).max(rect.left() + 80.0), rect.bottom()),
    );

    app.comments
        .paint_composer_editor(ui, ds, text_rect, composer_id, hint);

    // Right-aligned circular send icon button (`↑`).
    let can_send = !app.comments.composer_text.trim().is_empty();
    let send_center = pos2(rect.right() - send_d * 0.5, content_top + 14.0);
    let send_rect = Rect::from_center_size(send_center, vec2(send_d, send_d));
    let send_resp = ui.interact(send_rect, Id::unique("u1_composer_send"), Sense::click());
    if can_send && send_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let circle_fill = if can_send {
        if send_resp.hovered() {
            ds.cs.accent().solid_hover()
        } else {
            ds.cs.accent().solid()
        }
    } else {
        ds.cs.neutral.ui_bg()
    };
    let arrow_ink = if can_send { ds.cs.accent().on_solid } else { ds.cs.neutral.text_low() };
    ui.painter()
        .circle_filled(send_center, send_d * 0.5, circle_fill);
    paint_icon_centered(
        ui.painter(),
        send_center,
        phosphor::ARROW_UP,
        14.0,
        ds.el().icon_style,
        arrow_ink,
    );
    ds::show_tooltip(
        ui.ctx(),
        ds,
        &send_resp,
        if can_send { "Send · Enter" } else { "Type a comment" },
        None,
    );

    if can_send && send_resp.clicked() {
        submit = true;
    }

    submit
}

// ---------------------------------------------------------------------------
// Shared Visual Primitives (`O1` Canonical Ring Avatar & Warm Amber)
// ---------------------------------------------------------------------------

pub(crate) fn warm_amber(ds: &DesktopDs) -> Color32 {
    ds.cs.scale(Hue::Yellow).solid()
}

/// Paint a canonical `O1` ring avatar using `workspace_rs::theme::palette_v2::username_color`.
pub(crate) fn paint_user_ring_avatar(
    ui: &Ui, ds: &DesktopDs, center: Pos2, radius: f32, username: &str,
) {
    let _canonical_pal = username_color(username);
    ds::paint_presence_ring_avatar(
        ui,
        ds,
        center,
        radius,
        PresenceAvatar { username, editing: true },
        ds.cs.neutral.app_bg(),
    );
}

// ---------------------------------------------------------------------------
// `.thread` Comments Sidecar (`U1` Wide ≥ 840pt) & Inline Drawer (`TC4` Narrow)
// ---------------------------------------------------------------------------

/// Prepare the `U1` right sidecar geometry for an active `.thread` tab BEFORE `thread_view::show`.
/// Uses the `840pt` canvas threshold: wide windows carve out the exact `U1` pure-whitespace sidecar
/// (`48pt` gutter on `app_bg`, zero divider wall); narrow windows keep full width and expand inline.
pub fn prepare_thread_frame(
    app: &mut ShellApp, ui: &Ui, doc_id: Uuid, body_rect: Rect,
) -> MarkdownSidecarLayout {
    app.comments.sync_doc(doc_id);
    app.comments.cache.ensure_loaded(app, ui.ctx(), doc_id);
    let show_wide_sidecar =
        app.comments.is_comments_open() && body_rect.width() >= THREAD_SIDECAR_MIN_W;
    compute_sidecar_layout(body_rect, show_wide_sidecar)
}

/// Sort comment threads on a `.thread` document cleanly:
/// 1. General thread-level comments first (chronological),
/// 2. Turn-anchored threads ordered by 1-based turn number ascending,
/// 3. Unresolved / detached turn anchors last (chronological).
pub fn sort_thread_comments<'a>(
    threads: &'a [CommentThread], turn_numbers: &HashMap<Uuid, usize>,
) -> Vec<(&'a CommentThread, Option<(Uuid, usize)>)> {
    let mut items: Vec<(&'a CommentThread, Option<(Uuid, usize)>)> = threads
        .iter()
        .map(|t| {
            let turn_info = t
                .anchor
                .as_ref()
                .and_then(|a| a.turn_id())
                .and_then(|tid| turn_numbers.get(&tid).map(|&num| (tid, num)));
            (t, turn_info)
        })
        .collect();
    items.sort_by(|a, b| {
        let key = |item: &(&CommentThread, Option<(Uuid, usize)>)| match (&item.0.anchor, item.1) {
            (None, _) => (0u8, 0usize, item.0.created_at_ms, item.0.id),
            (Some(_), Some((_, num))) => (1u8, num, item.0.created_at_ms, item.0.id),
            (Some(_), None) => (2u8, usize::MAX, item.0.created_at_ms, item.0.id),
        };
        key(a).cmp(&key(b))
    });
    items
}

/// Render the `U1` pure-whitespace right sidecar for an active `.thread` file (`≥ 840pt` canvas).
/// Features `#msg=<N> · "<excerpt>"` + `Jump ↗`, mirrored `S3` human chat bubbles, and the explicit
/// `TC2` composer footer (`👥 Human-only` | `Send to agent ↗` | `Reply ↑`).
pub fn show_for_thread(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid,
    layout: MarkdownSidecarLayout, turn_numbers: &HashMap<Uuid, usize>, queue: &mut Vec<Action>,
) {
    let Some(sidecar_rect) = layout.sidecar_rect else {
        return;
    };
    let current_user = app
        .session
        .ready()
        .map(|r| r.workspace.account.username.clone())
        .unwrap_or_default();

    let threads = app.comments.cache.threads_for(doc_id);
    let open_count = threads.iter().filter(|t| !t.resolved).count();

    // Paint `app_bg` over gutter + aside (pure whitespace, zero divider wall unless narrow fallback).
    let aside_cover = Rect::from_min_max(
        pos2(layout.editor_rect.right(), layout.full_rect.top()),
        layout.full_rect.max,
    );
    ui.painter().rect_filled(aside_cover, 0.0, ds.cs.neutral.app_bg());
    if let Some(rule_x) = layout.breath_rule_x {
        let top = (layout.full_rect.top() + BREATH_RULE_INSET_Y).min(layout.full_rect.center().y);
        let bot =
            (layout.full_rect.bottom() - BREATH_RULE_INSET_Y).max(layout.full_rect.center().y);
        ui.painter().vline(
            rule_x,
            top..=bot,
            Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
        );
    }

    let mut pending_write: Option<(CommentWriteOp, CommentThread)> = None;

    ui.scope_builder(UiBuilder::new().max_rect(sidecar_rect), |ui| {
        ui.set_clip_rect(sidecar_rect.intersect(ui.clip_rect()));
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

        let focused_or_draft =
            app.comments.focused_thread.is_some() || app.comments.drafting_new.is_some();

        if focused_or_draft {
            paint_thread_sidecar_focused(
                app,
                ui,
                ds,
                doc_id,
                sidecar_rect,
                &threads,
                turn_numbers,
                &current_user,
                &mut pending_write,
                queue,
            );
        } else {
            paint_thread_sidecar_header(app, ui, ds, doc_id, sidecar_rect.width(), open_count);
            let body_top = ui.cursor().min.y;
            let body_rect =
                Rect::from_min_max(pos2(sidecar_rect.left(), body_top), sidecar_rect.max);
            paint_thread_sidecar_list(
                app,
                ui,
                ds,
                doc_id,
                body_rect,
                &threads,
                turn_numbers,
                &current_user,
                queue,
            );
        }
    });

    if let Some((op, optimistic)) = pending_write {
        submit_comment_op(app, ui.ctx(), doc_id, op, optimistic);
    }
}

fn paint_thread_sidecar_header(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, width: f32, open_count: usize,
) {
    ui.add_space(16.0);
    let header_h = 34.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, header_h), Sense::hover());
    let cy = rect.center().y - 2.0;

    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.bottom() - 0.5,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    let btn_sz = 26.0;
    let mut rx = rect.right();

    let close_slot = Rect::from_center_size(pos2(rx - btn_sz * 0.5, cy), vec2(btn_sz, btn_sz));
    let close_resp = Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::X)
        .style(ds.btn)
        .size(ButtonSize::Compact)
        .ground(SurfaceGround::Canvas)
        .id(ui.make_persistent_id("u1_thread_sidecar_close"))
        .show_in(ui, close_slot);
    ds::show_tooltip(ui.ctx(), ds, &close_resp, "Close comments", None);
    if activated(&close_resp) {
        app.comments.sidecar_open = false;
    }
    rx = close_slot.left() - 2.0;

    let plus_slot = Rect::from_center_size(pos2(rx - btn_sz * 0.5, cy), vec2(btn_sz, btn_sz));
    let plus_resp = Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::PLUS)
        .style(ds.btn)
        .size(ButtonSize::Compact)
        .ground(SurfaceGround::Canvas)
        .id(ui.make_persistent_id("u1_thread_sidecar_new_comment"))
        .show_in(ui, plus_slot);
    ds::show_tooltip(ui.ctx(), ds, &plus_resp, "New comment on this thread", None);
    if activated(&plus_resp) {
        app.comments.start_new_comment(doc_id, None);
    }

    let count_badge = (open_count > 0).then(|| open_count.to_string());
    let _ = paint_inline_tab(
        ui,
        ds,
        rect.min,
        header_h,
        "Comments",
        count_badge.as_deref(),
        true,
        Id::unique("u1_thread_tab_comments"),
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_thread_sidecar_list(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, rect: Rect,
    threads: &[CommentThread], turn_numbers: &HashMap<Uuid, usize>, current_user: &str,
    queue: &mut Vec<Action>,
) {
    let ordered = sort_thread_comments(threads, turn_numbers);
    let open_count = ordered.iter().filter(|(t, _)| !t.resolved).count();
    let resolved_count = ordered.len() - open_count;

    let filter = app.comments.filter;
    let filtered: Vec<&(&CommentThread, Option<(Uuid, usize)>)> = ordered
        .iter()
        .filter(|(t, _)| match filter {
            CommentsFilter::Open => !t.resolved,
            CommentsFilter::Resolved => t.resolved,
        })
        .collect();

    let now_ms = now_unix_ms();
    let scroll_id = Id::unique(("u1_thread_comments_list_scroll", doc_id));
    let mut clicked_thread: Option<(Uuid, Option<(Uuid, Option<TextFragmentSpec>)>)> = None;

    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        ScrollView::vertical(&ds.cs, ds.el(), scroll_id)
            .extent(Extent::Fill)
            .cross(rect.width())
            .ground(ds.cs.neutral.app_bg())
            .edges(Edge::Bare, Edge::Open)
            .tail(false)
            .show(ui, |ui, _| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(14.0);

                // Consistent inline `Open (N)` | `Resolved (N)` filter links (`L19`).
                let (filt_r, _) = ui.allocate_exact_size(vec2(rect.width(), 22.0), Sense::hover());
                let fcy = filt_r.center().y;
                let mut fx = filt_r.left();

                let open_active = app.comments.filter == CommentsFilter::Open;
                let open_lbl = format!("Open ({open_count})");
                let (o_w, o_clicked) = paint_filter_link(
                    ui,
                    ds,
                    pos2(fx, filt_r.top()),
                    22.0,
                    fcy,
                    &open_lbl,
                    open_active,
                    Id::unique("u1_t_filter_open"),
                );
                if o_clicked {
                    app.comments.filter = CommentsFilter::Open;
                }
                fx += o_w + 14.0;

                let res_active = app.comments.filter == CommentsFilter::Resolved;
                let res_lbl = format!("Resolved ({resolved_count})");
                let (_, r_clicked) = paint_filter_link(
                    ui,
                    ds,
                    pos2(fx, filt_r.top()),
                    22.0,
                    fcy,
                    &res_lbl,
                    res_active,
                    Id::unique("u1_t_filter_resolved"),
                );
                if r_clicked {
                    app.comments.filter = CommentsFilter::Resolved;
                }

                ui.add_space(14.0);

                if filtered.is_empty() {
                    let msg = match app.comments.filter {
                        CommentsFilter::Open => {
                            "No open comments yet. Hover any message and click 💬 to start a note."
                        }
                        CommentsFilter::Resolved => "No resolved comments yet.",
                    };
                    let (er, _) =
                        ui.allocate_exact_size(vec2(rect.width(), 44.0), Sense::hover());
                    let (sh, _) = prepare_custom(
                        ui.ctx(),
                        msg,
                        12.5,
                        18.0,
                        Weight::Regular,
                        ds.cs.neutral.text_low(),
                        rect.width(),
                        3,
                        false,
                        false,
                    );
                    sh.paint(ui.painter(), er.min);
                    return;
                }

                for (idx, &&(thread, turn_info)) in filtered.iter().enumerate() {
                    if idx > 0 {
                        let (hr, _) =
                            ui.allocate_exact_size(vec2(rect.width(), 1.0), Sense::hover());
                        ui.painter().hline(
                            hr.left()..=hr.right(),
                            hr.center().y,
                            Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
                        );
                        ui.add_space(16.0);
                    }
                    let (clicked, hovered) = paint_thread_comment_list_row(
                        ui,
                        ds,
                        rect.width(),
                        thread,
                        turn_info,
                        current_user,
                        now_ms,
                    );
                    if hovered {
                        if let Some((tid, _)) = turn_info {
                            app.comments.hovered_turn_thread = Some(tid);
                        }
                    }
                    if clicked {
                        let frag = thread.anchor.as_ref().and_then(CommentAnchor::text_fragment_spec);
                        clicked_thread = Some((thread.id, turn_info.map(|(tid, _)| (tid, frag))));
                    }
                    ui.add_space(16.0);
                }
            });
    });

    if let Some((thread_id, jump_turn)) = clicked_thread {
        app.comments.open_thread(doc_id, thread_id);
        if let Some((turn_id, text_fragment)) = jump_turn {
            queue.push(A::JumpToThreadTurnFragment {
                thread_id: doc_id,
                turn_id,
                text_fragment,
            });
        }
    }
}

fn paint_thread_comment_list_row(
    ui: &mut Ui, ds: &DesktopDs, width: f32, thread: &CommentThread,
    turn_info: Option<(Uuid, usize)>, current_user: &str, now_ms: i64,
) -> (bool, bool) {
    let amber = warm_amber(ds);
    let start_pos = ui.cursor().min;

    // 1. Anchor strip: `2px` warm-amber rail + `#msg=N · "<excerpt>"` (or `General comment`).
    let (quote_r, _) = ui.allocate_exact_size(vec2(width, 18.0), Sense::hover());
    let qcy = quote_r.center().y;
    ui.painter().vline(
        quote_r.left() + 1.0,
        (quote_r.top() + 2.0)..=(quote_r.bottom() - 2.0),
        Stroke::new(2.0, amber),
    );
    let mut qx = quote_r.left() + 10.0;
    if let Some((_, num)) = turn_info {
        let tag = format!("#msg={num}");
        let (t_sh, t_m) = prepare_custom(
            ui.ctx(),
            &tag,
            12.0,
            16.0,
            Weight::Strong,
            amber,
            80.0,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), t_sh, t_m, qx, qcy + t_m.ascender_h * 0.5);
        qx += t_m.box_rect.width();
    }
    let quote_suffix = match (&thread.anchor, turn_info) {
        (Some(a), Some(_)) if !a.display_quote().is_empty() => {
            format!(" · \"{}\"", a.clean_display_quote())
        }
        (Some(a), None) if !a.display_quote().is_empty() => {
            format!("\"{}\"", a.clean_display_quote())
        }
        (None, _) => "General comment".to_string(),
        _ => String::new(),
    };
    if !quote_suffix.is_empty() {
        let max_w = (quote_r.right() - 18.0 - qx).max(40.0);
        let (q_sh, q_m) = prepare_custom(
            ui.ctx(),
            &quote_suffix,
            12.5,
            16.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            max_w,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), q_sh, q_m, qx, qcy + q_m.ascender_h * 0.5);
    }

    // 2. Author header + 2-line preview.
    if let Some(first) = thread.messages.first() {
        ui.add_space(9.0);
        let (auth_r, _) = ui.allocate_exact_size(vec2(width, 18.0), Sense::hover());
        let acy = auth_r.center().y;
        paint_user_ring_avatar(ui, ds, pos2(auth_r.left() + 8.0, acy), 7.5, &first.author);

        let handle = format!("@{}", first.author);
        let (h_sh, h_m) = prepare_custom(
            ui.ctx(),
            &handle,
            12.5,
            16.0,
            Weight::Strong,
            ds.cs.neutral.text_high(),
            width * 0.6,
            1,
            false,
            false,
        );
        let hx = auth_r.left() + 22.0;
        paint_on_baseline(ui.painter(), h_sh, h_m, hx, acy + h_m.ascender_h * 0.5);

        let ago = format!(" · {}", relative_time_short(first.timestamp_ms, now_ms));
        let (t_sh, t_m) = prepare_custom(
            ui.ctx(),
            &ago,
            11.5,
            16.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            width * 0.35,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            t_sh,
            t_m,
            hx + h_m.box_rect.width(),
            acy + t_m.ascender_h * 0.5,
        );

        ui.add_space(6.0);
        let (b_sh, b_m) = prepare_custom(
            ui.ctx(),
            &first.body,
            13.0,
            19.0,
            Weight::Regular,
            ds.cs.neutral.text_high().gamma_multiply(0.92),
            width,
            2,
            false,
            false,
        );
        let (body_r, _) =
            ui.allocate_exact_size(vec2(width, b_m.box_rect.height().max(19.0)), Sense::hover());
        b_sh.paint(ui.painter(), body_r.min);
    }

    // 3. Reply count + participants.
    let reply_count = thread.messages.len().saturating_sub(1);
    if reply_count > 0 {
        ui.add_space(8.0);
        let (rep_r, _) = ui.allocate_exact_size(vec2(width, 16.0), Sense::hover());
        let rcy = rep_r.center().y;
        let reply_str = if reply_count == 1 {
            "1 reply".to_string()
        } else {
            format!("{reply_count} replies")
        };
        let (r_sh, r_m) = prepare_custom(
            ui.ctx(),
            &reply_str,
            12.0,
            16.0,
            Weight::Strong,
            ds.cs.accent().text_low(),
            width * 0.4,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), r_sh, r_m, rep_r.left(), rcy + r_m.ascender_h * 0.5);

        let who = format!(" · {}", format_participants_summary(&thread.messages, current_user));
        let (w_sh, w_m) = prepare_custom(
            ui.ctx(),
            &who,
            12.0,
            16.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            (width - r_m.box_rect.width()).max(40.0),
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            w_sh,
            w_m,
            rep_r.left() + r_m.box_rect.width(),
            rcy + w_m.ascender_h * 0.5,
        );
    }

    let end_y = ui.cursor().min.y;
    let row_rect = Rect::from_min_max(start_pos, pos2(start_pos.x + width, end_y));
    let row_resp =
        ui.interact(row_rect, Id::unique(("u1_t_thread_row", thread.id)), Sense::click());
    if row_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        paint_icon_centered(
            ui.painter(),
            pos2(quote_r.right() - 6.0, qcy),
            phosphor::CARET_RIGHT,
            11.0,
            ds.el().icon_style,
            ds.cs.accent().solid(),
        );
    }

    (row_resp.clicked(), row_resp.hovered())
}

#[allow(clippy::too_many_arguments)]
fn paint_thread_sidecar_focused(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, rect: Rect,
    threads: &[CommentThread], turn_numbers: &HashMap<Uuid, usize>, current_user: &str,
    pending_write: &mut Option<(CommentWriteOp, CommentThread)>, queue: &mut Vec<Action>,
) {
    let width = rect.width();
    let ordered = sort_thread_comments(threads, turn_numbers);
    let open_ordered: Vec<(&CommentThread, Option<(Uuid, usize)>)> =
        ordered.iter().copied().filter(|(t, _)| !t.resolved).collect();

    let is_draft = app.comments.drafting_new.is_some();
    let active_item = app
        .comments
        .focused_thread
        .and_then(|id| ordered.iter().copied().find(|(t, _)| t.id == id));

    if !is_draft && active_item.is_none() {
        app.comments.focused_thread = None;
        return;
    }

    if ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        app.comments.drafting_new = None;
        app.comments.focused_thread = None;
        app.comments.composer_text.clear();
        return;
    }

    // 1. Header (`← Comments` + `‹ ›` steppers | `✓ Resolve` / `Reopen`).
    ui.add_space(16.0);
    let header_h = 34.0;
    let (hdr_r, _) = ui.allocate_exact_size(vec2(width, header_h), Sense::hover());
    let hcy = hdr_r.center().y - 2.0;

    ui.painter().hline(
        hdr_r.left()..=hdr_r.right(),
        hdr_r.bottom() - 0.5,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    let back_btn = Button::ghost(&ds.cs, "Comments")
        .style(ds.btn)
        .size(ButtonSize::Compact)
        .ground(SurfaceGround::Canvas)
        .icon(phosphor::ARROW_LEFT)
        .id(ui.make_persistent_id("u1_t_thread_back"));
    let back_sz = back_btn.measure_size(ui);
    let back_slot = Rect::from_min_size(
        pos2(hdr_r.left() - 6.0, hcy - ButtonSize::Compact.height() * 0.5),
        vec2(back_sz.x, ButtonSize::Compact.height()),
    );
    let back_resp = back_btn.show_in(ui, back_slot);
    if activated(&back_resp) {
        app.comments.drafting_new = None;
        app.comments.focused_thread = None;
        app.comments.composer_text.clear();
        return;
    }

    if let Some((cur, _)) = active_item {
        if open_ordered.len() > 1 {
            if let Some(pos) = open_ordered.iter().position(|(t, _)| t.id == cur.id) {
                let mut sx = back_slot.right() + 4.0;
                let step_sz = 24.0;

                let prev_slot =
                    Rect::from_center_size(pos2(sx + step_sz * 0.5, hcy), vec2(step_sz, step_sz));
                let prev_resp = Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::CARET_LEFT)
                    .style(ds.btn)
                    .size(ButtonSize::Compact)
                    .ground(SurfaceGround::Canvas)
                    .id(ui.make_persistent_id("u1_t_thread_prev"))
                    .show_in(ui, prev_slot);
                ds::show_tooltip(ui.ctx(), ds, &prev_resp, "Previous open comment", None);
                if activated(&prev_resp) {
                    let prev_idx = if pos == 0 { open_ordered.len() - 1 } else { pos - 1 };
                    let (target, tinfo) = open_ordered[prev_idx];
                    app.comments.open_thread(doc_id, target.id);
                    if let Some((tid, _)) = tinfo {
                        queue.push(A::JumpToThreadTurnFragment {
                            thread_id: doc_id,
                            turn_id: tid,
                            text_fragment: target
                                .anchor
                                .as_ref()
                                .and_then(CommentAnchor::text_fragment_spec),
                        });
                    }
                    return;
                }
                sx = prev_slot.right() + 1.0;

                let next_slot =
                    Rect::from_center_size(pos2(sx + step_sz * 0.5, hcy), vec2(step_sz, step_sz));
                let next_resp = Button::icon_only(&ds.cs, Emphasis::Ghost, phosphor::CARET_RIGHT)
                    .style(ds.btn)
                    .size(ButtonSize::Compact)
                    .ground(SurfaceGround::Canvas)
                    .id(ui.make_persistent_id("u1_t_thread_next"))
                    .show_in(ui, next_slot);
                ds::show_tooltip(ui.ctx(), ds, &next_resp, "Next open comment", None);
                if activated(&next_resp) {
                    let next_idx = (pos + 1) % open_ordered.len();
                    let (target, tinfo) = open_ordered[next_idx];
                    app.comments.open_thread(doc_id, target.id);
                    if let Some((tid, _)) = tinfo {
                        queue.push(A::JumpToThreadTurnFragment {
                            thread_id: doc_id,
                            turn_id: tid,
                            text_fragment: target
                                .anchor
                                .as_ref()
                                .and_then(CommentAnchor::text_fragment_spec),
                        });
                    }
                    return;
                }
            }
        }
    }

    if let Some((cur, _)) = active_item {
        let is_resolved = cur.resolved;
        let lbl = if is_resolved { "Reopen" } else { "Resolve" };
        let icon = if is_resolved {
            phosphor::ARROW_COUNTER_CLOCKWISE
        } else {
            phosphor::CHECK_CIRCLE
        };
        let res_btn = Button::ghost(&ds.cs, lbl)
            .style(ds.btn)
            .size(ButtonSize::Compact)
            .ground(SurfaceGround::Canvas)
            .icon(icon)
            .id(ui.make_persistent_id(("u1_t_thread_resolve", cur.id)));
        let rsz = res_btn.measure_size(ui);
        let rslot = Rect::from_min_size(
            pos2(hdr_r.right() - rsz.x, hcy - ButtonSize::Compact.height() * 0.5),
            vec2(rsz.x, ButtonSize::Compact.height()),
        );
        let rresp = res_btn.show_in(ui, rslot);
        if activated(&rresp) {
            let mut updated = cur.clone();
            updated.resolved = !updated.resolved;
            let author = if current_user.is_empty() {
                "you".to_string()
            } else {
                current_user.to_string()
            };
            let op = CommentWriteOp::SetResolved {
                thread_id: updated.id,
                resolved: updated.resolved,
                author,
                device: local_device_name(),
            };
            *pending_write = Some((op, updated));
            if !is_resolved {
                app.comments.focused_thread = None;
                app.comments.composer_text.clear();
            }
            return;
        }
    } else {
        let (sh, m) = prepare_custom(
            ui.ctx(),
            "New note",
            12.0,
            16.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            96.0,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            sh,
            m,
            hdr_r.right() - m.box_rect.width(),
            hcy + m.ascender_h * 0.5,
        );
    }

    // 2. Pinned Anchor Strip (`2px` warm-amber rail + `#msg=4 · "excerpt"` + `Jump ↗`).
    let (anchor_opt, turn_info) = if let Some((cur, tinfo)) = active_item {
        (cur.anchor.as_ref(), tinfo)
    } else {
        let draft_a = app.comments.drafting_new.as_ref().and_then(|a| a.as_ref());
        let tinfo = draft_a
            .and_then(|a| a.turn_id())
            .and_then(|tid| turn_numbers.get(&tid).map(|&num| (tid, num)));
        (draft_a, tinfo)
    };

    ui.add_space(12.0);
    let (qstrip_r, _) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
    let qcy = qstrip_r.center().y;
    let amber = warm_amber(ds);

    let mut quote_right = qstrip_r.right();
    let mut jump_clicked = false;
    if let Some((turn_id, _)) = turn_info {
        let (j_sh, j_m) = prepare_custom(
            ui.ctx(),
            "Jump ↗",
            12.5,
            16.0,
            Weight::Strong,
            ds.cs.accent().text_low(),
            72.0,
            1,
            false,
            false,
        );
        let jr = Rect::from_min_size(
            pos2(qstrip_r.right() - j_m.box_rect.width() - 4.0, qstrip_r.top()),
            vec2(j_m.box_rect.width() + 4.0, 24.0),
        );
        let jresp = ui.interact(jr, Id::unique("u1_t_quote_jump"), Sense::click());
        if jresp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        paint_on_baseline(ui.painter(), j_sh, j_m, jr.left() + 2.0, qcy + j_m.ascender_h * 0.5);
        if jresp.clicked() {
            jump_clicked = true;
        }
        quote_right = jr.left() - 8.0;

        let quote_click_r =
            Rect::from_min_max(qstrip_r.min, pos2(quote_right.max(qstrip_r.left() + 1.0), qstrip_r.bottom()));
        let qresp = ui.interact(quote_click_r, Id::unique("u1_t_quote_body"), Sense::click());
        if qresp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if qresp.clicked() {
            jump_clicked = true;
        }
        if jump_clicked {
            queue.push(A::JumpToThreadTurnFragment {
                thread_id: doc_id,
                turn_id,
                text_fragment: anchor_opt.and_then(CommentAnchor::text_fragment_spec),
            });
        }
    }

    ui.painter().vline(
        qstrip_r.left() + 1.0,
        (qstrip_r.top() + 3.0)..=(qstrip_r.bottom() - 3.0),
        Stroke::new(2.0, amber),
    );
    let mut qx = qstrip_r.left() + 10.0;
    if let Some((_, num)) = turn_info {
        let tag = format!("#msg={num}");
        let (t_sh, t_m) = prepare_custom(
            ui.ctx(),
            &tag,
            12.5,
            16.0,
            Weight::Strong,
            amber,
            84.0,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), t_sh, t_m, qx, qcy + t_m.ascender_h * 0.5);
        qx += t_m.box_rect.width();
    }
    let q_str = match (anchor_opt, turn_info) {
        (Some(a), Some(_)) if !a.display_quote().is_empty() => {
            format!(" · \"{}\"", a.clean_display_quote())
        }
        (Some(a), None) if !a.display_quote().is_empty() => {
            format!("\"{}\"", a.clean_display_quote())
        }
        (None, _) => "General comment".to_string(),
        _ => String::new(),
    };
    if !q_str.is_empty() {
        let q_max_w = (quote_right - qx).max(40.0);
        let (q_sh, q_m) = prepare_custom(
            ui.ctx(),
            &q_str,
            12.5,
            16.0,
            Weight::Regular,
            ds.cs.neutral.text_low(),
            q_max_w,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), q_sh, q_m, qx, qcy + q_m.ascender_h * 0.5);
    }

    ui.add_space(12.0);
    let (qhr, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
    ui.painter().hline(
        qhr.left()..=qhr.right(),
        qhr.center().y,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    // 3. Process Composer Input First, Then Measure & Reserve Bottom `TC2` Split-Footer Composer.
    let submitted_by_key = app
        .comments
        .process_composer_input(ui.ctx(), CommentsState::composer_id());
    let text_h = app
        .comments
        .measure_composer_text_height(ui.ctx(), rect.width(), 108.0);
    let footer_h = 34.0;
    let composer_h = (text_h + 22.0 + footer_h).clamp(84.0, 180.0);
    let composer_top = (rect.bottom() - composer_h - 10.0).max(qhr.bottom() + 60.0);
    let conv_rect =
        Rect::from_min_max(pos2(rect.left(), qhr.bottom() + 1.0), pos2(rect.right(), composer_top));
    let composer_rect = Rect::from_min_max(
        pos2(rect.left(), composer_top),
        pos2(rect.right(), rect.bottom() - 8.0),
    );

    let now_ms = now_unix_ms();
    let to_bottom = std::mem::take(&mut app.comments.scroll_to_bottom);
    let conv_scroll_id = Id::unique((
        "u1_t_thread_conv_scroll",
        active_item.map(|(t, _)| t.id).unwrap_or_else(Uuid::nil),
    ));

    ui.scope_builder(UiBuilder::new().max_rect(conv_rect), |ui| {
        ui.set_clip_rect(conv_rect.intersect(ui.clip_rect()));
        ScrollView::vertical(&ds.cs, ds.el(), conv_scroll_id)
            .extent(Extent::Fill)
            .cross(conv_rect.width())
            .ground(ds.cs.neutral.app_bg())
            .edges(Edge::Bare, Edge::Open)
            .tail(false)
            .stick_end(true)
            .scroll_to(to_bottom.then_some(f32::INFINITY))
            .show(ui, |ui, _| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(16.0);

                if let Some((cur, _)) = active_item {
                    for (idx, msg) in cur.messages.iter().enumerate() {
                        if idx > 0 {
                            ui.add_space(16.0);
                        }
                        paint_comment_bubble(ui, ds, conv_rect.width(), msg, current_user, now_ms);
                    }
                } else {
                    let prompt = match turn_info {
                        Some((_, n)) => format!("Start a comment on message #{n}."),
                        None => "Add a comment on this thread.".to_string(),
                    };
                    let (er, _) =
                        ui.allocate_exact_size(vec2(conv_rect.width(), 36.0), Sense::hover());
                    let (sh, _) = prepare_custom(
                        ui.ctx(),
                        &prompt,
                        12.5,
                        18.0,
                        Weight::Regular,
                        ds.cs.neutral.text_low(),
                        conv_rect.width(),
                        2,
                        false,
                        false,
                    );
                    sh.paint(ui.painter(), er.min);
                }

                ui.add_space(16.0);
            });
    });

    // 4. `TC2` Split-Footer Composer (`Send to agent ↗` | `Reply ↑`).
    let hint = if is_draft { "Add a comment…" } else { "Reply…" };
    let can_stage = active_item.is_some_and(|(t, _)| !t.messages.is_empty())
        || !app.comments.composer_text.trim().is_empty();
    let is_already_staged = active_item.is_some_and(|(t, _)| {
        app.comments
            .staged_quote(doc_id)
            .is_some_and(|q| q.comment_thread_id == t.id)
    });
    let (submitted, send_to_agent_clicked) = paint_thread_bottom_composer(
        app,
        ui,
        ds,
        composer_rect,
        hint,
        is_draft,
        can_stage,
        is_already_staged,
        submitted_by_key,
    );

    if send_to_agent_clicked && can_stage {
        if let Some(staged) = build_staged_quote_for_context(
            active_item,
            turn_info,
            &app.comments.composer_text,
            current_user,
        ) {
            app.comments.stage_quote(doc_id, staged);
        }
    }

    if submitted {
        let body = app.comments.composer_text.trim().to_string();
        if !body.is_empty() {
            let author = if current_user.is_empty() {
                "you".to_string()
            } else {
                current_user.to_string()
            };
            let ts = now_unix_ms();
            let msg = CommentMessage { id: Uuid::new_v4(), author: author.clone(), timestamp_ms: ts, body };

            if let Some((cur, _)) = active_item {
                let mut updated = cur.clone();
                updated.messages.push(msg.clone());
                let op = CommentWriteOp::AppendMessage {
                    thread_id: updated.id,
                    message: msg,
                    device: local_device_name(),
                };
                *pending_write = Some((op, updated));
                app.comments.composer_text.clear();
                app.comments.scroll_to_bottom = true;
            } else if let Some(draft_anchor) = app.comments.drafting_new.take() {
                let new_id = Uuid::new_v4();
                let new_thread = CommentThread {
                    id: new_id,
                    doc_id,
                    anchor: draft_anchor,
                    created_at_seq: None,
                    created_at_ms: ts,
                    resolved: false,
                    messages: vec![msg],
                };
                let op = CommentWriteOp::Create {
                    thread: new_thread.clone(),
                    author,
                    device: local_device_name(),
                    capture_seq: false,
                };
                *pending_write = Some((op, new_thread));
                app.comments.focused_thread = Some(new_id);
                app.comments.composer_text.clear();
                app.comments.scroll_to_bottom = true;
            }
        }
    }
}

fn build_staged_quote_for_context(
    active_item: Option<(&CommentThread, Option<(Uuid, usize)>)>,
    turn_info: Option<(Uuid, usize)>, draft_text: &str, current_user: &str,
) -> Option<StagedCommentQuote> {
    if let Some((thread, tinfo)) = active_item {
        // Prefer the first collaborator message (or latest message) so the agent gets clear human intent.
        let chosen = thread
            .messages
            .iter()
            .rev()
            .find(|m| !m.body.trim().is_empty())?;
        let excerpt = if !draft_text.trim().is_empty() {
            compact_quote(draft_text, 160)
        } else {
            compact_quote(&chosen.body, 160)
        };
        let author = if !draft_text.trim().is_empty() && !current_user.is_empty() {
            current_user.to_string()
        } else {
            chosen.author.clone()
        };
        Some(StagedCommentQuote {
            comment_thread_id: thread.id,
            turn_id: tinfo.map(|(tid, _)| tid),
            turn_num: tinfo.map(|(_, num)| num),
            author,
            excerpt,
        })
    } else if !draft_text.trim().is_empty() {
        Some(StagedCommentQuote {
            comment_thread_id: Uuid::nil(),
            turn_id: turn_info.map(|(tid, _)| tid),
            turn_num: turn_info.map(|(_, num)| num),
            author: if current_user.is_empty() {
                "you".to_string()
            } else {
                current_user.to_string()
            },
            excerpt: compact_quote(draft_text, 160),
        })
    } else {
        None
    }
}

/// `TC2` bottom composer on `.thread` files: hairline-top input + explicit split footer
/// (`👥 Human-only` on the left, `Send to agent ↗` + primary `Reply ↑` on the right).
#[allow(clippy::too_many_arguments)]
fn paint_thread_bottom_composer(
    app: &mut ShellApp, ui: &mut Ui, ds: &DesktopDs, rect: Rect, hint: &str, is_draft: bool,
    can_stage: bool, is_already_staged: bool, submitted_by_key: bool,
) -> (bool, bool) {
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.top() + 0.5,
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );

    let composer_id = CommentsState::composer_id();
    let mut submit = submitted_by_key;
    let mut stage_clicked = false;

    let footer_h = 30.0;
    let footer_rect = Rect::from_min_max(
        pos2(rect.left(), (rect.bottom() - footer_h).max(rect.top() + 30.0)),
        rect.max,
    );
    let text_rect = Rect::from_min_max(
        pos2(rect.left(), rect.top() + 8.0),
        pos2(rect.right(), (footer_rect.top() - 6.0).max(rect.top() + 28.0)),
    );

    app.comments
        .paint_composer_editor(ui, ds, text_rect, composer_id, hint);

    // Footer row: left `👥 Human-only` cue, right `Send to agent ↗` + `Reply ↑`.
    let fcy = footer_rect.center().y;
    let can_send = !app.comments.composer_text.trim().is_empty();
    let btn_h = 26.0;
    let mut rx = footer_rect.right();

    let reply_lbl = if is_draft { "Post" } else { "Reply" };
    let reply_btn = Button::primary(&ds.cs, reply_lbl)
        .style(ds.btn)
        .size(ButtonSize::Compact)
        .ground(SurfaceGround::Canvas)
        .trailing_icon(phosphor::ARROW_UP)
        .disabled(!can_send)
        .id(ui.make_persistent_id("tc2_composer_reply"));
    let rsz = reply_btn.measure_size(ui);
    let rslot = Rect::from_center_size(pos2(rx - rsz.x * 0.5, fcy), vec2(rsz.x, btn_h));
    let rresp = reply_btn.show_in(ui, rslot);
    if rresp.hovered() && !ds::is_any_popup_open(ui.ctx()) {
        // Anchor above the composer hairline so the tooltip never covers the reply input (`L20`).
        let tip_host = Rect::from_min_max(pos2(rslot.left(), rect.top() - 2.0), rslot.max);
        ds::kit::overlays::show_floating_tooltip(
            ui.ctx(),
            &ds.cs,
            ds.el(),
            ds.overlays,
            tip_host,
            rresp.id.with("ds_tip"),
            "Post reply · Enter",
            None,
        );
    }
    if can_send && activated(&rresp) {
        submit = true;
    }
    rx = rslot.left() - 6.0;

    let stage_lbl = if is_already_staged { "Quoted ↗" } else { "Send to agent ↗" };
    let stage_btn = Button::secondary(&ds.cs, stage_lbl)
        .style(ds.btn)
        .size(ButtonSize::Compact)
        .ground(SurfaceGround::Canvas)
        .selected(is_already_staged)
        .disabled(!can_stage)
        .id(ui.make_persistent_id("tc2_send_to_agent"));
    let ssz = stage_btn.measure_size(ui);
    let sslot = Rect::from_center_size(pos2(rx - ssz.x * 0.5, fcy), vec2(ssz.x, btn_h));
    let sresp = stage_btn.show_in(ui, sslot);
    if sresp.hovered() && !ds::is_any_popup_open(ui.ctx()) {
        // Anchor above the composer hairline so the tooltip never covers the reply input (`L20`).
        let tip_host = Rect::from_min_max(pos2(sslot.left(), rect.top() - 2.0), sslot.max);
        ds::kit::overlays::show_floating_tooltip(
            ui.ctx(),
            &ds.cs,
            ds.el(),
            ds.overlays,
            tip_host,
            sresp.id.with("ds_tip"),
            "Quote this comment in the thread composer",
            None,
        );
    }
    if can_stage && activated(&sresp) {
        stage_clicked = true;
    }

    (submit, stage_clicked)
}

/// Output from rendering a `TC4` narrow-window inline collapsible comment drawer under a turn.
pub struct InlineCommentAction {
    pub write: Option<(CommentWriteOp, CommentThread)>,
    pub stage_quote: Option<StagedCommentQuote>,
}

/// Render `TC4`'s inline collapsible comment block directly under a turn on narrow windows (`< 840pt`):
/// `2px` warm-amber left rail, `👥 Team comment · Not sent to agent`, `Send to agent ↗`,
/// `✓ Resolve`, `Collapse ^`, mirrored `S3` human chat bubbles, and inline reply composer.
#[allow(clippy::too_many_arguments)]
pub fn paint_inline_turn_comments(
    comments: &mut CommentsState, ui: &mut Ui, ds: &DesktopDs, doc_id: Uuid, turn_id: Uuid,
    turn_num: usize, col_w: f32, current_user: &str,
) -> InlineCommentAction {
    let mut out = InlineCommentAction { write: None, stage_quote: None };
    let threads = comments.cache.threads_for(doc_id);
    let existing = threads
        .iter()
        .find(|t| !t.resolved && t.anchor.as_ref().and_then(|a| a.turn_id()) == Some(turn_id))
        .or_else(|| {
            comments
                .focused_thread
                .and_then(|fid| threads.iter().find(|t| t.id == fid))
        });

    let amber = warm_amber(ds);
    let indent = 14.0;
    let inner_w = (col_w - indent).max(160.0);
    let now_ms = now_unix_ms();

    ui.add_space(12.0);
    let block_top = ui.cursor().min.y;
    let block_left = ui.cursor().min.x;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        ui.add_space(indent);
        ui.vertical(|ui| {
            ui.set_width(inner_w);
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

            // 1. Header row (`👥 Team comment · Not sent to agent` | `Send to agent ↗` `Resolve` `Collapse ^`).
            let hdr_h = 26.0;
            let (hdr_r, _) = ui.allocate_exact_size(vec2(inner_w, hdr_h), Sense::hover());
            let hcy = hdr_r.center().y;
            let mut rx = hdr_r.right();

            // Collapse ^
            let col_btn = Button::ghost(&ds.cs, "Collapse")
                .style(ds.btn)
                .size(ButtonSize::Compact)
                .ground(SurfaceGround::Canvas)
                .trailing_icon(phosphor::CARET_UP)
                .id(ui.make_persistent_id(("tc4_inline_collapse", turn_id)));
            let csz = col_btn.measure_size(ui);
            let cslot = Rect::from_center_size(pos2(rx - csz.x * 0.5, hcy), vec2(csz.x, 24.0));
            let cresp = col_btn.show_in(ui, cslot);
            if activated(&cresp) {
                comments.inline_expanded_turn = None;
                comments.drafting_new = None;
                comments.focused_thread = None;
            }
            rx = cslot.left() - 2.0;

            // ✓ Resolve (when an existing thread exists)
            if let Some(cur) = existing {
                let res_btn = Button::ghost(&ds.cs, "Resolve")
                    .style(ds.btn)
                    .size(ButtonSize::Compact)
                    .ground(SurfaceGround::Canvas)
                    .icon(phosphor::CHECK_CIRCLE)
                    .id(ui.make_persistent_id(("tc4_inline_resolve", cur.id)));
                let rsz = res_btn.measure_size(ui);
                let rslot = Rect::from_center_size(pos2(rx - rsz.x * 0.5, hcy), vec2(rsz.x, 24.0));
                let rresp = res_btn.show_in(ui, rslot);
                if activated(&rresp) {
                    let mut updated = cur.clone();
                    updated.resolved = true;
                    let author = if current_user.is_empty() {
                        "you".to_string()
                    } else {
                        current_user.to_string()
                    };
                    let op = CommentWriteOp::SetResolved {
                        thread_id: updated.id,
                        resolved: true,
                        author,
                        device: local_device_name(),
                    };
                    out.write = Some((op, updated));
                    comments.inline_expanded_turn = None;
                    comments.focused_thread = None;
                    comments.composer_text.clear();
                }
                rx = rslot.left() - 4.0;
            }

            // Send to agent ↗
            let can_stage = existing.is_some_and(|t| !t.messages.is_empty())
                || !comments.composer_text.trim().is_empty();
            let stage_btn = Button::secondary(&ds.cs, "Send to agent ↗")
                .style(ds.btn)
                .size(ButtonSize::Compact)
                .ground(SurfaceGround::Canvas)
                .disabled(!can_stage)
                .id(ui.make_persistent_id(("tc4_inline_send_agent", turn_id)));
            let ssz = stage_btn.measure_size(ui);
            let sslot = Rect::from_center_size(pos2(rx - ssz.x * 0.5, hcy), vec2(ssz.x, 24.0));
            let sresp = stage_btn.show_in(ui, sslot);
            ds::show_tooltip(
                ui.ctx(),
                ds,
                &sresp,
                "Quote this comment in the thread composer",
                None,
            );
            if can_stage && activated(&sresp) {
                out.stage_quote = build_staged_quote_for_context(
                    existing.map(|t| (t, Some((turn_id, turn_num)))),
                    Some((turn_id, turn_num)),
                    &comments.composer_text,
                    current_user,
                );
            }
            rx = sslot.left() - 8.0;

            // Left label: `👥 Team comment · Not sent to agent`
            let left_avail = (rx - hdr_r.left()).max(0.0);
            if left_avail >= 40.0 {
                paint_icon_centered(
                    ui.painter(),
                    pos2(hdr_r.left() + 7.0, hcy),
                    phosphor::USERS,
                    13.0,
                    ds.el().icon_style,
                    amber,
                );
                let (tc_sh, tc_m) = prepare_custom(
                    ui.ctx(),
                    "Team comment",
                    12.5,
                    16.0,
                    Weight::Strong,
                    amber,
                    (left_avail - 18.0).max(24.0),
                    1,
                    false,
                    false,
                );
                let tx = hdr_r.left() + 18.0;
                paint_on_baseline(ui.painter(), tc_sh, tc_m, tx, hcy + tc_m.ascender_h * 0.5);

                let rem_sub = rx - (tx + tc_m.box_rect.width());
                if rem_sub >= 56.0 {
                    let (sub_sh, sub_m) = prepare_custom(
                        ui.ctx(),
                        " · Not sent to agent",
                        12.0,
                        16.0,
                        Weight::Regular,
                        ds.cs.neutral.text_low(),
                        rem_sub,
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        sub_sh,
                        sub_m,
                        tx + tc_m.box_rect.width(),
                        hcy + sub_m.ascender_h * 0.5,
                    );
                }
            }

            // 2. Existing human messages.
            if let Some(cur) = existing {
                ui.add_space(12.0);
                for (idx, msg) in cur.messages.iter().enumerate() {
                    if idx > 0 {
                        ui.add_space(12.0);
                    }
                    paint_comment_bubble(ui, ds, inner_w, msg, current_user, now_ms);
                }
            }

            // 3. Inline reply input + circular `↑` send (Glyphon-backed `MdEdit`).
            ui.add_space(12.0);
            let send_d = 26.0;
            let inline_id = CommentsState::inline_composer_id();
            let mut submit = comments.process_composer_input(ui.ctx(), inline_id);
            let text_w = (inner_w - send_d - 8.0).max(80.0);
            let text_h = comments.measure_composer_text_height(ui.ctx(), text_w, 84.0);
            let input_h = (text_h + 16.0).clamp(36.0, 104.0);
            let (comp_r, _) = ui.allocate_exact_size(vec2(inner_w, input_h), Sense::hover());

            ui.painter().hline(
                comp_r.left()..=comp_r.right(),
                comp_r.top() + 0.5,
                Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
            );

            let text_r = Rect::from_min_max(
                pos2(comp_r.left(), comp_r.top() + 8.0),
                pos2((comp_r.right() - send_d - 8.0).max(comp_r.left() + 80.0), comp_r.bottom()),
            );
            comments.paint_composer_editor(ui, ds, text_r, inline_id, "Reply to team…");

            let can_send = !comments.composer_text.trim().is_empty();
            let send_center = pos2(comp_r.right() - send_d * 0.5, comp_r.top() + 8.0 + send_d * 0.5);
            let send_r = Rect::from_center_size(send_center, vec2(send_d, send_d));
            let send_resp = ui.interact(send_r, Id::unique(("tc4_inline_send", turn_id)), Sense::click());
            if can_send && send_resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let fill = if can_send {
                if send_resp.hovered() {
                    ds.cs.accent().solid_hover()
                } else {
                    ds.cs.accent().solid()
                }
            } else {
                ds.cs.neutral.ui_bg()
            };
            let ink = if can_send { ds.cs.accent().on_solid } else { ds.cs.neutral.text_low() };
            ui.painter().circle_filled(send_center, send_d * 0.5, fill);
            paint_icon_centered(
                ui.painter(),
                send_center,
                phosphor::ARROW_UP,
                13.0,
                ds.el().icon_style,
                ink,
            );
            if can_send && send_resp.clicked() {
                submit = true;
            }

            if submit {
                let body = comments.composer_text.trim().to_string();
                if !body.is_empty() {
                    let author = if current_user.is_empty() {
                        "you".to_string()
                    } else {
                        current_user.to_string()
                    };
                    let ts = now_unix_ms();
                    let msg = CommentMessage {
                        id: Uuid::new_v4(),
                        author: author.clone(),
                        timestamp_ms: ts,
                        body,
                    };
                    if let Some(cur) = existing {
                        let mut updated = cur.clone();
                        updated.messages.push(msg.clone());
                        let op = CommentWriteOp::AppendMessage {
                            thread_id: updated.id,
                            message: msg,
                            device: local_device_name(),
                        };
                        out.write = Some((op, updated));
                        comments.composer_text.clear();
                    } else {
                        let new_id = Uuid::new_v4();
                        let anchor = comments
                            .drafting_new
                            .take()
                            .flatten()
                            .unwrap_or_else(|| CommentAnchor::for_thread_turn(turn_id, "", None));
                        let new_thread = CommentThread {
                            id: new_id,
                            doc_id,
                            anchor: Some(anchor),
                            created_at_seq: None,
                            created_at_ms: ts,
                            resolved: false,
                            messages: vec![msg],
                        };
                        let op = CommentWriteOp::Create {
                            thread: new_thread.clone(),
                            author,
                            device: local_device_name(),
                            capture_seq: false,
                        };
                        out.write = Some((op, new_thread));
                        comments.focused_thread = Some(new_id);
                        comments.composer_text.clear();
                    }
                }
            }
        });
    });

    // `2px` warm-amber left rail spanning the entire inline comment block.
    let block_bottom = ui.cursor().min.y;
    if block_bottom > block_top + 4.0 {
        ui.painter().rect_filled(
            Rect::from_min_max(pos2(block_left, block_top + 2.0), pos2(block_left + 2.0, block_bottom - 2.0)),
            CornerRadius::same(1),
            amber,
        );
    }

    out
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use workspace_rs::file_cache::FileCache;

    fn mk_file(id: Uuid, parent: Uuid, name: &str, file_type: FileType) -> File {
        File {
            id,
            parent,
            name: name.to_string(),
            file_type,
            last_modified: 0,
            last_modified_by: "travis".to_string(),
            owner: "travis".to_string(),
            shares: Vec::new(),
            size_bytes: 0,
            color: None,
            is_archived: false,
        }
    }

    #[test]
    fn comment_thread_jsonl_round_trip_and_concurrent_merge() {
        let doc_id = Uuid::new_v4();
        let thread_id = Uuid::new_v4();
        let doc = "Clients push encrypted deltas via server-ordered sequence numbers rather than local clocks.";
        let start = doc.find("server-ordered sequence numbers").unwrap();
        let anchor = CommentAnchor::from_doc_range(doc, start..(start + 31)).unwrap();

        let m1 = CommentMessage {
            id: Uuid::new_v4(),
            author: "parth".to_string(),
            timestamp_ms: 1_760_000_000_000,
            body: "Should sequence IDs reset per epoch?".to_string(),
        };
        let m2 = CommentMessage {
            id: Uuid::new_v4(),
            author: "travis".to_string(),
            timestamp_ms: 1_760_000_120_000,
            body: "Monotonic per file.".to_string(),
        };
        let thread = CommentThread {
            id: thread_id,
            doc_id,
            anchor: Some(anchor),
            created_at_seq: Some(38),
            created_at_ms: 1_760_000_000_000,
            resolved: false,
            messages: vec![m1.clone()],
        };

        let filename = comment_attachment_filename(thread_id);
        assert_eq!(filename, format!(".comment-{thread_id}.thread"));

        let base_bytes = encode_comment_thread_as_jsonl(&thread, "parth", "parth-mac");
        let parsed = parse_comment_bytes(doc_id, &filename, &base_bytes).expect("parse jsonl");
        assert_eq!(parsed, thread);

        // Append reply + resolve via append-only `merge_comment_lines` without clobbering existing lines.
        let reply_line = ThreadLine {
            id: m2.id,
            ts: m2.timestamp_ms,
            by: m2.author.clone(),
            device: "travis-mac".into(),
            body: ThreadBody::Message { text: m2.body.clone() },
        };
        let resolve_line = ThreadLine {
            id: Uuid::new_v4(),
            ts: m2.timestamp_ms + 5_000,
            by: "travis".into(),
            device: "travis-mac".into(),
            body: ThreadBody::Resolved { resolved: true },
        };
        let after_reply = merge_comment_lines(&base_bytes, &[reply_line.clone(), resolve_line]);
        // Re-merging an already-present line ID must not duplicate it.
        let idempotent = merge_comment_lines(&after_reply, &[reply_line]);
        let parsed_after = parse_comment_bytes(doc_id, &filename, &idempotent).expect("parse merged");
        assert_eq!(parsed_after.messages, vec![m1, m2]);
        assert!(parsed_after.resolved);
        assert_eq!(parsed_after.created_at_seq, Some(38));

        // ThreadMessage anchor round-trip.
        let turn_id = Uuid::new_v4();
        let turn_thread_id = Uuid::new_v4();
        let turn_thread = CommentThread {
            id: turn_thread_id,
            doc_id,
            anchor: Some(CommentAnchor::for_thread_turn(turn_id, "server epoch watermark", Some(4))),
            created_at_seq: None,
            created_at_ms: 1_760_000_200_000,
            resolved: false,
            messages: vec![CommentMessage {
                id: Uuid::new_v4(),
                author: "parth".into(),
                timestamp_ms: 1_760_000_200_000,
                body: "Cap watermark lag at 30 days?".into(),
            }],
        };
        let turn_file = comment_attachment_filename(turn_thread_id);
        let turn_bytes = encode_comment_thread_as_jsonl(&turn_thread, "parth", "parth-mac");
        let turn_parsed = parse_comment_bytes(doc_id, &turn_file, &turn_bytes).expect("parse turn thread");
        assert_eq!(turn_parsed, turn_thread);
    }

    #[test]
    fn legacy_lbcomment_json_still_reads_gracefully() {
        let doc_id = Uuid::new_v4();
        let thread_id = Uuid::new_v4();
        let legacy = LegacyCommentThread {
            id: thread_id,
            doc_id,
            anchor: Some(LegacyCommentAnchor {
                prefix: Some("before ".into()),
                text_start: "legacy quote".into(),
                text_end: None,
                suffix: None,
                display_quote: "legacy quote".into(),
            }),
            created_at_seq: Some(14),
            created_at_ms: 1_750_000_000_000,
            resolved: false,
            messages: vec![CommentMessage {
                id: Uuid::new_v4(),
                author: "travis".into(),
                timestamp_ms: 1_750_000_000_000,
                body: "Old format message".into(),
            }],
        };
        let bytes = serde_json::to_vec_pretty(&legacy).unwrap();
        let parsed = parse_comment_bytes(doc_id, &format!(".comment-{thread_id}.lbcomment"), &bytes)
            .expect("legacy parse");
        assert_eq!(parsed.id, thread_id);
        assert_eq!(parsed.created_at_seq, Some(14));
        assert_eq!(parsed.messages.len(), 1);
        assert_eq!(parsed.anchor.as_ref().unwrap().display_quote(), "legacy quote");
    }

    #[test]
    fn document_order_sorting_and_stale_anchor_detection() {
        let doc = "Alpha section has first phrase here.\n\nBeta section has second phrase here.";
        let doc_id = Uuid::new_v4();

        let p1 = doc.find("first phrase").unwrap();
        let p2 = doc.find("second phrase").unwrap();

        let t_second = CommentThread {
            id: Uuid::from_u128(1),
            doc_id,
            anchor: CommentAnchor::from_doc_range(doc, p2..(p2 + "second phrase".len())),
            created_at_seq: Some(12),
            created_at_ms: 100,
            resolved: false,
            messages: vec![],
        };
        let t_stale = CommentThread {
            id: Uuid::from_u128(2),
            doc_id,
            anchor: Some(CommentAnchor::TextFragment {
                prefix: Some("before ".into()),
                text_start: "optimistic lease expiry after 90s".into(),
                text_end: None,
                suffix: None,
                display_quote: "optimistic lease expiry after 90s".into(),
            }),
            created_at_seq: Some(38),
            created_at_ms: 50,
            resolved: false,
            messages: vec![],
        };
        let t_general = CommentThread {
            id: Uuid::from_u128(3),
            doc_id,
            anchor: None,
            created_at_seq: Some(40),
            created_at_ms: 300,
            resolved: false,
            messages: vec![],
        };
        let t_first = CommentThread {
            id: Uuid::from_u128(4),
            doc_id,
            anchor: CommentAnchor::from_doc_range(doc, p1..(p1 + "first phrase".len())),
            created_at_seq: Some(10),
            created_at_ms: 200,
            resolved: false,
            messages: vec![],
        };

        let threads = vec![t_second, t_stale, t_general, t_first];
        let ordered = resolve_and_sort_threads(&threads, doc);

        // Order must be: General -> Anchored(first) -> Anchored(second) -> Stale.
        assert_eq!(ordered[0].thread.id, Uuid::from_u128(3));
        assert_eq!(ordered[0].state, AnchorState::General);

        assert_eq!(ordered[1].thread.id, Uuid::from_u128(4));
        assert_eq!(ordered[1].state, AnchorState::Anchored(p1..(p1 + "first phrase".len())));

        assert_eq!(ordered[2].thread.id, Uuid::from_u128(1));
        assert_eq!(ordered[2].state, AnchorState::Anchored(p2..(p2 + "second phrase".len())));

        assert_eq!(ordered[3].thread.id, Uuid::from_u128(2));
        assert_eq!(ordered[3].state, AnchorState::Stale);
    }

    #[test]
    fn thread_and_legacy_comment_files_are_filtered_out_of_user_attachments() {
        let root = Uuid::new_v4();
        let note = Uuid::new_v4();
        let att_dir = Uuid::new_v4();
        let img = Uuid::new_v4();
        let pdf = Uuid::new_v4();
        let comment_thread = Uuid::new_v4();
        let comment_legacy = Uuid::new_v4();
        let thread_id = Uuid::new_v4();
        let legacy_id = Uuid::new_v4();

        let mut cache = FileCache::from_owned_and_shared(
            mk_file(root, root, "root", FileType::Folder),
            [
                mk_file(note, root, "architecture.md", FileType::Document),
                mk_file(
                    att_dir,
                    root,
                    &attachments::attachment_folder_name(note),
                    FileType::Folder,
                ),
                mk_file(img, att_dir, "hero.png", FileType::Document),
                mk_file(pdf, att_dir, "spec.pdf", FileType::Document),
                mk_file(
                    comment_thread,
                    att_dir,
                    &comment_attachment_filename(thread_id),
                    FileType::Document,
                ),
                mk_file(
                    comment_legacy,
                    att_dir,
                    &format!(".comment-{legacy_id}.lbcomment"),
                    FileType::Document,
                ),
            ],
            [],
        );
        cache.set_overlay_attachment_folders([(att_dir, note)]);

        // Raw attachment_files contains all 4 companion files (so lifecycle moves/deletes include comments).
        assert_eq!(cache.attachment_files(note).len(), 4);

        // User-facing attachments exclude BOTH `.comment-*.thread` and `.comment-*.lbcomment`.
        let user_atts = attachments::user_attachment_files(&cache, note);
        let ids: Vec<Uuid> = user_atts.iter().map(|f| f.id).collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&img));
        assert!(ids.contains(&pdf));
        assert!(!ids.contains(&comment_thread));
        assert!(!ids.contains(&comment_legacy));
        assert!(is_comment_attachment_name(&comment_attachment_filename(thread_id)));
        assert!(is_comment_attachment_name(&format!(".comment-{legacy_id}.lbcomment")));
        assert!(!is_comment_attachment_name("regular-session.thread"));
        assert!(!is_comment_attachment_name("hero.png"));
    }

    #[test]
    fn thread_comment_sorting_and_staged_quote_formatting() {
        let doc_id = Uuid::new_v4();
        let turn1 = Uuid::from_u128(101);
        let turn4 = Uuid::from_u128(104);
        let mut nums = HashMap::new();
        nums.insert(turn1, 1);
        nums.insert(turn4, 4);

        let t_turn4 = CommentThread {
            id: Uuid::from_u128(1),
            doc_id,
            anchor: Some(CommentAnchor::for_thread_turn(turn4, "server epoch watermark", None)),
            created_at_seq: None,
            created_at_ms: 100,
            resolved: false,
            messages: vec![],
        };
        let t_general = CommentThread {
            id: Uuid::from_u128(2),
            doc_id,
            anchor: None,
            created_at_seq: None,
            created_at_ms: 200,
            resolved: false,
            messages: vec![],
        };
        let t_turn1 = CommentThread {
            id: Uuid::from_u128(3),
            doc_id,
            anchor: Some(CommentAnchor::for_thread_turn(turn1, "merge.rs", None)),
            created_at_seq: None,
            created_at_ms: 300,
            resolved: false,
            messages: vec![],
        };

        let threads = vec![t_turn4, t_general, t_turn1];
        let ordered = sort_thread_comments(&threads, &nums);
        assert_eq!(ordered[0].0.id, Uuid::from_u128(2)); // General first
        assert_eq!(ordered[1].0.id, Uuid::from_u128(3)); // Turn #1
        assert_eq!(ordered[1].1, Some((turn1, 1)));
        assert_eq!(ordered[2].0.id, Uuid::from_u128(1)); // Turn #4
        assert_eq!(ordered[2].1, Some((turn4, 4)));

        let staged = StagedCommentQuote {
            comment_thread_id: Uuid::from_u128(1),
            turn_id: Some(turn4),
            turn_num: Some(4),
            author: "parth".into(),
            excerpt: "Cap watermark lag at 30 days so tombstones stay bounded?".into(),
        };
        assert_eq!(staged.header_label(), "@parth on #4");
        assert_eq!(
            staged.format_prompt_prefix(),
            "> Context from team comment (@parth on #4): \"Cap watermark lag at 30 days so tombstones stay bounded?\"\n\n"
        );
    }

    #[test]
    fn strip_inline_markdown_cleans_backticks_and_emphasis_preserving_identifiers() {
        assert_eq!(
            strip_inline_markdown("`sync_epoch` uses **atomic** *CAS* and [docs](lb://123)"),
            "sync_epoch uses atomic CAS and docs"
        );
        assert_eq!(
            strip_inline_markdown("~~legacy~~ __bold__ foo_bar_baz"),
            "legacy bold foo_bar_baz"
        );
        let anchor = CommentAnchor::for_thread_turn(
            Uuid::new_v4(),
            "Check `SyncModel.kt` **retry** loop",
            None,
        );
        assert_eq!(anchor.clean_display_quote(), "Check SyncModel.kt retry loop");
    }

    #[test]
    fn narrow_markdown_sidecar_falls_back_to_overlay_drawer() {
        let wide = Rect::from_min_size(pos2(0.0, 0.0), vec2(960.0, 720.0));
        let wide_layout = compute_sidecar_layout(wide, true);
        assert!(!wide_layout.is_overlay);
        assert!(wide_layout.drawer_rect.is_none());
        assert!(wide_layout.sidecar_rect.is_some());
        assert!(wide_layout.editor_rect.width() < wide.width());

        // Below `THREAD_SIDECAR_MIN_W = 840pt`, keep editor full-width and present overlay drawer (`M13`).
        let narrow = Rect::from_min_size(pos2(0.0, 0.0), vec2(780.0, 720.0));
        let narrow_layout = compute_sidecar_layout(narrow, true);
        assert!(narrow_layout.is_overlay);
        assert_eq!(narrow_layout.editor_rect, narrow);
        let drawer = narrow_layout.drawer_rect.expect("overlay drawer rect");
        assert!(drawer.width() <= SIDECAR_TARGET_W + 0.5);
        assert_eq!(drawer.right(), narrow.right());
        assert!(narrow_layout.sidecar_rect.is_some());

        // Closed sidecar returns no drawer and full editor rect.
        let closed_layout = compute_sidecar_layout(narrow, false);
        assert!(!closed_layout.is_overlay);
        assert!(closed_layout.sidecar_rect.is_none());
        assert_eq!(closed_layout.editor_rect, narrow);
    }

    #[test]
    fn stale_anchor_view_at_seq_link_dispatches_open_file_history() {
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        workspace_rs::register_fonts(&mut fonts);
        ctx.set_fonts(fonts);
        let _font_system = workspace_rs::register_font_system(&ctx);
        let doc_id = Uuid::from_u128(0xABCD);
        let thread = CommentThread {
            id: Uuid::from_u128(0x1234),
            doc_id,
            anchor: Some(CommentAnchor::TextFragment {
                prefix: None,
                text_start: "old deleted clause".into(),
                text_end: None,
                suffix: None,
                display_quote: "old deleted clause".into(),
            }),
            created_at_seq: Some(3),
            created_at_ms: 1_700_000_000_000,
            resolved: false,
            messages: vec![CommentMessage {
                id: Uuid::from_u128(0x5678),
                author: "parth".into(),
                timestamp_ms: 1_700_000_000_000,
                body: "Was this clause removed intentionally?".into(),
            }],
        };
        let resolved = ResolvedThread { thread: &thread, state: AnchorState::Stale };
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 400.0));
        let link_id = Id::unique(("u1_stale_hist", thread.id));

        let run_frame = |events: Vec<egui::Event>, time: f64| -> (bool, Vec<Action>) {
            let mut opened_thread = false;
            let mut queue = Vec::new();
            let raw = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                let ds = DesktopDs::resolve(ui.ctx());
                egui::CentralPanel::default().show(ui, |ui| {
                    opened_thread = paint_comment_list_row(
                        ui,
                        &ds,
                        doc_id,
                        300.0,
                        &resolved,
                        "travis",
                        1_700_000_060_000,
                        &mut queue,
                    );
                });
            });
            out.textures_delta.clear();
            (opened_thread, queue)
        };

        // Pass 1: lay out and locate the `"View at #3 →"` link rect.
        let _ = run_frame(vec![], 0.0);
        let link_rect = ctx
            .read_response(link_id)
            .expect("stale history link registered")
            .rect;
        let click_pos = link_rect.center();

        // Pass 2 & 3: press and release directly on `"View at #3 →"`.
        let _ = run_frame(
            vec![
                egui::Event::PointerMoved(click_pos),
                egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            0.1,
        );
        let (opened_thread, queue) = run_frame(
            vec![
                egui::Event::PointerMoved(click_pos),
                egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            0.2,
        );

        assert!(
            !opened_thread,
            "clicking 'View at #3 →' must not open the comment thread"
        );
        assert!(
            queue.iter().any(|a| matches!(
                a,
                A::OpenFileHistory { id, from: None, to: Some(3) } if *id == doc_id
            )),
            "expected Action::OpenFileHistory {{ id, from: None, to: Some(3) }}, got {queue:?}"
        );
    }

    #[test]
    fn thread_message_range_anchor_round_trips_jsonl_and_disambiguates_duplicates() {
        let doc_id = Uuid::from_u128(0x7001);
        let turn_id = Uuid::from_u128(0x7002);
        let thread_id = Uuid::from_u128(0x7003);
        let text = "First pass uses token alpha in cache. Second pass uses token alpha in storage.";
        let first_idx = text.find("token alpha").unwrap();
        let second_idx = text[first_idx + 1..].find("token alpha").unwrap() + first_idx + 1;
        let target_range = second_idx..(second_idx + "token alpha".len());

        let anchor = CommentAnchor::from_thread_range(turn_id, text, target_range.clone())
            .expect("build range anchor");
        assert_eq!(anchor.turn_id(), Some(turn_id));
        assert_eq!(anchor.resolve_in_thread_text(text), Some(target_range.clone()));
        let spec = anchor.text_fragment_spec().expect("text fragment spec");
        assert_eq!(spec.resolve(text), Some(target_range.clone()));

        let thread = CommentThread {
            id: thread_id,
            doc_id,
            anchor: Some(anchor.clone()),
            created_at_seq: None,
            created_at_ms: 1_700_000_000_000,
            resolved: false,
            messages: vec![CommentMessage {
                id: Uuid::from_u128(0x7004),
                author: "travis".into(),
                timestamp_ms: 1_700_000_000_000,
                body: "Should storage reuse the same token?".into(),
            }],
        };

        let filename = comment_attachment_filename(thread_id);
        let encoded = encode_comment_thread_as_jsonl(&thread, "travis", "mac");
        let parsed = parse_comment_bytes(doc_id, &filename, &encoded).expect("parse jsonl");
        assert_eq!(parsed.anchor.as_ref(), Some(&anchor));
        assert_eq!(
            parsed.anchor.as_ref().and_then(|a| a.resolve_in_thread_text(text)),
            Some(target_range)
        );
        let frag = parsed.anchor.as_ref().unwrap().to_fragment();
        assert_eq!(frag.message_text_fragment(), Some(spec));

        // Legacy whole-turn `.comment-*.thread` without W3C text_fragment fields still parses.
        let legacy_anchor = CommentAnchor::for_thread_turn(turn_id, "First pass", Some(0));
        assert_eq!(legacy_anchor.text_fragment_spec(), None);
        assert_eq!(legacy_anchor.resolve_in_thread_text(text), None);
    }

    #[test]
    fn comment_composer_md_edit_accepts_emojis_ime_newlines_and_enter_submit() {
        let ctx = egui::Context::default();
        ctx.set_lb_theme(workspace_rs::theme::palette_v2::Theme::default(Mode::Dark));
        let _ = workspace_rs::register_font_system(&ctx);
        let ds = DesktopDs::resolve(&ctx);
        let mut state = CommentsState::default();
        state.composer_focus_requested = true;
        let id = CommentsState::composer_id();
        let rect = Rect::from_min_size(pos2(16.0, 16.0), vec2(260.0, 80.0));

        let step = |state: &mut CommentsState, events: Vec<egui::Event>| -> (bool, bool) {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 200.0)));
            raw.events = events;
            let mut submitted = false;
            let mut out = ctx.run_ui(raw, |ui| {
                submitted = state.process_composer_input(ui.ctx(), id);
                state.paint_composer_editor(ui, &ds, rect, id, "Reply…");
            });
            out.textures_delta.clear();
            (submitted, out.platform_output.ime.is_some())
        };

        // Frame 1: emoji IME commit (macOS Emoji Picker); Frame 2: typed text.
        let (sub, ime_on) =
            step(&mut state, vec![egui::Event::Ime(egui::ImeEvent::Commit("🚀".into()))]);
        assert!(!sub);
        assert!(ime_on, "focused comment composer must advertise IMEOutput");
        assert!(!step(&mut state, vec![egui::Event::Text(" ship".into())]).0);
        assert_eq!(state.composer_text, "🚀 ship");

        // Frame 3: Shift+Enter inserts a newline without submitting.
        assert!(!step(&mut state, vec![egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::SHIFT,
        }])
        .0);
        assert_eq!(state.composer_text, "🚀 ship\n");

        // Frame 4: IME commit + Enter on the same frame must not submit prematurely.
        assert!(!step(&mut state, vec![
            egui::Event::Ime(egui::ImeEvent::Commit("🎉".into())),
            egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
        ])
        .0);
        assert_eq!(state.composer_text, "🚀 ship\n🎉");

        // Drain deferred key from Frame 4 before sending clean Enter.
        let _ = step(&mut state, vec![]);

        // Frame 6: plain Enter submits cleanly.
        assert!(step(&mut state, vec![egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }])
        .0);
    }
}
