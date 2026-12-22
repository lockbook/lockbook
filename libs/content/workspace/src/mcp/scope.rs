#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Grant {
    pub path: String,
    pub write: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Scope {
    writable_paths: Vec<String>,
    readable_paths: Vec<String>,
}

impl Scope {
    pub fn new(folder: &str) -> Self {
        Self::default().with_folder(folder)
    }

    pub fn with_folder(mut self, path: &str) -> Self {
        self.writable_paths.push(folder(path));
        self
    }

    pub fn with_grant(mut self, grant: &Grant) -> Self {
        let dir = folder(&grant.path);
        match grant.write {
            true => self.writable_paths.push(dir),
            false => self.readable_paths.push(dir),
        }
        self
    }

    pub fn writable_paths(&self) -> &[String] {
        &self.writable_paths
    }

    pub fn working_dir(&self) -> Option<&str> {
        self.writable_paths.first().map(String::as_str)
    }

    pub fn visible(&self, path: &str) -> bool {
        self.allowed(path) && !self.walled(path)
    }

    pub fn allowed(&self, path: &str) -> bool {
        self.writable(path) || within(&self.readable_paths, path)
    }

    pub fn writable(&self, path: &str) -> bool {
        within(&self.writable_paths, path)
    }

    pub fn walled(&self, path: &str) -> bool {
        normalize(path).split('/').any(|seg| seg.starts_with('.'))
    }

    pub(super) fn refusal(&self, path: &str) -> String {
        if self.walled(path) || self.allowed(path) {
            "does not exist".into()
        } else {
            let folders: Vec<&str> = self
                .writable_paths
                .iter()
                .chain(&self.readable_paths)
                .map(String::as_str)
                .collect();
            format!(
                "is outside the folders you can work in ({}); request_access asks the user for more",
                folders.join(", ")
            )
        }
    }
}

fn within(folders: &[String], path: &str) -> bool {
    let path = normalize(path);
    folders
        .iter()
        .any(|dir| path == dir.trim_end_matches('/') || path.starts_with(dir.as_str()))
}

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

pub(super) fn folder(path: &str) -> String {
    let mut s = normalize(path);
    if !s.ends_with('/') {
        s.push('/');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope() -> Scope {
        Scope::new("/team/")
    }

    #[test]
    fn a_folder_is_allowed_and_everything_else_is_not() {
        let s = scope();
        assert!(s.visible("/team/todo.md"));
        assert!(s.visible("/team/deep/er/note.md"));
        assert!(s.visible("/team"));
        assert!(!s.visible("/elsewhere/note.md"));
        assert!(!s.visible("/teammate/note.md"));
        assert!(!s.visible("/"));
        assert!(!s.walled("/elsewhere/note.md"));
        assert!(Scope::new("/").visible("/elsewhere/note.md"));
        assert!(!Scope::default().visible("/team/todo.md"));
    }

    #[test]
    fn more_folders_widen_the_scope() {
        let s = scope().with_folder("/elsewhere");
        assert!(s.visible("/team/todo.md") && s.visible("/elsewhere/note.md"));
        assert!(!s.visible("/teammate/note.md"));
        assert_eq!(s.working_dir(), Some("/team/"));
        assert!(s.refusal("/x.md").contains("(/team/, /elsewhere/)"));
    }

    #[test]
    fn a_grant_can_be_to_read_only() {
        let s = scope().with_grant(&Grant { path: "/elsewhere".into(), write: false });
        assert!(s.visible("/elsewhere/note.md") && !s.writable("/elsewhere/note.md"));
        assert!(s.writable("/team/todo.md"));
        let s = s.with_grant(&Grant { path: "/elsewhere/drafts".into(), write: true });
        assert!(s.writable("/elsewhere/drafts/a.md") && !s.writable("/elsewhere/note.md"));
        let s = s.with_grant(&Grant { path: "/team/.secret/api.key".into(), write: true });
        assert!(!s.visible("/team/.secret/api.key"));
    }

    #[test]
    fn walls_beat_folders_at_any_depth() {
        let s = scope();
        assert!(s.walled("/team/.agent/providers/x.json"));
        assert!(s.walled("/team/.secret/keys.md"));
        assert!(s.walled("/team/.secret/"));
        assert!(s.walled("/team/notes/.env"));
        assert!(!s.walled("/team/notes/public.md"));
        assert!(!s.visible("/team/.secret/keys.md"));
        assert_eq!(s.refusal("/team/.secret/keys.md"), "does not exist");
    }

    #[test]
    fn paths_normalize_before_checks() {
        let s = scope();
        assert!(s.visible("/team//todo.md"));
        assert!(!s.visible("/team/../elsewhere/note.md"));
        assert!(s.walled("/team/x/../.secret/k.md"));
        assert_eq!(normalize("/a/b/../c/"), "/a/c/");
        assert_eq!(normalize("a//b"), "/a/b");
    }
}
