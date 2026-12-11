//! The librarian: search, read, list, edit, create, move, and delete over
//! the vault, every one of them behind the territory and none of them asking.
//! A walled path reads as nonexistent; creating or moving onto one ends the
//! run instead of answering, so a name collision cannot leak a name. The
//! thread's own file reads as nonexistent too, and its path is refused.

use std::time::{Duration, Instant};

use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat};
use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use lb_rs::model::errors::LbErrKind;
use lb_rs::model::file::File;
use lb_rs::model::file_metadata::FileType;
use lb_rs::model::path_ops::Filter;
use lb_rs::model::thread::{Body, Buffer, Item};
use resvg::{tiny_skia, usvg};
use serde_json::{Value, json};

use crate::context::truncate;
use crate::territory::{Territory, normalize};
use crate::tools::{ToolOutcome, Tools, pictured};
use crate::web;
use crate::wire::{Call, Media, PDF, ToolSchema};

const SEARCH_HITS: usize = 20;
const SNIPPET: usize = 80;
const LIST_CAP: usize = 200;
/// Above this, `read` answers with the outline unless a section was asked for.
const LONG_NOTE: usize = 24 * 1024;
/// A page of a long file without headings: under the cap on a tool result.
const PAGE: usize = 12 * 1024;
/// The largest PDF that is sent to a model.
const PDF_MAX: usize = 8 * 1024 * 1024;
/// The size a picture is brought down to for a model: about a megapixel.
const PICTURE_PIXELS: f32 = 1024.0 * 1024.0;
/// Characters of a message's first line that name its section of a thread.
const THREAD_HEADING: usize = 60;
const INDEX_TTL: Duration = Duration::from_secs(30);

/// The note a folder keeps its standing instructions in.
pub const INSTRUCTIONS: &str = "AGENTS.md";
/// Bytes of one such note that reach the prompt.
const INSTRUCTIONS_CAP: usize = 16 * 1024;

type Answer = Result<String, ToolOutcome>;

pub struct VaultTools {
    lb: Lb,
    /// The document holding the thread these tools serve.
    thread: Uuid,
    territory: Territory,
    index: Option<(Instant, Vec<Doc>)>,
    /// What people said and tools returned in this thread: where an address
    /// has to have come from to be downloaded.
    given: Vec<String>,
}

struct Doc {
    path: String,
    text: String,
}

impl VaultTools {
    pub fn new(lb: Lb, thread: Uuid) -> Self {
        let (territory, given) = (Territory::default(), Vec::new());
        Self { lb, thread, territory, index: None, given }
    }

    fn file_at(&self, path: &str) -> Result<Option<File>, String> {
        match self.lb.get_by_path(path) {
            Ok(file) => Ok(Some(file)),
            Err(e) if e.kind == LbErrKind::FileNonexistent => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    /// A file the model may touch. Walled and missing read the same.
    fn visible_file(&self, path: &str) -> Result<File, String> {
        if !self.territory.visible(path) {
            return Err(outside_or_missing(&self.territory, path));
        }
        self.file_at(path)?.ok_or(format!("{path} does not exist"))
    }

    fn loose_file(&self, path: &str) -> Result<File, String> {
        let file = self.visible_file(path)?;
        if file.is_document() {
            return Ok(file);
        }
        let inside = format!("{}/", path.trim_end_matches('/'));
        let paths = self.lb.list_paths(None).map_err(|e| e.to_string())?;
        let kept = |held: &String| held.starts_with(&inside) && !self.territory.visible(held);
        match paths.iter().any(kept) {
            true => Err(format!("{path} can't be moved or deleted whole; do it note by note")),
            false => Ok(file),
        }
    }

    /// What a file says, when it is text of any kind: a note, a CSV, JSON.
    fn text_of(&self, file: &File, path: &str) -> Result<String, String> {
        let bytes = self.lb.read_document(file.id).map_err(|e| e.to_string())?;
        if path.ends_with(".thread") {
            return Ok(thread_text(&Buffer::new(&bytes)));
        }
        String::from_utf8(bytes).map_err(|_| format!("{path} is not text"))
    }

    fn index(&mut self) -> &[Doc] {
        let fresh = self
            .index
            .as_ref()
            .is_some_and(|(built, _)| built.elapsed() < INDEX_TTL);
        if !fresh {
            let mut docs = Vec::new();
            let paths = self
                .lb
                .list_paths_with_ids(Some(Filter::DocumentsOnly))
                .unwrap_or_default();
            for (id, path) in paths {
                if !is_text(&path) || !self.territory.visible(&path) {
                    continue;
                }
                let Ok(bytes) = self.lb.read_document(id) else { continue };
                let text = if path.ends_with(".thread") {
                    thread_text(&Buffer::new(&bytes))
                } else {
                    String::from_utf8_lossy(&bytes).into_owned()
                };
                docs.push(Doc { path, text });
            }
            self.index = Some((Instant::now(), docs));
        }
        &self.index.as_ref().expect("built").1
    }

    fn search(&mut self, args: &Value) -> Answer {
        let query = str_arg(args, "query").trim().to_lowercase();
        let folder = str_arg(args, "folder");
        let folder = (!folder.is_empty()).then(|| normalize(&format!("{folder}/")));
        let words: Vec<&str> = query.split_whitespace().collect();
        if words.is_empty() {
            return Err(ToolOutcome::err("search needs a query"));
        }
        let mut hits: Vec<(i32, String, String)> = Vec::new();
        for doc in self.index() {
            if folder
                .as_ref()
                .is_some_and(|f| !doc.path.starts_with(f.as_str()))
            {
                continue;
            }
            let path_lower = doc.path.to_lowercase();
            let mut score = 0;
            if words.iter().all(|w| path_lower.contains(w)) {
                score += 4;
            }
            let phrase_at = find_ci(&doc.text, &query);
            if phrase_at.is_some() {
                score += 3;
            }
            let word_hits: Vec<usize> =
                words.iter().filter_map(|w| find_ci(&doc.text, w)).collect();
            if word_hits.len() == words.len() {
                score += 1;
            }
            if score == 0 && word_hits.is_empty() {
                continue;
            }
            let at = phrase_at.or_else(|| word_hits.iter().copied().min());
            let snippet = at.map(|i| snippet(&doc.text, i)).unwrap_or_default();
            hits.push((score, doc.path.clone(), snippet));
        }
        hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        if hits.is_empty() {
            return Ok("no matches".into());
        }
        let total = hits.len();
        let mut out: Vec<String> = hits
            .into_iter()
            .take(SEARCH_HITS)
            .map(
                |(_, path, snippet)| {
                    if snippet.is_empty() { path } else { format!("{path}\n  {snippet}") }
                },
            )
            .collect();
        if total > SEARCH_HITS {
            out.push(format!("({} more; narrow the query or pass a folder)", total - SEARCH_HITS));
        }
        Ok(out.join("\n"))
    }

    fn read(&mut self, args: &Value) -> Answer {
        let path = normalize(&str_arg(args, "path"));
        if path.to_lowercase().ends_with(".pdf") {
            let kb = self.pdf(&path)?.len().div_ceil(1024);
            return Ok(format!("{path} is a PDF, {kb} KB."));
        }
        if pictured(&path) {
            let picture = self.pixels(&path)?;
            let (w, h) = (picture.width(), picture.height());
            return Ok(format!("{path} is a picture, {w} by {h}."));
        }
        let file = self.visible_file(&path)?;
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
        // With no headings to read by, a long file is read a page at a time.
        let line = args.get("line").and_then(Value::as_u64).unwrap_or(0) as usize;
        if line > 1 || (text.len() > LONG_NOTE && headings(&text).is_empty()) {
            return Ok(page(&path, &text, line.max(1)));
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

    /// The PDF at `path`, if it is small enough to send whole.
    fn pdf(&self, path: &str) -> Result<Vec<u8>, String> {
        let file = self.visible_file(path)?;
        let bytes = self.lb.read_document(file.id).map_err(|e| e.to_string())?;
        if bytes.len() > PDF_MAX {
            let mb = bytes.len() / (1024 * 1024);
            return Err(format!("{path} is {mb} MB, too large to show"));
        }
        Ok(bytes)
    }

    /// The picture at `path`, decoded; a drawing is drawn on white.
    fn pixels(&self, path: &str) -> Result<DynamicImage, String> {
        let file = self.visible_file(path)?;
        let bytes = self.lb.read_document(file.id).map_err(|e| e.to_string())?;
        let unreadable = || format!("{path} could not be read as a picture");
        if !path.to_lowercase().ends_with(".svg") {
            return image::load_from_memory(&bytes).map_err(|_| unreadable());
        }
        let tree = usvg::Tree::from_data(&bytes, &Default::default()).map_err(|_| unreadable())?;
        let size = tree.size();
        let scale = (PICTURE_PIXELS / (size.width() * size.height()))
            .sqrt()
            .min(4.0);
        let (w, h) = ((size.width() * scale).ceil() as u32, (size.height() * scale).ceil() as u32);
        let mut pixmap = tiny_skia::Pixmap::new(w.max(1), h.max(1)).ok_or_else(unreadable)?;
        pixmap.fill(tiny_skia::Color::WHITE);
        resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
        let png = pixmap.encode_png().map_err(|_| unreadable())?;
        image::load_from_memory(&png).map_err(|_| unreadable())
    }

    /// An address the model composed could carry what it has read out with
    /// it, so only one that was given to it is reached.
    fn given_url(&self, args: &Value) -> Result<String, ToolOutcome> {
        let url = str_arg(args, "url");
        let bare = url.trim_end_matches('/');
        if bare.is_empty() || !self.given.iter().any(|text| text.contains(bare)) {
            return Err(ToolOutcome::err(format!(
                "{url} is not an address the user gave or a search, a page, or a note contained"
            )));
        }
        Ok(url)
    }

    /// Keeps the file at a web address: at `to` when asked, else in the
    /// thread's imports folder under the name it came with.
    fn download(&mut self, args: &Value) -> Answer {
        let url = self.given_url(args)?;
        let (name, bytes) = web::download(&url)?;
        let to = str_arg(args, "to");
        let path = if to.is_empty() {
            self.keep(&name, &bytes)?
        } else {
            let to = self.free(&to)?;
            let file = self.lb.create_at_path(&to)?;
            self.lb.write_document(file.id, &bytes)?;
            to
        };
        self.index = None;
        Ok(format!("saved {path} ({} KB)", bytes.len().div_ceil(1024)))
    }

    fn list(&mut self, args: &Value) -> Answer {
        let path = str_arg(args, "path");
        let path = if path.is_empty() {
            self.territory.working_dir.clone()
        } else {
            normalize(&format!("{path}/"))
        };
        let file = self.visible_file(&path)?;
        if file.file_type != FileType::Folder {
            return Err(format!("{path} is a document; read it instead").into());
        }
        let mut children = self.lb.get_children(&file.id)?;
        children.retain(|c| self.territory.visible(&format!("{path}{}", c.name)));
        children.sort_by(|a, b| {
            (b.file_type == FileType::Folder)
                .cmp(&(a.file_type == FileType::Folder))
                .then_with(|| a.name.cmp(&b.name))
        });
        let total = children.len();
        let mut lines: Vec<String> = children
            .iter()
            .take(LIST_CAP)
            .map(|c| {
                if c.file_type == FileType::Folder {
                    format!("{}/", c.name)
                } else {
                    c.name.clone()
                }
            })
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
        let path = normalize(&str_arg(args, "path"));
        let old = str_arg(args, "old");
        let new = str_arg(args, "new");
        let all = args.get("all").and_then(Value::as_bool).unwrap_or(false);
        if old.is_empty() {
            return Err(ToolOutcome::err("old must not be empty; use create for a new note"));
        }
        let file = self.visible_file(&path)?;
        if path.ends_with(".thread") {
            return Err(format!("{path} is not an editable note").into());
        }
        for _ in 0..8 {
            let (hmac, bytes) = self.lb.read_document_with_hmac(file.id)?;
            let text = String::from_utf8(bytes).map_err(|_| format!("{path} is not text"))?;
            let count = text.matches(&old).count();
            if count == 0 {
                let missing = "old text not found; read the note and copy it exactly";
                return Err(ToolOutcome::err(missing));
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
        Err(ToolOutcome::err("the note kept changing; try again"))
    }

    fn create(&mut self, args: &Value) -> Answer {
        let path = self.free(&str_arg(args, "path"))?;
        let file = self.lb.create_at_path(&path)?;
        self.lb
            .write_document(file.id, str_arg(args, "text").as_bytes())?;
        self.index = None;
        Ok(format!("created {path}"))
    }

    fn mv(&mut self, args: &Value) -> Answer {
        let path = normalize(&str_arg(args, "path"));
        let file = self.loose_file(&path)?;
        let to = self.free(&str_arg(args, "to"))?;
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

    /// The path to write a new file at, where it is free and in territory;
    /// otherwise what stops it. A walled target aborts the run so a collision
    /// cannot reveal a name.
    fn free(&self, path: &str) -> Result<String, ToolOutcome> {
        let path = normalize(path);
        if path.ends_with('/') {
            return Err(ToolOutcome::err("the path must name the note, not a folder"));
        }
        if self.territory.walled(&path) {
            return Err(ToolOutcome::Abort {
                text: format!("the agent tried to write to {path}, which is kept away from agents"),
            });
        }
        if !self.territory.allowed(&path) {
            return Err(outside_or_missing(&self.territory, &path).into());
        }
        if self.territory.own(&path) {
            return Err(format!("{path} is taken; choose another path").into());
        }
        match self.file_at(&path)? {
            Some(_) => Err(format!("{path} already exists").into()),
            None => Ok(path),
        }
    }

    fn delete(&mut self, args: &Value) -> Answer {
        let path = normalize(&str_arg(args, "path"));
        let file = self.loose_file(&path)?;
        self.lb.delete_file(&file.id)?;
        self.index = None;
        Ok(format!("deleted {path}"))
    }

    /// Beside the thread, where a pasted picture goes; a taken name gets a
    /// number.
    fn keep(&mut self, name: &str, bytes: &[u8]) -> Result<String, String> {
        let (stem, ext) = name.rsplit_once('.').unwrap_or((name, "bin"));
        let folder = format!("{}imports/", self.territory.working_dir);
        let taken = |path: &str| self.lb.get_by_path(path).is_ok();
        let numbered = (2..).map(|n| format!("{folder}{stem}-{n}.{ext}"));
        let mut paths = std::iter::once(format!("{folder}{name}")).chain(numbered);
        let path = paths.find(|path| !taken(path)).unwrap_or_default();
        let file = self.lb.create_at_path(&path).map_err(|e| e.to_string())?;
        self.lb
            .write_document(file.id, bytes)
            .map_err(|e| e.to_string())?;
        self.index = None;
        Ok(path)
    }
}

impl Tools for VaultTools {
    fn schemas(&self) -> Vec<ToolSchema> {
        schemas()
    }

    fn prepare(&mut self, working_dir: &str, given: Vec<String>) {
        let mut territory = Territory::load(&self.lb, working_dir);
        territory.own = self.lb.get_path_by_id(self.thread).ok();
        if territory != self.territory {
            self.index = None;
        }
        self.territory = territory;
        self.given = given;
    }

    fn call(&mut self, call: &Call) -> ToolOutcome {
        let args = &call.args;
        let answer = match call.name.as_str() {
            "search" => self.search(args),
            "read" => self.read(args),
            "list" => self.list(args),
            "edit" => self.edit(args),
            "create" => self.create(args),
            "move" => self.mv(args),
            "delete" => self.delete(args),
            "download" => self.download(args),
            other => Err(format!("no tool named {other}").into()),
        };
        answer.map_or_else(|refused| refused, ToolOutcome::ok)
    }

    /// Read whatever the territory is: these are the user's words to the
    /// model, not notes it found.
    fn instructions(&mut self, working_dir: &str) -> Vec<(String, String)> {
        let folders = working_dir
            .match_indices('/')
            .map(|(i, _)| &working_dir[..=i]);
        folders
            .filter_map(|folder| {
                let path = format!("{folder}{INSTRUCTIONS}");
                let file = self.lb.get_by_path(&path).ok()?;
                let bytes = self.lb.read_document(file.id).ok()?;
                let text = String::from_utf8(bytes).ok()?;
                (!text.trim().is_empty()).then(|| (path, truncate(text.trim(), INSTRUCTIONS_CAP)))
            })
            .collect()
    }

    /// At most about a megapixel: as JPEG, or PNG where it has an alpha.
    fn media(&mut self, path: &str) -> Option<Media> {
        let path = normalize(path);
        if path.to_lowercase().ends_with(".pdf") {
            let data = base64::encode(self.pdf(&path).ok()?);
            return Some(Media { mime: PDF.into(), data });
        }
        let mut picture = self.pixels(&path).ok()?;
        let pixels = (picture.width() * picture.height()) as f32;
        if pixels > PICTURE_PIXELS {
            let scale = (PICTURE_PIXELS / pixels).sqrt();
            let (w, h) = (picture.width() as f32 * scale, picture.height() as f32 * scale);
            picture = picture.resize(w as u32, h as u32, FilterType::Triangle);
        }
        let mut bytes = std::io::Cursor::new(Vec::new());
        let mime = if picture.color().has_alpha() {
            picture.write_to(&mut bytes, ImageFormat::Png).ok()?;
            "image/png"
        } else {
            let opaque = DynamicImage::ImageRgb8(picture.to_rgb8());
            opaque.write_to(&mut bytes, ImageFormat::Jpeg).ok()?;
            "image/jpeg"
        };
        Some(Media { mime: mime.into(), data: base64::encode(bytes.into_inner()) })
    }
}

fn outside_or_missing(territory: &Territory, path: &str) -> String {
    if territory.walled(path) || territory.allowed(path) {
        format!("{path} does not exist")
    } else {
        format!("{path} is outside this thread's folder ({})", territory.working_dir)
    }
}

fn str_arg(args: &Value, key: &str) -> String {
    args.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// Lines of `text` from `line` on, as many as fit a page, saying which they
/// are and where to read on. A table's later pages repeat its header row.
fn page(path: &str, text: &str, line: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    if line > total {
        return format!("{path} has {total} lines");
    }
    let table = path.ends_with(".csv") || path.ends_with(".tsv");
    let mut out = String::new();
    if table && line > 1 {
        out.push_str(lines[0]);
        out.push('\n');
    }
    let mut last = line - 1;
    for l in &lines[line - 1..] {
        if last >= line && out.len() + l.len() + 1 > PAGE {
            break;
        }
        out.push_str(l);
        out.push('\n');
        last += 1;
    }
    let where_ = if last < total {
        format!("lines {line} to {last} of {total}; read on with line {}", last + 1)
    } else {
        format!("lines {line} to {last} of {total}")
    };
    format!("{out}({where_})")
}

/// What search reads through: notes, text files, and threads. Read and edit
/// take any file that is text.
fn is_text(path: &str) -> bool {
    path.ends_with(".md") || path.ends_with(".txt") || path.ends_with(".thread")
}

/// Byte offset of the first case-insensitive occurrence of `needle`.
fn find_ci(hay: &str, needle: &str) -> Option<usize> {
    let needle: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    if needle.is_empty() {
        return None;
    }
    let hay: Vec<(usize, char)> = hay
        .char_indices()
        .map(|(i, c)| (i, c.to_lowercase().next().unwrap_or(c)))
        .collect();
    (0..hay.len())
        .find(|&start| {
            needle
                .iter()
                .enumerate()
                .all(|(k, n)| hay.get(start + k).is_some_and(|(_, h)| h == n))
        })
        .map(|start| hay[start].0)
}

fn snippet(text: &str, at: usize) -> String {
    let mut start = at.saturating_sub(SNIPPET);
    while !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (at + SNIPPET).min(text.len());
    while !text.is_char_boundary(end) {
        end += 1;
    }
    let mut s = text[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if start > 0 {
        s.insert(0, '…');
    }
    if end < text.len() {
        s.push('…');
    }
    s
}

/// Markdown headings outside fenced code, as `(line, level, text)`.
fn headings(text: &str) -> Vec<(usize, usize, &str)> {
    let mut out = Vec::new();
    let mut fenced = false;
    for (at, line) in text.lines().enumerate() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let level = line.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&level) && line[level..].starts_with(' ') {
            out.push((at, level, line[level..].trim()));
        }
    }
    out
}

/// A thread as a note the tools can read by section: each message of a
/// person's is a heading, dated and named for how it starts, over the
/// replies and calls it led to.
fn thread_text(thread: &Buffer) -> String {
    let mut out = String::new();
    for turn in thread.turns() {
        let when = chrono::DateTime::from_timestamp_millis(turn.start.ts)
            .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default();
        let line = turn.prompt.lines().next().unwrap_or_default();
        let opening: String = line.chars().take(THREAD_HEADING).collect();
        let (by, text) = (&turn.start.by, turn.prompt);
        out.push_str(&format!("## {when} {by}: {opening}\n\n{text}\n\n"));
        for line in thread.lines() {
            match &line.body {
                Body::Item { turn: of, agent: None, item } if *of == turn.id => match item {
                    Item::Said { text, .. } if !text.is_empty() => {
                        out.push_str(&format!("{text}\n\n"))
                    }
                    Item::Call { name, title, .. } => {
                        out.push_str(&format!("- `{name}` {title}\n\n"))
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
    out
}

/// The headings of `text`, indented by level, each with its section's size.
fn outline(text: &str) -> String {
    let lines: Vec<String> = headings(text)
        .into_iter()
        .map(|(_, level, h)| {
            let size = section_of(text, h).map_or(0, |s| s.len());
            format!("{}{h} ({size} bytes)", "  ".repeat(level - 1))
        })
        .collect();
    if lines.is_empty() { "(no headings)".into() } else { lines.join("\n") }
}

/// The section under the heading `section` names, up to the next heading of
/// the same or a higher level: the one that reads the same, else the only
/// one that contains it.
fn section_of(text: &str, section: &str) -> Option<String> {
    let wanted = section.trim().trim_start_matches('#').trim().to_lowercase();
    let all = headings(text);
    let named = |h: &&(usize, usize, &str)| h.2.to_lowercase() == wanted;
    let mut holding = all.iter().filter(|h| h.2.to_lowercase().contains(&wanted));
    let &(from, level, _) = match (all.iter().find(named), holding.next(), holding.next()) {
        (Some(named), ..) => named,
        (None, Some(only), None) if !wanted.is_empty() => only,
        _ => return None,
    };
    let next = all
        .iter()
        .find(|&&(at, other, _)| at > from && other <= level);
    let lines: Vec<&str> = text.lines().collect();
    Some(lines[from..next.map_or(lines.len(), |&(at, ..)| at)].join("\n"))
}

fn schemas() -> Vec<ToolSchema> {
    let schema = |name: &str, description: &str, props: Value, required: &[&str]| ToolSchema {
        name: name.into(),
        description: description.into(),
        parameters: json!({
            "type": "object",
            "properties": props,
            "required": required,
            "additionalProperties": false,
        }),
    };
    vec![
        schema(
            "search",
            "Find notes by words in their names or contents. Returns paths with snippets.",
            json!({
                "query": { "type": "string", "description": "words to look for" },
                "folder": { "type": "string", "description": "optional absolute folder to search within" },
            }),
            &["query"],
        ),
        schema(
            "read",
            "Read a note, or any file of text such as a CSV. A long note answers with its headings and their sizes; pass section to read under one. A thread reads as a note with a heading per message. A picture, a drawing, or a PDF is shown to you.",
            json!({
                "path": { "type": "string", "description": "absolute path of the note" },
                "section": { "type": "string", "description": "optional heading to read under; a distinct part of it is enough" },
                "line": { "type": "integer", "description": "optional line to read from, for a long file without headings, such as a CSV; the reply says which lines it holds" },
            }),
            &["path"],
        ),
        schema(
            "list",
            "List a folder's notes and subfolders. Defaults to the working directory.",
            json!({ "path": { "type": "string", "description": "absolute folder path" } }),
            &[],
        ),
        schema(
            "edit",
            "Replace text in a note. old must match exactly once unless all is true.",
            json!({
                "path": { "type": "string" },
                "old": { "type": "string", "description": "exact text to replace" },
                "new": { "type": "string", "description": "replacement text" },
                "all": { "type": "boolean", "description": "replace every occurrence" },
            }),
            &["path", "old", "new"],
        ),
        schema(
            "create",
            "Create a note at an absolute path ending in .md, with optional initial text.",
            json!({ "path": { "type": "string" }, "text": { "type": "string" } }),
            &["path"],
        ),
        schema(
            "move",
            "Move or rename a note or folder to a new absolute path.",
            json!({ "path": { "type": "string" }, "to": { "type": "string", "description": "full destination path" } }),
            &["path", "to"],
        ),
        schema(
            "delete",
            "Delete a note or folder.",
            json!({ "path": { "type": "string" } }),
            &["path"],
        ),
        schema(
            "download",
            "Save a file from the web, such as a PDF, into the vault and answer with its path. Only an address the user gave, or one a search, a page, or a note contained.",
            json!({
                "url": { "type": "string", "description": "the file's address, starting with http" },
                "to": { "type": "string", "description": "optional full path to save at, name included; the thread's imports folder otherwise" },
            }),
            &["url"],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTE: &str = "intro\n\n# Plan\n\nstep one\n\n## Details\n\nfine print\n\n```\n# not a heading\n```\n\n# Other\n\nend\n";

    /// A thread reads as a note with a section per message, and a section
    /// answers to any part of its heading that no other heading has.
    #[test]
    fn a_thread_has_a_section_for_each_message() {
        use lb_rs::model::thread::Line;
        let mut thread = Buffer::default();
        let mut push = |body| {
            let line = Line { id: Uuid::new_v4(), ts: 0, by: "u".into(), device: "d".into(), body };
            thread.push(line);
        };
        for (prompt, answer) in [
            ("plan the Hartford trip\nwith the dog", "Booked the sitter."),
            ("now the Seattle talk", "Rehearse twice."),
        ] {
            let turn = Uuid::new_v4();
            push(Body::Start {
                turn,
                prompt: prompt.into(),
                checkout: None,
                model: None,
                effort: None,
                permission: None,
                from: None,
            });
            let item = Item::Said { text: answer.into(), model: "m".into() };
            push(Body::Item { turn, agent: None, item });
        }
        let text = thread_text(&thread);
        let found = headings(&text);
        assert_eq!(found.len(), 2);
        assert!(found[0].2.ends_with("u: plan the Hartford trip"), "{}", found[0].2);
        let hartford = section_of(&text, "hartford").unwrap();
        assert!(hartford.contains("with the dog") && hartford.contains("Booked the sitter."));
        assert!(!hartford.contains("Seattle"));
        // What two headings share names neither.
        assert_eq!(section_of(&text, "the"), None);
    }

    #[test]
    fn outline_skips_fences() {
        let sizes: Vec<usize> = ["Plan", "Details", "Other"]
            .iter()
            .map(|h| section_of(NOTE, h).unwrap().len())
            .collect();
        assert_eq!(
            outline(NOTE),
            format!(
                "Plan ({} bytes)\n  Details ({} bytes)\nOther ({} bytes)",
                sizes[0], sizes[1], sizes[2]
            )
        );
    }

    #[test]
    fn section_runs_to_the_next_heading_of_equal_or_higher_level() {
        assert_eq!(
            section_of(NOTE, "plan").unwrap(),
            "# Plan\n\nstep one\n\n## Details\n\nfine print\n\n```\n# not a heading\n```\n"
        );
        assert_eq!(
            section_of(NOTE, "## Details").unwrap(),
            "## Details\n\nfine print\n\n```\n# not a heading\n```\n"
        );
        assert!(section_of(NOTE, "nope").is_none());
    }

    #[test]
    fn find_ci_and_snippet_keep_original_case() {
        let text = "Ünïcode before. The Pricing Decision was final. after";
        let at = find_ci(text, "pricing decision").unwrap();
        assert!(text[at..].starts_with("Pricing Decision"));
        assert!(snippet(text, at).contains("Pricing Decision"));
        assert_eq!(find_ci(text, "zzz"), None);
    }

    /// Nothing asks the user for anything: the folder is the only limit.
    #[test]
    fn the_tools_on_offer() {
        let names: Vec<String> = schemas().into_iter().map(|s| s.name).collect();
        let offered = ["search", "read", "list", "edit", "create", "move", "delete", "download"];
        assert_eq!(names, offered);
    }

    #[test]
    fn schemas_are_flat_and_closed() {
        for s in schemas() {
            assert_eq!(s.parameters["additionalProperties"], false, "{}", s.name);
            assert_eq!(s.parameters["type"], "object");
        }
    }
}
