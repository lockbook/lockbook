use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use lb_rs::model::file::File;
use linkify::{LinkFinder, LinkKind};
use num_cpus;
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::runtime::Runtime;
use web_time::Duration;

lazy_static::lazy_static! {
    pub static ref URL_NAME_STORE: Mutex<Vec<LinkInfo>> = Mutex::new(Vec::new());
    pub static ref DONE: AtomicBool = AtomicBool::new(false);
    pub static ref STOP: AtomicBool = AtomicBool::new(false);
}

pub type Graph = Vec<LinkNode>;

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct LinkNode {
    pub id: usize,
    pub title: String,
    pub links: Vec<usize>,
    pub color: [f32; 3],
    pub cluster_id: Option<usize>,
    pub internal: bool,
    pub file_id: Option<Uuid>,
}

#[derive(Clone, Debug)]
pub struct LinkInfo {
    pub id: usize,
    pub url: String,
    pub name: String,
    pub found: bool,
}

impl LinkNode {
    fn new(
        id: usize, title: String, links_given: Vec<usize>, internal: bool, file_id: Option<Uuid>,
    ) -> Self {
        LinkNode {
            id,
            title,
            links: links_given,
            color: [0.0, 0.0, 0.0],
            cluster_id: None,
            internal,
            file_id,
        }
    }
}

#[derive(Clone, Debug)]
struct ScopedNote {
    id: Uuid,
    name: String,
    /// Normalized lowercase vault path without leading `/`, e.g. `"engineering/api design.md"`.
    rel_path: String,
    /// Parent directory components (lowercased) relative to vault root.
    parent_dirs: Vec<String>,
    text: String,
}

/// Build the Mind Map graph scoped to `folder_id`'s subtree (or the whole vault when
/// `folder_id` is root or nil). Edges are created from internal Lockbook note links
/// (`lb://<uuid>`, `[[wikilinks]]`, relative `.md` links) as well as external web URLs,
/// and unlinked notes inside the folder are preserved as nodes so sparse folders still
/// render their notes.
pub fn lockbook_data(core: &Lb, folder_id: Uuid) -> Graph {
    let files = core.list_metadatas().unwrap_or_default();
    let by_id: HashMap<Uuid, &File> = files.iter().map(|f| (f.id, f)).collect();
    let scope_is_root = folder_id.is_nil()
        || by_id
            .get(&folder_id)
            .is_none_or(|f| f.is_root());

    let mut notes: Vec<ScopedNote> = Vec::new();
    for file in &files {
        if !file.is_document() || !file.name.to_ascii_lowercase().ends_with(".md") {
            continue;
        }
        if !scope_is_root && !is_in_subtree(file.id, folder_id, &by_id) {
            continue;
        }
        let Ok(bytes) = core.read_document(file.id) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let (rel_path, parent_dirs) = normalized_vault_path(file, &by_id);
        notes.push(ScopedNote { id: file.id, name: file.name.clone(), rel_path, parent_dirs, text });
    }

    let (graph, url_infos) = build_graph_from_notes(notes);

    // Populate the global URL_NAME_STORE for optional external title lookup.
    DONE.store(url_infos.is_empty(), Ordering::SeqCst);
    let mut store = URL_NAME_STORE.lock().unwrap();
    *store = url_infos;

    graph
}

fn is_in_subtree(file_id: Uuid, folder_id: Uuid, by_id: &HashMap<Uuid, &File>) -> bool {
    let mut cur = file_id;
    let mut steps = 0usize;
    while steps <= by_id.len() {
        let Some(f) = by_id.get(&cur) else {
            return false;
        };
        if f.id == folder_id || f.parent == folder_id {
            return true;
        }
        if f.is_root() || f.parent == f.id {
            return false;
        }
        cur = f.parent;
        steps += 1;
    }
    false
}

fn normalized_vault_path(file: &File, by_id: &HashMap<Uuid, &File>) -> (String, Vec<String>) {
    let mut dirs: Vec<String> = Vec::new();
    let mut cur = file.parent;
    let mut steps = 0usize;
    while steps <= by_id.len() {
        let Some(f) = by_id.get(&cur) else {
            break;
        };
        if f.is_root() || f.parent == f.id {
            break;
        }
        dirs.push(f.name.to_ascii_lowercase());
        cur = f.parent;
        steps += 1;
    }
    dirs.reverse();
    let mut full = dirs.clone();
    full.push(file.name.to_ascii_lowercase());
    (full.join("/"), dirs)
}

fn build_graph_from_notes(mut notes: Vec<ScopedNote>) -> (Graph, Vec<LinkInfo>) {
    notes.sort_by(|a, b| a.rel_path.cmp(&b.rel_path).then_with(|| a.id.cmp(&b.id)));

    let mut id_to_node: HashMap<Uuid, usize> = HashMap::with_capacity(notes.len());
    let mut path_to_node: HashMap<String, usize> = HashMap::with_capacity(notes.len() * 2);
    let mut name_to_nodes: HashMap<String, Vec<usize>> = HashMap::new();

    for (idx, note) in notes.iter().enumerate() {
        id_to_node.insert(note.id, idx);
        path_to_node.insert(note.rel_path.clone(), idx);
        if let Some(stem_path) = strip_md_ext(&note.rel_path) {
            path_to_node.insert(stem_path.to_string(), idx);
        }
        let name_lower = note.name.to_ascii_lowercase();
        name_to_nodes.entry(name_lower.clone()).or_default().push(idx);
        if let Some(stem) = strip_md_ext(&name_lower) {
            name_to_nodes.entry(stem.to_string()).or_default().push(idx);
        }
    }

    let mut nodes: Vec<LinkNode> = notes
        .iter()
        .enumerate()
        .map(|(idx, note)| LinkNode::new(idx, note.name.clone(), Vec::new(), true, Some(note.id)))
        .collect();

    let mut url_node_by_key: HashMap<String, usize> = HashMap::new();
    let mut url_infos: Vec<LinkInfo> = Vec::new();

    for (idx, note) in notes.iter().enumerate() {
        let mut seen: HashSet<usize> = HashSet::new();
        let mut edges: Vec<usize> = Vec::new();

        // 1) Internal Lockbook `lb://<uuid>` links
        for target_uuid in find_lb_uuid_links(&note.text) {
            if let Some(&target_idx) = id_to_node.get(&target_uuid) {
                if target_idx != idx && seen.insert(target_idx) {
                    edges.push(target_idx);
                }
            }
        }

        // 2) `[[wikilinks]]`
        for target in find_wikilinks(&note.text) {
            if let Some(target_idx) = resolve_note_target(
                &target,
                &note.parent_dirs,
                &notes,
                &path_to_node,
                &name_to_nodes,
            ) {
                if target_idx != idx && seen.insert(target_idx) {
                    edges.push(target_idx);
                }
            }
        }

        // 3) Relative `.md` Markdown links
        for target in find_relative_md_links(&note.text) {
            if let Some(target_idx) = resolve_note_target(
                &target,
                &note.parent_dirs,
                &notes,
                &path_to_node,
                &name_to_nodes,
            ) {
                if target_idx != idx && seen.insert(target_idx) {
                    edges.push(target_idx);
                }
            }
        }

        // 4) External http(s) URLs
        for url in find_web_links(&note.text) {
            let domain_key = short_web_label(&url);
            let target_idx = if let Some(&existing) = url_node_by_key.get(&domain_key) {
                existing
            } else {
                let new_id = nodes.len();
                url_node_by_key.insert(domain_key.clone(), new_id);
                nodes.push(LinkNode::new(new_id, domain_key.clone(), Vec::new(), false, None));
                url_infos.push(LinkInfo {
                    id: new_id,
                    url: url.clone(),
                    name: domain_key,
                    found: false,
                });
                new_id
            };
            if target_idx != idx && seen.insert(target_idx) {
                edges.push(target_idx);
            }
        }

        nodes[idx].links = edges;
    }

    (nodes, url_infos)
}

fn strip_md_ext(s: &str) -> Option<&str> {
    s.strip_suffix(".md")
}

fn resolve_note_target(
    raw_target: &str, parent_dirs: &[String], notes: &[ScopedNote],
    path_to_node: &HashMap<String, usize>, name_to_nodes: &HashMap<String, Vec<usize>>,
) -> Option<usize> {
    let decoded = urlencoding::decode(raw_target)
        .map(|cow| cow.into_owned())
        .unwrap_or_else(|_| raw_target.to_string());
    let cleaned = decoded.trim().replace('\\', "/");
    if cleaned.is_empty() {
        return None;
    }

    let is_rooted = cleaned.starts_with('/');
    let mut parts: Vec<String> = if is_rooted { Vec::new() } else { parent_dirs.to_vec() };
    for seg in cleaned.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other.to_ascii_lowercase()),
        }
    }
    if !parts.is_empty() {
        let rel_candidate = parts.join("/");
        if let Some(&idx) = path_to_node.get(&rel_candidate) {
            return Some(idx);
        }
    }

    // Try vault-root relative path (e.g. `[[Engineering/API Design]]`).
    let root_candidate = cleaned.trim_start_matches('/').to_ascii_lowercase();
    if let Some(&idx) = path_to_node.get(&root_candidate) {
        return Some(idx);
    }

    // Fall back to filename / stem lookup, preferring a note in the same folder.
    let leaf = root_candidate
        .rsplit('/')
        .next()
        .unwrap_or(&root_candidate);
    if let Some(matches) = name_to_nodes.get(leaf) {
        if let Some(&same_folder) = matches
            .iter()
            .find(|&&i| notes[i].parent_dirs == parent_dirs)
        {
            return Some(same_folder);
        }
        return matches.first().copied();
    }

    None
}

fn find_lb_uuid_links(text: &str) -> Vec<Uuid> {
    let mut out = Vec::new();
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find("lb://") {
        let start = pos + rel + 5;
        let end = bytes[start..]
            .iter()
            .position(|&b| !(b.is_ascii_hexdigit() || b == b'-'))
            .map_or(bytes.len(), |i| start + i);
        if end - start == 36 {
            if let Ok(uuid) = Uuid::parse_str(&text[start..end]) {
                out.push(uuid);
            }
        }
        pos = start;
    }
    out
}

fn find_wikilinks(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find("[[") {
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("]]") else {
            break;
        };
        let inside = &after_open[..close];
        if !inside.contains('\n') && !inside.contains('\r') {
            let target = inside
                .split('|')
                .next()
                .unwrap_or("")
                .split('#')
                .next()
                .unwrap_or("")
                .trim();
            if !target.is_empty() {
                out.push(target.to_string());
            }
        }
        rest = &after_open[close + 2..];
    }
    out
}

fn find_relative_md_links(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find("](") {
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find(')') else {
            break;
        };
        let raw = after_open[..close].trim();
        if !raw.contains('\n') && !raw.contains('\r') && !raw.is_empty() {
            let dest = if let Some(inner) = raw.strip_prefix('<') {
                inner.split('>').next().unwrap_or("").trim()
            } else {
                // Drop optional Markdown link title (`path.md "Title"`).
                raw.split(" \"").next().unwrap_or(raw).trim()
            };
            let lower = dest.to_ascii_lowercase();
            let has_scheme = lower.starts_with("http://")
                || lower.starts_with("https://")
                || lower.starts_with("lb://")
                || lower.starts_with("mailto:")
                || lower.starts_with("data:");
            if !has_scheme && !dest.starts_with('#') {
                let no_frag = dest
                    .split('#')
                    .next()
                    .unwrap_or("")
                    .split('?')
                    .next()
                    .unwrap_or("")
                    .trim();
                if no_frag.to_ascii_lowercase().ends_with(".md") {
                    out.push(no_frag.to_string());
                }
            }
        }
        rest = &after_open[close + 1..];
    }
    out
}

fn find_web_links(text: &str) -> Vec<String> {
    let mut finder = LinkFinder::new();
    finder.kinds(&[LinkKind::Url]);

    finder
        .links(text)
        .filter_map(|link| {
            let url = link.as_str();
            if url.starts_with("http://") || url.starts_with("https://") {
                Some(url.to_string())
            } else {
                None
            }
        })
        .collect()
}

fn short_web_label(url: &str) -> String {
    let domain = url
        .replace("https://", "")
        .replace("http://", "")
        .replace("www.", "");
    let parts: Vec<&str> = domain.split('/').collect();
    if parts.len() > 1 && !parts[1].is_empty() {
        format!("{}/{}", parts[0], parts[1])
    } else {
        parts[0].to_string()
    }
}

pub fn stop_extraction(val: bool) {
    STOP.store(val, Ordering::SeqCst);
}

pub fn start_extraction_names() {
    stop_extraction(false);
    let link_infos: Vec<LinkInfo> = URL_NAME_STORE.lock().unwrap().clone();
    if link_infos.is_empty() {
        DONE.store(true, Ordering::SeqCst);
        return;
    }
    let rt = Runtime::new().unwrap();

    // Workers take one work unit at a time from the queue and send the results back over the channel
    // Work units are represented as indexes into the link_infos array, so the queue is represented as simply the next
    // index to be processed.

    let queue = Arc::new(AtomicIsize::new(link_infos.len() as isize));
    let max_workers = std::cmp::max(1, num_cpus::get() / 2);
    let active_tasks = Arc::new(AtomicUsize::new(0));
    let mut handles = vec![];

    for _ in 0..link_infos.len() {
        let mut active = active_tasks.load(Ordering::SeqCst);
        while active == max_workers {
            active = active_tasks.load(Ordering::SeqCst);
        }
        if STOP.load(Ordering::SeqCst) {
            break;
        }
        let queue = queue.clone();
        active_tasks.fetch_add(1, Ordering::SeqCst);
        let async_clone_task = active_tasks.clone();
        handles.push(rt.spawn(async move {
            // Atomically grab a work unit from the queue
            let index = queue.fetch_sub(1, Ordering::SeqCst);
            if index <= 0 {
                async_clone_task.fetch_sub(1, Ordering::SeqCst);
                return;
            }

            // Perform the work and put the results directly into the global store
            let index = (index - 1) as usize;
            let url = {
                let store = URL_NAME_STORE.lock().unwrap();
                store.get(index).map(|i| i.url.clone())
            };
            let Some(url) = url else {
                async_clone_task.fetch_sub(1, Ordering::SeqCst);
                return;
            };
            let name = fetch_title(&url).await;
            async_clone_task.fetch_sub(1, Ordering::SeqCst);
            if let Ok(name) = name {
                // Update the global store with the result, re-locking as to not hold a lock across an await
                let mut store = URL_NAME_STORE.lock().unwrap();
                if let Some(slot) = store.get_mut(index) {
                    slot.found = true;
                    slot.name = name;
                }
            }
        }));
    }

    // Block until all tasks complete
    rt.block_on(async {
        for handle in handles {
            let _ = handle.await;
        }
    });
    DONE.store(true, Ordering::SeqCst);
}

#[tracing::instrument(level = "debug", name = "egress", skip_all, fields(kind = "mind_map_title", url = %url))]
async fn fetch_title(url: &str) -> Result<String, Box<dyn std::error::Error>> {
    // Normalize the URL: if it doesn't start with "http" or "https", add "http://"
    let normalized_url = if url.starts_with("http://") || url.starts_with("https://") {
        url.to_string()
    } else {
        format!("https://{url}")
    };
    let client = lb_rs::io::network::client_builder()
        .timeout(Duration::from_secs(30))
        .user_agent(crate::egress::USER_AGENT)
        .build()?;

    let response = client
        .get(&normalized_url)
        .header("Accept-Language", "en-US,en;q=0.9")
        .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .send()
        .await?;

    if !response.status().is_success() {
        return Ok(normalized_url);
    }

    let body = response.text().await?;
    let document = Html::parse_document(&body);

    // Look for the first <title> tag
    let title_selector = Selector::parse("title").unwrap();
    if let Some(title_elem) = document.select(&title_selector).next() {
        let title = title_elem
            .text()
            .collect::<Vec<_>>()
            .join("")
            .trim()
            .to_string();
        if !title.is_empty() {
            return Ok(title);
        }
    }

    // If no title found, return the normalized URL
    Ok(normalized_url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_utils::ws::TestWs;
    use lb_rs::model::file_metadata::FileType;

    #[test]
    fn internal_links_lb_wikilink_and_relative_md_build_edges_and_keep_unlinked_notes() {
        let id_a = Uuid::new_v4();
        let id_b = Uuid::new_v4();
        let id_c = Uuid::new_v4();
        let id_d = Uuid::new_v4();
        let id_solo = Uuid::new_v4();

        let notes = vec![
            ScopedNote {
                id: id_a,
                name: "Overview.md".into(),
                rel_path: "engineering/overview.md".into(),
                parent_dirs: vec!["engineering".into()],
                text: format!(
                    "See [API](lb://{id_b}#endpoints), [[Sync Engine|Sync]], and [Bench](./infra/Benchmarks.md)."
                ),
            },
            ScopedNote {
                id: id_b,
                name: "API Design.md".into(),
                rel_path: "engineering/api design.md".into(),
                parent_dirs: vec!["engineering".into()],
                text: "Back to [Overview](Overview.md) and https://lockbook.net/docs".into(),
            },
            ScopedNote {
                id: id_c,
                name: "Sync Engine.md".into(),
                rel_path: "engineering/sync engine.md".into(),
                parent_dirs: vec!["engineering".into()],
                text: "No links here.".into(),
            },
            ScopedNote {
                id: id_d,
                name: "Benchmarks.md".into(),
                rel_path: "engineering/infra/benchmarks.md".into(),
                parent_dirs: vec!["engineering".into(), "infra".into()],
                text: "See [API](../API%20Design.md).".into(),
            },
            ScopedNote {
                id: id_solo,
                name: "Scratch.md".into(),
                rel_path: "engineering/scratch.md".into(),
                parent_dirs: vec!["engineering".into()],
                text: "Standalone unlinked note.".into(),
            },
        ];

        let (graph, url_infos) = build_graph_from_notes(notes);
        let node_for = |uuid: Uuid| {
            graph
                .iter()
                .find(|n| n.file_id == Some(uuid))
                .expect("note missing from graph")
        };

        let a = node_for(id_a);
        let b = node_for(id_b);
        let c = node_for(id_c);
        let d = node_for(id_d);
        let solo = node_for(id_solo);

        assert!(a.links.contains(&b.id), "expected lb:// edge A -> B");
        assert!(a.links.contains(&c.id), "expected [[wikilink]] edge A -> C");
        assert!(a.links.contains(&d.id), "expected relative .md edge A -> D");
        assert!(b.links.contains(&a.id), "expected relative .md edge B -> A");
        assert!(d.links.contains(&b.id), "expected parent-relative ../ .md edge D -> B");
        assert_eq!(url_infos.len(), 1, "expected web URL node");
        assert!(b.links.contains(&url_infos[0].id), "expected web URL edge from B");
        assert!(solo.links.is_empty(), "unlinked note should still appear in graph");
    }

    #[test]
    fn lockbook_data_scopes_graph_to_folder_subtree_and_handles_empty_folder() {
        let t = TestWs::offline();
        let root = t.ws.core.get_root().unwrap().id;
        let eng = t.ws.core.create_file("Engineering", &root, FileType::Folder).unwrap().id;
        let infra = t.ws.core.create_file("Infra", &eng, FileType::Folder).unwrap().id;
        let design = t.ws.core.create_file("Design", &root, FileType::Folder).unwrap().id;
        let empty = t.ws.core.create_file("Empty", &root, FileType::Folder).unwrap().id;

        let n_eng = t.ws.core.create_file("Arch.md", &eng, FileType::Document).unwrap().id;
        let n_infra = t.ws.core.create_file("Deploy.md", &infra, FileType::Document).unwrap().id;
        let n_design = t.ws.core.create_file("Tokens.md", &design, FileType::Document).unwrap().id;
        t.ws.core
            .write_document(n_eng, format!("See [Deploy](lb://{n_infra}) and [Tokens](lb://{n_design})").as_bytes())
            .unwrap();
        t.ws.core.write_document(n_infra, b"Infra notes").unwrap();
        t.ws.core.write_document(n_design, b"Design tokens").unwrap();

        // Engineering subtree contains Arch + Deploy (and edge between them), not Design's Tokens.
        let eng_graph = lockbook_data(&t.ws.core, eng);
        let eng_ids: HashSet<Uuid> = eng_graph.iter().filter_map(|n| n.file_id).collect();
        assert_eq!(eng_ids.len(), 2);
        assert!(eng_ids.contains(&n_eng));
        assert!(eng_ids.contains(&n_infra));
        assert!(!eng_ids.contains(&n_design));
        let arch_node = eng_graph.iter().find(|n| n.file_id == Some(n_eng)).unwrap();
        let deploy_node = eng_graph.iter().find(|n| n.file_id == Some(n_infra)).unwrap();
        assert!(arch_node.links.contains(&deploy_node.id));

        // Root contains all three notes.
        let root_graph = lockbook_data(&t.ws.core, root);
        let root_ids: HashSet<Uuid> = root_graph.iter().filter_map(|n| n.file_id).collect();
        assert_eq!(root_ids.len(), 3);

        // Empty folder produces an empty graph cleanly.
        let empty_graph = lockbook_data(&t.ws.core, empty);
        assert!(empty_graph.is_empty());
    }
}
