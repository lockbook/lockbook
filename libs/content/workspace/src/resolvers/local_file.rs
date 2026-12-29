//! Links to files on a computer. One is shown where it is, selected in the
//! file manager; it is never opened or run.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, mpsc};

use egui::{Context, Id};
use regex::Regex;
use urlencoding::decode;

use crate::resolvers::LinkState;
use crate::tab::{ExtendedOutput as _, LinkSheet};

const HAS_FILE_MANAGER: bool =
    cfg!(not(any(target_os = "ios", target_os = "android", target_family = "wasm")));

/// The file on a computer `url` names by its full path: `/…`, `C:\…`, or
/// `file:///…`. None for one on another machine (`//server/…`,
/// `file://server/…`): only looking for it would contact the server named.
pub fn local_path(url: &str) -> Option<LocalPath> {
    /// `host.rs:42`, `host.rs:42:7`, `host.rs:42-50`, `host.rs#L42`, `plan.md#goals`
    static PLACE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"((:\d+)+(-\d+)?|#[^/\\#]*)$").unwrap());

    let path = match strip_file_scheme(url) {
        Some(rest) => match rest.strip_prefix("//") {
            Some(rest) => rest.strip_prefix("localhost").unwrap_or(rest),
            None => rest,
        },
        None => url,
    };
    let read = |path: &str| {
        let path = decode(path).map_or(path.into(), |p| p.into_owned());
        // `file:///C:/a.txt`
        match path.strip_prefix('/') {
            Some(rest) if has_drive(rest) => rest.to_string(),
            _ => path,
        }
    };
    // before decoding: a `%23` is the name's
    let path = LocalPath { whole: read(path), file: read(&PLACE.replace(path, "")) };
    let whole = &path.whole;
    let rooted = whole.starts_with('/') && !whole[1..].starts_with(['/', '\\']);
    (rooted || has_drive(whole)).then_some(path)
}

/// A full path on a computer, as a link gives it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LocalPath {
    pub whole: String,
    /// Without the place in the file the link ends with, if it does.
    pub file: String,
}

/// Whether `url` is written as only a computer's files are: `file:` or a
/// drive. A path from `/` may be Lockbook's.
pub fn computer_only(url: &str) -> bool {
    strip_file_scheme(url).is_some_and(|rest| rest.starts_with('/')) || has_drive(url)
}

fn strip_file_scheme(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_once(':')?;
    scheme.eq_ignore_ascii_case("file").then_some(rest)
}

fn has_drive(path: &str) -> bool {
    matches!(path.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
}

const NOT_HERE: &str = match HAS_FILE_MANAGER {
    true => {
        "There's no file here in your Lockbook or on this computer.\nCheck the spelling. It may be on another computer."
    }
    false => "This file isn't in your Lockbook. It may be on a computer.",
};

/// Whether each file that links drawn in a context name was missing when last
/// looked for, and the thread that looks. It ends with the context.
#[derive(Clone)]
struct Seen {
    missing: Arc<Mutex<HashMap<LocalPath, bool>>>,
    look: mpsc::Sender<(LocalPath, Context)>,
}

impl Seen {
    fn of(ctx: &Context) -> Self {
        ctx.data_mut(|d| {
            d.get_temp_mut_or_insert_with(Id::unique("local_files_seen"), Self::new)
                .clone()
        })
    }

    fn new() -> Self {
        let (look, asked) = mpsc::channel::<(LocalPath, Context)>();
        std::thread::spawn(move || {
            for (path, ctx) in asked {
                look_for(&path, &ctx);
            }
        });
        Self { missing: Default::default(), look }
    }
}

/// Finds the file at `path`, and draws links to it by whether it was there.
/// Reads the disk.
pub fn look_for(path: &LocalPath, ctx: &Context) -> Option<PathBuf> {
    let file = find(path);
    let missing = file.is_none();
    let was = Seen::of(ctx)
        .missing
        .lock()
        .unwrap()
        .insert(path.clone(), missing);
    if was != Some(missing) {
        ctx.request_repaint();
    }
    file
}

/// How a link to `path` is drawn: red where there's no such file. The file is
/// looked for once, when a link to it is first drawn, and then whenever one is
/// opened. Looking reads the disk, so it's done on another thread, and until
/// it's done the file is taken to be there.
pub fn local_link_state(path: &LocalPath, ctx: &Context) -> LinkState {
    let missing = !HAS_FILE_MANAGER || {
        let seen = Seen::of(ctx);
        let mut files = seen.missing.lock().unwrap();
        *files.entry(path.clone()).or_insert_with(|| {
            let _ = seen.look.send((path.clone(), ctx.clone()));
            false
        })
    };
    match missing {
        true => LinkState::Broken { message: NOT_HERE.into() },
        false => LinkState::Normal,
    }
}

/// Shows the file at `path` in the file manager, or a sheet saying why not.
/// Off the UI thread, since it reads the disk.
pub fn show_in_file_manager(path: LocalPath, ctx: &Context) {
    if !HAS_FILE_MANAGER {
        return explain(path, NOT_HERE, ctx);
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let message = match look_for(&path, &ctx) {
            Some(file) if reveal(&file).is_ok_and(|shown| shown) => return,
            Some(_) => "The file is on this computer, but your file manager didn't show it.",
            None => NOT_HERE,
        };
        explain(path, message, &ctx);
        ctx.request_repaint();
    });
}

fn explain(path: LocalPath, message: &str, ctx: &Context) {
    ctx.show_link_sheet(LinkSheet {
        open: None,
        heading: None,
        shown: path.whole,
        message: message.into(),
    });
}

/// The file at `path` as written, since a `#` or `:42` can be the name's, else
/// without the place in it.
fn find(path: &LocalPath) -> Option<PathBuf> {
    // on Windows a path without a drive can name another machine, and a quote,
    // which no name has, would end the one Explorer is given
    let whole = &path.whole;
    if cfg!(windows) != has_drive(whole) || cfg!(windows) && whole.contains('"') {
        return None;
    }
    [whole, &path.file]
        .into_iter()
        .map(PathBuf::from)
        .find(|file| file.symlink_metadata().is_ok())
}

/// Selects `file` in the file manager. False when it says it didn't.
#[cfg(target_os = "macos")]
fn reveal(file: &std::path::Path) -> std::io::Result<bool> {
    let open = std::process::Command::new("/usr/bin/open")
        .arg("-R")
        .arg(file)
        .status()?;
    Ok(open.success())
}

/// Selects `file` in the file manager. Explorer doesn't say whether it did.
#[cfg(windows)]
fn reveal(file: &std::path::Path) -> std::io::Result<bool> {
    use std::os::windows::process::CommandExt as _;

    // Explorer reads its own quoting, and takes only backslashes
    let file = file.to_string_lossy().replace('/', "\\");
    std::process::Command::new("explorer")
        .raw_arg(format!("/select,\"{file}\""))
        .spawn()?;
    Ok(true)
}

/// Selects `file` in the file manager, through the desktop's portal: the way
/// that's there on every desktop, and that a Snap or Flatpak may use.
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn reveal(file: &std::path::Path) -> std::io::Result<bool> {
    use ashpd::desktop::open_uri::OpenDirectoryRequest;
    use std::os::unix::fs::OpenOptionsExt as _;

    // The portal takes an open file, and from a sandbox only one open for
    // reading alone. Opening a pipe would otherwise wait for its other end.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(file)?;
    let asked = futures::executor::block_on(async {
        OpenDirectoryRequest::default()
            .send(&file)
            .await?
            .response()
    });
    Ok(asked.is_ok())
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "freebsd", windows)))]
fn reveal(_file: &std::path::Path) -> std::io::Result<bool> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_paths_name_files_on_a_computer() {
        for (url, path) in [
            ("/Users/me/a.txt", "/Users/me/a.txt"),
            ("/Users/me/my%20shot.png", "/Users/me/my shot.png"),
            ("file:///Users/me/a.txt", "/Users/me/a.txt"),
            ("FILE://localhost/Users/me/a.txt", "/Users/me/a.txt"),
            ("file:/Users/me/a.txt", "/Users/me/a.txt"),
            (r"C:\me\a.txt", r"C:\me\a.txt"),
            ("file:///C:/me/a.txt", "C:/me/a.txt"),
        ] {
            assert_eq!(local_path(url).unwrap().whole, path, "{url}");
        }
    }

    /// Looking for a file on another machine signs in to it on Windows.
    #[test]
    fn other_machines_are_never_looked_on() {
        for url in [
            "//server/share/a.txt",
            r"\\server\share\a.txt",
            r"/\server/share/a.txt",
            "/%2Fserver/share/a.txt",
            "file://server/share/a.txt",
            "file:////server/share/a.txt",
            "file://localhost.evil/a.txt",
        ] {
            assert_eq!(local_path(url), None, "{url}");
        }
    }

    #[test]
    fn other_links_are_not_local() {
        for url in
            ["a.txt", "../a.txt", "~/a.txt", "#a", "", "file:a.txt", "https://a.b/c", "[[/a.png]]"]
        {
            assert_eq!(local_path(url), None, "{url}");
        }
    }

    /// The path as written wins, and no file stands in for another.
    #[test]
    #[cfg(unix)]
    fn finds_the_file_named_and_no_other() {
        let dir = std::env::temp_dir().join(lb_rs::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        let at = |name: &str| dir.join(name).to_str().unwrap().to_string();
        for name in ["host.rs", "bug #3.png", "run", "run:10", "C"] {
            std::fs::write(at(name), "").unwrap();
        }
        for (link, found) in [
            ("host.rs", Some("host.rs")),
            ("host.rs:42", Some("host.rs")),
            ("host.rs:42:7", Some("host.rs")),
            ("host.rs:42-50", Some("host.rs")),
            ("host.rs#L42", Some("host.rs")),
            ("host.rs#main", Some("host.rs")),
            ("host.rs%23main", None),
            ("bug #3.png", Some("bug #3.png")),
            ("run:10", Some("run:10")),
            ("run:11", Some("run")),
            ("C#", Some("C")),
            ("C%23", None),
            ("bug%20%233.png", Some("bug #3.png")),
            ("C#/app.cs", None),
            ("host.r", None),
            ("other/host.rs", None),
        ] {
            assert_eq!(
                find(&local_path(&at(link)).unwrap()),
                found.map(|f| at(f).into()),
                "{link}"
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
