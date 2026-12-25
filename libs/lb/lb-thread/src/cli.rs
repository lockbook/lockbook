use std::ffi::OsString;
use std::path::{MAIN_SEPARATOR_STR, PathBuf};

pub(crate) struct Cli {
    pub name: &'static str,
    pub home: &'static [&'static str],
    pub shared: &'static [&'static str],
    pub windows: &'static [(&'static str, &'static str)],
}

pub(crate) fn home() -> Option<PathBuf> {
    let named: &[&str] = if cfg!(windows) { &["USERPROFILE", "HOME"] } else { &["HOME"] };
    named.iter().find_map(std::env::var_os).map(PathBuf::from)
}

impl Cli {
    pub(crate) fn find(&self) -> PathBuf {
        self.among(std::env::var_os("PATH"), home(), |name| std::env::var_os(name), cfg!(windows))
    }

    fn among(
        &self, path: Option<OsString>, home: Option<PathBuf>,
        env: impl Fn(&str) -> Option<OsString>, windows: bool,
    ) -> PathBuf {
        let on_path: Vec<PathBuf> = path.iter().flat_map(std::env::split_paths).collect();
        let installed = self
            .home
            .iter()
            .filter_map(|dir| Some(home.as_ref()?.join(dir.replace('/', MAIN_SEPARATOR_STR))));
        let shared = self.shared.iter().filter(|_| !windows).map(PathBuf::from);
        let known = self
            .windows
            .iter()
            .filter(|_| windows)
            .filter_map(|(var, dir)| Some(PathBuf::from(env(var)?).join(dir)));
        let names: Vec<String> = match windows {
            true => ["exe", "cmd"]
                .iter()
                .map(|ext| format!("{}.{ext}", self.name))
                .collect(),
            false => vec![self.name.to_string()],
        };
        on_path
            .into_iter()
            .chain(installed)
            .chain(shared)
            .chain(known)
            .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
            .find(|at| at.is_file())
            .unwrap_or_else(|| self.name.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    const CLI: Cli = Cli {
        name: "agy",
        home: &[".local/bin"],
        shared: &[],
        windows: &[("LOCALAPPDATA", "agy")],
    };

    fn dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lb-cli-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(dir: &Path, at: &str) -> PathBuf {
        let at = dir.join(at);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(&at, "").unwrap();
        at
    }

    #[test]
    fn a_cli_on_the_path_is_taken_before_one_an_installer_left() {
        let (on_path, home) = (dir(), dir());
        let installed = put(&home, ".local/bin/agy");
        let path = std::env::join_paths([dir(), on_path.clone()]).ok();
        let find = || CLI.among(path.clone(), Some(home.clone()), |_| None, false);
        assert_eq!(find(), installed);
        let found = put(&on_path, "agy");
        assert_eq!(find(), found);
        assert_eq!(CLI.among(path.clone(), None, |_| None, false), found);
        assert_eq!(CLI.among(None, None, |_| None, false), PathBuf::from("agy"));
    }

    #[test]
    fn on_windows_a_cli_is_a_program_or_a_script_never_a_file_with_no_extension() {
        let (on_path, home, local) = (dir(), dir(), dir());
        let path = std::env::join_paths([on_path.clone()]).ok();
        let env = |name: &str| (name == "LOCALAPPDATA").then(|| local.clone().into_os_string());
        let find = || CLI.among(path.clone(), Some(home.clone()), env, true);
        put(&on_path, "agy");
        assert_eq!(find(), PathBuf::from("agy"));
        let known = put(&local, "agy/agy.exe");
        assert_eq!(find(), known);
        let installed = put(&home, ".local/bin/agy.cmd");
        assert_eq!(find(), installed);
        let script = put(&on_path, "agy.cmd");
        assert_eq!(find(), script);
        let program = put(&on_path, "agy.exe");
        assert_eq!(find(), program);
        assert_eq!(CLI.among(path.clone(), Some(home.clone()), env, false), on_path.join("agy"));
    }
}
