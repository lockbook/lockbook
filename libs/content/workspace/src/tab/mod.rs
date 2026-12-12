use crate::file_cache::{FileCache, FilesExt, link_id, split_fragment};
#[cfg(not(target_family = "wasm"))]
use crate::mind_map::show::MindMap;
use crate::search::{Search, SearchState, SearchType};
use crate::space_inspector::show::SpaceInspector;
use crate::tab::image_viewer::ImageViewer;
use crate::tab::markdown_editor::Editor as Markdown;
use crate::tab::pdf_viewer::PdfViewer;

use crate::tab::svg_editor::SVGEditor;
#[cfg(not(target_family = "wasm"))]
use crate::tab::thread::Thread;
use crate::task_manager::TaskManager;
use crate::workspace::Workspace;

use chrono::DateTime;
use egui::Id;
use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use lb_rs::model::errors::{LbErr, LbErrKind};
use lb_rs::model::file::File;
use lb_rs::model::file_metadata::{DocumentHmac, FileType};
use lb_rs::model::svg;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::path::PathBuf;
use web_time::{Instant, SystemTime, UNIX_EPOCH};

pub mod image_viewer;
pub mod input_controller;
pub mod live;
pub mod markdown_editor;
pub mod open;
pub mod pdf_viewer;
pub mod svg_editor;
#[cfg(not(target_family = "wasm"))]
pub mod thread;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Destination {
    File(Uuid),
    /// Document version history & diff viewer (`to: None` = latest; `from: Some(f), to: Some(t)` = `[f..t]`).
    FileHistory {
        id: Uuid,
        from: Option<u64>,
        to: Option<u64>,
    },
    MindMap(Uuid),
    SpaceInspector(Uuid),
    Search(SearchState),
    /// A note's diagram, by its source, in the image viewer.
    Diagram(String),
    /// A note's formula, in the image viewer.
    Formula(crate::widgets::math::Formula),
}

impl Destination {
    pub fn id(&self) -> Uuid {
        match self {
            Self::File(id)
            | Self::FileHistory { id, .. }
            | Self::MindMap(id)
            | Self::SpaceInspector(id) => *id,
            Self::Search(_) | Self::Diagram(_) | Self::Formula(_) => Uuid::nil(),
        }
    }

    /// Underlying file id, if any (e.g. `None` for search).
    pub fn backing_file(&self) -> Option<Uuid> {
        match self {
            Self::File(id)
            | Self::FileHistory { id, .. }
            | Self::MindMap(id)
            | Self::SpaceInspector(id) => Some(*id),
            Self::Search(_) | Self::Diagram(_) | Self::Formula(_) => None,
        }
    }

    /// Stable integer for FFI tab records. Not a file id.
    pub fn kind_code(&self) -> i32 {
        match self {
            Self::File(_) => 0,
            Self::Search(_) => 1,
            Self::MindMap(_) => 2,
            Self::SpaceInspector(_) => 3,
            Self::Diagram(_) => 4,
            Self::Formula(_) => 5,
            Self::FileHistory { .. } => 6,
        }
    }
}

/// Identity of a session/tab instance. Distinct from dest file ids and from
/// lb write-event tokens, which carry this value as a `Uuid`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionId(Uuid);

impl SessionId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    pub fn is_nil(self) -> bool {
        self.0.is_nil()
    }

    /// Token for `Actor::User` / `safe_write` so other surfaces skip or reload.
    pub fn as_uuid(self) -> Uuid {
        self.0
    }

    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }
}

impl Default for SessionId {
    fn default() -> Self {
        Self::new()
    }
}

/// W3C Text-Fragment specifier (`[prefix-,]textStart[,textEnd][,-suffix]`),
/// shared by document anchors ([`Fragment::TextFragment`]) and thread message
/// anchors ([`Fragment::Message`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TextFragmentSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    pub text_start: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_end: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suffix: Option<String>,
}

impl TextFragmentSpec {
    /// Build a minimally disambiguated W3C Text-Fragment specifier for `range` in `doc`.
    pub fn from_doc_range(doc: &str, range: std::ops::Range<usize>) -> Option<Self> {
        match build_text_fragment(doc, range) {
            Fragment::TextFragment { prefix, text_start, text_end, suffix }
                if !text_start.is_empty() =>
            {
                Some(Self { prefix, text_start, text_end, suffix })
            }
            _ => None,
        }
    }

    /// Resolve this specifier against `doc` using the deterministic W3C Text-Fragment matcher.
    pub fn resolve(&self, doc: &str) -> Option<std::ops::Range<usize>> {
        resolve_text_fragment(
            doc,
            self.prefix.as_deref(),
            &self.text_start,
            self.text_end.as_deref(),
            self.suffix.as_deref(),
        )
    }

    /// Format as a `:~:text=[prefix-,]textStart[,textEnd][,-suffix]` directive.
    pub fn format_directive(&self) -> String {
        format_text_fragment(
            self.prefix.as_deref(),
            &self.text_start,
            self.text_end.as_deref(),
            self.suffix.as_deref(),
        )
    }

    /// Parse the payload after `:~:text=` into a [`TextFragmentSpec`].
    pub fn parse_directive(directive: &str) -> Option<Self> {
        match parse_text_fragment_directive(directive)? {
            Fragment::TextFragment { prefix, text_start, text_end, suffix } => {
                Some(Self { prefix, text_start, text_end, suffix })
            }
            _ => None,
        }
    }
}

/// Where within a destination a session is parked.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Fragment {
    /// A note's heading, by the slug its `#fragment` names.
    Heading(String),
    /// A pdf's page, from zero.
    Page(usize),
    /// A chat's entry, by message id.
    Entry(Uuid),
    /// Text landed on as on a heading: a link followed from a backlink.
    Text(std::ops::Range<usize>),
    /// Text selected: a search hit, a placeholder to type over.
    Selection(std::ops::Range<usize>),
    /// W3C Text-Fragment anchor (`#:~:text=[prefix-,]textStart[,textEnd][,-suffix]`).
    TextFragment {
        prefix: Option<String>,
        text_start: String,
        text_end: Option<String>,
        suffix: Option<String>,
    },
    /// A `.thread` turn/message deep-link (`#msg=<id>`, optionally with a W3C
    /// Text-Fragment `:~:text=[prefix-,]textStart[,textEnd][,-suffix]`).
    Message {
        id: String,
        /// Legacy single-term quote kept for serde compatibility with earlier sessions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quote: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text_fragment: Option<TextFragmentSpec>,
    },
}

impl Fragment {
    /// Effective W3C Text-Fragment specifier carried by a [`Fragment::Message`],
    /// falling back to any legacy single-term `quote` from older persisted sessions.
    pub fn message_text_fragment(&self) -> Option<TextFragmentSpec> {
        let Self::Message { quote, text_fragment, .. } = self else {
            return None;
        };
        if let Some(spec) = text_fragment.as_ref().filter(|s| !s.text_start.is_empty()) {
            return Some(spec.clone());
        }
        quote
            .as_ref()
            .filter(|q| !q.is_empty())
            .map(|q| TextFragmentSpec {
                prefix: None,
                text_start: q.clone(),
                text_end: None,
                suffix: None,
            })
    }

    /// A fragment as a URL writes it: `msg=<id>` names a thread message,
    /// `:~:text=…` names a W3C Text Fragment, `page=3` names a pdf's third
    /// page, a uuid a chat's entry, anything else a heading. Empty names nothing.
    pub fn from_url(fragment: &str) -> Option<Self> {
        let fragment = fragment.trim_start_matches('#');
        if fragment.is_empty() {
            return None;
        }
        if let Some(rest) = fragment.strip_prefix("msg=") {
            if let Some((raw_id, directive)) = rest.split_once(":~:text=") {
                let id = raw_id.trim();
                if id.is_empty() || directive.is_empty() {
                    return None;
                }
                let spec = TextFragmentSpec::parse_directive(directive)?;
                return Some(Self::Message {
                    id: id.to_string(),
                    quote: None,
                    text_fragment: Some(spec),
                });
            }
            let id = rest.trim();
            if id.is_empty() {
                return None;
            }
            return Some(Self::Message { id: id.to_string(), quote: None, text_fragment: None });
        }
        if let Some(directive) = fragment.strip_prefix(":~:text=") {
            return parse_text_fragment_directive(directive);
        }
        if let Some((_, directive)) = fragment.split_once(":~:text=") {
            return parse_text_fragment_directive(directive);
        }
        if let Some(page) = fragment
            .strip_prefix("page=")
            .and_then(|n| n.parse::<usize>().ok())
        {
            return Some(Self::Page(page.saturating_sub(1)));
        }
        if let Ok(id) = Uuid::parse_str(fragment) {
            return Some(Self::Entry(id));
        }
        Some(Self::Heading(fragment.into()))
    }

    /// A place outlives the app; a raw byte range is a moment and is never
    /// written down.
    pub fn persists(&self) -> bool {
        matches!(
            self,
            Self::Heading(_)
                | Self::Page(_)
                | Self::Entry(_)
                | Self::TextFragment { .. }
                | Self::Message { .. }
        )
    }
}

/// Percent-encode a single W3C Text-Fragment term, escaping `-`, `,`, `&`,
/// whitespace, `%`, `#`, and non-ASCII bytes so delimiters never collide.
fn encode_text_fragment_term(term: &str) -> String {
    let mut out = String::with_capacity(term.len());
    for b in term.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode_text_fragment_term(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn format_text_fragment(
    prefix: Option<&str>, text_start: &str, text_end: Option<&str>, suffix: Option<&str>,
) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(4);
    if let Some(p) = prefix.filter(|p| !p.is_empty()) {
        parts.push(format!("{}-", encode_text_fragment_term(p)));
    }
    parts.push(encode_text_fragment_term(text_start));
    if let Some(te) = text_end.filter(|t| !t.is_empty()) {
        parts.push(encode_text_fragment_term(te));
    }
    if let Some(s) = suffix.filter(|s| !s.is_empty()) {
        parts.push(format!("-{}", encode_text_fragment_term(s)));
    }
    format!(":~:text={}", parts.join(","))
}

fn parse_text_fragment_directive(directive: &str) -> Option<Fragment> {
    let first = directive.split('&').next()?;
    if first.is_empty() {
        return None;
    }
    let mut parts: Vec<&str> = first.split(',').collect();
    if parts.is_empty() {
        return None;
    }

    let prefix = if parts.len() > 1 {
        if let Some(raw_prefix) = parts[0].strip_suffix('-') {
            parts.remove(0);
            let decoded = decode_text_fragment_term(raw_prefix)?;
            (!decoded.is_empty()).then_some(decoded)
        } else {
            None
        }
    } else {
        None
    };

    let suffix = if parts.len() > 1 {
        if let Some(raw_suffix) = parts.last().and_then(|s| s.strip_prefix('-')) {
            parts.pop();
            let decoded = decode_text_fragment_term(raw_suffix)?;
            (!decoded.is_empty()).then_some(decoded)
        } else {
            None
        }
    } else {
        None
    };

    if parts.is_empty() || parts.len() > 2 {
        return None;
    }

    let text_start = decode_text_fragment_term(parts[0])?;
    if text_start.is_empty() {
        return None;
    }
    let text_end = if parts.len() == 2 {
        let decoded = decode_text_fragment_term(parts[1])?;
        if decoded.is_empty() {
            return None;
        }
        Some(decoded)
    } else {
        None
    };

    Some(Fragment::TextFragment { prefix, text_start, text_end, suffix })
}

/// Resolve a W3C Text-Fragment anchor against `doc`, returning the matched
/// UTF-8 byte range.
///
/// Matches `prefix + text_start [.. text_end] + suffix` first, falls back to
/// relaxed whitespace/single-sided context or a unique `text_start` match when
/// surrounding context shifted slightly, and returns `None` if the anchored
/// text was edited away or deleted (or remains ambiguous after context loss).
pub fn resolve_text_fragment(
    doc: &str, prefix: Option<&str>, text_start: &str, text_end: Option<&str>,
    suffix: Option<&str>,
) -> Option<std::ops::Range<usize>> {
    if doc.is_empty() || text_start.is_empty() {
        return None;
    }

    let text_end = text_end.filter(|s| !s.is_empty());
    let prefix = prefix.filter(|s| !s.is_empty());
    let suffix = suffix.filter(|s| !s.is_empty());

    let mut candidates: Vec<std::ops::Range<usize>> = Vec::new();
    let mut search_from = 0;
    while let Some(rel) = doc[search_from..].find(text_start) {
        let start = search_from + rel;
        let after_start = start + text_start.len();
        if let Some(te) = text_end {
            if let Some(end_rel) = doc[after_start..].find(te) {
                candidates.push(start..(after_start + end_rel + te.len()));
            }
        } else {
            candidates.push(start..after_start);
        }
        // Advance by one UTF-8 character so overlapping occurrences are considered.
        let step = doc[start..].chars().next().map_or(1, char::len_utf8);
        search_from = start + step;
        if search_from > doc.len() {
            break;
        }
    }

    if candidates.is_empty() {
        return None;
    }

    let exact_prefix = |r: &std::ops::Range<usize>, p: &str| doc[..r.start].ends_with(p);
    let exact_suffix = |r: &std::ops::Range<usize>, s: &str| doc[r.end..].starts_with(s);
    let relaxed_prefix = |r: &std::ops::Range<usize>, p: &str| {
        let pt = p.trim();
        !pt.is_empty() && doc[..r.start].trim_end().ends_with(pt)
    };
    let relaxed_suffix = |r: &std::ops::Range<usize>, s: &str| {
        let st = s.trim();
        !st.is_empty() && doc[r.end..].trim_start().starts_with(st)
    };

    // Pass 1: exact context match.
    match (prefix, suffix) {
        (Some(p), Some(s)) => {
            if let Some(r) = candidates
                .iter()
                .find(|r| exact_prefix(r, p) && exact_suffix(r, s))
            {
                return Some(r.clone());
            }
        }
        (Some(p), None) => {
            if let Some(r) = candidates.iter().find(|r| exact_prefix(r, p)) {
                return Some(r.clone());
            }
        }
        (None, Some(s)) => {
            if let Some(r) = candidates.iter().find(|r| exact_suffix(r, s)) {
                return Some(r.clone());
            }
        }
        (None, None) => {
            return Some(candidates[0].clone());
        }
    }

    // Pass 2: relaxed whitespace context match on both sides.
    if let (Some(p), Some(s)) = (prefix, suffix) {
        if let Some(r) = candidates
            .iter()
            .find(|r| relaxed_prefix(r, p) && relaxed_suffix(r, s))
        {
            return Some(r.clone());
        }
    }

    // Pass 3: one surviving side (e.g. an edit changed the word after the quote
    // while the prefix stayed intact) when that side uniquely identifies a match.
    if let Some(p) = prefix {
        let hits: Vec<_> = candidates.iter().filter(|r| exact_prefix(r, p)).collect();
        if hits.len() == 1 {
            return Some(hits[0].clone());
        }
        let relaxed_hits: Vec<_> = candidates.iter().filter(|r| relaxed_prefix(r, p)).collect();
        if relaxed_hits.len() == 1 {
            return Some(relaxed_hits[0].clone());
        }
    }
    if let Some(s) = suffix {
        let hits: Vec<_> = candidates.iter().filter(|r| exact_suffix(r, s)).collect();
        if hits.len() == 1 {
            return Some(hits[0].clone());
        }
        let relaxed_hits: Vec<_> = candidates.iter().filter(|r| relaxed_suffix(r, s)).collect();
        if relaxed_hits.len() == 1 {
            return Some(relaxed_hits[0].clone());
        }
    }

    // Pass 4: surrounding context shifted, but the quoted text is unique in `doc`.
    if candidates.len() == 1 {
        return Some(candidates[0].clone());
    }

    None
}

fn floor_char_boundary_idx(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char_boundary_idx(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

fn trailing_words(before: &str, n_words: usize) -> Option<String> {
    if n_words == 0 || before.is_empty() {
        return None;
    }
    let bytes = before.as_bytes();
    let mut i = bytes.len();
    let mut words = 0usize;
    let mut in_word = false;
    while i > 0 {
        let prev_i = floor_char_boundary_idx(before, i - 1);
        let ch = before[prev_i..i].chars().next()?;
        let is_ws = ch.is_whitespace();
        if is_ws {
            if in_word {
                words += 1;
                if words >= n_words {
                    break;
                }
                in_word = false;
            }
            if ch == '\n' && words > 0 {
                break;
            }
        } else {
            in_word = true;
        }
        i = prev_i;
    }
    let slice = &before[i..];
    (!slice.is_empty()).then(|| slice.to_string())
}

fn leading_words(after: &str, n_words: usize) -> Option<String> {
    if n_words == 0 || after.is_empty() {
        return None;
    }
    let mut i = 0;
    let mut words = 0usize;
    let mut in_word = false;
    for (idx, ch) in after.char_indices() {
        let is_ws = ch.is_whitespace();
        if is_ws {
            if in_word {
                words += 1;
                if words >= n_words {
                    i = idx;
                    break;
                }
                in_word = false;
            }
            if ch == '\n' && words > 0 {
                i = idx;
                break;
            }
        } else {
            in_word = true;
        }
        i = idx + ch.len_utf8();
    }
    let slice = &after[..i];
    (!slice.is_empty()).then(|| slice.to_string())
}

/// Build a [`Fragment::TextFragment`] for `range` in `doc` with the minimal
/// disambiguating `prefix` / `suffix` context needed to anchor duplicate
/// phrases uniquely.
pub fn build_text_fragment(doc: &str, range: std::ops::Range<usize>) -> Fragment {
    let start = floor_char_boundary_idx(doc, range.start.min(range.end));
    let end = ceil_char_boundary_idx(doc, range.start.max(range.end));
    let target = start..end;
    let selected = &doc[start..end];
    if selected.is_empty() {
        return Fragment::TextFragment {
            prefix: None,
            text_start: String::new(),
            text_end: None,
            suffix: None,
        };
    }

    // For long or multi-line selections, prefer compact `text_start,text_end`
    // endpoints if they resolve back to the exact range; otherwise keep the
    // full selection as `text_start`.
    let candidate_pairs: Vec<(String, Option<String>)> =
        if selected.len() > 120 || selected.contains('\n') {
            let head = leading_words(selected, 5).unwrap_or_default();
            let tail = trailing_words(selected, 5).unwrap_or_default();
            if !head.is_empty()
                && !tail.is_empty()
                && head.len() + tail.len() < selected.len()
            {
                vec![(head, Some(tail)), (selected.to_string(), None)]
            } else {
                vec![(selected.to_string(), None)]
            }
        } else {
            vec![(selected.to_string(), None)]
        };

    let before = &doc[..start];
    let after = &doc[end..];
    const CONTEXT_STEPS: &[(usize, usize)] = &[
        (0, 0),
        (1, 0),
        (0, 1),
        (1, 1),
        (2, 1),
        (1, 2),
        (2, 2),
        (3, 2),
        (2, 3),
        (3, 3),
        (4, 3),
        (3, 4),
        (4, 4),
        (6, 6),
        (8, 8),
    ];

    for (text_start, text_end) in &candidate_pairs {
        // Count how many places in `doc` match `(text_start, text_end)` without context.
        let mut raw_hits: Vec<std::ops::Range<usize>> = Vec::new();
        let mut from = 0;
        while let Some(rel) = doc[from..].find(text_start.as_str()) {
            let s = from + rel;
            let after = s + text_start.len();
            if let Some(te) = text_end.as_deref() {
                if let Some(erel) = doc[after..].find(te) {
                    raw_hits.push(s..(after + erel + te.len()));
                }
            } else {
                raw_hits.push(s..after);
            }
            let step = doc[s..].chars().next().map_or(1, char::len_utf8);
            from = s + step;
            if from > doc.len() {
                break;
            }
        }

        let steps: &[(usize, usize)] = if raw_hits.len() <= 1 {
            CONTEXT_STEPS
        } else {
            // Multiple occurrences exist: always capture disambiguating context
            // even for the first occurrence so edits above never jump to the wrong copy.
            &CONTEXT_STEPS[1..]
        };

        for &(p_words, s_words) in steps {
            let prefix = trailing_words(before, p_words);
            let suffix = leading_words(after, s_words);
            let exact_matches: Vec<_> = raw_hits
                .iter()
                .filter(|r| {
                    prefix
                        .as_deref()
                        .is_none_or(|p| doc[..r.start].ends_with(p))
                        && suffix
                            .as_deref()
                            .is_none_or(|s| doc[r.end..].starts_with(s))
                })
                .collect();
            if exact_matches.len() == 1
                && exact_matches[0] == &target
                && resolve_text_fragment(
                    doc,
                    prefix.as_deref(),
                    text_start,
                    text_end.as_deref(),
                    suffix.as_deref(),
                ) == Some(target.clone())
            {
                return Fragment::TextFragment {
                    prefix,
                    text_start: text_start.clone(),
                    text_end: text_end.clone(),
                    suffix,
                };
            }
        }
    }

    Fragment::TextFragment {
        prefix: trailing_words(before, 4),
        text_start: selected.to_string(),
        text_end: None,
        suffix: leading_words(after, 4),
    }
}

/// A destination and where within it: a session's history entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub dest: Destination,
    pub fragment: Option<Fragment>,
}

impl Place {
    pub fn new(dest: Destination) -> Self {
        Self { dest, fragment: None }
    }

    pub fn at(dest: Destination, fragment: Option<Fragment>) -> Self {
        Self { dest, fragment }
    }

    /// The place a link names: a file by its id link (`lb://<id>#heading`, or
    /// the external URL), file history (`lb://<id>?history=10..14`), or a
    /// search / folder view: `lb://search?q=…&type=content&scope=/notes`.
    pub fn from_url(url: &str) -> Option<Self> {
        if let Some(id) = link_id(url) {
            if let Ok(parsed) = url::Url::parse(url) {
                if let Some((_, hist)) = parsed.query_pairs().find(|(k, _)| k == "history") {
                    let (from, to) = parse_history_query(&hist)?;
                    return Some(Self::new(Destination::FileHistory { id, from, to }));
                }
            }
            let fragment = split_fragment(url).1.and_then(Fragment::from_url);
            return Some(Self::at(Destination::File(id), fragment));
        }
        let url = url::Url::parse(url).ok().filter(|u| u.scheme() == "lb")?;
        let is_search = url.host_str()?.eq_ignore_ascii_case("search");
        if !is_search || !url.path().trim_matches('/').is_empty() {
            return None;
        }
        let mut state = SearchState::default();
        for (key, value) in url.query_pairs() {
            match &*key {
                "q" => state.query = value.into(),
                "scope" => state.scope_path = value.into(),
                "type" => {
                    state.search_type = match &*value {
                        "path" => SearchType::Path,
                        "content" => SearchType::Content,
                        _ => return None,
                    }
                }
                "view" | "browse" => {
                    state.browse = match &*value {
                        "folder" => crate::search::BrowseMode::Folder,
                        "activity" => crate::search::BrowseMode::FolderActivity,
                        "recents" => crate::search::BrowseMode::Recents,
                        "shared" => crate::search::BrowseMode::Shared,
                        "archive" => crate::search::BrowseMode::Archive,
                        _ => return None,
                    }
                }
                _ => {}
            }
        }
        Some(Self::new(Destination::Search(state)))
    }

    /// The link [`Self::from_url`] reads back as this place, with only the
    /// fragments a link writes down: a heading that reads as something else
    /// is left off. None for a destination no link names.
    pub fn to_url(&self) -> Option<String> {
        self.to_url_with(|id| Some(format!("lb://{id}")))
    }

    /// [`Self::to_url`] with a file's link from `file_url`, such as the
    /// external URL anyone the file is shared with can open.
    pub fn to_url_with(&self, file_url: impl FnOnce(Uuid) -> Option<String>) -> Option<String> {
        match &self.dest {
            Destination::File(id) => {
                let fragment = match self.fragment.as_ref().filter(|f| f.persists()) {
                    // a heading written like a page or an entry would read back as one
                    Some(Fragment::Heading(slug))
                        if Fragment::from_url(slug).as_ref() == self.fragment.as_ref() =>
                    {
                        format!("#{slug}")
                    }
                    Some(Fragment::Page(page)) => format!("#page={}", page.saturating_add(1)),
                    Some(Fragment::Entry(entry)) => format!("#{entry}"),
                    Some(Fragment::TextFragment { prefix, text_start, text_end, suffix })
                        if !text_start.is_empty() =>
                    {
                        format!(
                            "#{}",
                            format_text_fragment(
                                prefix.as_deref(),
                                text_start,
                                text_end.as_deref(),
                                suffix.as_deref(),
                            )
                        )
                    }
                    Some(frag @ Fragment::Message { id, .. }) if !id.is_empty() => {
                        match frag.message_text_fragment() {
                            Some(spec) => format!("#msg={id}{}", spec.format_directive()),
                            None => format!("#msg={id}"),
                        }
                    }
                    _ => String::new(),
                };
                Some(format!("{}{fragment}", file_url(*id)?))
            }
            Destination::FileHistory { id, from, to } => {
                let base = file_url(*id)?;
                let query = match (from, to) {
                    (Some(f), Some(t)) => format!("{f}..{t}"),
                    (None, Some(t)) => format!("{t}"),
                    (Some(f), None) => format!("{f}..latest"),
                    (None, None) => "latest".to_string(),
                };
                Some(format!("{base}?history={query}"))
            }
            Destination::Search(state) => {
                let mut query = url::form_urlencoded::Serializer::new(String::new());
                if !state.query.is_empty() {
                    query.append_pair("q", &state.query);
                }
                let search_type = match state.search_type {
                    SearchType::Path => "path",
                    SearchType::Content => "content",
                };
                query.append_pair("type", search_type);
                if !state.scope_path.is_empty() {
                    query.append_pair("scope", &state.scope_path);
                }
                match state.browse {
                    crate::search::BrowseMode::Folder => {}
                    crate::search::BrowseMode::FolderActivity => {
                        query.append_pair("view", "activity");
                    }
                    crate::search::BrowseMode::Recents => {
                        query.append_pair("view", "recents");
                    }
                    crate::search::BrowseMode::Shared => {
                        query.append_pair("view", "shared");
                    }
                    crate::search::BrowseMode::Archive => {
                        query.append_pair("view", "archive");
                    }
                }
                Some(format!("lb://search?{}", query.finish()))
            }
            Destination::MindMap(_)
            | Destination::SpaceInspector(_)
            | Destination::Diagram(_)
            | Destination::Formula(_) => None,
        }
    }
}

fn parse_history_query(raw: &str) -> Option<(Option<u64>, Option<u64>)> {
    if raw == "latest" {
        return Some((None, None));
    }
    if let Some((lhs, rhs)) = raw.split_once("..") {
        let from = lhs.parse::<u64>().ok()?;
        let to = if rhs == "latest" { None } else { Some(rhs.parse::<u64>().ok()?) };
        return Some((Some(from), to));
    }
    let to = raw.parse::<u64>().ok()?;
    Some((None, Some(to)))
}

/// A persistable navigation journey: the current place plus back/forward stacks.
/// Changes to `place` are navigation; stacks are the undo/redo of those
/// changes. `id` identifies this session/tab instance and is not persisted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "PersistedSession", into = "PersistedSession")]
pub struct Session {
    pub id: SessionId,
    pub place: Place,
    pub back: Vec<Place>,
    pub forward: Vec<Place>,
}

/// History entries are written as plain destinations, so older builds read
/// the file; their fragments ride alongside.
#[derive(Serialize, Deserialize)]
struct PersistedSession {
    dest: Destination,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fragment: Option<Fragment>,
    #[serde(default)]
    back: Vec<Destination>,
    #[serde(default)]
    forward: Vec<Destination>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    back_fragments: Vec<Option<Fragment>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    forward_fragments: Vec<Option<Fragment>>,
}

fn persisted(fragment: &Option<Fragment>) -> Option<Fragment> {
    fragment.clone().filter(Fragment::persists)
}

impl From<Session> for PersistedSession {
    fn from(s: Session) -> Self {
        let split = |places: Vec<Place>| -> (Vec<Destination>, Vec<Option<Fragment>>) {
            let fragments: Vec<_> = places.iter().map(|p| persisted(&p.fragment)).collect();
            let fragments = if fragments.iter().all(Option::is_none) { vec![] } else { fragments };
            (places.into_iter().map(|p| p.dest).collect(), fragments)
        };
        let (back, back_fragments) = split(s.back);
        let (forward, forward_fragments) = split(s.forward);
        Self {
            dest: s.place.dest,
            fragment: persisted(&s.place.fragment),
            back,
            forward,
            back_fragments,
            forward_fragments,
        }
    }
}

impl From<PersistedSession> for Session {
    fn from(p: PersistedSession) -> Self {
        let join = |dests: Vec<Destination>, mut fragments: Vec<Option<Fragment>>| {
            fragments.resize(dests.len(), None);
            dests
                .into_iter()
                .zip(fragments)
                .map(|(d, f)| Place::at(d, f))
                .collect()
        };
        Self {
            id: SessionId::new(),
            place: Place::at(p.dest, p.fragment),
            back: join(p.back, p.back_fragments),
            forward: join(p.forward, p.forward_fragments),
        }
    }
}

impl Session {
    pub fn new(dest: Destination) -> Self {
        Self::at(Place::new(dest))
    }

    pub fn at(place: Place) -> Self {
        Self { id: SessionId::new(), place, back: Vec::new(), forward: Vec::new() }
    }

    fn swap_place(&mut self, to: Place) -> Place {
        std::mem::replace(&mut self.place, to)
    }

    /// Push the current place onto back, clear forward, and move to `to`.
    /// `to` without a fragment at the current dest goes nowhere.
    pub fn navigate(&mut self, to: Destination) {
        self.navigate_to(Place::new(to), None);
    }

    /// [`Self::navigate`] to a place. `here` names where the session is
    /// when it has no fragment, so Back from a jump within the dest returns.
    pub fn navigate_to(&mut self, to: Place, here: Option<Fragment>) {
        if self.place.dest == to.dest
            && (to.fragment.is_none() || self.place.fragment == to.fragment)
        {
            return;
        }
        let mut from = self.swap_place(to);
        if from.dest == self.place.dest && from.fragment.is_none() {
            from.fragment = here;
        }
        self.back.push(from);
        self.forward.clear();
    }

    pub fn go_back(&mut self) -> bool {
        let Some(prev) = self.back.pop() else {
            return false;
        };
        let from = self.swap_place(prev);
        self.forward.push(from);
        true
    }

    pub fn go_forward(&mut self) -> bool {
        let Some(next) = self.forward.pop() else {
            return false;
        };
        let from = self.swap_place(next);
        self.back.push(from);
        true
    }

    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// Fresh history at `dest`, same session/tab id.
    pub fn replace(&mut self, dest: Destination) {
        self.replace_at(Place::new(dest));
    }

    pub fn replace_at(&mut self, place: Place) {
        self.swap_place(place);
        self.back.clear();
        self.forward.clear();
    }
}

/// A tab that has only ever shown search: safe to close when leaving search.
pub fn session_is_disposable_search(s: &Session) -> bool {
    std::iter::once(&s.place.dest)
        .chain(s.back.iter().map(|p| &p.dest))
        .chain(s.forward.iter().map(|p| &p.dest))
        .all(|d| matches!(d, Destination::Search(_)))
}

/// How an "open from sidebar" action should treat the tab strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabAction {
    Activate,
    Replace,
    Create,
    Navigate,
}

/// `in_new_tab` is the explicit menu/cmd-click request. `desktop_tab_policy`
/// is activate-if-open. Desktop with the setting off navigates in the current
/// session so back still works.
pub fn tab_action_for_open(
    dest_already_open: bool, in_new_tab: bool, desktop_tab_policy: bool, open_in_new_tab: bool,
) -> TabAction {
    if in_new_tab {
        return TabAction::Create;
    }
    if (desktop_tab_policy || open_in_new_tab) && dest_already_open {
        return TabAction::Activate;
    }
    if open_in_new_tab {
        return TabAction::Create;
    }
    if desktop_tab_policy {
        return TabAction::Navigate;
    }
    TabAction::Replace
}

/// Which session to Activate when several share `dest`. Prefer the current
/// session, then the most recently activated match, then strip order.
pub fn index_of_dest_to_activate(
    strip: &[Session], current: Option<SessionId>, recents: &[SessionId], dest: &Destination,
) -> Option<usize> {
    if let Some(id) = current {
        if let Some(i) = strip
            .iter()
            .position(|s| s.id == id && s.place.dest == *dest)
        {
            return Some(i);
        }
    }
    for id in recents.iter().rev() {
        if let Some(i) = strip
            .iter()
            .position(|s| s.id == *id && s.place.dest == *dest)
        {
            return Some(i);
        }
    }
    strip.iter().position(|s| s.place.dest == *dest)
}

pub use open::{Doc, TabResources};

pub struct Tab {
    pub destination: Destination,
    pub content: ContentState,
    /// Every widget id inside the tab derives from this: the session id for
    /// a tab in the strip, a fresh id for an embed or a preview.
    pub salt: Id,
    pub presentation: Presentation,

    pub last_changed: Instant,
    pub last_saved: Instant,
    pub read_only: bool,

    /// Transient tab-title edit. Not part of the session.
    pub rename: Option<String>,

    /// Content hasn't been drawn since it opened.
    pub first_draw: bool,
    /// When the open guard began watching the content, until it settles.
    pub watch: Option<Instant>,

    /// Where the content lands once it can: its session's fragment.
    pub reveal: Option<Reveal>,

    pub live: Option<live::Live>,
}

/// Height over width for content with no height of its own: a drawing, a
/// mind map, the space inspector.
pub const FIXED_ASPECT: f32 = 0.75;

/// How a tab draws.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Presentation {
    /// As the tab strip shows it, chrome and all.
    #[default]
    Full,
    /// The content alone, read-only and still interactive: no toolbars,
    /// sidebars, composer, or caret. It never takes focus, reports no text
    /// interaction rect, and doesn't scroll: a slot shows its region whole.
    Embedded,
    /// Embedded in a hover card: it takes the wheel, so what doesn't fit
    /// scrolls.
    Card,
    /// Embedded for print: tables share the width, folds are open, and its
    /// text paints for a PDF, not the GPU, while it draws.
    Print,
}

/// A place for a tab's content to show once it has loaded.
#[derive(Clone, Debug, PartialEq)]
pub struct Reveal {
    /// `None` is the content's start.
    pub fragment: Option<Fragment>,
    /// Wash the landing briefly so the eye finds it.
    pub flash: bool,
}

impl Tab {
    pub fn new(destination: Destination, content: ContentState, salt: Id, read_only: bool) -> Self {
        let now = Instant::now();
        Self {
            destination,
            content,
            salt,
            presentation: Presentation::Full,
            last_changed: now,
            last_saved: now,
            read_only,
            rename: None,
            first_draw: true,
            watch: None,
            reveal: None,
            live: None,
        }
    }

    pub fn id(&self) -> Option<Uuid> {
        match self.destination {
            Destination::Search(_) | Destination::Diagram(_) | Destination::Formula(_) => None,
            _ => Some(self.destination.id()),
        }
    }

    pub fn hmac(&self) -> Option<DocumentHmac> {
        match &self.content {
            ContentState::Open(TabContent::Markdown(md)) => md.hmac(),
            ContentState::Open(TabContent::Svg(svg)) => svg.open_file_hmac,
            _ => None,
        }
    }

    pub fn seq(&self) -> usize {
        match &self.content {
            ContentState::Open(TabContent::Markdown(md)) => md.edit.renderer.buffer.current.seq,
            _ => 0,
        }
    }

    pub fn markdown(&self) -> Option<&Markdown> {
        match &self.content {
            ContentState::Open(TabContent::Markdown(md)) => Some(md),
            _ => None,
        }
    }

    pub fn markdown_mut(&mut self) -> Option<&mut Markdown> {
        match &mut self.content {
            ContentState::Open(TabContent::Markdown(md)) => Some(md),
            _ => None,
        }
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn thread(&self) -> Option<&Thread> {
        match &self.content {
            ContentState::Open(TabContent::Thread(t)) => Some(t),
            _ => None,
        }
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn thread_mut(&mut self) -> Option<&mut Thread> {
        match &mut self.content {
            ContentState::Open(TabContent::Thread(t)) => Some(t),
            _ => None,
        }
    }

    pub fn pdf_mut(&mut self) -> Option<&mut PdfViewer> {
        match &mut self.content {
            ContentState::Open(TabContent::Pdf(pdf)) => Some(pdf),
            _ => None,
        }
    }

    pub fn image_viewer(&self) -> Option<&ImageViewer> {
        match &self.content {
            ContentState::Open(TabContent::Image(img)) => Some(img),
            _ => None,
        }
    }

    /// Safe to put on screen: bytes are in (or the load failed).
    pub fn preview_ready(&self) -> bool {
        !matches!(self.content, ContentState::Loading(_))
    }

    pub fn svg(&self) -> Option<&SVGEditor> {
        match &self.content {
            ContentState::Open(TabContent::Svg(svg)) => Some(svg),
            _ => None,
        }
    }

    pub fn svg_mut(&mut self) -> Option<&mut SVGEditor> {
        match &mut self.content {
            ContentState::Open(TabContent::Svg(svg)) => Some(svg),
            _ => None,
        }
    }

    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
        if let ContentState::Open(content) = &mut self.content {
            match content {
                TabContent::Markdown(md) => {
                    md.edit.renderer.readonly = read_only;
                }
                TabContent::Svg(svg) => {
                    svg.set_read_only(read_only);
                }
                _ => {}
            }
        }
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn mind_map(&self) -> Option<&MindMap> {
        match &self.content {
            ContentState::Open(TabContent::MindMap(mm)) => Some(mm),
            _ => None,
        }
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn mind_map_mut(&mut self) -> Option<&mut MindMap> {
        match &mut self.content {
            ContentState::Open(TabContent::MindMap(mm)) => Some(mm),
            _ => None,
        }
    }

    pub fn space_inspector(&self) -> Option<&SpaceInspector> {
        match &self.content {
            ContentState::Open(TabContent::SpaceInspector(sv)) => Some(sv),
            _ => None,
        }
    }

    pub fn space_inspector_mut(&mut self) -> Option<&mut SpaceInspector> {
        match &mut self.content {
            ContentState::Open(TabContent::SpaceInspector(sv)) => Some(sv),
            _ => None,
        }
    }

    /// Clones the content required to save the tab. This is intended for use on the UI thread. Returns `None` if the
    /// tab does not have an editable file type open.
    pub fn clone_content(&self) -> Option<TabSaveContent> {
        match &self.content {
            ContentState::Open(content) => content.clone_content(),
            _ => None,
        }
    }

    pub fn saved(&mut self, hmac: DocumentHmac, content: TabSaveContent) {
        if let Some(md) = self.markdown_mut() {
            if let TabSaveContent::String(content) = content {
                md.saved(hmac, content);
            }
        } else if let Some(svg) = self.svg_mut() {
            if let TabSaveContent::Svg(content) = content {
                svg.open_file_hmac = Some(hmac);
                // The merge base must match the representation written
                // to disk (including baked element stroke scaling).
                svg.opened_content = svg::buffer::Buffer::new(&content.serialize());
            }
        }
    }

    fn kind_name(&self) -> &'static str {
        match &self.content {
            ContentState::Loading(_) => "loading",
            ContentState::Failed(_) => "failed",
            ContentState::Open(TabContent::Markdown(_)) => "markdown",
            ContentState::Open(TabContent::Svg(_)) => "svg",
            ContentState::Open(TabContent::Image(_)) => "image",
            ContentState::Open(TabContent::Pdf(_)) => "pdf",
            #[cfg(not(target_family = "wasm"))]
            ContentState::Open(TabContent::Thread(_)) => "thread",
            #[cfg(not(target_family = "wasm"))]
            ContentState::Open(TabContent::MindMap(_)) => "mind_map",
            ContentState::Open(TabContent::SpaceInspector(_)) => "space_inspector",
            ContentState::Open(TabContent::Search(_)) => "search",
            ContentState::Open(TabContent::FileHistory { .. }) => "file_history",
        }
    }

    #[tracing::instrument(name = "Tab::show", level = "trace", skip_all, fields(kind = self.kind_name()))]
    pub fn show(&mut self, ui: &mut egui::Ui) -> Response {
        let embedded = self.presentation != Presentation::Full;
        if let ContentState::Open(content) = &mut self.content {
            content.set_presentation(self.presentation);
        }
        // the outermost printed tab marks its drawing as printing
        let printing = self.presentation == Presentation::Print && !crate::printing(ui.ctx());
        if printing {
            ui.ctx()
                .data_mut(|d| d.insert_temp(egui::Id::NULL, crate::Printing));
        }
        let rect = ui.max_rect();
        if let (Some(live), ContentState::Open(TabContent::Markdown(md))) =
            (&self.live, &mut self.content)
        {
            if md.use_host_peer_carets {
                md.peers.clear();
            } else {
                md.peers = live.cursors(ui.ctx(), &md.edit.renderer.buffer.current);
            }
        }
        let resp = ui.push_id(self.salt, |ui| self.show_inner(ui)).inner;
        if let (Some(live), false) = (&self.live, embedded) {
            let canvas = self.markdown().map(|md| md.canvas());
            let under_controls = rect.translate(egui::vec2(0.0, live::CONTROLS_HEIGHT));
            let rect = canvas
                .filter(|canvas| canvas.is_finite())
                .unwrap_or(under_controls);
            ui.push_id(self.salt, |ui| live.show_presence(ui, rect));
        }
        if printing {
            ui.ctx()
                .data_mut(|d| d.remove::<crate::Printing>(egui::Id::NULL));
        }
        self.first_draw = false;
        match embedded {
            // a host takes nothing from an embed but a file to open
            true => Response { open_file: resp.open_file, ..Default::default() },
            false => resp,
        }
    }

    /// Whether there's more of the content above and below its view.
    pub fn overflow(&self) -> (bool, bool) {
        match &self.content {
            ContentState::Open(TabContent::Markdown(md)) => md.overflow(),
            _ => (false, false),
        }
    }

    /// How tall `fragment`'s region stands at `width`: a heading's section,
    /// a page, an entry's row, or the whole content, laid out for real.
    /// Content with no height of its own takes a fixed aspect. None until
    /// there is something to measure.
    pub fn region_height(&mut self, fragment: Option<&Fragment>, width: f32) -> Option<f32> {
        let ContentState::Open(content) = &mut self.content else { return None };
        let fixed = Some(width * FIXED_ASPECT);
        match content {
            TabContent::Markdown(md) => Some(md.region_height(fragment, width)),
            TabContent::Pdf(pdf) => {
                let page = match fragment {
                    Some(Fragment::Page(page)) => Some(*page),
                    _ => None,
                };
                pdf.region_height(page, width)
            }
            TabContent::Image(img) => img.aspect().map(|aspect| width * aspect).or(fixed),
            _ => fixed,
        }
    }

    /// Whether the frame just drawn shows the content as it will remain
    /// without further input. Every pending state ends, failure included.
    pub fn settled(&self) -> bool {
        match &self.content {
            ContentState::Loading(_) => false,
            ContentState::Failed(_) => true,
            ContentState::Open(content) => {
                !self.first_draw && self.reveal.is_none() && content.settled()
            }
        }
    }

    /// Applies the pending reveal if the content can take it yet.
    pub fn apply_reveal(&mut self) {
        let Some(reveal) = &self.reveal else { return };
        match &mut self.content {
            ContentState::Open(content) => {
                if content.reveal(reveal) {
                    self.reveal = None;
                }
            }
            // nothing opened to land in
            ContentState::Failed(_) => self.reveal = None,
            ContentState::Loading(_) => {}
        }
    }

    /// Where the content is, as a fragment: the heading or page being read.
    pub fn here(&mut self) -> Option<Fragment> {
        match &mut self.content {
            ContentState::Open(TabContent::Markdown(md)) => md.here(),
            ContentState::Open(TabContent::Pdf(pdf)) => Some(Fragment::Page(pdf.current_page())),
            _ => None,
        }
    }

    fn show_inner(&mut self, ui: &mut egui::Ui) -> Response {
        self.apply_reveal();
        match &mut self.content {
            ContentState::Loading(_) => {
                // an embed's host draws its own placeholder
                if self.presentation == Presentation::Full {
                    ui.spinner();
                }
                Response::default()
            }
            ContentState::Failed(TabFailure::Refused(refusal)) => Response {
                open_anyway: crate::open_guard::show_refusal(ui, refusal)
                    .then(|| self.destination.id()),
                ..Default::default()
            },
            ContentState::Failed(fail) => {
                crate::style::message_indicator(
                    ui,
                    crate::style::phosphor::WARNING_CIRCLE,
                    &fail.msg(),
                );
                Response::default()
            }
            ContentState::Open(content) => {
                let mut resp = Response::default();
                match content {
                    #[cfg(not(target_family = "wasm"))]
                    TabContent::Thread(thread) => {
                        let shown = thread.show(ui);
                        resp.left_fragment = thread.user_scrolled;
                        resp.text_updated = shown.text_updated;
                        resp.selection_updated = shown.selection_updated;
                        // with no message box there is no text, and the rect is empty
                        resp.text_interaction_rect =
                            Some(shown.text_rect.unwrap_or(egui::Rect::ZERO));
                    }
                    TabContent::Markdown(md) => {
                        let initialized = md.initialized;
                        let md_resp = md.show(ui);
                        let edited = md_resp.text_updated && initialized;
                        if !self.read_only && edited {
                            self.last_changed = Instant::now();
                        }
                        let selected = md_resp.user_selected && initialized;
                        resp.left_fragment = edited || selected || md_resp.user_scrolled;
                        resp.open_camera = md_resp.open_camera;
                        resp.text_updated = md_resp.text_updated;
                        resp.selection_updated = md_resp.selection_updated;
                        resp.scroll_updated = md_resp.scroll_updated;
                        resp.text_interaction_rect = md_resp.text_interaction_rect;
                        resp.mobile_toolbar_shown = md_resp.mobile_toolbar_shown;
                        resp.caret_covered = md_resp.caret_covered;
                        resp.lifted = md_resp.lifted;
                    }
                    TabContent::Image(img) => img.show(ui),
                    TabContent::Pdf(pdf) => {
                        pdf.show(ui);
                        resp.left_fragment = pdf.user_scrolled;
                    }
                    TabContent::Svg(svg) => {
                        let res = svg.show(ui);
                        if res.request_save {
                            self.last_changed = Instant::now();
                        }
                    }
                    #[cfg(not(target_family = "wasm"))]
                    TabContent::MindMap(mm) => {
                        resp.open_file = mm.show(ui);
                    }
                    TabContent::SpaceInspector(sv) => {
                        sv.show(ui);
                    }
                    TabContent::Search(_) | TabContent::FileHistory { .. } => {}
                }
                resp
            }
        }
    }

    pub fn is_dirty(&self, tasks: &TaskManager) -> bool {
        if let Some(queued_at) = self.id().and_then(|id| tasks.save_queued_at(id)) {
            self.last_changed > queued_at
        } else {
            self.last_changed > self.last_saved
        }
    }
}

#[allow(clippy::large_enum_variant)]
pub enum ContentState {
    Loading(Uuid),
    Open(TabContent),
    Failed(TabFailure),
}

#[allow(clippy::large_enum_variant)]
pub enum TabContent {
    #[cfg(not(target_family = "wasm"))]
    Thread(Thread),
    Image(ImageViewer),
    Markdown(Markdown),
    Pdf(PdfViewer),
    Svg(SVGEditor),
    #[cfg(not(target_family = "wasm"))]
    MindMap(MindMap),
    SpaceInspector(SpaceInspector),
    Search(Search),
    FileHistory { id: Uuid },
}

impl std::fmt::Debug for TabContent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            #[cfg(not(target_family = "wasm"))]
            TabContent::Thread(_) => write!(f, "TabContent::Thread"),
            TabContent::Image(_) => write!(f, "TabContent::Image"),
            TabContent::Markdown(_) => write!(f, "TabContent::Markdown"),
            TabContent::Pdf(_) => write!(f, "TabContent::Pdf"),
            TabContent::Svg(_) => write!(f, "TabContent::Svg"),
            #[cfg(not(target_family = "wasm"))]
            TabContent::MindMap(_) => write!(f, "TabContent::Graph"),
            TabContent::SpaceInspector(_) => write!(f, "TabContent::SpaceInspector"),
            TabContent::Search(_) => write!(f, "TabContent::Search"),
            TabContent::FileHistory { .. } => write!(f, "TabContent::FileHistory"),
        }
    }
}

impl TabContent {
    pub fn id(&self) -> Option<Uuid> {
        match self {
            #[cfg(not(target_family = "wasm"))]
            TabContent::Thread(thread) => Some(thread.id),
            TabContent::Markdown(md) => Some(md.edit.file_id),
            TabContent::Svg(svg) => Some(svg.open_file),
            TabContent::Image(image_viewer) => image_viewer.file(),
            TabContent::Pdf(pdf_viewer) => Some(pdf_viewer.id),
            TabContent::FileHistory { id } => Some(*id),
            #[cfg(not(target_family = "wasm"))]
            TabContent::MindMap(_) => None,
            TabContent::SpaceInspector(_) => None,
            TabContent::Search(_) => None,
        }
    }

    pub fn hmac(&self) -> Option<DocumentHmac> {
        match self {
            TabContent::Markdown(md) => md.hmac(),
            TabContent::Svg(svg) => svg.open_file_hmac,
            _ => None,
        }
    }

    fn set_presentation(&mut self, presentation: Presentation) {
        let embedded = presentation != Presentation::Full;
        let in_card = presentation == Presentation::Card;
        match self {
            TabContent::Markdown(md) => {
                md.embedded = embedded;
                md.in_card = in_card;
                md.edit.takes_focus = !embedded;
                md.edit.clip_to_host = embedded;
                md.edit.renderer.interactive = !embedded;
                md.edit.renderer.print = presentation == Presentation::Print;
                if md.edit.renderer.print {
                    md.edit.renderer.layout.max_width = f32::INFINITY;
                }
            }
            TabContent::Image(img) => {
                img.embedded = embedded;
                img.in_card = in_card;
            }
            TabContent::Pdf(pdf) => pdf.embedded = embedded,
            TabContent::Svg(svg) => {
                svg.embedded = embedded;
                svg.in_card = in_card;
            }
            #[cfg(not(target_family = "wasm"))]
            TabContent::Thread(thread) => {
                thread.embedded = embedded;
                thread.in_card = in_card;
            }
            _ => {}
        }
    }

    /// See [`Tab::settled`]. A chat or a drawing is settled once drawn.
    pub fn settled(&self) -> bool {
        match self {
            TabContent::Markdown(md) => md.settled(),
            TabContent::Image(img) => img.settled(),
            TabContent::Pdf(pdf) => pdf.settled(),
            #[cfg(not(target_family = "wasm"))]
            TabContent::MindMap(mm) => mm.settled(),
            TabContent::SpaceInspector(sv) => sv.settled(),
            _ => true,
        }
    }

    /// Lands on `reveal` if the content can yet; returns whether it's done
    /// with it. Content without fragments is done at once.
    pub fn reveal(&mut self, reveal: &Reveal) -> bool {
        match self {
            // an embed shows its region from the region's top, unwashed
            TabContent::Markdown(md) if md.embedded => {
                md.edit.renderer.region = reveal
                    .fragment
                    .clone()
                    .filter(|f| matches!(f, Fragment::Heading(_)));
                true
            }
            TabContent::Pdf(pdf) if pdf.embedded => {
                let page = match reveal.fragment {
                    Some(Fragment::Page(page)) => Some(page),
                    _ => None,
                };
                pdf.region = page;
                pdf.reveal_page(page.unwrap_or(0))
            }
            TabContent::Markdown(md) => {
                if !md.initialized {
                    return false;
                }
                match &reveal.fragment {
                    Some(Fragment::Heading(slug)) => md.open_at_heading(slug),
                    Some(Fragment::Text(range)) => md.open_at_text(range.clone()),
                    Some(Fragment::Selection(range)) => md.open_navigate(range.clone()),
                    Some(Fragment::TextFragment { prefix, text_start, text_end, suffix }) => {
                        let resolved = resolve_text_fragment(
                            &md.edit.renderer.buffer.current.text,
                            prefix.as_deref(),
                            text_start,
                            text_end.as_deref(),
                            suffix.as_deref(),
                        );
                        if let Some(range) = resolved {
                            md.open_at_text(range);
                        } else {
                            md.open_at_top();
                        }
                    }
                    Some(Fragment::Page(_) | Fragment::Entry(_) | Fragment::Message { .. }) => {}
                    None => md.open_at_top(),
                }
                if !reveal.flash {
                    md.stop_flash();
                }
                true
            }
            #[cfg(not(target_family = "wasm"))]
            TabContent::Thread(thread) => match &reveal.fragment {
                Some(frag @ Fragment::Message { id, .. }) => {
                    thread.reveal_message_fragment(id, frag.message_text_fragment(), reveal.flash)
                }
                Some(Fragment::Entry(id)) => {
                    thread.reveal_message_fragment(&id.to_string(), None, reveal.flash)
                }
                None => {
                    thread.clear_active_msg_link();
                    true
                }
                _ => true,
            },
            TabContent::Pdf(pdf) => match reveal.fragment {
                Some(Fragment::Page(page)) => pdf.reveal_page(page),
                None => pdf.reveal_page(0),
                _ => true,
            },
            _ => true,
        }
    }

    pub fn seq(&self) -> usize {
        match self {
            TabContent::Markdown(md) => md.edit.renderer.buffer.current.seq,
            _ => 0,
        }
    }

    /// Clones the content required to save the tab. This is intended for use on the UI thread. Returns `None` if the
    /// content type is not editable.
    pub fn clone_content(&self) -> Option<TabSaveContent> {
        match self {
            TabContent::Markdown(md) => {
                Some(TabSaveContent::String(md.edit.renderer.buffer.current.text.clone()))
            }
            TabContent::Svg(svg) => Some(TabSaveContent::Svg(Box::new(svg.buffer.clone()))),
            _ => None,
        }
    }
}

/// The content of a tab when a save is launched. Designed to include all info needed for a save while being as fast as
/// possible to assemble from an open tab on the UI thread.
#[derive(Clone)]
pub enum TabSaveContent {
    String(String),
    Svg(Box<svg::buffer::Buffer>),
}

impl TabSaveContent {
    pub fn bytes(&self) -> Cow<'_, [u8]> {
        match self {
            TabSaveContent::String(string) => Cow::Borrowed(string.as_bytes()),
            TabSaveContent::Svg(buffer) => Cow::Owned(buffer.serialize().into_bytes()),
        }
    }
}

#[derive(Default)]
pub struct Response {
    pub text_updated: bool,
    pub selection_updated: bool,
    pub scroll_updated: bool,
    pub open_camera: bool,
    pub text_interaction_rect: Option<egui::Rect>,
    pub mobile_toolbar_shown: bool,
    pub caret_covered: bool,
    pub lifted: bool,
    pub open_file: Option<Uuid>,
    pub open_anyway: Option<Uuid>,
    /// The user scrolled or edited, so the tab no longer shows its fragment.
    pub left_fragment: bool,
}

#[derive(Debug)]
pub enum TabFailure {
    SimpleMisc(String),
    Unexpected(String),
    Refused(crate::open_guard::Refusal),
}

impl From<LbErr> for TabFailure {
    fn from(err: LbErr) -> Self {
        match err.kind {
            LbErrKind::Unexpected(msg) => Self::Unexpected(msg),
            _ => Self::SimpleMisc(err.to_string()),
        }
    }
}

impl TabFailure {
    pub fn msg(&self) -> String {
        match self {
            TabFailure::SimpleMisc(msg) => msg.clone(),
            TabFailure::Unexpected(msg) => format!("Unexpected error: {msg}"),
            TabFailure::Refused(r) => format!("{}: {}", r.title, r.detail),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Event {
    Markdown(markdown_editor::Event),
    Canvas(svg_editor::CanvasAction),
    Drop {
        content: Vec<ClipContent>,
        position: egui::Pos2,
    },
    Paste {
        content: Vec<ClipContent>,
        position: egui::Pos2,
    },
    PredictedTouch {
        id: egui::TouchId,
        force: Option<f32>,
        pos: egui::Pos2,
    },
    MultiTouchGesture {
        rotation_delta: f32,
        translation_delta: egui::Vec2,
        zoom_factor: f32,
        center_pos: egui::Pos2,
        start_positions: Vec<egui::Pos2>,
    },
    Undo,
    Redo,
}

#[derive(Debug, Clone)]
pub enum ClipContent {
    Files(Vec<PathBuf>),
    Image(Vec<u8>), // format and timestamped name guessed by the workspace
    NamedImage { name: String, data: Vec<u8> },
}

impl Workspace {
    pub fn tab_title(&self, tab: &Tab) -> String {
        let files_arc = std::sync::Arc::clone(&self.files);
        let files_guard = files_arc.read().unwrap();
        let file_name = |id: Uuid| -> String {
            if let Some(file) = files_guard.get_by_id(id) {
                file.name.clone()
            } else if let Ok(file) = self.core.get_file_by_id(id) {
                // read-through (can remove when we master cache refreshes)
                file.name.clone()
            } else {
                "Unknown".into()
            }
        };
        if let Destination::FileHistory { id, .. } = &tab.destination {
            return format!("{} · History", file_name(*id));
        }
        match tab.id() {
            Some(id) => file_name(id),
            None => match &tab.content {
                #[cfg(not(target_family = "wasm"))]
                ContentState::Open(TabContent::MindMap(_)) => "Mind Map".into(),
                ContentState::Open(TabContent::SpaceInspector(_)) => "Space Inspector".into(),
                ContentState::Open(TabContent::Search(search)) => {
                    let st = search.state();
                    match st.browse {
                        crate::search::BrowseMode::Recents => "Recents".into(),
                        crate::search::BrowseMode::Shared => "Shared".into(),
                        crate::search::BrowseMode::Archive => {
                            let trimmed = st.scope_path.trim_matches('/');
                            if trimmed.is_empty() {
                                "Archive".into()
                            } else {
                                trimmed.rsplit('/').next().unwrap_or("Archive").into()
                            }
                        }
                        crate::search::BrowseMode::Folder => {
                            let trimmed = st.scope_path.trim_matches('/');
                            if trimmed.is_empty() {
                                "Home".into()
                            } else {
                                trimmed.rsplit('/').next().unwrap_or("Home").into()
                            }
                        }
                        crate::search::BrowseMode::FolderActivity => {
                            let trimmed = st.scope_path.trim_matches('/');
                            let name = if trimmed.is_empty() {
                                "Home"
                            } else {
                                trimmed.rsplit('/').next().unwrap_or("Home")
                            };
                            format!("{name} · Activity")
                        }
                    }
                }
                ContentState::Open(TabContent::Image(viewer)) => viewer.title().into(),
                _ => "Unknown".into(),
            },
        }
    }
}

/// What the mobile context menu was popped over, so the platform can offer
/// target-specific actions (e.g. "Edit" over an atom — an image or link
/// preview whose source is only reachable via `EnterAtom` on touch).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ContextMenuTarget {
    #[default]
    Text,
    Atom,
    Image,
}

// todo: find a better place for the code that attaches additional things to egui::Context
pub trait ExtendedOutput {
    fn set_virtual_keyboard_shown(&self, enabled: bool);
    fn pop_virtual_keyboard_shown(&self) -> Option<bool>;
    fn set_context_menu(&self, pos: egui::Pos2, target: ContextMenuTarget);
    fn pop_context_menu(&self) -> Option<(egui::Pos2, ContextMenuTarget)>;
    fn open_file(&self, id: Uuid, new_tab: bool);
    /// Open a file a link names, at the heading its `#fragment` names.
    fn open_link(&self, id: Uuid, heading: Option<String>, new_tab: bool);
    fn pop_open_files(&self) -> Vec<(Uuid, Option<String>, bool)>;
    /// Open a file with the selection over `byte_range` (e.g. a placeholder
    /// to type over).
    fn open_file_at_range(&self, id: Uuid, byte_range: std::ops::Range<usize>, new_tab: bool);
    fn pop_open_ranges(&self) -> Vec<(Uuid, std::ops::Range<usize>, bool)>;
    /// Follow a link from where it's written: open note `id` landing on
    /// `byte_range`, as a heading link lands.
    fn open_link_at(&self, id: Uuid, byte_range: std::ops::Range<usize>, new_tab: bool);
    fn pop_link_ats(&self) -> Vec<(Uuid, std::ops::Range<usize>, bool)>;
    /// Explain a link in a sheet, opening its file if the reader confirms.
    /// Sheets requested together show one after another.
    fn show_link_sheet(&self, sheet: LinkSheet);
    fn pop_link_sheets(&self) -> Vec<LinkSheet>;
    /// Create `names` under `parent` — folders, then a document last — and
    /// open the document.
    fn create_note(&self, parent: Uuid, names: Vec<String>);
    fn pop_create_notes(&self) -> Vec<(Uuid, Vec<String>)>;
    /// Open a note's diagram or formula, by its source, in the image viewer.
    fn open_picture(&self, dest: Destination);
    fn pop_open_picture(&self) -> Option<Destination>;
    /// A rendered copy; hosts put both flavors on the clipboard at once.
    fn set_copied_rendered(&self, copied: CopiedRendered);
    fn pop_copied_rendered(&self) -> Option<CopiedRendered>;
    /// A copied gif's own bytes, beside its first frame as a copied image;
    /// hosts whose clipboard takes gifs copy these instead.
    fn set_copied_gif(&self, gif: Vec<u8>);
    fn pop_copied_gif(&self) -> Option<Vec<u8>>;
}

#[derive(Clone, Debug, Default)]
pub struct CopiedRendered {
    pub plain: String,
    pub html: String,
}

/// A sheet about a link the reader tried to open: why it may open differently
/// for others, with an Open action, or why it can't open at all.
#[derive(Clone, Debug)]
pub struct LinkSheet {
    /// The file to open on confirmation, and whether in a new tab; None when
    /// the link can't open.
    pub open: Option<(Uuid, bool)>,
    /// The `#fragment` naming the heading to open at.
    pub heading: Option<String>,
    /// What the link reaches or names: a path, or the destination as written.
    pub shown: String,
    /// Why, then the fix on the next line when the reader can act on it.
    pub message: String,
}

impl ExtendedOutput for egui::Context {
    fn set_copied_rendered(&self, copied: CopiedRendered) {
        self.memory_mut(|m| m.data.insert_temp(Id::unique("copied_rendered"), copied));
    }

    fn pop_copied_rendered(&self) -> Option<CopiedRendered> {
        self.memory_mut(|m| m.data.remove_temp(Id::unique("copied_rendered")))
    }

    fn set_copied_gif(&self, gif: Vec<u8>) {
        self.memory_mut(|m| m.data.insert_temp(Id::unique("copied_gif"), gif));
    }

    fn pop_copied_gif(&self) -> Option<Vec<u8>> {
        self.memory_mut(|m| m.data.remove_temp(Id::unique("copied_gif")))
    }

    fn set_virtual_keyboard_shown(&self, enabled: bool) {
        self.memory_mut(|m| {
            m.data
                .insert_temp(Id::unique("virtual_keyboard_shown"), enabled);
        })
    }

    fn pop_virtual_keyboard_shown(&self) -> Option<bool> {
        self.memory_mut(|m| m.data.remove_temp(Id::unique("virtual_keyboard_shown")))
    }

    fn set_context_menu(&self, pos: egui::Pos2, target: ContextMenuTarget) {
        self.memory_mut(|m| {
            m.data
                .insert_temp(Id::unique("context_menu"), (pos, target));
        })
    }

    fn pop_context_menu(&self) -> Option<(egui::Pos2, ContextMenuTarget)> {
        self.memory_mut(|m| m.data.remove_temp(Id::unique("context_menu")))
    }

    fn open_file(&self, id: Uuid, new_tab: bool) {
        self.open_link(id, None, new_tab)
    }

    fn open_link(&self, id: Uuid, heading: Option<String>, new_tab: bool) {
        self.memory_mut(|m| {
            let mut files: Vec<(Uuid, Option<String>, bool)> = m
                .data
                .get_temp(Id::unique("open_files"))
                .unwrap_or_default();
            files.push((id, heading, new_tab));
            m.data.insert_temp(Id::unique("open_files"), files);
        })
    }

    fn open_picture(&self, dest: Destination) {
        self.memory_mut(|m| m.data.insert_temp(Id::unique("open_picture"), Some(dest)));
    }

    fn pop_open_picture(&self) -> Option<Destination> {
        self.memory_mut(|m| {
            m.data
                .remove_temp::<Option<Destination>>(Id::unique("open_picture"))
        })
        .flatten()
    }

    fn pop_open_files(&self) -> Vec<(Uuid, Option<String>, bool)> {
        self.memory_mut(|m| {
            m.data
                .remove_temp::<Vec<(Uuid, Option<String>, bool)>>(Id::unique("open_files"))
                .unwrap_or_default()
        })
    }

    fn open_file_at_range(&self, id: Uuid, byte_range: std::ops::Range<usize>, new_tab: bool) {
        self.memory_mut(|m| {
            let mut ranges: Vec<(Uuid, std::ops::Range<usize>, bool)> = m
                .data
                .get_temp(Id::unique("open_ranges"))
                .unwrap_or_default();
            ranges.push((id, byte_range, new_tab));
            m.data.insert_temp(Id::unique("open_ranges"), ranges);
        })
    }

    fn pop_open_ranges(&self) -> Vec<(Uuid, std::ops::Range<usize>, bool)> {
        self.memory_mut(|m| {
            m.data
                .remove_temp::<Vec<(Uuid, std::ops::Range<usize>, bool)>>(Id::unique("open_ranges"))
                .unwrap_or_default()
        })
    }

    fn open_link_at(&self, id: Uuid, byte_range: std::ops::Range<usize>, new_tab: bool) {
        self.memory_mut(|m| {
            let mut ats: Vec<(Uuid, std::ops::Range<usize>, bool)> = m
                .data
                .get_temp(Id::unique("open_link_ats"))
                .unwrap_or_default();
            ats.push((id, byte_range, new_tab));
            m.data.insert_temp(Id::unique("open_link_ats"), ats);
        })
    }

    fn pop_link_ats(&self) -> Vec<(Uuid, std::ops::Range<usize>, bool)> {
        self.memory_mut(|m| {
            m.data
                .remove_temp::<Vec<(Uuid, std::ops::Range<usize>, bool)>>(Id::unique(
                    "open_link_ats",
                ))
                .unwrap_or_default()
        })
    }

    fn show_link_sheet(&self, sheet: LinkSheet) {
        self.memory_mut(|m| {
            let mut sheets: Vec<LinkSheet> = m
                .data
                .get_temp(Id::unique("link_sheets"))
                .unwrap_or_default();
            sheets.push(sheet);
            m.data.insert_temp(Id::unique("link_sheets"), sheets);
        })
    }

    fn pop_link_sheets(&self) -> Vec<LinkSheet> {
        self.memory_mut(|m| {
            m.data
                .remove_temp::<Vec<LinkSheet>>(Id::unique("link_sheets"))
                .unwrap_or_default()
        })
    }

    fn create_note(&self, parent: Uuid, names: Vec<String>) {
        self.memory_mut(|m| {
            let mut notes: Vec<(Uuid, Vec<String>)> = m
                .data
                .get_temp(Id::unique("create_notes"))
                .unwrap_or_default();
            notes.push((parent, names));
            m.data.insert_temp(Id::unique("create_notes"), notes);
        })
    }

    fn pop_create_notes(&self) -> Vec<(Uuid, Vec<String>)> {
        self.memory_mut(|m| {
            m.data
                .remove_temp::<Vec<(Uuid, Vec<String>)>>(Id::unique("create_notes"))
                .unwrap_or_default()
        })
    }
}

pub trait ExtendedInput {
    fn push_event(&self, event: Event);
    fn push_markdown_event(&self, event: markdown_editor::Event);
    fn pop_events(&self) -> Vec<Event>;
    fn pop_events_where(&self, predicate: &mut dyn FnMut(&Event) -> bool) -> Vec<Event>;
    fn read_events(&self) -> Vec<Event>;
    fn has_events(&self) -> bool;
    fn drain(&self);
}

impl ExtendedInput for egui::Context {
    fn push_event(&self, event: Event) {
        self.memory_mut(|m| {
            let mut events: Vec<Event> = m
                .data
                .get_temp(Id::unique("custom_events"))
                .unwrap_or_default();
            events.push(event);
            m.data.insert_temp(Id::unique("custom_events"), events);
        })
    }

    fn push_markdown_event(&self, event: markdown_editor::Event) {
        self.push_event(Event::Markdown(event))
    }

    fn pop_events(&self) -> Vec<Event> {
        self.memory_mut(|m| {
            let events: Vec<Event> = m
                .data
                .get_temp(Id::unique("custom_events"))
                .unwrap_or_default();
            m.data
                .insert_temp(Id::unique("custom_events"), Vec::<Event>::new());
            events
        })
    }

    fn pop_events_where(&self, predicate: &mut dyn FnMut(&Event) -> bool) -> Vec<Event> {
        self.memory_mut(|m| {
            let all: Vec<Event> = m
                .data
                .get_temp(Id::unique("custom_events"))
                .unwrap_or_default();
            let mut matching = Vec::new();
            let mut rest = Vec::new();
            for event in all {
                if predicate(&event) {
                    matching.push(event);
                } else {
                    rest.push(event);
                }
            }
            m.data.insert_temp(Id::unique("custom_events"), rest);
            matching
        })
    }

    fn has_events(&self) -> bool {
        self.memory(|m| {
            m.data
                .get_temp::<Vec<Event>>(Id::unique("custom_events"))
                .is_some_and(|events| !events.is_empty())
        })
    }

    fn read_events(&self) -> Vec<Event> {
        self.memory_mut(|m| {
            let events: Vec<Event> = m
                .data
                .get_temp(Id::unique("custom_events"))
                .unwrap_or_default();
            events
        })
    }

    fn drain(&self) {
        self.memory_mut(|m| {
            m.data
                .insert_temp(Id::unique("custom_events"), Vec::<Event>::new());
        });
    }
}

pub const MAX_ATTACHMENT_SIZE_BYTES: usize = 25 * 1024 * 1024;

// todo: use background thread
// todo: refresh file tree view
pub fn import_image(
    core: &Lb, file_id: Uuid, name: Option<&str>, data: &[u8],
) -> Result<File, String> {
    let name = image_import_name(name, data);
    import_image_with_name(core, file_id, &name, data)
}

fn image_import_name(name: Option<&str>, data: &[u8]) -> String {
    let name = name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
            let human_readable_time = DateTime::from_timestamp(time.as_secs() as _, 0)
                .expect("invalid system time")
                .format("%Y-%m-%d_%H-%M-%S");
            let file_extension = image::guess_format(data)
                .unwrap_or(image::ImageFormat::Png /* shrug */)
                .extensions_str()
                .first()
                .unwrap_or(&"png");
            format!("pasted_image_{human_readable_time}.{file_extension}")
        });
    name
}

/// Import image bytes next to a document, using a unique name in its `imports` folder.
fn import_image_with_name(
    core: &Lb, target: Uuid, name: &str, data: &[u8],
) -> Result<File, String> {
    #[cfg(target_os = "android")]
    if data.len() > MAX_ATTACHMENT_SIZE_BYTES {
        return Err("Files larger than 25 MiB cannot be imported".to_owned());
    }
    let target_file = core.get_file_by_id(target).map_err(|e| e.to_string())?;
    let siblings = core
        .get_children(&target_file.parent)
        .map_err(|e| e.to_string())?;
    let imports = if let Some(folder) = siblings
        .iter()
        .find(|f| f.name == "imports" && f.is_folder())
    {
        folder.clone()
    } else {
        core.create_file("imports", &target_file.parent, FileType::Folder)
            .map_err(|e| e.to_string())?
    };
    let clean_name = name
        .chars()
        .map(|c| if c == '/' || c == '\\' || c.is_control() { '_' } else { c })
        .collect::<String>();
    let clean_name = clean_name.trim().trim_start_matches('.');
    let clean_name = if clean_name.is_empty() { "attachment" } else { clean_name };
    let clean_name = if !clean_name.contains('.') {
        let extension = image::guess_format(data)
            .ok()
            .and_then(|fmt| fmt.extensions_str().first().copied())
            .unwrap_or("png");
        format!("{clean_name}.{extension}")
    } else {
        clean_name.to_owned()
    };
    let children = core.get_children(&imports.id).map_err(|e| e.to_string())?;
    let existing: std::collections::HashSet<_> = children.iter().map(|f| f.name.as_str()).collect();
    let stem = std::path::Path::new(&clean_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment");
    let ext = std::path::Path::new(&clean_name)
        .extension()
        .and_then(|s| s.to_str());
    let chosen = (0..10000)
        .map(|i| {
            if i == 0 {
                clean_name.clone()
            } else if let Some(ext) = ext {
                format!("{stem} ({i}).{ext}")
            } else {
                format!("{stem} ({i})")
            }
        })
        .find(|candidate| !existing.contains(candidate.as_str()))
        .ok_or("Too many files with the same name")?;
    let file = core
        .create_file(&chosen, &imports.id, FileType::Document)
        .map_err(|e| e.to_string())?;
    if let Err(err) = core.write_document(file.id, data) {
        let _ = core.delete_file(&file.id);
        return Err(err.to_string());
    }
    Ok(file)
}

#[cfg(test)]
mod image_import_tests {
    use super::image_import_name;

    #[test]
    fn preserves_a_provided_image_name() {
        assert_eq!(image_import_name(Some(" photo.jpg "), &[]), "photo.jpg");
    }

    #[test]
    fn generates_a_timestamp_name_when_none_or_blank() {
        for name in [None, Some("   ")] {
            let generated = image_import_name(name, &[]);
            assert!(generated.starts_with("pasted_image_"));
            assert!(generated.ends_with(".png"));
        }
    }
}

/// Build a Markdown image link from the importing document to the new file.
pub fn imported_image_link(cache: &FileCache, target: Uuid, file: &File) -> Result<String, String> {
    let parent = cache
        .get_by_id(target)
        .ok_or("Import target is no longer available")?
        .parent;
    let relative = crate::file_cache::relative_path(&cache.path(parent), &cache.path(file.id));
    let encoded_path = relative
        .split('/')
        .map(|part| urlencoding::encode(part).into_owned())
        .collect::<Vec<_>>()
        .join("/");
    let label = file
        .name
        .replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]");
    Ok(format!("![{label}]({encoded_path})"))
}

#[cfg(test)]
mod nav_tests {
    use super::*;
    use crate::test_utils::byte_source::ByteSource;

    fn file(n: u8) -> Destination {
        let mut bytes = [0u8; 16];
        bytes[0] = n;
        Destination::File(Uuid::from_bytes(bytes))
    }

    #[test]
    fn session_navigate_pushes_history() {
        let a = file(1);
        let b = file(2);
        let mut session = Session::new(a.clone());
        session.navigate(b.clone());
        assert_eq!(session.place.dest, b);
        assert_eq!(session.back, vec![Place::new(a.clone())]);
        assert!(session.forward.is_empty());

        assert!(session.go_back());
        assert_eq!(session.place.dest, a);
        assert_eq!(session.forward, vec![Place::new(b.clone())]);

        assert!(session.go_forward());
        assert_eq!(session.place.dest, b);
    }

    #[test]
    fn session_navigate_same_dest_is_noop() {
        let a = file(1);
        let mut session = Session::new(a.clone());
        session.navigate(a.clone());
        assert!(session.back.is_empty());
        assert_eq!(session.place.dest, a);
    }

    #[test]
    fn replace_session_clears_history() {
        let a = file(1);
        let b = file(2);
        let mut session = Session::new(a);
        session.navigate(file(3));
        let id = session.id;
        session.replace(b.clone());
        assert_eq!(session.place.dest, b);
        assert_eq!(session.id, id);
        assert!(session.back.is_empty());
        assert!(session.forward.is_empty());
    }

    #[test]
    fn two_sessions_can_share_a_dest() {
        let dest = file(1);
        let a = Session::new(dest.clone());
        let b = Session::new(dest.clone());
        assert_ne!(a.id, b.id);
        assert_eq!(a.place.dest, b.place.dest);
    }

    #[test]
    fn tab_action_explicit_new_tab_always_creates() {
        assert_eq!(tab_action_for_open(true, true, true, false), TabAction::Create);
        assert_eq!(tab_action_for_open(false, true, false, false), TabAction::Create);
    }

    #[test]
    fn tab_action_desktop_activates_open_dest() {
        assert_eq!(tab_action_for_open(true, false, true, true), TabAction::Activate);
    }

    #[test]
    fn activate_prefers_current_session_of_same_dest() {
        let dest = file(1);
        let a = Session::new(dest.clone());
        let b = Session::new(dest.clone());
        let strip = vec![a.clone(), b.clone()];
        assert_eq!(index_of_dest_to_activate(&strip, Some(b.id), &[], &dest), Some(1));
    }

    #[test]
    fn activate_prefers_most_recently_activated_match() {
        let dest = file(1);
        let a = Session::new(dest.clone());
        let b = Session::new(dest.clone());
        let other = Session::new(file(2));
        let strip = vec![a.clone(), other.clone(), b.clone()];
        assert_eq!(
            index_of_dest_to_activate(&strip, Some(other.id), &[a.id, b.id], &dest),
            Some(2)
        );
    }

    #[test]
    fn tab_action_desktop_setting_creates() {
        assert_eq!(tab_action_for_open(false, false, true, true), TabAction::Create);
    }

    #[test]
    fn tab_action_desktop_setting_off_navigates() {
        assert_eq!(tab_action_for_open(false, false, true, false), TabAction::Navigate);
    }

    #[test]
    fn tab_action_mobile_setting_off_replaces_even_if_dest_open() {
        assert_eq!(tab_action_for_open(true, false, false, false), TabAction::Replace);
    }

    #[test]
    fn tab_action_mobile_setting_on_activates_or_creates() {
        assert_eq!(tab_action_for_open(true, false, false, true), TabAction::Activate);
        assert_eq!(tab_action_for_open(false, false, false, true), TabAction::Create);
    }

    #[test]
    fn replace_is_not_fresh_if_forward_remains() {
        let a = file(1);
        let b = file(2);
        let mut session = Session::new(a.clone());
        session.navigate(b.clone());
        assert!(session.go_back());
        assert_eq!(session.place.dest, a);
        assert!(!session.forward.is_empty());
        let id = session.id;
        session.replace(a.clone());
        assert_eq!(session.id, id);
        assert!(session.forward.is_empty());
        assert!(session.back.is_empty());
    }

    fn search(scope: &str) -> Destination {
        Destination::Search(SearchState { scope_path: scope.into(), ..Default::default() })
    }

    #[test]
    fn disposable_search_is_search_only_history() {
        let mut s = Session::new(search(""));
        assert!(session_is_disposable_search(&s));
        s.navigate(search("/notes"));
        assert!(session_is_disposable_search(&s));
        let mut from_file = Session::new(file(1));
        from_file.navigate(search(""));
        assert!(!session_is_disposable_search(&from_file));
    }

    #[test]
    fn places_from_urls() {
        let id = Uuid::from_u128(2);
        let heading = Some(Fragment::Heading("next-steps".into()));
        assert_eq!(
            Place::from_url(&format!("lb://{id}#next-steps")),
            Some(Place::at(Destination::File(id), heading))
        );
        assert_eq!(
            Place::from_url(&format!("https://app.lockbook.net/open/{id}#page=3")),
            Some(Place::at(Destination::File(id), Some(Fragment::Page(2))))
        );
        let state = SearchState {
            search_type: SearchType::Content,
            scope_path: "/my notes/".into(),
            query: "q3 plan".into(),
            ..Default::default()
        };
        assert_eq!(
            Place::from_url(
                "LB://Search?q=q3%20plan&type=content&scope=/my%20notes/&utm_source=mail"
            ),
            Some(Place::new(Destination::Search(state)))
        );
        assert_eq!(Place::from_url("lb://search"), Some(Place::new(search(""))));
        for bad in ["lb://search?type=fuzzy", "lb://search/plan", "lb://mindmap", "https://x.com"] {
            assert_eq!(Place::from_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn places_to_urls() {
        let id = Uuid::from_u128(2);
        let at = |fragment| Place::at(Destination::File(id), Some(fragment)).to_url();
        assert_eq!(Place::new(Destination::File(id)).to_url(), Some(format!("lb://{id}")));
        assert_eq!(
            at(Fragment::Heading("next-steps".into())),
            Some(format!("lb://{id}#next-steps"))
        );
        assert_eq!(at(Fragment::Page(2)), Some(format!("lb://{id}#page=3")));
        assert_eq!(at(Fragment::Entry(id)), Some(format!("lb://{id}#{id}")));
        assert_eq!(at(Fragment::Text(3..9)), Some(format!("lb://{id}")));
        for heading in ["page=2", "#x", "deadbeefdeadbeefdeadbeefdeadbeef"] {
            assert_eq!(at(Fragment::Heading(heading.into())), Some(format!("lb://{id}")));
        }
        let state = SearchState {
            search_type: SearchType::Content,
            scope_path: "/my notes/".into(),
            query: "q3 plan".into(),
            ..Default::default()
        };
        assert_eq!(
            Place::new(Destination::Search(state)).to_url().as_deref(),
            Some("lb://search?q=q3+plan&type=content&scope=%2Fmy+notes%2F")
        );
        assert_eq!(Place::new(search("")).to_url().as_deref(), Some("lb://search?type=path"));
        assert_eq!(Place::new(Destination::MindMap(id)).to_url(), None);

        let page = Place::at(Destination::File(id), Some(Fragment::Page(2)));
        let shared = page.to_url_with(|id| Some(format!("https://app.lockbook.net/open/{id}")));
        assert_eq!(shared, Some(format!("https://app.lockbook.net/open/{id}#page=3")));
        assert_eq!(Place::from_url(&shared.unwrap()), Some(page));
    }

    /// A place with a link: no text ranges, and headings as a link or the
    /// outline may hold them.
    fn gen_linked_place(src: &mut ByteSource) -> Place {
        fn id(src: &mut ByteSource) -> Uuid {
            Uuid::from_bytes(std::array::from_fn(|_| src.draw(256) as u8))
        }
        fn text(src: &mut ByteSource, chars: &[char], min: usize) -> String {
            let len = min + src.draw(40 - min);
            (0..len).map(|_| chars[src.draw(chars.len())]).collect()
        }
        const HEADING: &[char] =
            &['a', 'f', '0', '9', '-', '_', ' ', '#', '=', '?', 'p', 'g', 'e', 'é', '日'];
        const ANY: &[char] =
            &['a', 'Z', '1', ' ', '/', '&', '=', '#', '%', '+', '?', ';', 'é', '日', '\0'];
        if src.draw(3) == 0 {
            let fragment = match src.draw(5) {
                0 => None,
                1 => Some(Fragment::Heading(text(src, HEADING, 1))),
                2 => Some(Fragment::Page(src.draw(256) * 256 + src.draw(256))),
                3 => Some(Fragment::Entry(id(src))),
                _ => {
                    let msg_id = if src.draw(2) == 0 {
                        id(src).to_string()
                    } else {
                        (1 + src.draw(99)).to_string()
                    };
                    let text_fragment = (src.draw(2) == 1).then(|| TextFragmentSpec {
                        prefix: (src.draw(2) == 1).then(|| text(src, ANY, 1)),
                        text_start: text(src, ANY, 1),
                        text_end: (src.draw(2) == 1).then(|| text(src, ANY, 1)),
                        suffix: (src.draw(2) == 1).then(|| text(src, ANY, 1)),
                    });
                    Some(Fragment::Message { id: msg_id, quote: None, text_fragment })
                }
            };
            return Place::at(Destination::File(id(src)), fragment);
        }
        if src.draw(2) == 0 {
            let from = (src.draw(2) == 1).then(|| src.draw(1000) as u64);
            let to = (src.draw(2) == 1).then(|| src.draw(1000) as u64);
            return Place::new(Destination::FileHistory { id: id(src), from, to });
        }
        let search_type = [SearchType::Path, SearchType::Content][src.draw(2)];
        let browse = [
            crate::search::BrowseMode::Folder,
            crate::search::BrowseMode::FolderActivity,
            crate::search::BrowseMode::Recents,
            crate::search::BrowseMode::Shared,
            crate::search::BrowseMode::Archive,
        ][src.draw(5)];
        let query = text(src, ANY, 0);
        let scope_path = text(src, ANY, 0);
        Place::new(Destination::Search(SearchState { search_type, scope_path, query, browse }))
    }

    #[test]
    fn archive_browse_url_round_trip() {
        let expected = Place::new(Destination::Search(SearchState {
            browse: crate::search::BrowseMode::Archive,
            ..Default::default()
        }));
        assert_eq!(Place::from_url("lb://search?browse=archive"), Some(expected.clone()));
        assert_eq!(Place::from_url("lb://search?view=archive"), Some(expected.clone()));
        let url = expected.to_url().expect("archive url");
        assert_eq!(Place::from_url(&url), Some(expected));

        let scoped = Place::new(Destination::Search(SearchState {
            browse: crate::search::BrowseMode::Archive,
            scope_path: "/Projects/Q3 Migration".into(),
            ..Default::default()
        }));
        let scoped_url = scoped.to_url().expect("scoped archive url");
        assert_eq!(Place::from_url(&scoped_url), Some(scoped));
    }

    #[test]
    fn place_url_round_trip() {
        crate::test_utils::prop::run(
            1000,
            64,
            |b| {
                let place = gen_linked_place(&mut ByteSource::new(b));
                let url = place
                    .to_url()
                    .ok_or_else(|| format!("{place:?} has no url"))?;
                let dropped = Place::new(place.dest.clone());
                let heading = matches!(place.fragment, Some(Fragment::Heading(_)));
                match Place::from_url(&url) {
                    Some(read) if read == place || (heading && read == dropped) => Ok(()),
                    read => Err(format!("{url} read back as {read:?}")),
                }
            },
            |b| format!("{:?}", gen_linked_place(&mut ByteSource::new(b))),
        );
    }

    #[test]
    fn dest_kind_codes_are_stable() {
        assert_eq!(file(1).kind_code(), 0);
        assert_eq!(search("").kind_code(), 1);
        assert_eq!(Destination::MindMap(Uuid::nil()).kind_code(), 2);
        assert_eq!(Destination::SpaceInspector(Uuid::nil()).kind_code(), 3);
        assert_eq!(
            Destination::FileHistory { id: Uuid::nil(), from: None, to: None }.kind_code(),
            6
        );
    }

    #[test]
    fn file_history_and_folder_activity_urls_round_trip() {
        let id = Uuid::from_u128(42);
        let latest = Place::new(Destination::FileHistory { id, from: None, to: None });
        assert_eq!(latest.to_url(), Some(format!("lb://{id}?history=latest")));
        assert_eq!(Place::from_url(&format!("lb://{id}?history=latest")), Some(latest));

        let snap = Place::new(Destination::FileHistory { id, from: None, to: Some(14) });
        assert_eq!(snap.to_url(), Some(format!("lb://{id}?history=14")));
        assert_eq!(Place::from_url(&format!("lb://{id}?history=14")), Some(snap.clone()));

        let range = Place::new(Destination::FileHistory { id, from: Some(10), to: Some(14) });
        assert_eq!(range.to_url(), Some(format!("lb://{id}?history=10..14")));
        assert_eq!(Place::from_url(&format!("lb://{id}?history=10..14")), Some(range.clone()));

        let open_end = Place::new(Destination::FileHistory { id, from: Some(10), to: None });
        assert_eq!(open_end.to_url(), Some(format!("lb://{id}?history=10..latest")));
        assert_eq!(Place::from_url(&format!("lb://{id}?history=10..latest")), Some(open_end));

        // External https link round-trips too.
        let ext = range.to_url_with(|u| Some(format!("https://app.lockbook.net/open/{u}")));
        assert_eq!(ext, Some(format!("https://app.lockbook.net/open/{id}?history=10..14")));
        assert_eq!(Place::from_url(&ext.unwrap()), Some(range.clone()));

        // Malformed history query is rejected cleanly.
        assert_eq!(Place::from_url(&format!("lb://{id}?history=abc")), None);
        assert_eq!(Place::from_url(&format!("lb://{id}?history=10..abc")), None);

        // Backing file & id match the document.
        assert_eq!(snap.dest.id(), id);
        assert_eq!(snap.dest.backing_file(), Some(id));

        // FolderActivity browse mode round-trips via `view=activity` and also accepts `browse=activity`.
        let act = Place::new(Destination::Search(SearchState {
            search_type: SearchType::Path,
            scope_path: "/Engineering".into(),
            query: String::new(),
            browse: crate::search::BrowseMode::FolderActivity,
        }));
        let act_url = act.to_url().unwrap();
        assert!(act_url.contains("view=activity"), "{act_url}");
        assert_eq!(Place::from_url(&act_url), Some(act.clone()));
        assert_eq!(Place::from_url("lb://search?browse=activity&scope=/Engineering"), Some(act));
    }

    #[test]
    fn persisted_session_roundtrip() {
        let mut session = Session::new(file(1));
        session.navigate(file(2));
        session.navigate(file(3));
        let json = serde_json::to_string(&session).unwrap();
        let restored: Session = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.place.dest, session.place.dest);
        assert_eq!(restored.back, session.back);
        assert_eq!(restored.forward, session.forward);
        assert!(!restored.id.is_nil());
        assert_ne!(restored.id, session.id);
    }

    /// A jump within a note is history, and only places are written down:
    /// older builds read plain destinations.
    #[test]
    fn fragment_history_and_persistence() {
        let a = file(1);
        let heading = |s: &str| Some(Fragment::Heading(s.into()));
        let mut session = Session::new(a.clone());
        session.navigate_to(Place::at(a.clone(), heading("x")), heading("here"));
        session.navigate_to(Place::at(a.clone(), Some(Fragment::Text(3..5))), None);
        assert_eq!(session.back.len(), 2);
        assert_eq!(session.back[0].fragment, heading("here"));

        let json = serde_json::to_value(&session).unwrap();
        assert_eq!(json["back"], serde_json::to_value(vec![&a, &a]).unwrap());
        let restored: Session = serde_json::from_value(json).unwrap();
        assert_eq!(restored.place.fragment, None);
        assert_eq!(restored.back, session.back);

        assert!(session.go_back());
        assert_eq!(session.place.fragment, heading("x"));
        assert_eq!(session.forward[0].fragment, Some(Fragment::Text(3..5)));
    }

    #[test]
    fn persisted_legacy_dest_list_still_loads() {
        let dest = file(4);
        let json = serde_json::to_string(&vec![dest.clone()]).unwrap();
        let dests: Vec<Destination> = serde_json::from_str(&json).unwrap();
        let sessions: Vec<Session> = dests.into_iter().map(Session::new).collect();
        assert_eq!(sessions[0].place.dest, dest);
        assert!(sessions[0].back.is_empty());
    }

    #[test]
    fn text_fragment_url_round_trip_with_special_chars() {
        let id = Uuid::from_u128(99);
        let cases = vec![
            Fragment::TextFragment {
                prefix: None,
                text_start: "server-ordered sequence numbers".into(),
                text_end: None,
                suffix: None,
            },
            Fragment::TextFragment {
                prefix: Some("edits via ".into()),
                text_start: "server-ordered, high-throughput & safe".into(),
                text_end: Some("wall clocks.".into()),
                suffix: Some(" — end".into()),
            },
            Fragment::TextFragment {
                prefix: Some("a-b,c&d ".into()),
                text_start: "100% café 日本語".into(),
                text_end: None,
                suffix: Some("-tail,end&more".into()),
            },
        ];

        for frag in cases {
            assert!(frag.persists());
            let place = Place::at(Destination::File(id), Some(frag.clone()));
            let url = place.to_url().expect("text fragment url");
            assert!(url.contains("#:~:text="), "{url}");
            assert_eq!(Place::from_url(&url), Some(place.clone()));

            let ext = place
                .to_url_with(|u| Some(format!("https://app.lockbook.net/open/{u}")))
                .expect("external text fragment url");
            assert_eq!(Place::from_url(&ext), Some(place));
        }

        // Empty or malformed directives are rejected cleanly.
        assert_eq!(Fragment::from_url(":~:text="), None);
        assert_eq!(Fragment::from_url(":~:text=a,b,c"), None);
    }

    #[test]
    fn build_and_resolve_text_fragment_unique_duplicate_and_stale() {
        let doc = "Sync Protocol\n\nClients push encrypted deltas and resolve concurrent edits via server-ordered sequence numbers rather than local device wall clocks.\n\nConflict Resolution\n\nWhen two devices diverge offline, server-ordered sequence numbers keep tombstones ordered deterministically.";

        // 1. Unique phrase: no prefix/suffix needed.
        let unique = "local device wall clocks";
        let unique_start = doc.find(unique).unwrap();
        let unique_range = unique_start..(unique_start + unique.len());
        let frag = build_text_fragment(doc, unique_range.clone());
        match &frag {
            Fragment::TextFragment { prefix, text_start, text_end, suffix } => {
                assert_eq!(prefix, &None);
                assert_eq!(text_start, unique);
                assert_eq!(text_end, &None);
                assert_eq!(suffix, &None);
                assert_eq!(
                    resolve_text_fragment(
                        doc,
                        prefix.as_deref(),
                        text_start,
                        text_end.as_deref(),
                        suffix.as_deref(),
                    ),
                    Some(unique_range)
                );
            }
            other => panic!("expected TextFragment, got {other:?}"),
        }

        // 2. Duplicate phrase: captures minimal disambiguating context for each occurrence.
        let dup = "server-ordered sequence numbers";
        let first_start = doc.find(dup).unwrap();
        let first_range = first_start..(first_start + dup.len());
        let second_start = doc[first_range.end..].find(dup).unwrap() + first_range.end;
        let second_range = second_start..(second_start + dup.len());

        let frag_first = build_text_fragment(doc, first_range.clone());
        let frag_second = build_text_fragment(doc, second_range.clone());
        assert_ne!(frag_first, frag_second);

        if let Fragment::TextFragment { prefix, text_start, text_end, suffix } = &frag_first {
            assert!(prefix.is_some() || suffix.is_some());
            assert_eq!(
                resolve_text_fragment(
                    doc,
                    prefix.as_deref(),
                    text_start,
                    text_end.as_deref(),
                    suffix.as_deref(),
                ),
                Some(first_range.clone())
            );
        }
        if let Fragment::TextFragment { prefix, text_start, text_end, suffix } = &frag_second {
            assert!(prefix.is_some() || suffix.is_some());
            assert_eq!(
                resolve_text_fragment(
                    doc,
                    prefix.as_deref(),
                    text_start,
                    text_end.as_deref(),
                    suffix.as_deref(),
                ),
                Some(second_range.clone())
            );
        }

        // 3. Unique phrase survives slight surrounding context edits.
        let slightly_edited = "Completely new intro before local device wall clocks and new outro.";
        let expected_start = slightly_edited.find(unique).unwrap();
        assert_eq!(
            resolve_text_fragment(
                slightly_edited,
                Some("rather than "),
                unique,
                None,
                Some("."),
            ),
            Some(expected_start..(expected_start + unique.len()))
        );

        // 4. Stale / edited-away / deleted text returns None.
        let edited_away = doc.replace("local device wall clocks", "monotonic Lamport clocks");
        assert_eq!(
            resolve_text_fragment(&edited_away, Some("rather than "), unique, None, Some(".")),
            None
        );
    }

    #[test]
    fn message_fragment_url_round_trip_history_and_persistence() {
        let thread_id = Uuid::from_u128(77);
        let turn_id = Uuid::from_u128(0xdead_beef_cafe);

        // 1. `#msg=<turn_uuid>` round-trips cleanly across lb:// and https://app.lockbook.net/open/ URLs.
        let by_uuid = Place::at(
            Destination::File(thread_id),
            Some(Fragment::Message { id: turn_id.to_string(), quote: None, text_fragment: None }),
        );
        let lb_url = by_uuid.to_url().expect("lb msg url");
        assert_eq!(lb_url, format!("lb://{thread_id}#msg={turn_id}"));
        assert_eq!(Place::from_url(&lb_url), Some(by_uuid.clone()));

        let ext_url = by_uuid
            .to_url_with(|id| Some(format!("https://app.lockbook.net/open/{id}")))
            .expect("ext msg url");
        assert_eq!(ext_url, format!("https://app.lockbook.net/open/{thread_id}#msg={turn_id}"));
        assert_eq!(Place::from_url(&ext_url), Some(by_uuid.clone()));

        // 2. Compact `#msg=4` and single-term `:~:text=<encoded>` round-trip cleanly.
        let compact = Place::at(
            Destination::File(thread_id),
            Some(Fragment::Message { id: "4".into(), quote: None, text_fragment: None }),
        );
        assert_eq!(compact.to_url(), Some(format!("lb://{thread_id}#msg=4")));
        assert_eq!(Place::from_url(&format!("lb://{thread_id}#msg=4")), Some(compact.clone()));

        let single_term = Place::at(
            Destination::File(thread_id),
            Some(Fragment::Message {
                id: turn_id.to_string(),
                quote: None,
                text_fragment: Some(TextFragmentSpec {
                    prefix: None,
                    text_start: "server epoch watermark, 100% safe & clean".into(),
                    text_end: None,
                    suffix: None,
                }),
            }),
        );
        let quoted_url = single_term.to_url().expect("quoted msg url");
        assert!(quoted_url.contains(&format!("#msg={turn_id}:~:text=")), "{quoted_url}");
        assert_eq!(Place::from_url(&quoted_url), Some(single_term.clone()));

        // 3. Full W3C Text-Fragment (`prefix-,start,end,-suffix`) with disambiguation on `#msg=`.
        let reply = "First pass used wall clocks. Second pass replaced wall clocks with server order.";
        let target = "wall clocks";
        let first_idx = reply.find(target).unwrap();
        let second_idx = reply[first_idx + target.len()..].find(target).unwrap()
            + first_idx
            + target.len();
        let first_range = first_idx..(first_idx + target.len());
        let second_range = second_idx..(second_idx + target.len());

        let first_spec = TextFragmentSpec::from_doc_range(reply, first_range.clone()).unwrap();
        let second_spec = TextFragmentSpec::from_doc_range(reply, second_range.clone()).unwrap();
        assert_ne!(first_spec, second_spec);
        assert!(first_spec.prefix.is_some() || first_spec.suffix.is_some());
        assert!(second_spec.prefix.is_some() || second_spec.suffix.is_some());

        for (spec, expected_range) in [(first_spec, first_range), (second_spec, second_range)] {
            let place = Place::at(
                Destination::File(thread_id),
                Some(Fragment::Message {
                    id: turn_id.to_string(),
                    quote: None,
                    text_fragment: Some(spec.clone()),
                }),
            );
            let url = place.to_url().expect("disambiguated msg text-fragment url");
            assert!(url.starts_with(&format!("lb://{thread_id}#msg={turn_id}:~:text=")));
            let parsed = Place::from_url(&url).expect("parse msg text-fragment url");
            assert_eq!(parsed, place);
            let resolved = parsed
                .fragment
                .as_ref()
                .and_then(Fragment::message_text_fragment)
                .and_then(|s| s.resolve(reply));
            assert_eq!(resolved, Some(expected_range));
        }

        // 4. Full 4-part W3C directive with reserved characters round-trips cleanly.
        let full_spec = TextFragmentSpec {
            prefix: Some("a-b,c&d ".into()),
            text_start: "100% café".into(),
            text_end: Some("日本語!".into()),
            suffix: Some("-tail,end&more".into()),
        };
        let full_place = Place::at(
            Destination::File(thread_id),
            Some(Fragment::Message {
                id: turn_id.to_string(),
                quote: None,
                text_fragment: Some(full_spec),
            }),
        );
        let full_url = full_place.to_url().expect("full msg text-fragment url");
        assert_eq!(Place::from_url(&full_url), Some(full_place));

        // 5. Legacy serialized `Fragment::Message { id, quote }` still deserializes and resolves.
        let legacy_json = format!(r#"{{"Message":{{"id":"{turn_id}","quote":"server order"}}}}"#);
        let legacy_frag: Fragment =
            serde_json::from_str(&legacy_json).expect("legacy Message json");
        let legacy_spec = legacy_frag
            .message_text_fragment()
            .expect("legacy quote converts to spec");
        assert_eq!(legacy_spec.text_start, "server order");
        assert!(legacy_spec.resolve(reply).is_some());

        // Malformed empty `#msg=` or empty quote directive returns None.
        assert_eq!(Fragment::from_url("msg="), None);
        assert_eq!(Fragment::from_url("msg=   "), None);
        assert_eq!(Fragment::from_url("msg=:~:text=abc"), None);
        assert_eq!(Fragment::from_url("msg=4:~:text="), None);
        assert_eq!(Fragment::from_url("msg=4:~:text=a,b,c"), None);

        // A heading literally named `"msg=4"` must not round-trip as a Heading.
        let fake_heading =
            Place::at(Destination::File(thread_id), Some(Fragment::Heading("msg=4".into())));
        assert_eq!(fake_heading.to_url(), Some(format!("lb://{thread_id}")));

        // 3. Session Back/Forward history and JSON persistence preserve `Fragment::Message`.
        let mut session = Session::new(Destination::File(thread_id));
        session.navigate_to(by_uuid.clone(), None);
        session.navigate_to(compact.clone(), None);
        assert_eq!(session.place, compact);
        assert_eq!(session.back.len(), 2);
        assert_eq!(session.back[1], by_uuid);

        let persisted = serde_json::to_string(&session).expect("serialize session");
        let restored: Session = serde_json::from_str(&persisted).expect("deserialize session");
        assert_eq!(restored.place, compact);
        assert_eq!(restored.back, session.back);

        assert!(session.go_back());
        assert_eq!(session.place, by_uuid);
        assert!(session.go_forward());
        assert_eq!(session.place, compact);
    }
}
