//! Where a thread's agent may roam: the folder the thread is in. Dotted
//! names are always out, and so is anything a `.agentignore` file walls off
//! below the folder it sits in. A walled path does not exist as far as the
//! model is concerned, and neither does the thread's own file.

use lb_rs::blocking::Lb;

pub const IGNORE_FILE: &str = ".agentignore";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Territory {
    /// The thread's folder, with a trailing slash.
    pub working_dir: String,
    /// `(folder with a trailing slash, patterns relative to it)`.
    pub ignores: Vec<(String, Vec<String>)>,
    /// The thread's own file, which its tools never see.
    pub own: Option<String>,
}

impl Territory {
    pub fn new(working_dir: &str) -> Self {
        Self { working_dir: folder(working_dir), ignores: Vec::new(), own: None }
    }

    /// Reads every `.agentignore` in the vault.
    pub fn load(lb: &Lb, working_dir: &str) -> Self {
        let mut territory = Self::new(working_dir);
        for file in lb.list_metadatas().unwrap_or_default() {
            if file.name != IGNORE_FILE || !file.is_document() {
                continue;
            }
            let (Ok(path), Ok(bytes)) = (lb.get_path_by_id(file.id), lb.read_document(file.id))
            else {
                continue;
            };
            let dir = folder(&path[..path.len() - IGNORE_FILE.len()]);
            territory
                .ignores
                .push((dir, parse_ignore(&String::from_utf8_lossy(&bytes))));
        }
        territory
    }

    /// The model may see and touch `path`.
    pub fn visible(&self, path: &str) -> bool {
        self.allowed(path) && !self.walled(path) && !self.own(path)
    }

    /// `path` is the thread's own file.
    pub fn own(&self, path: &str) -> bool {
        let path = normalize(path);
        self.own.as_deref() == Some(path.trim_end_matches('/'))
    }

    /// `path` is inside the thread's folder.
    pub fn allowed(&self, path: &str) -> bool {
        let path = normalize(path);
        let dir = self.working_dir.trim_end_matches('/');
        path == dir || path.starts_with(&self.working_dir)
    }

    /// `path` is behind a wall no thread can lift: dotted or ignored.
    pub fn walled(&self, path: &str) -> bool {
        let path = normalize(path);
        if path.split('/').any(|seg| seg.starts_with('.')) {
            return true;
        }
        self.ignores.iter().any(|(dir, patterns)| {
            path.strip_prefix(dir.as_str())
                .is_some_and(|rest| patterns.iter().any(|p| pattern_matches(p, rest)))
        })
    }
}

/// Collapses repeated slashes and resolves `.` and `..` segments.
pub fn normalize(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    let mut s = format!("/{}", out.join("/"));
    if path.ends_with('/') && s.len() > 1 {
        s.push('/');
    }
    s
}

fn folder(path: &str) -> String {
    let mut s = normalize(path);
    if !s.ends_with('/') {
        s.push('/');
    }
    s
}

fn parse_ignore(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.trim_start_matches('/').to_string())
        .collect()
}

/// A pattern's segments must match the leading segments of `rest`; `*`
/// matches within a segment.
fn pattern_matches(pattern: &str, rest: &str) -> bool {
    let pattern: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let rest: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
    pattern.len() <= rest.len() && pattern.iter().zip(&rest).all(|(p, r)| glob(p, r))
}

fn glob(pattern: &str, text: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == text,
        Some((head, tail)) => text.strip_prefix(head).is_some_and(|after| {
            (0..=after.len())
                .filter(|&i| after.is_char_boundary(i))
                .any(|i| glob(tail, &after[i..]))
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn territory() -> Territory {
        let mut t = Territory::new("/team/");
        t.ignores.push((
            "/team/".into(),
            parse_ignore("# secrets\nprod-secrets/\n*.key\nnotes/private*.md\n"),
        ));
        t
    }

    #[test]
    fn the_working_dir_is_allowed_everything_else_is_not() {
        let t = territory();
        assert!(t.visible("/team/todo.md"));
        assert!(t.visible("/team/deep/er/note.md"));
        assert!(t.visible("/team"));
        assert!(!t.visible("/elsewhere/note.md"));
        assert!(!t.visible("/teammate/note.md"));
        assert!(!t.visible("/"));
        assert!(!t.walled("/elsewhere/note.md"));
        assert!(Territory::new("/").visible("/elsewhere/note.md"));
    }

    #[test]
    fn walls_beat_grants_at_any_depth() {
        let t = territory();
        assert!(t.walled("/team/prod-secrets/keys.md"));
        assert!(t.walled("/team/prod-secrets/"));
        assert!(t.walled("/team/api.key"));
        assert!(t.walled("/team/notes/private-journal.md"));
        assert!(!t.walled("/team/notes/public.md"));
        assert!(t.walled("/team/.agent/providers/x.json"));
        assert!(t.walled("/team/.agentignore"));
        assert!(!t.visible("/team/api.key"));
    }

    #[test]
    fn the_threads_own_file_is_out_and_other_threads_are_not() {
        let mut t = territory();
        t.own = Some("/team/talk.thread".into());
        assert!(!t.visible("/team/talk.thread"));
        assert!(!t.visible("/team//talk.thread/"));
        assert!(!t.walled("/team/talk.thread"));
        assert!(t.visible("/team/other.thread"));
        assert!(t.visible("/team/deep/talk.thread"));
    }

    #[test]
    fn ignore_files_only_cover_their_own_folder() {
        let mut t = Territory::new("/");
        t.ignores = territory().ignores;
        assert!(!t.walled("/home/prod-secrets/keys.md"));
    }

    #[test]
    fn paths_normalize_before_checks() {
        let t = territory();
        assert!(t.visible("/team//todo.md"));
        assert!(!t.visible("/team/../elsewhere/note.md"));
        assert!(t.walled("/team/x/../prod-secrets/k.md"));
        assert_eq!(normalize("/a/b/../c/"), "/a/c/");
        assert_eq!(normalize("a//b"), "/a/b");
    }

    #[test]
    fn globs_match_within_a_segment() {
        assert!(glob("*.key", "api.key"));
        assert!(glob("private*", "private-journal.md"));
        assert!(!glob("*.key", "api.keys"));
        assert!(glob("a*b*c", "axxbyyc"));
        assert!(!glob("a*b", "ab/c"));
    }
}
