use std::cmp::Reverse;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use lb_rs::Uuid;
use serde_json::{Value, json};
use web_time::Instant;

use lb_rs::blocking::Lb;
use lb_rs::model::errors::{LbErr, LbErrKind};
use lb_rs::model::file::File;
use lb_rs::model::thread::Buffer;

use super::Wants;
use super::scope::{Grant, Scope, folder, normalize};
use super::text::{headings, outline, page, section_of, snippet, thread_text, truncate};
use crate::file_cache::link_id;

const SEARCH_HITS: usize = 20;
const LIST_CAP: usize = 200;
const LONG_NOTE: usize = 24 * 1024;
const INDEX_TTL: Duration = Duration::from_secs(30);
const SHORT_ID: usize = 8;
const INSTRUCTIONS_CAP: usize = 16 * 1024;
pub const ATTACH_MAX_BYTES: u64 = 25 * 1024 * 1024;

pub const INSTRUCTIONS: &str = "AGENTS.md";
const THREAD: &str = ".thread";

#[derive(Clone, Debug, PartialEq)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    pub output_schema: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Done { text: String, ok: bool },
    Abort { text: String },
}

impl Outcome {
    pub fn ok(text: impl Into<String>) -> Self {
        Self::Done { text: text.into(), ok: true }
    }

    pub fn err(text: impl Into<String>) -> Self {
        Self::Done { text: text.into(), ok: false }
    }
}

impl From<String> for Outcome {
    fn from(text: String) -> Self {
        Self::err(text)
    }
}

impl From<LbErr> for Outcome {
    fn from(err: LbErr) -> Self {
        Self::err(err.to_string())
    }
}

pub(super) type Answer = Result<String, Outcome>;

struct IndexedDoc {
    id: Uuid,
    path: String,
    path_lower: String,
    name_start: usize,
    content: String,
    lowercased_content: String,
    stamp: (u64, u64),
}

impl IndexedDoc {
    fn new(id: Uuid, path: String, content: String, stamp: (u64, u64)) -> Self {
        let (path_lower, name_start) = path_parts(&path);
        let lowercased_content = content.to_lowercase();
        Self { id, path, path_lower, name_start, content, lowercased_content, stamp }
    }

    fn set_path(&mut self, path: String) {
        if self.path != path {
            let (path_lower, name_start) = path_parts(&path);
            self.path = path;
            self.path_lower = path_lower;
            self.name_start = name_start;
        }
    }
}

fn path_parts(path: &str) -> (String, usize) {
    let path_lower = path.to_lowercase();
    let name_start = path_lower.rsplit_once('/').map_or(1, |(parent, _)| {
        if parent.is_empty() { 1 } else { parent.len() + 1 }
    });
    (path_lower, name_start)
}

#[derive(Default)]
struct SearchIndex {
    /// Last refresh timestamp per scope, so concurrent snapshots with the same
    /// scope reuse the warm index without re-scanning metadatas or decrypting files.
    built_scopes: HashMap<Scope, Instant>,
    docs: HashMap<Uuid, IndexedDoc>,
    #[cfg(test)]
    rebuilds: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct VaultCacheKey {
    writeable_path: String,
    root_id: Option<Uuid>,
}

fn shared_search_index(lb: &Lb) -> Arc<Mutex<SearchIndex>> {
    static CACHE: OnceLock<Mutex<HashMap<VaultCacheKey, Arc<Mutex<SearchIndex>>>>> =
        OnceLock::new();
    let key = VaultCacheKey {
        writeable_path: lb.get_config().writeable_path,
        root_id: lb.get_root().ok().map(|f| f.id),
    };
    let map = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|p| p.into_inner());
    guard
        .entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(SearchIndex::default())))
        .clone()
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct HitKey<'a> {
    tier: u8,
    filename_exact: Reverse<usize>,
    content_exact: Reverse<usize>,
    filename_partial: Reverse<usize>,
    path_matches: Reverse<usize>,
    content_matches: Reverse<usize>,
    path_lower: &'a str,
}

enum Resolved {
    Path(String),
    Id { id: Uuid, path: String },
}

impl Resolved {
    fn path(&self) -> &str {
        match self {
            Self::Path(path) | Self::Id { path, .. } => path,
        }
    }

    fn into_path(self) -> String {
        match self {
            Self::Path(path) | Self::Id { path, .. } => path,
        }
    }
}

pub struct Tools {
    lb: Lb,
    scope: Scope,
    thread: Option<Uuid>,
    host_roots: Vec<PathBuf>,
    index: Arc<Mutex<SearchIndex>>,
}

impl Tools {
    pub fn new(lb: Lb, scope: Scope) -> Self {
        let index = shared_search_index(&lb);
        Self { lb, scope, thread: None, host_roots: Vec::new(), index }
    }

    #[cfg(not(target_family = "wasm"))]
    pub(super) fn snapshot(&self) -> Self {
        Self {
            lb: self.lb.clone(),
            scope: self.scope.clone(),
            thread: self.thread,
            host_roots: Vec::new(),
            index: self.index.clone(),
        }
    }

    pub(super) fn set_thread(&mut self, thread: Option<Uuid>) {
        self.thread = thread;
    }

    pub fn set_host_roots(&mut self, roots: Vec<PathBuf>) {
        self.host_roots = roots;
    }

    pub fn attach_enabled(&self) -> bool {
        !self.host_roots.is_empty()
    }

    #[cfg(test)]
    pub(super) fn search_index_rebuilds(&self) -> usize {
        self.index
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .rebuilds
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    pub fn set_scope(&mut self, scope: Scope) {
        if self.scope != scope {
            self.scope = scope;
        }
    }

    pub fn call(&mut self, name: &str, args: &Value) -> Outcome {
        let answer = match name {
            "search" => self.search(args),
            "read" => self.read(args),
            "list" => self.list(args),
            "edit" => self.edit(args),
            "create" => self.create(args),
            "move" => self.mv(args),
            "delete" => self.delete(args),
            "attach" => self.attach(args),
            other => Err(format!("no tool named {other}").into()),
        };
        answer.map_or_else(|refused| refused, Outcome::ok)
    }

    pub(super) fn path_of(&self, id: Uuid) -> Option<String> {
        self.lb.get_path_by_id(id).ok()
    }

    pub fn instructions(&self) -> Vec<(String, String)> {
        let dir = self.scope.working_dir().unwrap_or_default();
        let mut found = Vec::new();
        for (i, _) in dir.match_indices('/') {
            let path = format!("{}{INSTRUCTIONS}", &dir[..=i]);
            let Ok(file) = self.lb.get_by_path(&path) else { continue };
            let Ok(bytes) = self.lb.read_document(file.id) else { continue };
            let Ok(text) = String::from_utf8(bytes) else { continue };
            if !text.trim().is_empty() {
                found.push((path, truncate(text.trim(), INSTRUCTIONS_CAP)));
            }
        }
        found
    }

    pub fn bytes(&self, path: &str) -> Result<Vec<u8>, String> {
        let resolved = self.resolve(path)?;
        let file = self.visible_resolved(&resolved)?;
        self.lb.read_document(file.id).map_err(|e| e.to_string())
    }

    fn put(&mut self, path: &str, bytes: &[u8]) -> Result<(String, Uuid), Outcome> {
        let path = self.free(path)?;
        let file = self.lb.create_at_path(&path)?;
        self.lb.write_document(file.id, bytes)?;
        if path.ends_with(".md") && !path.ends_with(THREAD) {
            if let Ok(text) = std::str::from_utf8(bytes) {
                self.index_upsert(file.id, &path, text.to_string());
            }
        }
        Ok((path, file.id))
    }

    fn index_upsert(&mut self, id: Uuid, path: &str, text: String) {
        if !path.ends_with(".md") || path.ends_with(THREAD) || !self.scope.visible(path) {
            return;
        }
        let stamp = self
            .lb
            .get_file_by_id(id)
            .map(|f| (f.last_modified, f.size_bytes))
            .unwrap_or((0, 0));
        let mut idx = self.index.lock().unwrap_or_else(|p| p.into_inner());
        idx.docs
            .insert(id, IndexedDoc::new(id, path.to_string(), text, stamp));
    }

    fn index_remove(&mut self, id: Uuid) {
        let mut idx = self.index.lock().unwrap_or_else(|p| p.into_inner());
        idx.docs.remove(&id);
    }

    fn index_move(&mut self, id: Uuid, is_folder: bool, from: &str, to: &str) {
        let mut idx = self.index.lock().unwrap_or_else(|p| p.into_inner());
        if !is_folder {
            if let Some(doc) = idx.docs.get_mut(&id) {
                doc.set_path(to.to_string());
                if let Ok(file) = self.lb.get_file_by_id(id) {
                    doc.stamp = (file.last_modified, file.size_bytes);
                }
            }
            return;
        }
        let old_prefix = folder(from);
        let new_prefix = folder(to);
        for doc in idx.docs.values_mut() {
            if let Some(rest) = doc.path.strip_prefix(&old_prefix) {
                let updated = format!("{new_prefix}{rest}");
                doc.set_path(updated);
            }
        }
    }

    fn resolve(&self, raw: &str) -> Result<Resolved, String> {
        let raw = raw.trim();
        if raw.starts_with('/') {
            return Ok(Resolved::Path(normalize(raw)));
        }
        let bare = raw.split(['#', '?']).next().unwrap_or_default();
        if let Some(id) = link_id(raw).or_else(|| Uuid::parse_str(bare).ok()) {
            return match self.lb.get_path_by_id(id) {
                Ok(path) if self.scope.visible(&path) => Ok(Resolved::Id { id, path }),
                Ok(path) => Err(format!("{raw} {}", self.scope.refusal(&path))),
                Err(_) => Err(format!("{raw} does not exist")),
            };
        }
        if bare.len() >= SHORT_ID && bare.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
            let prefix = bare.to_lowercase();
            let paths = self.lb.list_paths_with_ids(None);
            let mut found: Vec<(Uuid, String)> = paths
                .unwrap_or_default()
                .into_iter()
                .filter(|(id, path)| {
                    id.to_string().starts_with(&prefix) && self.scope.visible(path)
                })
                .collect();
            match found.len() {
                0 => {}
                1 => {
                    let (id, path) = found.remove(0);
                    return Ok(Resolved::Id { id, path });
                }
                _ => {
                    let listed: Vec<String> = found.into_iter().map(|(_, p)| p).collect();
                    return Err(format!("{raw} names several files:\n{}", listed.join("\n")));
                }
            }
        }
        Ok(Resolved::Path(normalize(raw)))
    }

    pub(super) fn target(&self, raw: &str) -> Result<String, String> {
        self.resolve(raw).map(Resolved::into_path)
    }

    pub(super) fn wants(&self, name: &str, args: &Value) -> Option<Wants> {
        if !matches!(name, "read" | "list" | "edit" | "create" | "move" | "delete" | "attach") {
            return None;
        }
        if name == "attach" && !self.attach_enabled() {
            return None;
        }
        let path = match name {
            "create" => normalize(&str_arg(args, "path")),
            "attach" => self.attach_dest_for_wants(args)?,
            _ => self.reach(&str_arg(args, "path"))?,
        };
        if self.scope.walled(&path) {
            return None;
        }
        // Fast path: when all paths the call touches are already in scope,
        // skip vault lookups entirely.
        match name {
            "read" | "list" if self.scope.allowed(&path) => return None,
            "edit" | "create" | "delete" | "attach" if self.scope.writable(&path) => return None,
            "move" => {
                let to = normalize(&str_arg(args, "to"));
                if to.ends_with('/') || self.scope.walled(&to) {
                    return None;
                }
                if self.scope.writable(&path) && self.scope.writable(&to) {
                    return None;
                }
            }
            _ => {}
        }
        let file = self.file_at(&path).ok()?;
        let (asks, touched) = match name {
            "read" => {
                file.filter(File::is_document)?;
                (format!("read {path}"), vec![(path, false)])
            }
            "list" => {
                file.filter(File::is_folder)?;
                let path = folder(&path);
                (format!("list {path}"), vec![(path, false)])
            }
            "edit" => {
                file.filter(File::is_document)?;
                if path.ends_with(THREAD) || str_arg(args, "old").is_empty() {
                    return None;
                }
                (format!("edit {path}"), vec![(path, true)])
            }
            "create" => {
                if file.is_some() || path.ends_with('/') || path.ends_with(THREAD) {
                    return None;
                }
                (format!("create {path}"), vec![(path, true)])
            }
            "attach" => {
                if path.ends_with('/')
                    || path.ends_with(THREAD)
                    || file.as_ref().is_some_and(File::is_folder)
                {
                    return None;
                }
                (format!("attach {path}"), vec![(path, true)])
            }
            "move" => {
                let file = file?;
                let to = normalize(&str_arg(args, "to"));
                if to.ends_with('/') || self.scope.walled(&to) || self.file_at(&to).ok()?.is_some()
                {
                    return None;
                }
                let refused = match file.is_document() {
                    true => extension(&path) != extension(&to),
                    false => self.holds_walls(&path),
                };
                if refused {
                    return None;
                }
                let path = if file.is_folder() { folder(&path) } else { path };
                (format!("move {path} to {to}"), vec![(path, true), (to, true)])
            }
            "delete" => {
                let file = file?;
                if file.is_folder() {
                    let children = self.lb.get_children(&file.id).ok()?;
                    if children.iter().any(|c| c.id != file.id) {
                        return None;
                    }
                }
                let path = if file.is_folder() { folder(&path) } else { path };
                (format!("delete {path}"), vec![(path, true)])
            }
            _ => return None,
        };
        let grants: Vec<Grant> = touched
            .into_iter()
            .filter(|(path, write)| match write {
                true => !self.scope.writable(path),
                false => !self.scope.allowed(path),
            })
            .map(|(path, write)| Grant { path, write })
            .collect();
        if grants.is_empty() {
            return None;
        }
        let around = grants
            .iter()
            .map(|grant| Grant { path: self.around(&grant.path), write: grant.write });
        let folders = tidy(around.collect());
        Some(Wants { asks, grants, folders })
    }

    fn reach(&self, raw: &str) -> Option<String> {
        let raw = raw.trim();
        if raw.starts_with('/') {
            return Some(normalize(raw));
        }
        let bare = raw.split(['#', '?']).next().unwrap_or_default();
        let id = link_id(raw).or_else(|| Uuid::parse_str(bare).ok())?;
        self.lb.get_path_by_id(id).ok()
    }

    fn around(&self, path: &str) -> String {
        let mut dir = match path.ends_with('/') {
            true => path.to_string(),
            false => folder(path.rsplit_once('/').map_or("/", |(dir, _)| dir)),
        };
        while dir != "/"
            && !self
                .file_at(&dir)
                .ok()
                .flatten()
                .is_some_and(|f| f.is_folder())
        {
            let parent = dir
                .trim_end_matches('/')
                .rsplit_once('/')
                .map_or("/", |(up, _)| up);
            dir = folder(parent);
        }
        dir
    }

    fn holds_walls(&self, path: &str) -> bool {
        let inside = folder(path);
        let Ok(paths) = self.lb.list_paths(None) else { return true };
        paths
            .iter()
            .any(|held| held.starts_with(&inside) && self.scope.walled(held))
    }

    pub(super) fn file_at(&self, path: &str) -> Result<Option<File>, String> {
        match self.lb.get_by_path(path) {
            Ok(file) => Ok(Some(file)),
            Err(e) if e.kind == LbErrKind::FileNonexistent => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn visible_file(&self, path: &str) -> Result<File, String> {
        if !self.scope.visible(path) {
            return Err(format!("{path} {}", self.scope.refusal(path)));
        }
        self.file_at(path)?.ok_or(format!("{path} does not exist"))
    }

    fn visible_resolved(&self, resolved: &Resolved) -> Result<File, String> {
        let path = resolved.path();
        if !self.scope.visible(path) {
            return Err(format!("{path} {}", self.scope.refusal(path)));
        }
        match resolved {
            Resolved::Id { id, .. } => self
                .lb
                .get_file_by_id(*id)
                .map_err(|_| format!("{path} does not exist")),
            Resolved::Path(path) => self.file_at(path)?.ok_or(format!("{path} does not exist")),
        }
    }

    fn writable_resolved(&self, resolved: &Resolved) -> Result<File, String> {
        let file = self.visible_resolved(resolved)?;
        let path = resolved.path();
        match self.scope.writable(path) {
            true => Ok(file),
            false => {
                Err(format!("{path} is read only; request_access asks the user to let you write"))
            }
        }
    }

    fn movable_resolved(&self, resolved: &Resolved) -> Result<File, String> {
        let file = self.writable_resolved(resolved)?;
        if file.is_document() {
            return Ok(file);
        }
        let path = resolved.path();
        let inside = folder(path);
        let paths = self.lb.list_paths(None).map_err(|e| e.to_string())?;
        let kept = |held: &String| held.starts_with(&inside) && !self.scope.visible(held);
        match paths.iter().any(kept) {
            true => Err(format!("{path} can't be moved whole; move what is in it one by one")),
            false => Ok(file),
        }
    }

    fn text_of(&self, file: &File, path: &str) -> Result<String, String> {
        let bytes = self.lb.read_document(file.id).map_err(|e| e.to_string())?;
        readable(path, bytes).ok_or(format!("{path} is not text"))
    }

    fn free(&self, path: &str) -> Result<String, Outcome> {
        let path = normalize(path);
        if path.ends_with('/') {
            return Err(Outcome::err("the path must name the note, not a folder"));
        }
        if self.scope.walled(&path) {
            return Err(Outcome::Abort {
                text: format!("the agent tried to write to {path}, which is kept away from agents"),
            });
        }
        if !self.scope.allowed(&path) {
            return Err(format!("{path} {}", self.scope.refusal(&path)).into());
        }
        if !self.scope.writable(&path) {
            let ask = "request_access asks the user to let you write";
            return Err(format!("{path} is in a folder you can only read; {ask}").into());
        }
        match self.file_at(&path)? {
            Some(_) => Err(format!("{path} already exists").into()),
            None => Ok(path),
        }
    }

    /// Ensures the shared, scope-restricted Markdown search index is populated
    /// and up to date. Only visible `.md` files inside `self.scope` are ever
    /// decrypted or read; untouched files are reused incrementally across TTL
    /// expirations, scope changes, and concurrent `Mcp::new` snapshots.
    fn ensure_index(&mut self) -> Result<HashMap<Uuid, String>, Outcome> {
        let paths: HashMap<Uuid, String> = self.lb.list_paths_with_ids(None)?.into_iter().collect();
        {
            let idx = self.index.lock().unwrap_or_else(|p| p.into_inner());
            if idx
                .built_scopes
                .get(&self.scope)
                .is_some_and(|built| built.elapsed() < INDEX_TTL)
            {
                return Ok(paths);
            }
        }

        let md_stamps: HashMap<Uuid, (u64, u64)> = self
            .lb
            .list_metadatas()?
            .into_iter()
            .filter(|m| m.is_document() && m.name.ends_with(".md"))
            .map(|m| (m.id, (m.last_modified, m.size_bytes)))
            .collect();

        let visible: Vec<(Uuid, String, (u64, u64))> = paths
            .iter()
            .filter_map(|(&id, path)| {
                let &stamp = md_stamps.get(&id)?;
                if path.ends_with(THREAD) || !self.scope.visible(path) {
                    return None;
                }
                Some((id, path.clone(), stamp))
            })
            .collect();

        let to_read: Vec<(Uuid, String, (u64, u64))> = {
            let mut idx = self.index.lock().unwrap_or_else(|p| p.into_inner());
            // Remove documents that no longer exist in the vault while preserving
            // warm entries for other scopes in the same vault.
            idx.docs.retain(|id, _| paths.contains_key(id));

            let mut missing_or_stale = Vec::new();
            for (id, path, stamp) in visible {
                if let Some(existing) = idx.docs.get_mut(&id) {
                    if existing.stamp == stamp {
                        existing.set_path(path);
                        continue;
                    }
                }
                missing_or_stale.push((id, path, stamp));
            }
            missing_or_stale
        };

        let lb = &self.lb;
        let read_one = |(id, path, stamp): (Uuid, String, (u64, u64))| {
            let bytes = lb.read_document(id).ok()?;
            let content = String::from_utf8(bytes).ok()?;
            Some(IndexedDoc::new(id, path, content, stamp))
        };

        #[cfg(not(target_family = "wasm"))]
        let loaded: Vec<IndexedDoc> = if to_read.len() >= 8 {
            use rayon::prelude::*;
            to_read.into_par_iter().filter_map(read_one).collect()
        } else {
            to_read.into_iter().filter_map(read_one).collect()
        };

        #[cfg(target_family = "wasm")]
        let loaded: Vec<IndexedDoc> = to_read.into_iter().filter_map(read_one).collect();

        let mut idx = self.index.lock().unwrap_or_else(|p| p.into_inner());
        for doc in loaded {
            idx.docs.insert(doc.id, doc);
        }
        if idx.built_scopes.len() > 64 {
            idx.built_scopes.retain(|_, built| built.elapsed() < INDEX_TTL);
        }
        idx.built_scopes.insert(self.scope.clone(), Instant::now());
        #[cfg(test)]
        {
            idx.rebuilds += 1;
        }
        Ok(paths)
    }

    fn search(&mut self, args: &Value) -> Answer {
        let query = str_arg(args, "query");
        let normalized_query = query.trim().to_lowercase();
        if normalized_query.is_empty() {
            return Err(Outcome::err("search needs a query"));
        }
        let within = str_arg(args, "folder");
        let within = match within.is_empty() {
            true => None,
            false => Some(folder(&self.target(&within)?)),
        };
        if let Some(within) = within.as_ref().filter(|w| !self.scope.visible(w)) {
            return Err(format!("{within} {}", self.scope.refusal(within)).into());
        }

        let paths = self.ensure_index()?;
        let idx = self.index.lock().unwrap_or_else(|p| p.into_inner());
        let words: Vec<&str> = normalized_query.split_whitespace().collect();

        struct ScoredHit<'a> {
            key: HitKey<'a>,
            doc: &'a IndexedDoc,
            snippet_at: Option<usize>,
        }

        let mut scored: Vec<ScoredHit<'_>> = Vec::new();
        let mut matched_words = vec![false; words.len()];

        for doc in idx.docs.values() {
            // A cached hit may have moved or been deleted since the index was built.
            if paths.get(&doc.id) != Some(&doc.path)
                || doc.path.ends_with(THREAD)
                || !self.scope.visible(&doc.path)
                || within.as_ref().is_some_and(|f| !doc.path.starts_with(f))
            {
                continue;
            }
            matched_words.fill(false);
            let path_matches =
                collect_matches(&doc.path_lower, &normalized_query, &words, &mut matched_words);
            let content_matches = collect_matches(
                &doc.lowercased_content,
                &normalized_query,
                &words,
                &mut matched_words,
            );
            if !matched_words.iter().all(|&m| m)
                || (path_matches.is_empty() && content_matches.is_empty())
            {
                continue;
            }

            let filename_exact = path_matches
                .iter()
                .filter(|m| m.exact && m.end > doc.name_start)
                .count();
            let filename_partial = path_matches
                .iter()
                .filter(|m| !m.exact && m.end > doc.name_start)
                .count();
            let content_exact = content_matches.iter().filter(|m| m.exact).count();

            let tier = if filename_exact > 0 {
                0
            } else if content_exact > 0 {
                1
            } else if filename_partial > 0 {
                2
            } else {
                3
            };

            let hit = content_matches
                .iter()
                .find(|m| m.exact)
                .or(content_matches.first())
                .map(|m| m.start);

            scored.push(ScoredHit {
                key: HitKey {
                    tier,
                    filename_exact: Reverse(filename_exact),
                    content_exact: Reverse(content_exact),
                    filename_partial: Reverse(filename_partial),
                    path_matches: Reverse(path_matches.len()),
                    content_matches: Reverse(content_matches.len()),
                    path_lower: doc.path_lower.as_str(),
                },
                doc,
                snippet_at: hit,
            });
        }

        if scored.is_empty() {
            return Ok("no matches".into());
        }
        scored.sort_by(|a, b| a.key.cmp(&b.key));
        let total = scored.len();
        let mut out = Vec::with_capacity(total.min(SEARCH_HITS) + 1);
        for hit in scored.into_iter().take(SEARCH_HITS) {
            match hit.snippet_at {
                Some(at) => {
                    let at = at.min(hit.doc.content.len());
                    out.push(format!("{}\n  {}", hit.doc.path, snippet(&hit.doc.content, at)));
                }
                None => out.push(hit.doc.path.clone()),
            }
        }
        if total > SEARCH_HITS {
            out.push(format!("({} more; narrow the query or pass a folder)", total - SEARCH_HITS));
        }
        Ok(out.join("\n"))
    }

    fn read(&mut self, args: &Value) -> Answer {
        let raw = str_arg(args, "path");
        let resolved = self.resolve(&raw)?;
        let file = self.visible_resolved(&resolved)?;
        let path = resolved.into_path();
        if file.is_folder() {
            return Err(format!("{path} is a folder; list it instead").into());
        }
        if shown(&path) {
            let kb = self.lb.read_document(file.id)?.len().div_ceil(1024);
            let kind = if pictured(&path) { "a picture" } else { "a PDF" };
            return Ok(format!("{path} is {kind}, {kb} KB."));
        }
        let text = self.text_of(&file, &path)?;
        let section = str_arg(args, "section");
        if !section.is_empty() {
            return match section_of(&text, &section) {
                Some(s) => Ok(s),
                None if headings(&text).is_empty() => {
                    Err(format!("{path} has no headings; read it without section").into())
                }
                None => {
                    let outline = outline(&text);
                    Err(format!("no heading matching {section:?}; headings:\n{outline}").into())
                }
            };
        }
        let line = args.get("line").and_then(Value::as_u64).unwrap_or(0) as usize;
        if line > 1 {
            return Ok(page(&path, &text, line));
        }
        if let Some(linked) = fragment(&raw) {
            let spaced = linked.replace('-', " ");
            if let Some(s) = section_of(&text, &linked).or_else(|| section_of(&text, &spaced)) {
                return Ok(s);
            }
        }
        if text.len() > LONG_NOTE && headings(&text).is_empty() {
            return Ok(page(&path, &text, 1));
        }
        if text.len() > LONG_NOTE {
            return Ok(format!(
                "{path} is long ({} chars). Headings:\n{}\nRead one with the section argument.",
                text.chars().count(),
                outline(&text)
            ));
        }
        Ok(text)
    }

    fn list(&mut self, args: &Value) -> Answer {
        let raw = str_arg(args, "path");
        let (path, file) = match (raw.is_empty(), self.scope.working_dir()) {
            (true, Some(dir)) => {
                let dir = dir.to_string();
                let file = self.visible_file(&dir)?;
                (dir, file)
            }
            (true, None) => return Err(Outcome::err("there is no folder to list")),
            (false, _) => {
                let resolved = self.resolve(&raw)?;
                let file = self.visible_resolved(&resolved)?;
                (folder(resolved.path()), file)
            }
        };
        if !file.is_folder() {
            return Err(format!("{path} is a document; read it instead").into());
        }
        let mut children = self.lb.get_children(&file.id)?;
        children.retain(|c| c.id != file.id && self.scope.visible(&format!("{path}{}", c.name)));
        children.sort_by(|a, b| {
            b.is_folder()
                .cmp(&a.is_folder())
                .then_with(|| a.name.cmp(&b.name))
        });
        let total = children.len();
        let mut lines: Vec<String> = children
            .iter()
            .take(LIST_CAP)
            .map(|c| if c.is_folder() { format!("{}/", c.name) } else { c.name.clone() })
            .collect();
        if total > LIST_CAP {
            lines.push(format!("({} more; search instead)", total - LIST_CAP));
        }
        if lines.is_empty() {
            return Ok("(empty)".into());
        }
        Ok(lines.join("\n"))
    }

    fn edit(&mut self, args: &Value) -> Answer {
        let resolved = self.resolve(&str_arg(args, "path"))?;
        let old = str_arg(args, "old");
        let new = str_arg(args, "new");
        let all = args.get("all").and_then(Value::as_bool).unwrap_or(false);
        if old.is_empty() {
            return Err(Outcome::err("old must not be empty; use create for a new note"));
        }
        let path = resolved.path();
        if path.ends_with(THREAD) {
            return Err(
                format!("{path} is a thread, and a thread's contents can't be edited").into()
            );
        }
        let file = self.writable_resolved(&resolved)?;
        let path = resolved.into_path();
        if file.is_folder() {
            return Err(format!("{path} is a folder").into());
        }
        for _ in 0..8 {
            let (hmac, bytes) = self.lb.read_document_with_hmac(file.id)?;
            let text = String::from_utf8(bytes).map_err(|_| format!("{path} is not text"))?;
            let count = text.matches(&old).count();
            if count == 0 {
                let missing = "old text not found; read the note and copy it exactly";
                return Err(Outcome::err(missing));
            }
            if count > 1 && !all {
                let many = "include more context or pass all";
                return Err(format!("old text appears {count} times; {many}").into());
            }
            let edited = if all { text.replace(&old, &new) } else { text.replacen(&old, &new, 1) };
            match self.lb.safe_write(file.id, hmac, edited.as_bytes(), None) {
                Ok(_) => {
                    self.index_upsert(file.id, &path, edited);
                    let plural = if count == 1 { "" } else { "s" };
                    return Ok(format!("edited {path} ({count} replacement{plural})"));
                }
                Err(e) if e.kind == LbErrKind::ReReadRequired => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Err(Outcome::err("the note kept changing; try again"))
    }

    fn create(&mut self, args: &Value) -> Answer {
        let text = str_arg(args, "text");
        let path = str_arg(args, "path");
        if normalize(&path).ends_with(THREAD) {
            return Err(Outcome::err(
                "you can't create a thread; choose a name that doesn't end in .thread",
            ));
        }
        let (path, id) = self.put(&path, text.as_bytes())?;
        match self.lb.get_file_link_url(id) {
            Ok(link) => Ok(format!("created {path} ({link})")),
            Err(_) => Ok(format!("created {path}")),
        }
    }

    fn mv(&mut self, args: &Value) -> Answer {
        let resolved = self.resolve(&str_arg(args, "path"))?;
        let file = self.movable_resolved(&resolved)?;
        let path = resolved.into_path();
        let to = self.free(&str_arg(args, "to"))?;
        if file.is_document() && extension(&path) != extension(&to) {
            let keep = match extension(&path) {
                Some(ext) => format!("the new name must end in .{ext}"),
                None => "the new name must not have an extension".into(),
            };
            return Err(format!("a move can't change a file's extension; {keep}").into());
        }
        let (dir, name) = to.rsplit_once('/').unwrap_or_default();
        let dir = format!("{dir}/");
        let parent = match self.lb.get_by_path(&dir) {
            Ok(parent) => parent,
            Err(_) => self.lb.create_at_path(&dir)?,
        };
        if parent.id != file.parent {
            self.lb.move_file(&file.id, &parent.id)?;
        }
        if name != file.name {
            self.lb.rename_file(&file.id, name)?;
        }
        self.index_move(file.id, file.is_folder(), &path, &to);
        Ok(format!("moved {path} to {to}"))
    }

    fn delete(&mut self, args: &Value) -> Answer {
        let resolved = self.resolve(&str_arg(args, "path"))?;
        let file = self.writable_resolved(&resolved)?;
        let path = resolved.into_path();
        if file.is_folder() {
            let children = self.lb.get_children(&file.id)?;
            if children.iter().any(|c| c.id != file.id) {
                return Err(format!("{path} is not empty; delete what is in it first").into());
            }
        }
        self.lb.delete_file(&file.id)?;
        self.index_remove(file.id);
        Ok(format!("deleted {path}"))
    }

    fn attach_name(local_path: &str, name_arg: &str) -> Result<String, Outcome> {
        let chosen = if !name_arg.trim().is_empty() {
            name_arg.trim().to_string()
        } else {
            let p = std::path::Path::new(local_path);
            p.file_name()
                .and_then(|n| n.to_str())
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .ok_or_else(|| Outcome::err("attach could not determine a filename from local_path"))?
                .to_string()
        };
        if chosen.contains('/') || chosen.contains('\\') || chosen == "." || chosen == ".." {
            return Err(Outcome::err("name must be a single filename without path separators"));
        }
        if chosen.ends_with(THREAD) {
            return Err(Outcome::err(
                "you can't attach a .thread file; choose a name that doesn't end in .thread",
            ));
        }
        Ok(chosen)
    }

    fn default_attach_folder(&self) -> Result<String, Outcome> {
        if let Some(thread_id) = self.thread {
            if let Ok(Some(att_folder)) = self.lb.get_attachments_folder(&thread_id) {
                if let Ok(path) = self.lb.get_path_by_id(att_folder.id) {
                    return Ok(folder(&path));
                }
            }
            if let Ok(thread_path) = self.lb.get_path_by_id(thread_id) {
                let (parent, file_name) = thread_path.rsplit_once('/').unwrap_or(("", &thread_path));
                let stem = file_name.strip_suffix(THREAD).unwrap_or(file_name);
                let parent_prefix = if parent.is_empty() { "" } else { parent };
                if !stem.is_empty() {
                    let candidate = format!("{parent_prefix}/{stem}-attachments");
                    let blocked_by_doc = self
                        .file_at(&candidate)
                        .ok()
                        .flatten()
                        .is_some_and(|f| f.is_document());
                    if !blocked_by_doc {
                        return Ok(folder(&candidate));
                    }
                }
                return Ok(folder(&format!("{parent_prefix}/imports")));
            }
        }
        match self.scope.working_dir() {
            Some(dir) => Ok(folder(&format!("{dir}imports"))),
            None => Err(Outcome::err("attach needs a folder when there is no working directory")),
        }
    }

    fn attach_dest_for_wants(&self, args: &Value) -> Option<String> {
        if !self.attach_enabled() {
            return None;
        }
        let raw_local = str_arg(args, "local_path");
        let local_path = strip_local_file_scheme(raw_local.trim())?;
        if local_path.is_empty() {
            return None;
        }
        let name = Self::attach_name(&local_path, &str_arg(args, "name")).ok()?;
        let raw_folder = str_arg(args, "folder");
        let dest_folder = if raw_folder.trim().is_empty() {
            self.default_attach_folder().ok()?
        } else {
            let resolved = self
                .reach(raw_folder.trim())
                .unwrap_or_else(|| normalize(raw_folder.trim()));
            folder(&resolved)
        };
        Some(normalize(&format!("{dest_folder}{name}")))
    }

    fn attach(&mut self, args: &Value) -> Answer {
        if self.host_roots.is_empty() {
            return Err(Outcome::err(
                "attach is not enabled for this session (no allowed host roots configured)",
            ));
        }
        let raw_local = str_arg(args, "local_path");
        let local_path = strip_local_file_scheme(raw_local.trim())
            .filter(|p| !p.is_empty())
            .ok_or_else(|| Outcome::err("attach needs a valid local_path"))?;
        let name = Self::attach_name(&local_path, &str_arg(args, "name"))?;

        let raw_folder = str_arg(args, "folder");
        let dest_folder = if raw_folder.trim().is_empty() {
            self.default_attach_folder()?
        } else {
            let resolved = self.target(raw_folder.trim())?;
            folder(&resolved)
        };

        let dest_path = normalize(&format!("{dest_folder}{name}"));
        if dest_path.ends_with('/') {
            return Err(Outcome::err("the destination must name a file, not a folder"));
        }
        if self.scope.walled(&dest_path) {
            return Err(Outcome::Abort {
                text: format!(
                    "the agent tried to write to {dest_path}, which is kept away from agents"
                ),
            });
        }
        if !self.scope.allowed(&dest_path) {
            return Err(format!("{dest_path} {}", self.scope.refusal(&dest_path)).into());
        }
        if !self.scope.writable(&dest_path) {
            let ask = "request_access asks the user to let you write";
            return Err(format!("{dest_path} is in a folder you can only read; {ask}").into());
        }

        #[cfg(target_family = "wasm")]
        {
            return Err(Outcome::err("attach from local disk is not supported on web"));
        }

        #[cfg(not(target_family = "wasm"))]
        {
            use std::io::Read as _;

            let canon_roots: Vec<PathBuf> = self
                .host_roots
                .iter()
                .filter_map(|r| std::fs::canonicalize(r).ok())
                .collect();
            if canon_roots.is_empty() {
                return Err(Outcome::err("attach has no accessible host roots configured"));
            }

            let requested = Path::new(&local_path);
            let candidate = if requested.is_absolute() {
                requested.to_path_buf()
            } else {
                self.host_roots[0].join(requested)
            };
            let canon_path = std::fs::canonicalize(&candidate).map_err(|err| {
                Outcome::err(format!("could not read local file {local_path}: {err}"))
            })?;
            if !canon_roots.iter().any(|root| canon_path.starts_with(root)) {
                return Err(Outcome::err(format!(
                    "refused to attach {local_path}: path is outside the allowed host roots"
                )));
            }

            let meta = std::fs::metadata(&canon_path).map_err(|err| {
                Outcome::err(format!("could not read local file {local_path}: {err}"))
            })?;
            if !meta.is_file() {
                return Err(Outcome::err(format!("{local_path} is not a regular file")));
            }
            if meta.len() > ATTACH_MAX_BYTES {
                return Err(Outcome::err(format!(
                    "{local_path} is {} bytes, which exceeds the {} MiB attachment limit",
                    meta.len(),
                    ATTACH_MAX_BYTES / (1024 * 1024),
                )));
            }
            let file = std::fs::File::open(&canon_path).map_err(|err| {
                Outcome::err(format!("could not read local file {local_path}: {err}"))
            })?;
            let fmeta = file.metadata().map_err(|err| {
                Outcome::err(format!("could not read local file {local_path}: {err}"))
            })?;
            if !fmeta.is_file() {
                return Err(Outcome::err(format!("{local_path} is not a regular file")));
            }
            let mut bytes = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
            file.take(ATTACH_MAX_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|err| {
                    Outcome::err(format!("could not read local file {local_path}: {err}"))
                })?;
            if bytes.len() as u64 > ATTACH_MAX_BYTES {
                return Err(Outcome::err(format!(
                    "{local_path} is {} bytes, which exceeds the {} MiB attachment limit",
                    bytes.len(),
                    ATTACH_MAX_BYTES / (1024 * 1024),
                )));
            }

            let (verb, id) = match self.file_at(&dest_path)? {
                Some(existing) if existing.is_folder() => {
                    return Err(format!("{dest_path} is a folder").into());
                }
                Some(existing) => {
                    self.lb.write_document(existing.id, &bytes)?;
                    ("updated", existing.id)
                }
                None => {
                    let created = self.lb.create_at_path(&dest_path)?;
                    if let Err(err) = self.lb.write_document(created.id, &bytes) {
                        let _ = self.lb.delete_file(&created.id);
                        return Err(err.into());
                    }
                    ("attached", created.id)
                }
            };

            if dest_path.ends_with(".md") && !dest_path.ends_with(THREAD) {
                if let Ok(text) = std::str::from_utf8(&bytes) {
                    self.index_upsert(id, &dest_path, text.to_string());
                }
            }
            Ok(format!("{verb} {dest_path} (lb://{id})"))
        }
    }
}

fn is_windows_drive_path(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\')
}

fn strip_windows_file_slash(s: &str) -> &str {
    match s.strip_prefix('/') {
        Some(rest) if is_windows_drive_path(rest) => rest,
        _ => s,
    }
}

fn strip_colon_line_suffix(path: &str) -> &str {
    fn try_strip_digits(s: &str) -> Option<&str> {
        let seg_start = s.rfind(['/', '\\']).map_or(0, |i| i + 1);
        let tail_seg = &s[seg_start..];
        let (seg_head, tail) = tail_seg.rsplit_once(':')?;
        if seg_head.is_empty() || tail.is_empty() {
            return None;
        }
        // Protect bare Windows drive prefixes like `C:foo`.
        let head_len = seg_start + seg_head.len();
        if head_len <= 1 {
            return None;
        }
        let valid_tail = if let Some((a, b)) = tail.split_once('-') {
            !a.is_empty()
                && !b.is_empty()
                && a.bytes().all(|c| c.is_ascii_digit())
                && b.bytes().all(|c| c.is_ascii_digit())
        } else {
            tail.bytes().all(|c| c.is_ascii_digit())
        };
        valid_tail.then_some(&s[..head_len])
    }

    if let Some(once) = try_strip_digits(path) {
        if let Some(twice) = try_strip_digits(once) {
            return twice;
        }
        return once;
    }
    path
}

pub(super) fn strip_local_file_scheme(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    if raw
        .get(..7)
        .is_some_and(|head| head.eq_ignore_ascii_case("file://"))
    {
        let rest = &raw[7..];
        let after_authority = if rest
            .get(..10)
            .is_some_and(|h| h.eq_ignore_ascii_case("localhost/"))
        {
            &rest[9..]
        } else if rest.starts_with('/') || is_windows_drive_path(rest) {
            rest
        } else {
            return None;
        };
        let without_frag = after_authority
            .split_once('#')
            .map_or(after_authority, |(before, _)| before);
        if without_frag.is_empty() {
            return None;
        }
        let decoded = urlencoding::decode(without_frag)
            .map(|d| d.into_owned())
            .unwrap_or_else(|_| without_frag.to_string());
        let without_line = strip_colon_line_suffix(&decoded);
        let path = strip_windows_file_slash(without_line);
        return (!path.is_empty()).then(|| path.to_string());
    }

    let without_frag = raw.split_once('#').map_or(raw, |(before, _)| before);
    if without_frag.is_empty() {
        return None;
    }
    let without_line = strip_colon_line_suffix(without_frag);
    (!without_line.is_empty()).then(|| without_line.to_string())
}

struct MatchSpan {
    start: usize,
    end: usize,
    exact: bool,
}

fn collect_matches(
    haystack: &str, query: &str, words: &[&str], matched_words: &mut [bool],
) -> Vec<MatchSpan> {
    let mut matches = Vec::new();
    for (idx, _) in haystack.match_indices(query) {
        matches.push(MatchSpan { start: idx, end: idx + query.len(), exact: true });
    }
    for (wi, word) in words.iter().enumerate() {
        for (idx, _) in haystack.match_indices(word) {
            matched_words[wi] = true;
            if matches.iter().any(|m| idx >= m.start && idx < m.end) {
                continue;
            }
            matches.push(MatchSpan { start: idx, end: idx + word.len(), exact: false });
        }
    }
    matches
}

fn pictured(path: &str) -> bool {
    let name = path.to_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".svg"]
        .iter()
        .any(|ext| name.ends_with(ext))
}

fn shown(path: &str) -> bool {
    pictured(path) || path.to_lowercase().ends_with(".pdf")
}

fn extension(path: &str) -> Option<&str> {
    let name = path.rsplit('/').next().unwrap_or_default();
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => Some(ext),
        _ => None,
    }
}

fn tidy(mut grants: Vec<Grant>) -> Vec<Grant> {
    grants.sort_by(|a, b| a.path.cmp(&b.path).then(b.write.cmp(&a.write)));
    grants.dedup();
    let covers = |by: &Grant, of: &Grant| {
        by != of
            && (by.write || !of.write)
            && (of.path == by.path || (by.path.ends_with('/') && of.path.starts_with(&by.path)))
    };
    let kept: Vec<Grant> = grants
        .iter()
        .filter(|of| !grants.iter().any(|by| covers(by, of)))
        .cloned()
        .collect();
    kept
}

fn readable(path: &str, bytes: Vec<u8>) -> Option<String> {
    match path.ends_with(THREAD) {
        true => Some(thread_text(&Buffer::new(&bytes))),
        false => String::from_utf8(bytes).ok(),
    }
}

fn fragment(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let (_, fragment) = raw.split_once('#')?;
    (link_id(raw).is_some() && !fragment.is_empty()).then(|| fragment.replace("%20", " "))
}

pub(super) fn str_arg(args: &Value, key: &str) -> String {
    args.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

pub(super) fn schema(name: &str, description: &str, props: Value, required: &[&str]) -> ToolSchema {
    ToolSchema {
        name: name.into(),
        description: description.into(),
        parameters: json!({
            "type": "object",
            "properties": props,
            "required": required,
            "additionalProperties": false,
        }),
        output_schema: None,
    }
}

pub fn schemas() -> Vec<ToolSchema> {
    let file = "absolute path, or a link to the file (lb://… or https://…/open/…), or its id";
    vec![
        schema(
            "search",
            "Find Markdown notes by words in their names or contents. Every word must appear. Returns paths with snippets.",
            json!({
                "query": { "type": "string", "description": "words to look for" },
                "folder": { "type": "string", "description": "optional folder to search within" },
            }),
            &["query"],
        ),
        schema(
            "read",
            "Read a note, or any file of text such as a CSV. A long note answers with its headings and their sizes; pass section to read under one. A thread reads as a note with a heading per message. A picture or a PDF answers with its size.",
            json!({
                "path": { "type": "string", "description": file },
                "section": { "type": "string", "description": "optional heading to read under; a distinct part of it is enough" },
                "line": { "type": "integer", "description": "optional line to read from, for a long file without headings, such as a CSV; the reply says which lines it holds" },
            }),
            &["path"],
        ),
        schema(
            "list",
            "List a folder's notes and subfolders, one level deep. Defaults to the working directory.",
            json!({ "path": { "type": "string", "description": file } }),
            &[],
        ),
        schema(
            "edit",
            "Replace text in a note. old must match exactly once unless all is true.",
            json!({
                "path": { "type": "string", "description": file },
                "old": { "type": "string", "description": "exact text to replace" },
                "new": { "type": "string", "description": "replacement text" },
                "all": { "type": "boolean", "description": "replace every occurrence" },
            }),
            &["path", "old", "new"],
        ),
        schema(
            "create",
            "Create a note at an absolute path such as /folder/name.md, with optional initial text. Folders on the way are made. Answers with the path and a link to the note.",
            json!({ "path": { "type": "string" }, "text": { "type": "string" } }),
            &["path"],
        ),
        schema(
            "move",
            "Move a note or folder to a new absolute path. Renaming is a move to the new name in the same folder.",
            json!({
                "path": { "type": "string", "description": file },
                "to": { "type": "string", "description": "full destination path, name included" },
            }),
            &["path", "to"],
        ),
        schema(
            "delete",
            "Delete a note, or a folder that is empty.",
            json!({ "path": { "type": "string", "description": file } }),
            &["path"],
        ),
        schema(
            "attach",
            "Attach a local file (such as an image, PDF, or binary artifact) from host disk into Lockbook. Creates or updates the file in the target folder (defaulting to the active thread's attachments folder or imports/ in the working folder) and returns its vault path and lb://<id> link.",
            json!({
                "local_path": { "type": "string", "description": "path to the local file on host disk" },
                "name": { "type": "string", "description": "optional filename in Lockbook; defaults to the local file's name" },
                "folder": { "type": "string", "description": "optional absolute vault folder path, link, or id to place the attachment in" },
            }),
            &["local_path"],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tools_on_offer() {
        let names: Vec<String> = schemas().into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["search", "read", "list", "edit", "create", "move", "delete", "attach"]);
    }

    #[test]
    fn schemas_are_flat_and_closed() {
        for s in schemas() {
            assert_eq!(s.parameters["additionalProperties"], false, "{}", s.name);
            assert_eq!(s.parameters["type"], "object");
        }
    }

    #[test]
    fn a_links_heading_is_its_fragment() {
        let id = Uuid::new_v4();
        assert_eq!(fragment(&format!("lb://{id}#Next%20steps")), Some("Next steps".into()));
        assert_eq!(fragment(&format!("lb://{id}")), None);
        assert_eq!(fragment("/notes/c#.md"), None);
    }
}
