//! Unified local-file link resolution for threads and notes:
//!
//! 1. **Vault recovery**: `file://` URLs that point to a Lockbook document (e.g.
//!    `file:///lockbook/threads/%F0%9F%93%88GTM/threads-GTM.md`) are percent-decoded and
//!    recovered into `ResolvedLink::File(uuid)` on every device.
//! 2. **Artifact table lookup**: local paths captured by a thread's `Body::Artifact` lines
//!    resolve to `ResolvedLink::File(file_id)` on every device (turn-scoped first, then latest).
//! 3. **Unified `LocalRef` parsing**: parses `file://`, host absolute paths, and `cwd`-relative
//!    repo paths (with `#L10`, `#L10-20`, `#L10-L20`, `:10`, `:10-20`, `:10:5` line anchors)
//!    into `ResolvedLink::LocalFile(LocalFileTarget)` so local files never render as red broken
//!    vault errors and never choke OS `open`.
//! 4. **Clean OS handoff + calm fallback**: on the host desktop, opens existing files/dirs off
//!    the UI thread (with deleted-worktree re-basing and line-aware editor dispatch); on remote
//!    devices, mobile, or missing host files, opens a calm sheet with Copy path and optional
//!    Open on GitHub.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use lb_rs::Uuid;
use lb_rs::model::thread::{Body, Buffer, Checkout};
use urlencoding::decode;

use crate::file_cache::{FileCache, FilesExt, Reach, ResolvedLink, split_fragment, web_link};
use crate::resolvers::link::{FileCacheLinkResolver, LinkResolver, LinkState};

/// A 1-based line or inclusive line range attached to a local file link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LineRange {
    pub start: usize,
    pub end: Option<usize>,
}

impl LineRange {
    pub fn new(start: usize, end: Option<usize>) -> Option<Self> {
        if start == 0 {
            return None;
        }
        start.checked_add(1)?;
        let end = match end {
            Some(e) if e < start => return None,
            Some(e) => {
                e.checked_add(1)?;
                if e == start { None } else { Some(e) }
            }
            None => None,
        };
        Some(Self { start, end })
    }

    /// Format as `10` or `10-20` for display and clipboard paths.
    pub fn format_colon(self) -> String {
        match self.end {
            Some(end) if end != self.start => format!("{}-{end}", self.start),
            _ => self.start.to_string(),
        }
    }

    /// Format as `#L10` or `#L10-L20` for GitHub blob URLs.
    pub fn format_github_fragment(self) -> String {
        match self.end {
            Some(end) if end != self.start => format!("#L{}-L{end}", self.start),
            _ => format!("#L{}", self.start),
        }
    }

    /// Converts to a 1-based half-open range suitable for [`crate::tab::Fragment::Lines`].
    pub fn to_line_range(self) -> std::ops::Range<usize> {
        let end_inclusive = self.end.unwrap_or(self.start);
        self.start..end_inclusive.saturating_add(1)
    }
}

/// A resolved host-filesystem link target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFileTarget {
    /// Human-readable path (repo-relative when inside the checkout, else full host path).
    pub display_path: String,
    /// Full path on the host filesystem (with `#L` / `:line` stripped).
    pub host_path: String,
    /// Path relative to the repo/checkout root, if inside one.
    pub rel_path: Option<String>,
    /// Optional line or line range.
    pub line_range: Option<LineRange>,
    /// Whether this device is the thread's host desktop.
    pub is_host_here: bool,
    /// Host device name (e.g. `"travis-mac"`), when known.
    pub host_device: Option<String>,
    /// Synthesized GitHub URL when `remote_url`, `full_commit`, `!dirty`, and `rel_path` exist.
    pub github_url: Option<String>,
    /// Active repo root on the host, used to re-base deleted worktree paths.
    pub repo_root: Option<String>,
    /// True when the link explicitly names a directory (trailing `/`).
    pub is_dir: bool,
    /// True when the link must prompt the user via [`LocalFileSheet`] before opening
    /// (for example, `file://` links from standalone/shared notes).
    pub require_confirmation: bool,
}

impl LocalFileTarget {
    /// Display path with `:line` / `:start-end` appended when present.
    pub fn display_with_lines(&self) -> String {
        match self.line_range {
            Some(lr) => format!("{}:{}", self.display_path, lr.format_colon()),
            None => self.display_path.clone(),
        }
    }

    /// True when opening this target externally must ask for explicit user confirmation
    /// via [`LocalFileSheet`] rather than auto-handing off to the OS opener.
    pub fn requires_confirmation(&self) -> bool {
        self.require_confirmation || is_executable_local_path(Path::new(&self.host_path))
    }
}

/// True when `path` has an executable, installer, or script extension that must never be
/// auto-launched via the OS file opener without explicit user confirmation.
pub fn is_executable_local_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    const EXECUTABLE_EXTS: &[&str] = &[
        "app", "exe", "bat", "cmd", "command", "vbs", "msi", "pkg", "dmg", "desktop", "jar",
        "scr", "sh", "ps1",
    ];
    let lower = ext.to_ascii_lowercase();
    EXECUTABLE_EXTS.contains(&lower.as_str())
}

/// A calm modal sheet shown when a local-file link can't open directly (non-host, mobile, or
/// deleted from disk) or requires explicit user confirmation before opening.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalFileSheet {
    pub target: LocalFileTarget,
    pub missing_on_host: bool,
}

/// A queued click on a `ResolvedLink::LocalFile`, preserving whether the user asked for a new tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingLocalFileOpen {
    pub target: LocalFileTarget,
    pub new_tab: bool,
}

/// An on-disk local file resolved off the UI thread and ready to open in a Lockbook tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedLocalFileOpen {
    pub path: PathBuf,
    pub line_range: Option<LineRange>,
    pub new_tab: bool,
}

const PENDING_SHEETS_KEY: &str = "pending_local_file_sheets";
const ACTIVE_SHEETS_KEY: &str = "active_local_file_sheets";
const PENDING_OPEN_LOCAL_KEY: &str = "pending_open_local_files";
const RESOLVED_OPEN_LOCAL_KEY: &str = "resolved_open_local_files";

/// Enqueue a local-file open request for `Workspace::show_open_tab` to route
/// (in-app Lockbook tab when enabled and supported, else OS handoff / calm sheet).
pub fn push_open_local_file(ctx: &egui::Context, target: LocalFileTarget) {
    push_open_local_file_in_tab(ctx, target, false);
}

/// Enqueue a local-file open request preserving `new_tab`.
pub fn push_open_local_file_in_tab(ctx: &egui::Context, target: LocalFileTarget, new_tab: bool) {
    ctx.memory_mut(|m| {
        let mut reqs: Vec<PendingLocalFileOpen> = m
            .data
            .get_temp(egui::Id::unique(PENDING_OPEN_LOCAL_KEY))
            .unwrap_or_default();
        reqs.push(PendingLocalFileOpen { target, new_tab });
        m.data
            .insert_temp(egui::Id::unique(PENDING_OPEN_LOCAL_KEY), reqs);
    });
    ctx.request_repaint();
}

/// Drain newly requested local-file opens for the workspace.
pub(crate) fn pop_pending_open_local_files(ctx: &egui::Context) -> Vec<PendingLocalFileOpen> {
    ctx.memory_mut(|m| {
        m.data
            .remove_temp::<Vec<PendingLocalFileOpen>>(egui::Id::unique(PENDING_OPEN_LOCAL_KEY))
            .unwrap_or_default()
    })
}

/// Enqueue a resolved host path (computed off the UI thread) to open in-app in `Workspace`.
pub(crate) fn push_resolved_local_file_open(ctx: &egui::Context, open: ResolvedLocalFileOpen) {
    ctx.memory_mut(|m| {
        let mut reqs: Vec<ResolvedLocalFileOpen> = m
            .data
            .get_temp(egui::Id::unique(RESOLVED_OPEN_LOCAL_KEY))
            .unwrap_or_default();
        reqs.push(open);
        m.data
            .insert_temp(egui::Id::unique(RESOLVED_OPEN_LOCAL_KEY), reqs);
    });
    ctx.request_repaint();
}

/// Drain resolved local-file paths ready to open in-app.
pub(crate) fn pop_resolved_local_file_opens(ctx: &egui::Context) -> Vec<ResolvedLocalFileOpen> {
    ctx.memory_mut(|m| {
        m.data
            .remove_temp::<Vec<ResolvedLocalFileOpen>>(egui::Id::unique(RESOLVED_OPEN_LOCAL_KEY))
            .unwrap_or_default()
    })
}

/// Enqueue a local-file sheet to be picked up by `Workspace::show_open_tab`.
pub fn push_local_file_sheet(ctx: &egui::Context, sheet: LocalFileSheet) {
    ctx.memory_mut(|m| {
        let mut sheets: Vec<LocalFileSheet> = m
            .data
            .get_temp(egui::Id::unique(PENDING_SHEETS_KEY))
            .unwrap_or_default();
        sheets.push(sheet);
        m.data
            .insert_temp(egui::Id::unique(PENDING_SHEETS_KEY), sheets);
    });
    ctx.request_repaint();
}

/// Drain newly requested local-file sheets for the workspace.
pub(crate) fn pop_pending_local_file_sheets(ctx: &egui::Context) -> Vec<LocalFileSheet> {
    ctx.memory_mut(|m| {
        m.data
            .remove_temp::<Vec<LocalFileSheet>>(egui::Id::unique(PENDING_SHEETS_KEY))
            .unwrap_or_default()
    })
}

pub(crate) fn enqueue_active_local_file_sheets(
    ctx: &egui::Context, sheets: Vec<LocalFileSheet>,
) {
    if sheets.is_empty() {
        return;
    }
    ctx.memory_mut(|m| {
        let mut queue: VecDeque<LocalFileSheet> = m
            .data
            .get_temp(egui::Id::unique(ACTIVE_SHEETS_KEY))
            .unwrap_or_default();
        queue.extend(sheets);
        m.data
            .insert_temp(egui::Id::unique(ACTIVE_SHEETS_KEY), queue);
    });
}

pub(crate) fn front_local_file_sheet(ctx: &egui::Context) -> Option<LocalFileSheet> {
    ctx.memory(|m| {
        m.data
            .get_temp::<VecDeque<LocalFileSheet>>(egui::Id::unique(ACTIVE_SHEETS_KEY))
            .and_then(|q| q.front().cloned())
    })
}

pub(crate) fn has_local_file_sheet(ctx: &egui::Context) -> bool {
    ctx.memory(|m| {
        m.data
            .get_temp::<VecDeque<LocalFileSheet>>(egui::Id::unique(ACTIVE_SHEETS_KEY))
            .is_some_and(|q| !q.is_empty())
    })
}

pub(crate) fn pop_front_local_file_sheet(ctx: &egui::Context) {
    ctx.memory_mut(|m| {
        if let Some(mut queue) = m
            .data
            .get_temp::<VecDeque<LocalFileSheet>>(egui::Id::unique(ACTIVE_SHEETS_KEY))
        {
            queue.pop_front();
            if queue.is_empty() {
                m.data
                    .remove_temp::<VecDeque<LocalFileSheet>>(egui::Id::unique(ACTIVE_SHEETS_KEY));
            } else {
                m.data
                    .insert_temp(egui::Id::unique(ACTIVE_SHEETS_KEY), queue);
            }
        }
    });
}

pub(crate) fn clear_local_file_sheets(ctx: &egui::Context) {
    ctx.memory_mut(|m| {
        m.data
            .remove_temp::<VecDeque<LocalFileSheet>>(egui::Id::unique(ACTIVE_SHEETS_KEY));
    });
}

/// An artifact binding captured from a thread's `Body::Artifact` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactBinding {
    pub path: String,
    pub rel_path: Option<String>,
    pub file_id: Uuid,
    pub turn: Option<Uuid>,
    pub sha256: Option<String>,
    pub version: Option<u64>,
}

/// Context extracted from a thread document for resolving local links, artifacts, and GitHub
/// fallback URLs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThreadLinkContext {
    /// Working directory of the thread's coding harness session (None for Lockbook-native chat).
    pub cwd: Option<String>,
    /// Host device name from the session line.
    pub host_device: Option<String>,
    /// Whether this device is the session's host desktop.
    pub is_host_here: bool,
    /// Checkout metadata for the scoped turn (or latest turn in the thread).
    pub checkout: Option<Checkout>,
    /// Active repo root on the host (from latest checkout), used for deleted-worktree re-basing.
    pub repo_root: Option<String>,
    /// Turn id for turn-scoped `Body::Artifact` and checkout lookup.
    pub turn: Option<Uuid>,
    /// Active `Body::Artifact` bindings in line order.
    pub artifacts: Vec<ArtifactBinding>,
}

const IS_DESKTOP_PLATFORM: bool =
    cfg!(not(any(target_family = "wasm", target_os = "ios", target_os = "android")));

impl ThreadLinkContext {
    /// Builds link context from a thread `Buffer`, current account `me`, current `device`, and
    /// optional `turn` id.
    pub fn from_buffer(buffer: &Buffer, me: &str, device: &str, turn: Option<Uuid>) -> Self {
        let session = buffer.latest_session();
        let coding_session = session
            .as_ref()
            .filter(|s| s.harness != "lockbook" && is_valid_host_cwd(s.cwd));

        let cwd = coding_session.map(|s| normalize_host_path(s.cwd));
        let host_device = coding_session
            .or(session.as_ref())
            .filter(|s| !s.device.is_empty())
            .map(|s| s.device.to_string());
        let is_host_here = IS_DESKTOP_PLATFORM
            && coding_session.is_some_and(|s| s.by == me && s.device == device);

        let turns = buffer.turns();
        let active_turns: HashSet<Uuid> = turns.iter().map(|t| t.id).collect();

        let repo_root = turns
            .iter()
            .rev()
            .find_map(|t| t.checkout.and_then(|c| c.repo_root.as_deref()))
            .filter(|r| is_valid_host_cwd(r))
            .map(normalize_host_path);

        let checkout = match turn {
            Some(target_turn) => {
                // Prefer this turn's checkout, else the latest checkout at or before this turn,
                // else the latest checkout anywhere in the thread.
                let pos = turns.iter().position(|t| t.id == target_turn);
                let up_to = match pos {
                    Some(idx) => turns[..=idx]
                        .iter()
                        .rev()
                        .find_map(|t| t.checkout.cloned()),
                    None => None,
                };
                up_to.or_else(|| turns.iter().rev().find_map(|t| t.checkout.cloned()))
            }
            None => turns.iter().rev().find_map(|t| t.checkout.cloned()),
        };

        let artifacts = buffer
            .lines()
            .filter_map(|line| match &line.body {
                Body::Artifact { path, rel_path, file_id, turn: art_turn, sha256, version } => {
                    if let Some(t) = art_turn {
                        if !active_turns.contains(t) {
                            return None;
                        }
                    }
                    Some(ArtifactBinding {
                        path: path.clone(),
                        rel_path: rel_path.clone(),
                        file_id: *file_id,
                        turn: *art_turn,
                        sha256: sha256.clone(),
                        version: *version,
                    })
                }
                _ => None,
            })
            .collect();

        Self { cwd, host_device, is_host_here, checkout, repo_root, turn, artifacts }
    }
}

/// Thread-aware `LinkResolver`: checks Lockbook vault files, vault-recovers `file://` vault URLs,
/// looks up captured `Body::Artifact` bindings, and resolves host/repo local references cleanly.
#[derive(Clone)]
pub struct ThreadLinkResolver {
    files: Arc<RwLock<FileCache>>,
    file_id: Uuid,
    context: ThreadLinkContext,
}

impl ThreadLinkResolver {
    pub fn new(files: Arc<RwLock<FileCache>>, file_id: Uuid, context: ThreadLinkContext) -> Self {
        Self { files, file_id, context }
    }

    /// Convenience constructor directly from a thread `Buffer` + identity + optional turn id.
    pub fn from_buffer(
        files: Arc<RwLock<FileCache>>, file_id: Uuid, buffer: &Buffer, me: &str, device: &str,
        turn: Option<Uuid>,
    ) -> Self {
        let context = ThreadLinkContext::from_buffer(buffer, me, device, turn);
        Self::new(files, file_id, context)
    }

    pub fn context(&self) -> &ThreadLinkContext {
        &self.context
    }

    fn base(&self) -> FileCacheLinkResolver {
        FileCacheLinkResolver::new(Arc::clone(&self.files), self.file_id)
    }
}

impl LinkResolver for ThreadLinkResolver {
    fn resolve_link(&self, url: &str) -> Option<ResolvedLink> {
        let files = self.files.read().unwrap();
        // 1. Standard Lockbook link (`lb://`, relative/absolute vault paths, attachments, `#heading`).
        if let Some((id, _)) = files.locate_link(url, self.file_id) {
            return Some(ResolvedLink::File(id));
        }
        // 2. Vault recovery for `file://` URLs pointing into Lockbook.
        if let Some((id, _)) = recover_vault_file_url(&files, url, self.file_id) {
            return Some(ResolvedLink::File(id));
        }
        // 3. Regular web URLs (`file://` is excluded from `web_link`).
        if web_link(url) {
            return Some(ResolvedLink::External(url.to_string()));
        }
        // 4. Unified `LocalRef` parsing + `Body::Artifact` lookup + GitHub fallback synthesis.
        let parsed = parse_local_ref(url, &self.context)?;
        if let Some(file_id) = lookup_artifact(
            &files,
            &self.context.artifacts,
            &parsed.host_path,
            parsed.rel_path.as_deref(),
            self.context.turn,
        ) {
            return Some(ResolvedLink::File(file_id));
        }
        Some(ResolvedLink::LocalFile(build_local_target(parsed, &self.context)))
    }

    fn resolve_wikilink(&self, title: &str) -> Option<Uuid> {
        self.base().resolve_wikilink(title)
    }

    fn link_state(&self, url: &str) -> LinkState {
        let files = self.files.read().unwrap();
        if let Some((_, Reach::Scope)) = files.locate_link(url, self.file_id) {
            return LinkState::Normal;
        }
        if files.locate_link(url, self.file_id).is_some() {
            drop(files);
            return self.base().link_state(url);
        }
        drop(files);

        match self.resolve_link(url) {
            Some(ResolvedLink::File(_) | ResolvedLink::External(_) | ResolvedLink::LocalFile(_)) => {
                LinkState::Normal
            }
            None => self.base().link_state(url),
        }
    }

    fn wikilink_state(&self, title: &str) -> LinkState {
        self.base().wikilink_state(title)
    }

    fn confirmation(&self, url: &str) -> Option<String> {
        self.base().confirmation(url)
    }

    fn wikilink_confirmation(&self, title: &str) -> Option<String> {
        self.base().wikilink_confirmation(title)
    }

    fn wikilink_placement(&self, title: &str) -> Option<(Uuid, Vec<String>)> {
        self.base().wikilink_placement(title)
    }
}

/// Link resolver for an external local markdown file opened directly in a Lockbook tab.
///
/// Resolves relative links (e.g. `./spec.md`, `../README.md#L10-L20`, `docs/guide.md`)
/// against `parent_dir`, while still letting `lb://` / vault links open inside Lockbook
/// and `https://` links open externally.
#[derive(Clone)]
pub struct LocalFileLinkResolver {
    parent_dir: PathBuf,
    files: Option<Arc<RwLock<FileCache>>>,
}

impl LocalFileLinkResolver {
    pub fn new(parent_dir: impl Into<PathBuf>) -> Self {
        Self { parent_dir: parent_dir.into(), files: None }
    }

    pub fn with_files(parent_dir: impl Into<PathBuf>, files: Arc<RwLock<FileCache>>) -> Self {
        Self { parent_dir: parent_dir.into(), files: Some(files) }
    }

    pub fn parent_dir(&self) -> &Path {
        &self.parent_dir
    }

    fn resolve_relative_local(&self, url: &str) -> Option<LocalFileTarget> {
        let url = url.trim();
        if url.is_empty() || url.starts_with('#') || is_non_file_scheme(url) {
            return None;
        }
        let parent_str = normalize_host_path(&self.parent_dir.to_string_lossy());
        let ctx = ThreadLinkContext {
            cwd: is_valid_host_cwd(&parent_str).then_some(parent_str.clone()),
            is_host_here: IS_DESKTOP_PLATFORM,
            ..Default::default()
        };

        // `file://` URLs and host absolute paths use the standard parser.
        if strip_file_scheme(url).is_some() || starts_like_absolute_or_home(url) {
            let parsed = parse_local_ref(url, &ctx)?;
            return Some(build_local_target(parsed, &ctx));
        }

        // Relative path inside a local markdown document: join directly onto `parent_dir`.
        let (raw_path, fragment) = split_hash(url);
        let mut line_range = fragment.and_then(parse_hash_line_range);
        let decoded = decode_lossy(raw_path);
        let path = if line_range.is_none() {
            let (stripped, lr) = strip_colon_line_range(&decoded);
            line_range = lr;
            stripped.to_string()
        } else {
            decoded
        };
        if path.is_empty() {
            return None;
        }
        let is_dir = path.ends_with('/') || path.ends_with('\\');
        let host_path = if parent_str.is_empty() {
            normalize_host_path(&path)
        } else {
            join_and_normalize(&parent_str, &path)
        };
        let rel_path = path_under_prefix(&host_path, &parent_str).map(str::to_string);
        let display_path = rel_path.clone().unwrap_or_else(|| host_path.clone());
        Some(LocalFileTarget {
            display_path,
            host_path,
            rel_path,
            line_range,
            is_host_here: IS_DESKTOP_PLATFORM,
            host_device: None,
            github_url: None,
            repo_root: None,
            is_dir,
            require_confirmation: false,
        })
    }
}

impl LinkResolver for LocalFileLinkResolver {
    fn resolve_link(&self, url: &str) -> Option<ResolvedLink> {
        let url = url.trim();
        if url.is_empty() || url.starts_with('#') {
            return None;
        }
        if let Some(files_arc) = &self.files {
            let files = files_arc.read().unwrap();
            if let Some(id) = crate::file_cache::link_id(url) {
                if files.get_by_id(id).is_some_and(|f| f.is_document()) {
                    return Some(ResolvedLink::File(id));
                }
            }
            if let Some((id, _)) = recover_vault_file_url(&files, url, files.root().id) {
                return Some(ResolvedLink::File(id));
            }
        }
        if web_link(url) {
            return Some(ResolvedLink::External(url.to_string()));
        }
        self.resolve_relative_local(url)
            .map(ResolvedLink::LocalFile)
    }

    fn resolve_wikilink(&self, _title: &str) -> Option<Uuid> {
        None
    }

    fn link_state(&self, url: &str) -> LinkState {
        let url = url.trim();
        if url.starts_with('#') || self.resolve_link(url).is_some() {
            LinkState::Normal
        } else {
            LinkState::Broken { message: format!("Cannot resolve link: {url}") }
        }
    }

    fn wikilink_state(&self, _title: &str) -> LinkState {
        LinkState::Normal
    }
}

/// Pure extension check for local image files opened in Lockbook's [`crate::tab::image_viewer::ImageViewer`].
pub fn is_local_image_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower = ext.to_ascii_lowercase();
    lower == "svg" || crate::tab::image_viewer::is_supported_image_fmt(&lower)
}

/// Pure extension check for local PDF files opened in Lockbook's [`crate::tab::pdf_viewer::PdfViewer`].
pub fn is_local_pdf_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

/// Pure extension check for local Markdown files.
pub fn is_local_markdown_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown"))
}

/// Pure path classification for code, config, and plain-text files that render cleanly in
/// Lockbook's read-only text/code editor without mangling source syntax.
pub fn is_local_text_or_code_path(path: &Path) -> bool {
    if is_local_markdown_path(path) {
        return true;
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let lower = ext.to_ascii_lowercase();
        if crate::syntax::Lang::from_extension(&lower).is_some() {
            return true;
        }
        const TEXT_AND_CODE_EXTS: &[&str] = &[
            "rs", "swift", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "c", "h", "cc",
            "cpp", "cxx", "hpp", "m", "mm", "java", "kt", "kts", "rb", "php", "cs", "zig", "lua",
            "r", "scala", "ex", "exs", "erl", "hs", "ml", "mli", "clj", "el", "vim", "toml",
            "yaml", "yml", "json", "jsonc", "jsonl", "xml", "plist", "ini", "cfg", "conf", "env",
            "properties", "patch", "diff", "sh", "bash", "zsh", "fish", "ps1", "bat", "cmd",
            "txt", "text", "log", "csv", "tsv", "sql", "graphql", "gql", "proto", "css", "scss",
            "sass", "less", "html", "htm", "xhtml", "vue", "svelte", "astro", "tex", "rst",
            "adoc", "org", "nix", "tf", "hcl", "cmake", "gradle", "lock",
        ];
        return TEXT_AND_CODE_EXTS.contains(&lower.as_str());
    }
    // Dotfiles (`.gitignore`, `.env`, `.zshrc`) and known extensionless files (`Makefile`, `README`).
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    const KNOWN_DOTFILES: &[&str] = &[
        ".gitignore",
        ".gitattributes",
        ".gitmodules",
        ".editorconfig",
        ".env",
        ".npmrc",
        ".prettierrc",
        ".eslintrc",
        ".bashrc",
        ".zshrc",
        ".profile",
        ".dockerignore",
    ];
    if KNOWN_DOTFILES
        .iter()
        .any(|d| name.eq_ignore_ascii_case(d))
    {
        return true;
    }
    KNOWN_EXTENSIONLESS_FILES
        .iter()
        .any(|known| name.eq_ignore_ascii_case(known))
}

/// Returns `true` when `path` can open directly in a read-only Lockbook tab (Markdown, code,
/// plain text, image/SVG, or PDF), and `false` for directories and unsupported binaries (e.g.
/// `.mp4`, `.zip`, `.dmg`).
///
/// Pure classification (performs no filesystem IO) so it is safe to call on the UI thread.
pub fn can_open_in_lockbook_tab(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    if raw.is_empty() || raw.ends_with('/') || raw.ends_with('\\') {
        return false;
    }
    is_local_image_path(path) || is_local_pdf_path(path) || is_local_text_or_code_path(path)
}

/// Whether `target` can open directly in a Lockbook tab (not a directory and a supported type).
pub fn can_open_target_in_lockbook_tab(target: &LocalFileTarget) -> bool {
    !target.is_dir && can_open_in_lockbook_tab(Path::new(&target.host_path))
}

/// Result of parsing a local-file reference before wrapping into [`LocalFileTarget`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedLocalRef {
    pub host_path: String,
    pub display_path: String,
    pub rel_path: Option<String>,
    pub line_range: Option<LineRange>,
    pub is_dir: bool,
}

/// Recovers a `file://` URL that actually points to a Lockbook document in `files`.
///
/// Handles Antigravity links such as `file:///lockbook/threads/%F0%9F%93%88GTM/threads-GTM.md`
/// whether the vault has a top-level `/lockbook/` folder or `/threads/` directly at root.
pub fn recover_vault_file_url(files: &FileCache, url: &str, note: Uuid) -> Option<(Uuid, Reach)> {
    let rest = strip_file_scheme(url)?;
    let (raw_path, fragment) = split_fragment(rest);
    if raw_path.is_empty() {
        return None;
    }
    let effective_note = if note.is_nil() { files.root().id } else { note };

    let try_locate = |candidate: &str| -> Option<(Uuid, Reach)> {
        let with_frag = match fragment {
            Some(f) => format!("{candidate}#{f}"),
            None => candidate.to_string(),
        };
        if let Some(found) = files.locate_link(&with_frag, effective_note) {
            return Some(found);
        }
        // Also try with trailing `:line` / `:line-end` stripped in case a harness appended it.
        // Strip on the raw percent-encoded candidate first so `locate_link` only decodes once.
        let (stripped_raw, lr_raw) = strip_colon_line_range(candidate);
        if lr_raw.is_some() {
            if let Some(found) = files.locate_link(stripped_raw, effective_note) {
                return Some(found);
            }
        }
        // Fallback when the colon itself was percent-encoded (`%3A10`): decode once and look up
        // via `by_path` so `%25xx` sequences are never double-decoded.
        let decoded = decode_lossy(candidate);
        let (stripped, lr) = strip_colon_line_range(&decoded);
        if lr.is_some() {
            let canonical = normalize_host_path(stripped);
            let file = files.by_path(&canonical).filter(|f| f.is_document())?;
            let reach = if effective_note == files.root().id
                || files.scope_top(effective_note) == files.root().id
            {
                Reach::Scope
            } else {
                Reach::Reader
            };
            return Some((file.id, reach));
        }
        None
    };

    if let Some(found) = try_locate(raw_path) {
        return Some(found);
    }

    // Some harnesses mount the vault under a virtual `/lockbook/` prefix.
    if let Some(under_lockbook) = raw_path.strip_prefix("/lockbook/") {
        let trimmed = format!("/{under_lockbook}");
        if let Some(found) = try_locate(&trimmed) {
            return Some(found);
        }
    }

    None
}

/// Parses a `file://` URL into a standalone [`LocalFileTarget`] for regular markdown notes
/// (outside threads, where no session/checkout metadata exists).
pub fn parse_standalone_file_url(url: &str) -> Option<LocalFileTarget> {
    strip_file_scheme(url)?;
    let ctx = ThreadLinkContext { is_host_here: IS_DESKTOP_PLATFORM, ..Default::default() };
    let parsed = parse_local_ref(url, &ctx)?;
    let mut target = build_local_target(parsed, &ctx);
    // Standalone/shared notes must never auto-handoff `file://` links directly to the OS.
    target.require_confirmation = true;
    Some(target)
}

/// Parses any supported local-file reference (`file://`, host absolute path, or `cwd`-relative
/// repo path) into a normalized [`ParsedLocalRef`].
pub fn parse_local_ref(url: &str, ctx: &ThreadLinkContext) -> Option<ParsedLocalRef> {
    let url = url.trim();
    if url.is_empty() || url.starts_with('#') {
        return None;
    }

    let (host_path, line_range, is_dir) = if let Some(after_file) = strip_file_scheme(url) {
        let (raw_path, fragment) = split_hash(after_file);
        let mut line_range = fragment.and_then(parse_hash_line_range);
        let decoded = decode_lossy(raw_path);
        let path = if line_range.is_none() {
            let (stripped, lr) = strip_colon_line_range(&decoded);
            line_range = lr;
            stripped.to_string()
        } else {
            decoded
        };
        // RFC 8089 Windows `file:///C:/foo` -> `C:/foo`.
        let path = strip_windows_file_url_slash(&path);
        if path.is_empty() {
            return None;
        }
        let is_dir = path.ends_with('/') || path.ends_with('\\');
        let normalized = normalize_host_path(path);
        (normalized, line_range, is_dir)
    } else if is_non_file_scheme(url) {
        return None;
    } else if starts_like_absolute_or_home(url) {
        let (raw_path, fragment) = split_hash(url);
        let mut line_range = fragment.and_then(parse_hash_line_range);
        let decoded = decode_lossy(raw_path);
        let path = if line_range.is_none() {
            let (stripped, lr) = strip_colon_line_range(&decoded);
            line_range = lr;
            stripped.to_string()
        } else {
            decoded
        };
        if path.is_empty() {
            return None;
        }
        let is_dir = path.ends_with('/') || path.ends_with('\\');
        let normalized = normalize_host_path(&path);
        if !looks_like_host_absolute_path(&normalized, ctx, line_range.is_some()) {
            return None;
        }
        (normalized, line_range, is_dir)
    } else {
        // `cwd`-relative path (only when the thread has a valid coding-session `cwd`).
        let cwd = ctx.cwd.as_deref().filter(|c| is_valid_host_cwd(c))?;
        let (raw_path, fragment) = split_hash(url);
        let mut line_range = fragment.and_then(parse_hash_line_range);
        let decoded = decode_lossy(raw_path);
        let path = if line_range.is_none() {
            let (stripped, lr) = strip_colon_line_range(&decoded);
            line_range = lr;
            stripped.to_string()
        } else {
            decoded
        };
        if path.is_empty() || !looks_like_repo_relative_path(&path, line_range.is_some()) {
            return None;
        }
        let is_dir = path.ends_with('/') || path.ends_with('\\');
        let joined = join_and_normalize(cwd, &path);
        (joined, line_range, is_dir)
    };

    let rel_path = compute_rel_path(&host_path, ctx);
    let display_path = rel_path.clone().unwrap_or_else(|| host_path.clone());

    Some(ParsedLocalRef { host_path, display_path, rel_path, line_range, is_dir })
}

fn build_local_target(parsed: ParsedLocalRef, ctx: &ThreadLinkContext) -> LocalFileTarget {
    let github_url = match (ctx.checkout.as_ref(), parsed.rel_path.as_deref()) {
        (Some(checkout), Some(rel)) => {
            synthesize_github_url(checkout, rel, parsed.line_range, parsed.is_dir)
        }
        _ => None,
    };
    let repo_root = ctx.repo_root.clone().or_else(|| {
        ctx.checkout
            .as_ref()
            .and_then(|c| c.repo_root.as_deref())
            .filter(|r| is_valid_host_cwd(r))
            .map(normalize_host_path)
    });
    LocalFileTarget {
        display_path: parsed.display_path,
        host_path: parsed.host_path,
        rel_path: parsed.rel_path,
        line_range: parsed.line_range,
        is_host_here: ctx.is_host_here,
        host_device: ctx.host_device.clone(),
        github_url,
        repo_root,
        is_dir: parsed.is_dir,
        require_confirmation: false,
    }
}

/// Looks up a captured `Body::Artifact` binding for `(host_path, rel_path, turn)` whose target
/// document still exists in `files`.
pub fn lookup_artifact(
    files: &FileCache, artifacts: &[ArtifactBinding], host_path: &str, rel_path: Option<&str>,
    turn: Option<Uuid>,
) -> Option<Uuid> {
    if artifacts.is_empty() {
        return None;
    }
    let norm_host = normalize_for_compare(host_path);
    let norm_rel = rel_path.map(normalize_for_compare);

    let matches_binding = |b: &ArtifactBinding| -> bool {
        let b_path = normalize_for_compare(&b.path);
        if b_path == norm_host {
            return true;
        }
        if let Some(ref nr) = norm_rel {
            if b_path == *nr {
                return true;
            }
            if let Some(ref br) = b.rel_path {
                if normalize_for_compare(br) == *nr {
                    return true;
                }
            }
        }
        false
    };

    let valid_doc = |id: Uuid| files.get_by_id(id).is_some_and(|f| f.is_document());

    // Pass 1: exact turn-scoped match (latest line for this turn wins).
    if let Some(t) = turn {
        if let Some(found) = artifacts
            .iter()
            .rev()
            .find(|b| b.turn == Some(t) && matches_binding(b) && valid_doc(b.file_id))
        {
            return Some(found.file_id);
        }
    }

    // Pass 2: latest matching artifact anywhere in the thread.
    artifacts
        .iter()
        .rev()
        .find(|b| matches_binding(b) && valid_doc(b.file_id))
        .map(|b| b.file_id)
}

/// Normalizes a GitHub remote URL (SSH SCP-style, `ssh://`, `git://`, or `http(s)://`) to
/// `https://github.com/{owner}/{repo}`. Returns `None` for non-GitHub remotes.
pub fn normalize_github_remote(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let (host, path) = if let Some(rest) = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))
        .or_else(|| raw.strip_prefix("ssh://"))
        .or_else(|| raw.strip_prefix("git://"))
    {
        let (authority, path) = rest.split_once('/')?;
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host = host_port.strip_suffix(":22").unwrap_or(host_port);
        (host, path)
    } else if !raw.contains("://") && !raw.starts_with('/') && !raw.starts_with('.') {
        let (user_host, path) = raw.split_once(':')?;
        let host = user_host.rsplit_once('@').map_or(user_host, |(_, h)| h);
        (host, path)
    } else {
        return None;
    };

    if !host.eq_ignore_ascii_case("github.com") {
        return None;
    }
    let path = path
        .trim_matches('/')
        .strip_suffix(".git")
        .unwrap_or(path.trim_matches('/'))
        .trim_end_matches('/');
    let mut parts = path.split('/');
    let owner = parts.next().filter(|s| !s.is_empty())?;
    let repo = parts.next().filter(|s| !s.is_empty())?;
    if parts.next().is_some() {
        return None;
    }
    Some(format!("https://github.com/{owner}/{repo}"))
}

/// Synthesizes a permalink GitHub URL (`.../blob/<full_commit>/<rel_path>#L10-L20` or
/// `.../tree/<full_commit>/<rel_path>`) when the checkout is clean and has a full commit SHA and
/// GitHub remote URL.
pub fn synthesize_github_url(
    checkout: &Checkout, rel_path: &str, line_range: Option<LineRange>, is_dir: bool,
) -> Option<String> {
    if checkout.dirty {
        return None;
    }
    let full_commit = checkout.full_commit.as_deref()?.trim();
    if full_commit.len() < 7 || !full_commit.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let base = normalize_github_remote(checkout.remote_url.as_deref()?)?;

    let rel = rel_path.replace('\\', "/");
    let rel = rel.trim_matches('/');
    let rel = match strip_worktree_prefix(rel) {
        WorktreeStrip::Inner(inner) => inner,
        WorktreeStrip::WorktreeRootOnly => return None,
        WorktreeStrip::NotWorktree => rel,
    };
    if rel.is_empty() {
        return None;
    }
    let mut encoded_segments = Vec::new();
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        encoded_segments.push(urlencoding::encode(seg).into_owned());
    }
    if encoded_segments.is_empty() {
        return None;
    }
    let encoded_rel = encoded_segments.join("/");
    if is_dir {
        Some(format!("{base}/tree/{full_commit}/{encoded_rel}"))
    } else {
        let frag = line_range
            .map(LineRange::format_github_fragment)
            .unwrap_or_default();
        Some(format!("{base}/blob/{full_commit}/{encoded_rel}{frag}"))
    }
}

/// Resolves the actual on-disk path for `target` on the host desktop, re-basing deleted worktree
/// paths onto the active `repo_root` when possible, and canonicalizing/absolutizing the result
/// so downstream OS/editor invocations never receive relative or `-`-prefixed paths.
pub fn resolve_existing_host_path(target: &LocalFileTarget) -> Option<PathBuf> {
    #[cfg(any(target_family = "wasm", target_os = "ios", target_os = "android"))]
    {
        let _ = target;
        None
    }
    #[cfg(not(any(target_family = "wasm", target_os = "ios", target_os = "android")))]
    {
        fn finalize_existing(path: PathBuf) -> Option<PathBuf> {
            if !path.exists() {
                return None;
            }
            if let Ok(canon) = std::fs::canonicalize(&path) {
                return Some(canon);
            }
            if path.is_absolute() {
                return Some(path);
            }
            std::env::current_dir().ok().map(|cwd| cwd.join(&path))
        }

        if !target.is_host_here {
            return None;
        }
        let direct = expand_tilde(&target.host_path);
        if let Some(found) = finalize_existing(direct) {
            return Some(found);
        }
        // Worktree re-basing: if `host_path` was in a deleted worktree, check `repo_root/rel_path`.
        if let (Some(repo_root), Some(rel_path)) =
            (target.repo_root.as_deref(), target.rel_path.as_deref())
        {
            let root = expand_tilde(repo_root);
            let candidate = root.join(rel_path);
            if let Some(found) = finalize_existing(candidate) {
                return Some(found);
            }
            if let WorktreeStrip::Inner(inner) = strip_worktree_prefix(rel_path) {
                let candidate = root.join(inner);
                if let Some(found) = finalize_existing(candidate) {
                    return Some(found);
                }
            }
        }
        None
    }
}

/// Quote-aware command-line tokenizer supporting `"..."` and `'...'` so editor paths containing
/// spaces (e.g. `"/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code"`)
/// parse cleanly instead of splitting on whitespace. Returns `None` on unclosed quotes.
fn tokenize_command_line(input: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match quote {
            Some('\'') => {
                if c == '\'' {
                    quote = None;
                } else {
                    current.push(c);
                }
            }
            Some('"') => {
                if c == '"' {
                    quote = None;
                } else if c == '\\' && matches!(chars.peek(), Some('"' | '\\')) {
                    current.push(chars.next().unwrap());
                } else {
                    current.push(c);
                }
            }
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    in_token = true;
                }
                c if c.is_whitespace() => {
                    if in_token {
                        tokens.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                '\\' if matches!(chars.peek(), Some('"' | '\'' | ' ' | '\t')) => {
                    current.push(chars.next().unwrap());
                    in_token = true;
                }
                _ => {
                    current.push(c);
                    in_token = true;
                }
            },
            Some(_) => unreachable!(),
        }
    }

    if quote.is_some() {
        return None;
    }
    if in_token {
        tokens.push(current);
    }
    Some(tokens)
}

/// Builds a line-aware GUI editor command from an editor environment variable (`LOCKBOOK_EDITOR`,
/// `VISUAL`, `EDITOR`). Returns `None` for terminal-only editors (like `vim`/`nano`) unless
/// `allow_custom` is true (`LOCKBOOK_EDITOR`).
pub fn build_editor_command(
    editor_env: &str, path: &Path, line: usize, allow_custom: bool,
) -> Option<(String, Vec<String>)> {
    let mut parts = tokenize_command_line(editor_env)?.into_iter();
    let program = parts.next()?;
    let extra: Vec<String> = parts.collect();
    let bin = program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(&program)
        .to_ascii_lowercase();
    let bin = bin
        .strip_suffix(".exe")
        .or_else(|| bin.strip_suffix(".cmd"))
        .unwrap_or(&bin);

    let path_str = path.to_string_lossy().into_owned();
    let path_line = format!("{path_str}:{line}");

    match bin {
        "code" | "code-insiders" | "codium" | "cursor" | "windsurf" | "agy" | "antigravity" => {
            let mut args = extra;
            args.push("-g".into());
            args.push("--".into());
            args.push(path_line);
            Some((program, args))
        }
        "zed" | "zed-preview" | "subl" | "sublime_text" | "mate" | "bbedit" => {
            let mut args = extra;
            args.push("--".into());
            args.push(path_line);
            Some((program, args))
        }
        "idea" | "goland" | "rustrover" | "clion" | "pycharm" | "webstorm" | "rubymine"
        | "fleet" => {
            let mut args = extra;
            args.push("--line".into());
            args.push(line.to_string());
            args.push("--".into());
            args.push(path_str);
            Some((program, args))
        }
        _ if allow_custom => {
            let has_placeholder = extra
                .iter()
                .any(|a| a.contains("{path}") || a.contains("{line}"));
            let args = if has_placeholder {
                extra
                    .into_iter()
                    .map(|a| {
                        a.replace("{path}", &path_str)
                            .replace("{line}", &line.to_string())
                    })
                    .collect()
            } else {
                let mut args = extra;
                args.push("--".into());
                args.push(path_line);
                args
            };
            Some((program, args))
        }
        _ => None,
    }
}

/// Converts `/` separators to `\` for Windows Win32 APIs and `explorer.exe`.
#[cfg(any(windows, test))]
fn to_windows_path_string(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\")
}

/// Opens `target` on the host desktop via a line-aware editor (when configured and `line_range`
/// is present) or cleanly via the OS file opener (with `#L` / `:line` stripped).
pub fn open_local_file_on_host(target: &LocalFileTarget) -> Result<PathBuf, String> {
    #[cfg(any(target_family = "wasm", target_os = "ios", target_os = "android"))]
    {
        let _ = target;
        Err("local file handoff is unavailable on this platform".into())
    }
    #[cfg(not(any(target_family = "wasm", target_os = "ios", target_os = "android")))]
    {
        use std::process::{Command, Stdio};

        let path = resolve_existing_host_path(target)
            .ok_or_else(|| format!("path does not exist on host: {}", target.host_path))?;
        let is_dir = path.is_dir();

        if !is_dir {
            if let Some(lr) = target.line_range {
                for (var, allow_custom) in
                    [("LOCKBOOK_EDITOR", true), ("VISUAL", false), ("EDITOR", false)]
                {
                    if let Ok(val) = std::env::var(var) {
                        if let Some((prog, args)) =
                            build_editor_command(&val, &path, lr.start, allow_custom)
                        {
                            if Command::new(&prog)
                                .args(&args)
                                .stdin(Stdio::null())
                                .stdout(Stdio::null())
                                .stderr(Stdio::null())
                                .spawn()
                                .is_ok()
                            {
                                return Ok(path);
                            }
                        }
                    }
                }
            }
        }

        spawn_os_open(&path, is_dir).map_err(|err| err.to_string())?;
        Ok(path)
    }
}

#[cfg(not(any(target_family = "wasm", target_os = "ios", target_os = "android")))]
fn spawn_os_open(path: &Path, is_dir: bool) -> std::io::Result<()> {
    use std::process::{Command, Stdio};

    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;

        #[link(name = "shell32")]
        extern "system" {
            fn ShellExecuteW(
                hwnd: *mut std::ffi::c_void,
                lp_operation: *const u16,
                lp_file: *const u16,
                lp_parameters: *const u16,
                lp_directory: *const u16,
                n_show_cmd: i32,
            ) -> isize;
        }

        const SW_SHOWNORMAL: i32 = 1;
        let win_path = to_windows_path_string(path);
        if is_dir {
            let mut c = Command::new("explorer");
            c.arg(&win_path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            return Ok(());
        }
        let op: Vec<u16> = "open\0".encode_utf16().collect();
        let file: Vec<u16> = std::ffi::OsStr::new(&win_path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `op` and `file` are NUL-terminated UTF-16 buffers valid for the duration of
        // the Win32 `ShellExecuteW` call; all optional pointers are null.
        let res = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if res <= 32 {
            return Err(std::io::Error::other(format!("ShellExecuteW failed with code {res}")));
        }
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    let mut cmd = {
        let _ = is_dir;
        let mut c = Command::new("open");
        c.arg("--").arg(path);
        c
    };
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    let mut cmd = {
        let _ = is_dir;
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    };

    #[cfg(not(windows))]
    {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(())
    }
}

/// Hands off `target` to the OS / configured external editor off the UI thread.
///
/// Targets that require explicit user confirmation (standalone/shared-note `file://` links or
/// executable extensions) are ALWAYS routed through [`LocalFileSheet`] rather than auto-launched.
/// On host desktop, opens existing files/dirs on a background thread and shows the calm fallback
/// sheet if missing on disk; on non-host devices and mobile, immediately opens the calm fallback
/// sheet.
pub fn handoff_local_file_to_os(target: LocalFileTarget, ctx: &egui::Context) {
    if target.requires_confirmation() {
        push_local_file_sheet(ctx, LocalFileSheet { target, missing_on_host: false });
        return;
    }
    handoff_local_file_to_os_confirmed(target, ctx);
}

/// Hands off `target` to the OS / configured external editor after explicit user confirmation
/// (for example, clicking "Open in Editor" / "Open externally" inside [`LocalFileSheet`]).
pub fn handoff_local_file_to_os_confirmed(target: LocalFileTarget, ctx: &egui::Context) {
    #[cfg(not(any(target_family = "wasm", target_os = "ios", target_os = "android")))]
    if target.is_host_here {
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if open_local_file_on_host(&target).is_err() {
                push_local_file_sheet(&ctx, LocalFileSheet { target, missing_on_host: true });
            }
        });
        return;
    }

    push_local_file_sheet(ctx, LocalFileSheet { target, missing_on_host: false });
}

/// Resolves `target` on a background thread for in-app Lockbook tab opening (re-basing deleted
/// worktree paths onto `repo_root`). If missing on disk, shows the calm missing-file sheet; if
/// the resolved path is a directory, hands off to the OS (or prompts if it is an executable
/// bundle such as `.app`); otherwise queues the resolved path to open in-app honoring `new_tab`.
pub fn resolve_local_file_for_in_app(target: LocalFileTarget, new_tab: bool, ctx: &egui::Context) {
    #[cfg(not(any(target_family = "wasm", target_os = "ios", target_os = "android")))]
    if target.is_host_here {
        let ctx = ctx.clone();
        std::thread::spawn(move || match resolve_existing_host_path(&target) {
            None => {
                push_local_file_sheet(&ctx, LocalFileSheet { target, missing_on_host: true });
            }
            Some(resolved) if resolved.is_dir() => {
                if is_executable_local_path(&resolved) {
                    push_local_file_sheet(&ctx, LocalFileSheet { target, missing_on_host: false });
                } else if spawn_os_open(&resolved, true).is_err() {
                    push_local_file_sheet(&ctx, LocalFileSheet { target, missing_on_host: true });
                }
            }
            Some(resolved) => {
                push_resolved_local_file_open(
                    &ctx,
                    ResolvedLocalFileOpen {
                        path: resolved,
                        line_range: target.line_range,
                        new_tab,
                    },
                );
            }
        });
        return;
    }

    push_local_file_sheet(ctx, LocalFileSheet { target, missing_on_host: false });
}

/// Entry point called when the user clicks a `ResolvedLink::LocalFile`.
///
/// Enqueues the target for `Workspace::show_open_tab`, which either opens it directly inside a
/// read-only Lockbook tab (when `Workspace::prefer_in_app_local_files` is enabled and the file
/// type is supported) or hands off cleanly to the OS via [`handoff_local_file_to_os`]. Never
/// performs filesystem IO on the UI thread.
pub fn open_local_file(target: LocalFileTarget, ctx: &egui::Context) {
    push_open_local_file_in_tab(ctx, target, false);
}

/// Like [`open_local_file`], preserving whether the user requested a new tab (e.g. Cmd-click or
/// multi-link open).
pub fn open_local_file_in_tab(target: LocalFileTarget, ctx: &egui::Context, new_tab: bool) {
    push_open_local_file_in_tab(ctx, target, new_tab);
}

// ---------------------------------------------------------------------------
// Internal parsing & path helpers
// ---------------------------------------------------------------------------

fn strip_file_scheme(url: &str) -> Option<&str> {
    let head = url.get(..7)?;
    if !head.eq_ignore_ascii_case("file://") {
        return None;
    }
    let rest = &url[7..];
    if let Some(after_local) = rest
        .get(..10)
        .filter(|h| h.eq_ignore_ascii_case("localhost/"))
        .map(|_| &rest[9..])
    {
        return Some(after_local);
    }
    if rest.starts_with('/') || is_windows_drive_path(rest) {
        Some(rest)
    } else {
        None
    }
}

fn split_hash(s: &str) -> (&str, Option<&str>) {
    match s.split_once('#') {
        Some((before, after)) => (before, Some(after)),
        None => (s, None),
    }
}

fn decode_lossy(s: &str) -> String {
    decode(s).map(|c| c.into_owned()).unwrap_or_else(|_| s.to_string())
}

fn is_non_file_scheme(url: &str) -> bool {
    if let Some((scheme, rest)) = url.split_once(':') {
        let valid_scheme = scheme.len() >= 2
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        if !valid_scheme {
            return false;
        }
        if rest.starts_with("//") {
            return !scheme.eq_ignore_ascii_case("file");
        }
        let opaque = ["mailto", "tel", "sms", "data", "javascript", "about", "blob"];
        if opaque.iter().any(|s| scheme.eq_ignore_ascii_case(s)) {
            return true;
        }
    }
    false
}

fn is_windows_drive_path(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn strip_windows_file_url_slash(path: &str) -> &str {
    if let Some(rest) = path.strip_prefix('/') {
        if is_windows_drive_path(rest) {
            return rest;
        }
    }
    path
}

fn starts_like_absolute_or_home(url: &str) -> bool {
    url.starts_with('/') || url.starts_with("~/") || is_windows_drive_path(url)
}

fn is_valid_host_cwd(cwd: &str) -> bool {
    let t = cwd.trim();
    !t.is_empty() && t != "/" && t != "\\"
}

/// Parses `#L10`, `#L10-20`, `#L10-L20`, `#L10C5-L20C10`, `#l10-l20`, `#10`, `#10-20`.
fn parse_hash_line_range(fragment: &str) -> Option<LineRange> {
    let f = fragment.trim();
    if f.is_empty() {
        return None;
    }
    let parse_one = |token: &str| -> Option<usize> {
        let token = token
            .strip_prefix('L')
            .or_else(|| token.strip_prefix('l'))
            .unwrap_or(token);
        // Strip optional column suffix `C5` / `c5`.
        let digits = token
            .split_once(['C', 'c'])
            .map_or(token, |(line, col)| {
                if !col.is_empty() && col.chars().all(|c| c.is_ascii_digit()) {
                    line
                } else {
                    token
                }
            });
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        digits.parse::<usize>().ok().filter(|&n| n > 0)
    };

    if let Some((left, right)) = f.split_once('-') {
        let start = parse_one(left)?;
        let end = parse_one(right)?;
        LineRange::new(start, Some(end))
    } else {
        let start = parse_one(f)?;
        LineRange::new(start, None)
    }
}

/// Strips trailing `:line`, `:line-end`, `:line:col`, or `:line:col-end:col` from a path.
fn strip_colon_line_range(path: &str) -> (&str, Option<LineRange>) {
    // Only consider colons in the final path segment (protects Windows `C:\...` and dirs).
    let seg_start = path.rfind(['/', '\\']).map_or(0, |i| i + 1);
    let tail = &path[seg_start..];
    let Some(first_colon_rel) = tail.find(':') else {
        return (path, None);
    };

    // Try from the earliest colon in the final segment, then later colons (handles `foo:bar:10`).
    for (colon_rel, _) in tail.match_indices(':') {
        let prefix_len = seg_start + colon_rel;
        if prefix_len == 0 || prefix_len == seg_start {
            continue;
        }
        let suffix = &tail[colon_rel + 1..];
        if let Some(lr) = parse_colon_suffix(suffix) {
            return (&path[..prefix_len], Some(lr));
        }
    }
    let _ = first_colon_rel;
    (path, None)
}

fn parse_colon_suffix(suffix: &str) -> Option<LineRange> {
    if suffix.is_empty() {
        return None;
    }
    let parse_line_opt_col = |s: &str| -> Option<usize> {
        let (line, col) = match s.split_once(':') {
            Some((l, c)) => (l, Some(c)),
            None => (s, None),
        };
        if line.is_empty() || !line.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        if let Some(c) = col {
            if c.is_empty() || !c.chars().all(|ch| ch.is_ascii_digit()) {
                return None;
            }
        }
        line.parse::<usize>().ok().filter(|&n| n > 0)
    };

    if let Some((left, right)) = suffix.split_once('-') {
        let start = parse_line_opt_col(left)?;
        let end = parse_line_opt_col(right)?;
        LineRange::new(start, Some(end))
    } else {
        let start = parse_line_opt_col(suffix)?;
        LineRange::new(start, None)
    }
}

fn looks_like_host_absolute_path(
    path: &str, ctx: &ThreadLinkContext, has_line_anchor: bool,
) -> bool {
    if is_windows_drive_path(path) || path.starts_with("~/") {
        return true;
    }
    const HOST_PREFIXES: &[&str] = &[
        "/Users/",
        "/home/",
        "/tmp/",
        "/private/tmp/",
        "/private/var/",
        "/var/",
        "/opt/",
        "/Volumes/",
        "/Applications/",
        "/Library/",
        "/System/",
        "/usr/",
        "/etc/",
        "/mnt/",
        "/srv/",
        "/root/",
        "/nix/",
        "/run/",
    ];
    if HOST_PREFIXES.iter().any(|p| path.starts_with(p)) {
        return true;
    }
    if let Some(cwd) = ctx.cwd.as_deref() {
        if path_under_prefix(path, cwd).is_some() || normalize_for_compare(path) == normalize_for_compare(cwd) {
            return true;
        }
    }
    if let Some(root) = ctx.repo_root.as_deref() {
        if path_under_prefix(path, root).is_some() || normalize_for_compare(path) == normalize_for_compare(root) {
            return true;
        }
    }
    if has_line_anchor && path.starts_with('/') && path.len() > 1 {
        return true;
    }
    false
}

const KNOWN_EXTENSIONLESS_FILES: &[&str] = &[
    "Makefile",
    "Dockerfile",
    "Justfile",
    "Gemfile",
    "Rakefile",
    "Procfile",
    "Vagrantfile",
    "Brewfile",
    "LICENSE",
    "README",
    "CHANGELOG",
    "AUTHORS",
    "NOTICE",
    "CODEOWNERS",
];

fn looks_like_repo_relative_path(path: &str, has_line_anchor: bool) -> bool {
    if has_line_anchor {
        return true;
    }
    if path.starts_with("./") || path.starts_with("../") || path.contains('/') || path.contains('\\')
    {
        return true;
    }
    // Single filename with a plausible extension (e.g. `AGENTS.md`, `Cargo.toml`, `foo.rs`).
    if let Some((stem, ext)) = path.rsplit_once('.') {
        if !stem.is_empty()
            && !stem.contains(' ')
            && !ext.is_empty()
            && ext.len() <= 10
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
        {
            return true;
        }
    }
    KNOWN_EXTENSIONLESS_FILES
        .iter()
        .any(|name| path.eq_ignore_ascii_case(name))
}

fn normalize_host_path(path: &str) -> String {
    if is_windows_drive_path(path) {
        let drive = &path[..2];
        let rest = &path[2..];
        let mut parts: Vec<&str> = Vec::new();
        for seg in rest.split(['\\', '/']) {
            match seg {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                s => parts.push(s),
            }
        }
        return if parts.is_empty() {
            format!("{drive}/")
        } else {
            format!("{drive}/{}", parts.join("/"))
        };
    }

    let leading_tilde = path.starts_with("~/");
    let leading_slash = path.starts_with('/');
    let body = if leading_tilde { &path[2..] } else { path };
    let mut parts: Vec<&str> = Vec::new();
    for seg in body.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if !parts.is_empty() && parts.last() != Some(&"..") {
                    parts.pop();
                } else if !leading_slash && !leading_tilde {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    if leading_tilde {
        if parts.is_empty() { "~".into() } else { format!("~/{}", parts.join("/")) }
    } else if leading_slash {
        format!("/{}", parts.join("/"))
    } else {
        parts.join("/")
    }
}

fn join_and_normalize(base: &str, rel: &str) -> String {
    let joined = format!("{}/{}", base.trim_end_matches(['/', '\\']), rel);
    normalize_host_path(&joined)
}

fn normalize_for_compare(path: &str) -> String {
    normalize_host_path(&path.replace('\\', "/"))
}

/// If `path` lies strictly underneath `prefix` on a segment boundary, returns the relative suffix.
fn path_under_prefix<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    let prefix = prefix.trim_end_matches(['/', '\\']);
    if prefix.is_empty() {
        return None;
    }
    let rest = path.strip_prefix(prefix)?;
    let rest = rest.strip_prefix('/')?;
    (!rest.is_empty()).then_some(rest)
}

enum WorktreeStrip<'a> {
    NotWorktree,
    WorktreeRootOnly,
    Inner(&'a str),
}

/// Recognizes worktree path prefixes like `.claude/worktrees/<name>/<inner>`,
/// `.worktree/<name>/<inner>`, `.worktrees/<name>/<inner>`, and `worktrees/<name>/<inner>`.
fn strip_worktree_prefix(rel: &str) -> WorktreeStrip<'_> {
    let rel = rel.trim_start_matches('/');
    for marker in [".claude/worktrees/", ".worktrees/", ".worktree/", "worktrees/"] {
        if let Some(after_marker) = rel.strip_prefix(marker) {
            return match after_marker.split_once('/') {
                Some((name, inner)) if !name.is_empty() && !inner.is_empty() => {
                    WorktreeStrip::Inner(inner)
                }
                _ => WorktreeStrip::WorktreeRootOnly,
            };
        }
    }
    WorktreeStrip::NotWorktree
}

fn compute_rel_path(host_path: &str, ctx: &ThreadLinkContext) -> Option<String> {
    let norm = normalize_for_compare(host_path);

    let extract = |raw_rel: &str| -> Option<String> {
        match strip_worktree_prefix(raw_rel) {
            WorktreeStrip::Inner(inner) => Some(inner.to_string()),
            WorktreeStrip::WorktreeRootOnly => None,
            WorktreeStrip::NotWorktree => Some(raw_rel.to_string()),
        }
    };

    // Prefer `repo_root` so paths under a subdirectory `cwd` still get the true repo-relative path.
    let active_root = ctx.repo_root.as_deref().or_else(|| {
        ctx.checkout
            .as_ref()
            .and_then(|c| c.repo_root.as_deref())
    });
    if let Some(root) = active_root {
        let norm_root = normalize_for_compare(root);
        if let Some(raw_rel) = path_under_prefix(&norm, &norm_root) {
            return extract(raw_rel);
        }
    }

    if let Some(cwd) = ctx.cwd.as_deref() {
        let norm_cwd = normalize_for_compare(cwd);
        if let Some(raw_rel) = path_under_prefix(&norm, &norm_cwd) {
            return extract(raw_rel);
        }
    }

    // Even if `host_path` points into a sibling worktree outside `repo_root`/`cwd`, extract the
    // inner repo-relative path after a worktree marker.
    for marker in ["/.claude/worktrees/", "/.worktrees/", "/.worktree/", "/worktrees/"] {
        if let Some((_, after_marker)) = norm.split_once(marker) {
            if let Some((name, inner)) = after_marker.split_once('/') {
                if !name.is_empty() && !inner.is_empty() {
                    return Some(inner.to_string());
                }
            }
            return None;
        }
    }

    None
}

pub(crate) fn expand_tilde(path: &str) -> PathBuf {
    #[cfg(not(any(target_family = "wasm", target_os = "ios", target_os = "android")))]
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_utils::files::{at, cache, tree};
    use lb_rs::model::thread::Line;

    fn mk_line(by: &str, device: &str, body: Body) -> Line {
        Line { id: Uuid::new_v4(), ts: 1, by: by.into(), device: device.into(), body }
    }

    fn clean_checkout(repo_root: &str) -> Checkout {
        Checkout {
            branch: "main".into(),
            commit: "0123456".into(),
            dirty: false,
            full_commit: Some("0123456789abcdef0123456789abcdef01234567".into()),
            remote_url: Some("git@github.com:lockbook/lockbook.git".into()),
            repo_root: Some(repo_root.into()),
        }
    }

    fn coding_ctx(is_host_here: bool) -> ThreadLinkContext {
        let root = "/Users/travis/Code/lockbook/lockbook";
        ThreadLinkContext {
            cwd: Some(root.into()),
            host_device: Some("travis-mac".into()),
            is_host_here,
            checkout: Some(clean_checkout(root)),
            repo_root: Some(root.into()),
            turn: None,
            artifacts: vec![],
        }
    }

    #[test]
    fn vault_recovery_handles_antigravity_file_url_with_emoji() {
        let files = cache(tree(
            "travis",
            &[
                "/lockbook/threads/📈GTM/threads-GTM.md",
                "/lockbook/threads/session.thread",
            ],
        ));
        let thread_id = at(&files, "/lockbook/threads/session.thread");
        let gtm_id = at(&files, "/lockbook/threads/📈GTM/threads-GTM.md");
        let resolver = ThreadLinkResolver::new(
            Arc::new(RwLock::new(files)),
            thread_id,
            coding_ctx(false),
        );

        let url = "file:///lockbook/threads/%F0%9F%93%88GTM/threads-GTM.md";
        assert_eq!(resolver.resolve_link(url), Some(ResolvedLink::File(gtm_id)));
        assert!(matches!(resolver.link_state(url), LinkState::Normal));

        // Also recovers when the vault doesn't have the virtual `/lockbook` prefix folder.
        let files_no_prefix = cache(tree(
            "travis",
            &["/threads/📈GTM/threads-GTM.md", "/threads/session.thread"],
        ));
        let thread_id2 = at(&files_no_prefix, "/threads/session.thread");
        let gtm_id2 = at(&files_no_prefix, "/threads/📈GTM/threads-GTM.md");
        let resolver2 = ThreadLinkResolver::new(
            Arc::new(RwLock::new(files_no_prefix)),
            thread_id2,
            coding_ctx(false),
        );
        assert_eq!(resolver2.resolve_link(url), Some(ResolvedLink::File(gtm_id2)));
    }

    #[test]
    fn parses_real_harness_link_formats() {
        let files = cache(tree("travis", &["/session.thread"]));
        let thread_id = at(&files, "/session.thread");
        let resolver = ThreadLinkResolver::new(
            Arc::new(RwLock::new(files)),
            thread_id,
            coding_ctx(true),
        );

        // 1. file:// with #L88-89 range
        let url1 =
            "file:///Users/travis/Code/lockbook/lockbook/libs/content/workspace/src/tab/thread/mod.rs#L88-89";
        let Some(ResolvedLink::LocalFile(t1)) = resolver.resolve_link(url1) else {
            panic!("expected LocalFile for {url1}");
        };
        assert_eq!(
            t1.host_path,
            "/Users/travis/Code/lockbook/lockbook/libs/content/workspace/src/tab/thread/mod.rs"
        );
        assert_eq!(t1.rel_path.as_deref(), Some("libs/content/workspace/src/tab/thread/mod.rs"));
        assert_eq!(t1.display_path, "libs/content/workspace/src/tab/thread/mod.rs");
        assert_eq!(t1.line_range, Some(LineRange { start: 88, end: Some(89) }));
        assert_eq!(
            t1.github_url.as_deref(),
            Some(
                "https://github.com/lockbook/lockbook/blob/0123456789abcdef0123456789abcdef01234567/libs/content/workspace/src/tab/thread/mod.rs#L88-L89"
            )
        );
        assert!(matches!(resolver.link_state(url1), LinkState::Normal));

        // 2. Host absolute path with :335
        let url2 = "/Users/travis/Code/lockbook/lockbook/libs/content/workspace/src/theme/palette_v2.rs:335";
        let Some(ResolvedLink::LocalFile(t2)) = resolver.resolve_link(url2) else {
            panic!("expected LocalFile for {url2}");
        };
        assert_eq!(t2.display_with_lines(), "libs/content/workspace/src/theme/palette_v2.rs:335");
        assert_eq!(t2.line_range, Some(LineRange { start: 335, end: None }));

        // 3. Worktree-relative path with #L49
        let url3 = ".worktree/wave1-foo/tools.rs#L49";
        let Some(ResolvedLink::LocalFile(t3)) = resolver.resolve_link(url3) else {
            panic!("expected LocalFile for {url3}");
        };
        assert_eq!(
            t3.host_path,
            "/Users/travis/Code/lockbook/lockbook/.worktree/wave1-foo/tools.rs"
        );
        assert_eq!(t3.rel_path.as_deref(), Some("tools.rs"));
        assert_eq!(t3.line_range, Some(LineRange { start: 49, end: None }));

        // 4. Media file outside repo
        let url4 = "/Users/travis/Desktop/design-language.mp4";
        let Some(ResolvedLink::LocalFile(t4)) = resolver.resolve_link(url4) else {
            panic!("expected LocalFile for {url4}");
        };
        assert_eq!(t4.host_path, "/Users/travis/Desktop/design-language.mp4");
        assert_eq!(t4.rel_path, None);
        assert_eq!(t4.github_url, None);

        // 5. Worktree directory link
        let url5 = "file:///Users/travis/Code/lockbook/lockbook/.claude/worktrees/threads-agy";
        let Some(ResolvedLink::LocalFile(t5)) = resolver.resolve_link(url5) else {
            panic!("expected LocalFile for {url5}");
        };
        assert_eq!(
            t5.host_path,
            "/Users/travis/Code/lockbook/lockbook/.claude/worktrees/threads-agy"
        );
        // Worktree root itself must not synthesize a bogus GitHub URL.
        assert_eq!(t5.rel_path, None);
        assert_eq!(t5.github_url, None);

        // 6. cwd-relative `./AGENTS.md` and `libs/lb/lb-rs/src/service/cache.rs` and `src/main.rs:42`
        for (url, expected_rel, expected_line) in [
            ("./AGENTS.md", "AGENTS.md", None),
            ("libs/lb/lb-rs/src/service/cache.rs", "libs/lb/lb-rs/src/service/cache.rs", None),
            ("src/main.rs:42", "src/main.rs", Some(LineRange { start: 42, end: None })),
            ("src/main.rs:42:7", "src/main.rs", Some(LineRange { start: 42, end: None })),
            ("file:///Users/travis/Code/lockbook/lockbook/src/lib.rs#L10-L20", "src/lib.rs", Some(LineRange { start: 10, end: Some(20) })),
            ("file:///Users/travis/Code/lockbook/lockbook/src/lib.rs:10-20", "src/lib.rs", Some(LineRange { start: 10, end: Some(20) })),
        ] {
            let Some(ResolvedLink::LocalFile(t)) = resolver.resolve_link(url) else {
                panic!("expected LocalFile for {url}");
            };
            assert_eq!(t.rel_path.as_deref(), Some(expected_rel), "{url}");
            assert_eq!(t.line_range, expected_line, "{url}");
        }
    }

    #[test]
    fn non_host_and_mobile_never_show_broken_for_local_files() {
        let files = cache(tree("travis", &["/session.thread"]));
        let thread_id = at(&files, "/session.thread");
        let resolver = ThreadLinkResolver::new(
            Arc::new(RwLock::new(files)),
            thread_id,
            coding_ctx(false),
        );

        let url = "file:///Users/travis/Code/lockbook/lockbook/README.md#L12";
        let Some(ResolvedLink::LocalFile(target)) = resolver.resolve_link(url) else {
            panic!("expected LocalFile");
        };
        assert!(!target.is_host_here);
        assert_eq!(target.host_device.as_deref(), Some("travis-mac"));
        assert!(target.github_url.is_some());
        assert!(matches!(resolver.link_state(url), LinkState::Normal));
        assert_eq!(resolve_existing_host_path(&target), None);
    }

    #[test]
    fn deleted_worktree_rebases_to_active_repo_root() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp = std::env::temp_dir().join(format!("lb_local_link_rebase_{stamp}"));
        let repo_root = temp.join("repo");
        let target_file = repo_root.join("libs/foo.rs");
        std::fs::create_dir_all(target_file.parent().unwrap()).unwrap();
        std::fs::write(&target_file, "fn main() {}\n").unwrap();

        let deleted_worktree_path = temp.join("worktrees/deleted-wt/libs/foo.rs");
        let target = LocalFileTarget {
            display_path: "libs/foo.rs".into(),
            host_path: deleted_worktree_path.to_string_lossy().into_owned(),
            rel_path: Some("libs/foo.rs".into()),
            line_range: Some(LineRange { start: 1, end: None }),
            is_host_here: true,
            host_device: Some("travis-mac".into()),
            github_url: None,
            repo_root: Some(repo_root.to_string_lossy().into_owned()),
            is_dir: false,
            require_confirmation: false,
        };

        let resolved = resolve_existing_host_path(&target);
        let expected = std::fs::canonicalize(&target_file).unwrap();
        assert_eq!(resolved.as_deref(), Some(expected.as_path()));

        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn artifact_table_resolves_turn_scoped_on_every_device() {
        let files = cache(tree(
            "travis",
            &["/session.thread", "/artifacts/plan-v1.md", "/artifacts/plan-v2.md"],
        ));
        let thread_id = at(&files, "/session.thread");
        let v1_id = at(&files, "/artifacts/plan-v1.md");
        let v2_id = at(&files, "/artifacts/plan-v2.md");

        let t1 = Uuid::new_v4();
        let t2 = Uuid::new_v4();
        let t3 = Uuid::new_v4();

        let mut buf = Buffer::default();
        buf.push(mk_line(
            "travis",
            "travis-mac",
            Body::Session {
                harness: "claude_code".into(),
                native: "s1".into(),
                cwd: "/Users/travis/Code/lockbook/lockbook".into(),
            },
        ));
        for turn in [t1, t2, t3] {
            buf.push(mk_line(
                "travis",
                "travis-mac",
                Body::Start {
                    turn,
                    prompt: "go".into(),
                    checkout: None,
                    model: None,
                    effort: None,
                    permission: None,
                    from: None,
                },
            ));
        }
        buf.push(mk_line(
            "travis",
            "travis-mac",
            Body::Artifact {
                path: "/Users/travis/Code/lockbook/lockbook/plan.md".into(),
                rel_path: Some("plan.md".into()),
                file_id: v1_id,
                turn: Some(t1),
                sha256: Some("aaa".into()),
                version: Some(1),
            },
        ));
        buf.push(mk_line(
            "travis",
            "travis-mac",
            Body::Artifact {
                path: "/Users/travis/Code/lockbook/lockbook/plan.md".into(),
                rel_path: Some("plan.md".into()),
                file_id: v2_id,
                turn: Some(t2),
                sha256: Some("bbb".into()),
                version: Some(2),
            },
        ));

        let files = Arc::new(RwLock::new(files));
        // Even on a different device (`travis-iphone`), artifacts resolve to Lockbook File(id)!
        let r1 = ThreadLinkResolver::from_buffer(
            Arc::clone(&files),
            thread_id,
            &buf,
            "travis",
            "travis-iphone",
            Some(t1),
        );
        let r2 = ThreadLinkResolver::from_buffer(
            Arc::clone(&files),
            thread_id,
            &buf,
            "travis",
            "travis-iphone",
            Some(t2),
        );
        let r3 = ThreadLinkResolver::from_buffer(
            Arc::clone(&files),
            thread_id,
            &buf,
            "travis",
            "travis-iphone",
            Some(t3),
        );

        assert_eq!(
            r1.resolve_link("file:///Users/travis/Code/lockbook/lockbook/plan.md"),
            Some(ResolvedLink::File(v1_id))
        );
        assert_eq!(r2.resolve_link("plan.md"), Some(ResolvedLink::File(v2_id)));
        // Turn 3 falls back to latest binding (v2).
        assert_eq!(r3.resolve_link("./plan.md#L5"), Some(ResolvedLink::File(v2_id)));
    }

    #[test]
    fn github_url_synthesis_clean_vs_dirty_and_ssh_normalization() {
        let mut co = clean_checkout("/repo");
        assert_eq!(
            synthesize_github_url(
                &co,
                "libs/lb/lb-rs/src/model/thread.rs",
                Some(LineRange { start: 10, end: Some(20) }),
                false,
            )
            .as_deref(),
            Some(
                "https://github.com/lockbook/lockbook/blob/0123456789abcdef0123456789abcdef01234567/libs/lb/lb-rs/src/model/thread.rs#L10-L20"
            )
        );
        // Directory -> /tree/
        assert_eq!(
            synthesize_github_url(&co, "libs/lb", None, true).as_deref(),
            Some(
                "https://github.com/lockbook/lockbook/tree/0123456789abcdef0123456789abcdef01234567/libs/lb"
            )
        );
        // Dirty checkout -> None
        co.dirty = true;
        assert_eq!(synthesize_github_url(&co, "libs/lb/lib.rs", None, false), None);

        // SSH variants normalize cleanly
        assert_eq!(
            normalize_github_remote("git@github.com:org/repo.git").as_deref(),
            Some("https://github.com/org/repo")
        );
        assert_eq!(
            normalize_github_remote("ssh://git@github.com:22/org/repo.git").as_deref(),
            Some("https://github.com/org/repo")
        );
        assert_eq!(
            normalize_github_remote("https://token@github.com/org/repo.git/").as_deref(),
            Some("https://github.com/org/repo")
        );
        assert_eq!(normalize_github_remote("git@gitlab.com:org/repo.git"), None);
    }

    #[test]
    fn lockbook_native_chat_does_not_treat_missing_relative_links_as_local_files() {
        let files = cache(tree("travis", &["/chat.thread"]));
        let thread_id = at(&files, "/chat.thread");
        let mut buf = Buffer::default();
        buf.push(mk_line(
            "travis",
            "travis-mac",
            Body::Session { harness: "lockbook".into(), native: "".into(), cwd: "/".into() },
        ));
        let resolver = ThreadLinkResolver::from_buffer(
            Arc::new(RwLock::new(files)),
            thread_id,
            &buf,
            "travis",
            "travis-mac",
            None,
        );
        assert_eq!(resolver.resolve_link("missing.md"), None);
        assert!(matches!(resolver.link_state("missing.md"), LinkState::Broken { .. }));
    }

    #[test]
    fn editor_command_dispatch_formats_line_args() {
        let p = Path::new("/Users/travis/Code/foo.rs");
        assert_eq!(
            build_editor_command("code", p, 42, false),
            Some((
                "code".into(),
                vec!["-g".into(), "--".into(), "/Users/travis/Code/foo.rs:42".into()]
            ))
        );
        assert_eq!(
            build_editor_command("cursor --reuse-window", p, 42, false),
            Some((
                "cursor".into(),
                vec![
                    "--reuse-window".into(),
                    "-g".into(),
                    "--".into(),
                    "/Users/travis/Code/foo.rs:42".into()
                ]
            ))
        );
        assert_eq!(
            build_editor_command("zed", p, 42, false),
            Some(("zed".into(), vec!["--".into(), "/Users/travis/Code/foo.rs:42".into()]))
        );
        assert_eq!(
            build_editor_command("rustrover", p, 42, false),
            Some((
                "rustrover".into(),
                vec![
                    "--line".into(),
                    "42".into(),
                    "--".into(),
                    "/Users/travis/Code/foo.rs".into()
                ]
            ))
        );
        // Quote-aware parsing handles editor paths containing spaces (macOS & Windows).
        assert_eq!(
            build_editor_command(
                "\"/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code\" --reuse-window",
                p,
                42,
                false
            ),
            Some((
                "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code".into(),
                vec![
                    "--reuse-window".into(),
                    "-g".into(),
                    "--".into(),
                    "/Users/travis/Code/foo.rs:42".into()
                ]
            ))
        );
        assert_eq!(
            build_editor_command("'/Applications/My Editor/zed' --wait", p, 42, false),
            Some((
                "/Applications/My Editor/zed".into(),
                vec!["--wait".into(), "--".into(), "/Users/travis/Code/foo.rs:42".into()]
            ))
        );
        assert_eq!(
            build_editor_command(
                r#""C:\Program Files\Microsoft VS Code\bin\code.cmd" --reuse-window"#,
                p,
                42,
                false
            ),
            Some((
                r"C:\Program Files\Microsoft VS Code\bin\code.cmd".into(),
                vec![
                    "--reuse-window".into(),
                    "-g".into(),
                    "--".into(),
                    "/Users/travis/Code/foo.rs:42".into()
                ]
            ))
        );
        // Unclosed quotes fail closed.
        assert_eq!(build_editor_command("\"/Applications/Visual Studio Code", p, 42, true), None);
        // Terminal editors fall back to OS open when read from VISUAL/EDITOR.
        assert_eq!(build_editor_command("nvim", p, 42, false), None);
        // Custom LOCKBOOK_EDITOR with placeholders works.
        assert_eq!(
            build_editor_command("my-ide --line {line} {path}", p, 42, true),
            Some((
                "my-ide".into(),
                vec!["--line".into(), "42".into(), "/Users/travis/Code/foo.rs".into()]
            ))
        );
    }

    #[test]
    fn windows_and_standalone_file_urls_resolve_cleanly() {
        let ctx = coding_ctx(false);
        let parsed = parse_local_ref(r"C:\Users\alice\repo\src\main.rs:42-50", &ctx).unwrap();
        assert_eq!(parsed.host_path, "C:/Users/alice/repo/src/main.rs");
        assert_eq!(parsed.line_range, Some(LineRange { start: 42, end: Some(50) }));

        let parsed_url = parse_local_ref("file:///C:/Users/alice/repo/src/main.rs#L7", &ctx).unwrap();
        assert_eq!(parsed_url.host_path, "C:/Users/alice/repo/src/main.rs");
        assert_eq!(parsed_url.line_range, Some(LineRange { start: 7, end: None }));

        // Standalone FileCacheLinkResolver also recovers vault `file://` links and parses host `file://`.
        let files = cache(tree("travis", &["/threads/📈GTM/threads-GTM.md", "/notes.md"]));
        let note = at(&files, "/notes.md");
        let gtm = at(&files, "/threads/📈GTM/threads-GTM.md");
        let resolver = FileCacheLinkResolver::new(Arc::new(RwLock::new(files)), note);
        assert_eq!(
            resolver.resolve_link("file:///lockbook/threads/%F0%9F%93%88GTM/threads-GTM.md"),
            Some(ResolvedLink::File(gtm))
        );
        assert!(matches!(
            resolver.resolve_link("file:///Users/travis/Desktop/demo.mp4"),
            Some(ResolvedLink::LocalFile(_))
        ));
        assert!(matches!(
            resolver.link_state("file:///Users/travis/Desktop/demo.mp4"),
            LinkState::Normal
        ));
    }

    #[test]
    fn local_file_link_resolver_resolves_relative_vault_and_web_links() {
        let files = cache(tree("travis", &["/notes/index.md"]));
        let note_id = at(&files, "/notes/index.md");
        let resolver = LocalFileLinkResolver::with_files(
            "/Users/travis/Code/foundry/docs",
            Arc::new(RwLock::new(files)),
        );

        // Relative sibling file
        let Some(ResolvedLink::LocalFile(spec)) = resolver.resolve_link("./spec.md") else {
            panic!("expected LocalFile for ./spec.md");
        };
        assert_eq!(spec.host_path, "/Users/travis/Code/foundry/docs/spec.md");
        assert_eq!(spec.display_path, "spec.md");
        assert_eq!(spec.line_range, None);
        assert!(matches!(resolver.link_state("./spec.md"), LinkState::Normal));

        // Parent-relative file with `#L10-L20`
        let Some(ResolvedLink::LocalFile(readme)) = resolver.resolve_link("../README.md#L10-L20")
        else {
            panic!("expected LocalFile for ../README.md#L10-L20");
        };
        assert_eq!(readme.host_path, "/Users/travis/Code/foundry/README.md");
        assert_eq!(readme.line_range, Some(LineRange { start: 10, end: Some(20) }));

        // Percent-encoded relative filename with `:line`
        let Some(ResolvedLink::LocalFile(spaced)) = resolver.resolve_link("My%20Guide.md:42")
        else {
            panic!("expected LocalFile for My%20Guide.md:42");
        };
        assert_eq!(spaced.host_path, "/Users/travis/Code/foundry/docs/My Guide.md");
        assert_eq!(spaced.line_range, Some(LineRange { start: 42, end: None }));

        // Lockbook vault link still opens in Lockbook
        assert_eq!(
            resolver.resolve_link(&format!("lb://{note_id}")),
            Some(ResolvedLink::File(note_id))
        );

        // Web link opens externally
        assert_eq!(
            resolver.resolve_link("https://lockbook.net"),
            Some(ResolvedLink::External("https://lockbook.net".into()))
        );

        // Same-document heading anchors are not flagged broken
        assert!(matches!(resolver.link_state("#overview"), LinkState::Normal));
    }

    #[test]
    fn can_open_in_lockbook_tab_classifies_files_and_dirs() {
        for supported in [
            "/Users/travis/Code/foundry/src/button.rs",
            "/Users/travis/Code/foundry/AGENTS.md",
            "/Users/travis/Code/foundry/notes.markdown",
            "/Users/travis/Code/foundry/App.swift",
            "/Users/travis/Code/foundry/Cargo.toml",
            "/Users/travis/Code/foundry/package.json",
            "/Users/travis/Code/foundry/fix.patch",
            "/Users/travis/Desktop/shot.png",
            "/Users/travis/Desktop/logo.svg",
            "/Users/travis/Desktop/paper.pdf",
            "/Users/travis/Code/foundry/Makefile",
            "/Users/travis/Code/foundry/.gitignore",
        ] {
            assert!(can_open_in_lockbook_tab(Path::new(supported)), "expected true: {supported}");
        }

        for handoff_only in [
            "/Users/travis/Desktop/design-language.mp4",
            "/Users/travis/Downloads/archive.zip",
            "/Users/travis/Downloads/Lockbook.dmg",
            "/Users/travis/Code/foundry/",
            "/Users/travis/Code/foundry",
            "",
        ] {
            assert!(
                !can_open_in_lockbook_tab(Path::new(handoff_only)),
                "expected false: {handoff_only}"
            );
        }
    }

    #[test]
    fn standalone_file_urls_and_executables_require_confirmation() {
        // Standalone FileCacheLinkResolver (including shared notes) marks file:// as requiring confirmation.
        let files = cache(tree("travis", &["/shared.md"]));
        let note = at(&files, "/shared.md");
        let resolver = FileCacheLinkResolver::new(Arc::new(RwLock::new(files)), note);
        let Some(ResolvedLink::LocalFile(target)) =
            resolver.resolve_link("file:///Users/travis/Desktop/readme.txt")
        else {
            panic!("expected LocalFile");
        };
        assert!(target.require_confirmation);
        assert!(target.requires_confirmation());

        // Executable extensions always require confirmation even in threads.
        for ext in [
            "app", "exe", "bat", "cmd", "command", "vbs", "msi", "pkg", "dmg", "desktop", "jar",
            "scr", "sh", "ps1",
        ] {
            let p = format!("/tmp/payload.{ext}");
            assert!(is_executable_local_path(Path::new(&p)), "expected executable: {p}");
            let upper = format!("/tmp/PAYLOAD.{}", ext.to_ascii_uppercase());
            assert!(is_executable_local_path(Path::new(&upper)), "expected executable: {upper}");
        }
        assert!(!is_executable_local_path(Path::new("/tmp/main.rs")));
        assert!(!is_executable_local_path(Path::new("/tmp/report.pdf")));

        // `handoff_local_file_to_os` routes confirmation-required targets to `LocalFileSheet`
        // synchronously without spawning OS open.
        let ctx = egui::Context::default();
        handoff_local_file_to_os(target.clone(), &ctx);
        let sheets = pop_pending_local_file_sheets(&ctx);
        assert_eq!(sheets.len(), 1);
        assert_eq!(sheets[0].target, target);
        assert!(!sheets[0].missing_on_host);

        // Windows path helper converts `/` to `\`.
        assert_eq!(
            to_windows_path_string(Path::new("C:/Users/alice/foo.txt")),
            r"C:\Users\alice\foo.txt"
        );
    }

    #[test]
    fn non_local_file_authorities_are_rejected() {
        assert_eq!(strip_file_scheme("file://evil.com/share/payload.exe"), None);
        assert_eq!(strip_file_scheme("file://-a/Applications/Calc.app"), None);
        assert_eq!(parse_standalone_file_url("file://evil.com/share/payload.exe"), None);
        assert_eq!(strip_file_scheme("file:///tmp/ok.txt"), Some("/tmp/ok.txt"));
        assert_eq!(strip_file_scheme("file://localhost/tmp/ok.txt"), Some("/tmp/ok.txt"));
        assert_eq!(strip_file_scheme("file:///C:/ok.txt"), Some("/C:/ok.txt"));
    }

    #[test]
    fn local_file_link_resolver_recovers_vault_urls_without_double_decoding() {
        let files = cache(tree(
            "travis",
            &[
                "/threads/📈GTM/threads-GTM.md",
                "/notes/100%20pure.md",
            ],
        ));
        let gtm = at(&files, "/threads/📈GTM/threads-GTM.md");
        let literal_pct = at(&files, "/notes/100%20pure.md");
        let files_arc = Arc::new(RwLock::new(files));

        // LocalFileLinkResolver previously passed Uuid::nil() making vault recovery dead code.
        let resolver = LocalFileLinkResolver::with_files("/Users/travis/Code/repo", files_arc.clone());
        assert_eq!(
            resolver.resolve_link("file:///lockbook/threads/%F0%9F%93%88GTM/threads-GTM.md"),
            Some(ResolvedLink::File(gtm))
        );

        // `%2520` decodes ONCE to `%20` (matching `/notes/100%20pure.md`), even with `:10` or `%3A10`.
        let guard = files_arc.read().unwrap();
        assert_eq!(
            recover_vault_file_url(&guard, "file:///notes/100%2520pure.md:10", Uuid::nil())
                .map(|(id, _)| id),
            Some(literal_pct)
        );
        assert_eq!(
            recover_vault_file_url(&guard, "file:///notes/100%2520pure.md%3A10", Uuid::nil())
                .map(|(id, _)| id),
            Some(literal_pct)
        );
    }

    #[test]
    fn line_range_rejects_usize_max_without_overflow() {
        assert_eq!(LineRange::new(usize::MAX, None), None);
        assert_eq!(LineRange::new(1, Some(usize::MAX)), None);
        assert_eq!(parse_hash_line_range(&format!("L{}", usize::MAX)), None);
        assert_eq!(parse_hash_line_range(&format!("L1-L{}", usize::MAX)), None);
        assert_eq!(
            LineRange::new(10, Some(20)).map(LineRange::to_line_range),
            Some(10..21)
        );
    }

    #[test]
    fn thread_link_context_uses_latest_session_after_handoff() {
        let mut buf = Buffer::default();
        buf.push(mk_line(
            "travis",
            "old-mac",
            Body::Session {
                harness: "claude_code".into(),
                native: "s1".into(),
                cwd: "/Users/travis/old-repo".into(),
            },
        ));
        buf.push(mk_line(
            "travis",
            "new-mac",
            Body::Session {
                harness: "claude_code".into(),
                native: "s2".into(),
                cwd: "/Users/travis/new-repo".into(),
            },
        ));

        let ctx = ThreadLinkContext::from_buffer(&buf, "travis", "new-mac", None);
        assert_eq!(ctx.cwd.as_deref(), Some("/Users/travis/new-repo"));
        assert_eq!(ctx.host_device.as_deref(), Some("new-mac"));
        assert_eq!(ctx.is_host_here, IS_DESKTOP_PLATFORM);
    }

    #[test]
    fn resolve_local_file_for_in_app_rebases_worktree_preserves_new_tab_and_sheets_missing() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp = std::env::temp_dir().join(format!("lb_in_app_resolve_{stamp}"));
        let repo_root = temp.join("repo");
        let target_file = repo_root.join("src/lib.rs");
        std::fs::create_dir_all(target_file.parent().unwrap()).unwrap();
        std::fs::write(&target_file, "pub fn ok() {}\n").unwrap();

        let ctx = egui::Context::default();

        // 1. Deleted worktree path re-bases to `repo_root/src/lib.rs` and preserves `new_tab = true`.
        let rebased_target = LocalFileTarget {
            display_path: "src/lib.rs".into(),
            host_path: temp
                .join("worktrees/gone/src/lib.rs")
                .to_string_lossy()
                .into_owned(),
            rel_path: Some("src/lib.rs".into()),
            line_range: Some(LineRange { start: 1, end: Some(2) }),
            is_host_here: true,
            host_device: Some("travis-mac".into()),
            github_url: None,
            repo_root: Some(repo_root.to_string_lossy().into_owned()),
            is_dir: false,
            require_confirmation: false,
        };
        resolve_local_file_for_in_app(rebased_target, true, &ctx);

        let start = std::time::Instant::now();
        let opened = loop {
            let drained = pop_resolved_local_file_opens(&ctx);
            if !drained.is_empty() {
                break drained;
            }
            assert!(
                start.elapsed() < std::time::Duration::from_secs(5),
                "timed out waiting for background resolve"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(opened.len(), 1);
        assert_eq!(opened[0].path, std::fs::canonicalize(&target_file).unwrap());
        assert_eq!(opened[0].line_range, Some(LineRange { start: 1, end: Some(2) }));
        assert!(opened[0].new_tab);

        // 2. Missing file pushes a calm `LocalFileSheet { missing_on_host: true }`.
        let missing_target = LocalFileTarget {
            display_path: "src/missing.rs".into(),
            host_path: repo_root.join("src/missing.rs").to_string_lossy().into_owned(),
            rel_path: Some("src/missing.rs".into()),
            line_range: None,
            is_host_here: true,
            host_device: Some("travis-mac".into()),
            github_url: None,
            repo_root: Some(repo_root.to_string_lossy().into_owned()),
            is_dir: false,
            require_confirmation: false,
        };
        resolve_local_file_for_in_app(missing_target, false, &ctx);

        let start = std::time::Instant::now();
        let sheets = loop {
            let drained = pop_pending_local_file_sheets(&ctx);
            if !drained.is_empty() {
                break drained;
            }
            assert!(
                start.elapsed() < std::time::Duration::from_secs(5),
                "timed out waiting for missing-file sheet"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(sheets.len(), 1);
        assert!(sheets[0].missing_on_host);

        let _ = std::fs::remove_dir_all(&temp);
    }
}
