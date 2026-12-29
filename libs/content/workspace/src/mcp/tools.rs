use std::collections::HashMap;
use std::time::Duration;

use lb_rs::Uuid;
use serde_json::{Value, json};
use web_time::Instant;

use lb_rs::blocking::Lb;
use lb_rs::model::errors::{LbErr, LbErrKind};
use lb_rs::model::file::File;
use lb_rs::model::thread::Buffer;
use lb_rs::search::ContentSearcher;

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

pub const INSTRUCTIONS: &str = "AGENTS.md";
const THREAD: &str = ".thread";

#[derive(Clone, Debug, PartialEq)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub parameters: Value,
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

pub struct Tools {
    lb: Lb,
    scope: Scope,
    index: Option<(Instant, ContentSearcher)>,
}

impl Tools {
    pub fn new(lb: Lb, scope: Scope) -> Self {
        Self { lb, scope, index: None }
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    pub fn set_scope(&mut self, scope: Scope) {
        self.scope = scope;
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
        let path = self.target(path)?;
        let file = self.visible_file(&path)?;
        self.lb.read_document(file.id).map_err(|e| e.to_string())
    }

    fn put(&mut self, path: &str, bytes: &[u8]) -> Result<(String, Uuid), Outcome> {
        let path = self.free(path)?;
        let file = self.lb.create_at_path(&path)?;
        self.lb.write_document(file.id, bytes)?;
        self.index = None;
        Ok((path, file.id))
    }

    pub(super) fn target(&self, raw: &str) -> Result<String, String> {
        let raw = raw.trim();
        if raw.starts_with('/') {
            return Ok(normalize(raw));
        }
        let bare = raw.split(['#', '?']).next().unwrap_or_default();
        if let Some(id) = link_id(raw).or_else(|| Uuid::parse_str(bare).ok()) {
            return match self.lb.get_path_by_id(id) {
                Ok(path) if self.scope.visible(&path) => Ok(path),
                Ok(path) => Err(format!("{raw} {}", self.scope.refusal(&path))),
                Err(_) => Err(format!("{raw} does not exist")),
            };
        }
        if bare.len() >= SHORT_ID && bare.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
            let prefix = bare.to_lowercase();
            let paths = self.lb.list_paths_with_ids(None);
            let mut found: Vec<String> = paths
                .unwrap_or_default()
                .into_iter()
                .filter(|(id, path)| {
                    id.to_string().starts_with(&prefix) && self.scope.visible(path)
                })
                .map(|(_, path)| path)
                .collect();
            match found.len() {
                0 => {}
                1 => return Ok(found.remove(0)),
                _ => return Err(format!("{raw} names several files:\n{}", found.join("\n"))),
            }
        }
        Ok(normalize(raw))
    }

    pub(super) fn wants(&self, name: &str, args: &Value) -> Option<Wants> {
        let path = match name {
            "create" => normalize(&str_arg(args, "path")),
            _ => self.reach(&str_arg(args, "path"))?,
        };
        if self.scope.walled(&path) {
            return None;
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

    fn writable_file(&self, path: &str) -> Result<File, String> {
        let file = self.visible_file(path)?;
        match self.scope.writable(path) {
            true => Ok(file),
            false => {
                Err(format!("{path} is read only; request_access asks the user to let you write"))
            }
        }
    }

    fn movable_file(&self, path: &str) -> Result<File, String> {
        let file = self.writable_file(path)?;
        if file.is_document() {
            return Ok(file);
        }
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

    fn search(&mut self, args: &Value) -> Answer {
        let query = str_arg(args, "query");
        if query.trim().is_empty() {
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
        if self
            .index
            .as_ref()
            .is_none_or(|(built, _)| built.elapsed() >= INDEX_TTL)
        {
            let searcher = self.lb.content_searcher();
            self.index = Some((Instant::now(), searcher));
        }
        let (_, searcher) = self.index.as_mut().expect("built");
        searcher.query(&query);

        // A cached hit may have moved out of scope since the index was built.
        let paths: HashMap<_, _> = self.lb.list_paths_with_ids(None)?.into_iter().collect();
        let mut total = 0;
        let mut out = Vec::new();
        for result in searcher.results() {
            let path = match result.parent_path.as_str() {
                "/" => format!("/{}", result.filename),
                parent => format!("{parent}/{}", result.filename),
            };
            // todo: parth will revisit the idea of searching threads soon
            if paths.get(&result.id) != Some(&path)
                || path.ends_with(THREAD)
                || !self.scope.visible(&path)
                || within.as_ref().is_some_and(|f| !path.starts_with(f))
            {
                continue;
            }
            total += 1;
            if total > SEARCH_HITS {
                continue;
            }
            let matches = &result.content_matches;
            let hit = matches.iter().find(|m| m.exact).or(matches.first());
            let line = hit.and_then(|m| {
                let bytes = self.lb.read_document(result.id).ok()?;
                let text = String::from_utf8(bytes).ok()?;
                Some(format!("{path}\n  {}", snippet(&text, m.range.start)))
            });
            out.push(line.unwrap_or(path));
        }
        if total == 0 {
            return Ok("no matches".into());
        }
        if total > SEARCH_HITS {
            out.push(format!("({} more; narrow the query or pass a folder)", total - SEARCH_HITS));
        }
        Ok(out.join("\n"))
    }

    fn read(&mut self, args: &Value) -> Answer {
        let raw = str_arg(args, "path");
        let path = self.target(&raw)?;
        let file = self.visible_file(&path)?;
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
        let path = str_arg(args, "path");
        let path = match (path.is_empty(), self.scope.working_dir()) {
            (true, Some(dir)) => dir.to_string(),
            (true, None) => return Err(Outcome::err("there is no folder to list")),
            (false, _) => folder(&self.target(&path)?),
        };
        let file = self.visible_file(&path)?;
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
        let path = self.target(&str_arg(args, "path"))?;
        let old = str_arg(args, "old");
        let new = str_arg(args, "new");
        let all = args.get("all").and_then(Value::as_bool).unwrap_or(false);
        if old.is_empty() {
            return Err(Outcome::err("old must not be empty; use create for a new note"));
        }
        if path.ends_with(THREAD) {
            return Err(
                format!("{path} is a thread, and a thread's contents can't be edited").into()
            );
        }
        let file = self.writable_file(&path)?;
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
                    self.index = None;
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
        let path = self.target(&str_arg(args, "path"))?;
        let file = self.movable_file(&path)?;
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
        self.index = None;
        Ok(format!("moved {path} to {to}"))
    }

    fn delete(&mut self, args: &Value) -> Answer {
        let path = self.target(&str_arg(args, "path"))?;
        let file = self.writable_file(&path)?;
        if file.is_folder() {
            let children = self.lb.get_children(&file.id)?;
            if children.iter().any(|c| c.id != file.id) {
                return Err(format!("{path} is not empty; delete what is in it first").into());
            }
        }
        self.lb.delete_file(&file.id)?;
        self.index = None;
        Ok(format!("deleted {path}"))
    }
}

pub(super) fn pictured(path: &str) -> bool {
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
            "Read a note, or any file of text such as a CSV. A long note answers with its headings and their sizes; pass section to read under one. A thread reads as a note with a heading per message. A picture comes back as an image you can look at. A PDF answers with its size.",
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
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tools_on_offer() {
        let names: Vec<String> = schemas().into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["search", "read", "list", "edit", "create", "move", "delete"]);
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
