//! Links to files on a computer. One is shown where it is, selected in the
//! file manager; it is never opened or run.

use std::collections::HashMap;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, mpsc};

use egui::{Context, Id};
use image::ImageReader;
use lb_rs::service::file::MAX_ATTACHMENT_SIZE_BYTES;
use regex::Regex;
use resvg::usvg::roxmltree::{Document, ParsingOptions};
use urlencoding::decode;

use crate::resolvers::LinkState;
use crate::tab::image_viewer::is_supported_image_fmt;
use crate::tab::{ExtendedOutput as _, LinkSheet};

const HAS_FILE_MANAGER: bool =
    cfg!(not(any(target_os = "ios", target_os = "android", target_family = "wasm")));

/// The file on this computer `url` names: `file:///…`, or `C:\…`, which no
/// Lockbook path looks like. A path from `/` is Lockbook's. None for a file on
/// another machine (`file://server/…`): only looking for it would contact the
/// server named.
pub fn local_path(url: &str) -> Option<LocalPath> {
    /// `host.rs:42`, `host.rs:42:7`, `host.rs:42-50`, `host.rs#L42`, `plan.md#goals`
    static PLACE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"((:\d+)+(-\d+)?|#[^/\\#]*)$").unwrap());

    let path = match strip_file_scheme(url) {
        Some(rest) => match rest.strip_prefix("//") {
            Some(rest) => rest.strip_prefix("localhost").unwrap_or(rest),
            None => rest,
        },
        None if has_drive(url) => url,
        None => return None,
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

/// Whether `url` names a file on a computer, this one or another: by `file:`, a
/// drive, or a shared folder's scheme.
pub fn on_a_computer(url: &str) -> bool {
    strip_file_scheme(url).is_some_and(|rest| rest.starts_with('/'))
        || has_drive(url)
        || network_share(url)
}

/// Whether `url` opens a folder another computer shares: `//server/…` as a URL.
fn network_share(url: &str) -> bool {
    url.split_once("://").is_some_and(|(scheme, _)| {
        ["smb", "cifs", "afp", "nfs"]
            .iter()
            .any(|s| scheme.eq_ignore_ascii_case(s))
    })
}

fn strip_file_scheme(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_once(':')?;
    scheme.eq_ignore_ascii_case("file").then_some(rest)
}

fn has_drive(path: &str) -> bool {
    matches!(path.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
}

/// Whether `url` names a file on another computer. One is never looked for or
/// opened: Windows signs in to the server just to look, which gives whoever runs
/// it something to guess the reader's password from, and any system tells it
/// who's reading and when.
pub fn on_another_computer(url: &str) -> bool {
    let slashes = |path: &str| path.chars().take_while(|c| ['/', '\\'].contains(c)).count() > 1;
    match strip_file_scheme(url) {
        Some(rest) => slashes(rest) && local_path(url).is_none(),
        None => network_share(url) || slashes(&decode(url).unwrap_or(url.into())),
    }
}

pub const ELSEWHERE: &str = "This path is on another computer, which Lockbook won't contact.\nIf you trust it, open it from your file manager.";

const NOT_HERE: &str =
    "No file is at this path on this computer.\nCheck the spelling. It may be on another computer.";

/// Why nothing at `path` can be looked for or shown, on a phone or where the
/// app's sandbox keeps it from the computer's files. A Flatpak could be let
/// through to the file manager, but that would let it copy and delete any file.
fn out_of_reach(path: &LocalPath) -> Option<&'static str> {
    static FLATPAK: LazyLock<bool> =
        LazyLock::new(|| std::env::var("FLATPAK_ID").is_ok_and(|id| id == "net.lockbook.Lockbook"));
    /// The home folder, in the Snap
    static SNAP: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
        std::env::var("SNAP_NAME")
            .is_ok_and(|name| name == "lockbook-desktop")
            .then(|| {
                std::env::var_os("SNAP_REAL_HOME")
                    .unwrap_or_default()
                    .into()
            })
    });

    if !HAS_FILE_MANAGER {
        return Some("This file is on a computer.\nOpen the link there to find it.");
    }
    if *FLATPAK {
        return Some(
            "Lockbook's Flatpak can't show files on your computer.\nLook for this one in your file manager.",
        );
    }
    let home = SNAP.as_ref()?;
    (!snap_reaches(home, &path.file)).then_some(
        "Lockbook's Snap can only show files in your home folder that aren't hidden.\nLook for this one in your file manager.",
    )
}

/// A Snap reaches what's in the home folder, but nothing at its top that's
/// hidden.
fn snap_reaches(home: &Path, file: &str) -> bool {
    Path::new(file).strip_prefix(home).is_ok_and(|rest| {
        let top = rest.components().next();
        top.is_none_or(|top| !top.as_os_str().as_encoded_bytes().starts_with(b"."))
    })
}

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

/// How a link to `path` is drawn: red where there's no such file, and yellow
/// where the app can't look, as it may still open elsewhere. The file is looked
/// for once, when a link to it is first drawn, and then whenever one is opened.
/// Looking reads the disk, so it's done on another thread, and until it's done
/// the file is taken to be there.
pub fn local_link_state(path: &LocalPath, ctx: &Context) -> LinkState {
    if let Some(message) = out_of_reach(path) {
        return LinkState::Warning { message: message.into() };
    }
    let seen = Seen::of(ctx);
    let mut files = seen.missing.lock().unwrap();
    let missing = *files.entry(path.clone()).or_insert_with(|| {
        let _ = seen.look.send((path.clone(), ctx.clone()));
        false
    });
    match missing {
        true => LinkState::Broken { message: NOT_HERE.into() },
        false => LinkState::Normal,
    }
}

/// Shows the file at `path` in the file manager, or a sheet saying why not.
/// Off the UI thread, since it reads the disk.
pub fn show_in_file_manager(path: LocalPath, ctx: &Context) {
    if let Some(message) = out_of_reach(&path) {
        return explain(path, message, ctx);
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
    ctx.show_link_sheet(LinkSheet { open: None, shown: path.whole, message: message.into() });
}

/// The file at `path` as written, since a `#` or `:42` can be the name's, else
/// without the place in it.
fn find(path: &LocalPath) -> Option<PathBuf> {
    names(path, cfg!(windows))
        .map(PathBuf::from)
        .find(|file| file.symlink_metadata().is_ok())
}

/// The name and contents of the file on this computer that `url` leads to, if it can be shown as an
/// embed: an image, for now. What it is comes from its contents, so a message can't have a private
/// key saved by embedding it as an image, whatever the file is called.
pub fn local_embed(url: &str) -> Option<(String, Vec<u8>)> {
    let file = find(&local_path(url)?)?;
    if fs::metadata(&file).ok()?.len() > MAX_ATTACHMENT_SIZE_BYTES as u64 {
        return None;
    }
    let bytes = fs::read(&file).ok()?;
    let extension = image_extension(&bytes)?;
    let name = file.file_stem()?.to_string_lossy();
    Some((format!("{name}.{extension}"), bytes))
}

fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    let reader = ImageReader::new(Cursor::new(bytes));
    let reader = reader.with_guessed_format().ok()?;
    if let Some(format) = reader.format() {
        // the first bytes of other files can look like an image's
        reader.into_dimensions().ok()?;
        let extension = *format.extensions_str().first()?;
        return is_supported_image_fmt(extension).then_some(extension);
    }
    let options = ParsingOptions { allow_dtd: true, ..Default::default() };
    let svg = Document::parse_with_options(std::str::from_utf8(bytes).ok()?, options).ok()?;
    (svg.root_element().tag_name().name() == "svg").then_some("svg")
}

/// The names to look for `path` under. On Windows one without a drive can be on
/// another computer. A second `:` there asks for a hidden part of the file or
/// the disk, and some of those have damaged disks just by being looked for; a
/// quote would end the path Explorer is given. No file's name has either.
fn names(path: &LocalPath, windows: bool) -> impl Iterator<Item = &str> {
    [path.whole.as_str(), &path.file]
        .into_iter()
        .filter(move |name| match windows {
            true => has_drive(name) && !name[2..].contains([':', '"']),
            false => !has_drive(name),
        })
}

/// Selects `file` in the file manager. False when it says it didn't.
#[cfg(target_os = "macos")]
fn reveal(file: &Path) -> std::io::Result<bool> {
    let open = std::process::Command::new("/usr/bin/open")
        .arg("-R")
        .arg(file)
        .status()?;
    Ok(open.success())
}

/// Selects `file` in the file manager. Explorer doesn't say whether it did.
#[cfg(windows)]
fn reveal(file: &Path) -> std::io::Result<bool> {
    use std::os::windows::process::CommandExt as _;

    // Explorer reads its own quoting, and takes only backslashes
    let file = file.to_string_lossy().replace('/', "\\");
    std::process::Command::new("explorer")
        .raw_arg(format!("/select,\"{file}\""))
        .spawn()?;
    Ok(true)
}

/// Selects `file` in the file manager, through the desktop's portal: the way
/// that's there on every desktop, and that a Snap may use.
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn reveal(file: &Path) -> std::io::Result<bool> {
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
fn reveal(_file: &Path) -> std::io::Result<bool> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_urls_and_drives_name_files_on_a_computer() {
        for (url, path) in [
            ("file:///Users/me/a.txt", "/Users/me/a.txt"),
            ("file:///Users/me/my%20shot.png", "/Users/me/my shot.png"),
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
            "smb://server/share/a.txt",
            "SMB://server",
        ] {
            assert_eq!(local_path(url), None, "{url}");
            assert!(on_another_computer(url), "{url}");
        }
    }

    #[test]
    fn a_snap_reaches_what_is_not_hidden_in_the_home_folder() {
        for (file, reached) in [
            ("/home/me/proj/a.txt", true),
            ("/home/me/proj/.env", true),
            ("/home/me", true),
            ("/home/me/.config/a.txt", false),
            ("/home/me2/a.txt", false),
            ("/tmp/a.txt", false),
        ] {
            assert_eq!(snap_reaches(Path::new("/home/me"), file), reached, "{file}");
        }
    }

    #[test]
    fn other_links_are_not_local() {
        for url in [
            "/Users/me/a.txt",
            "a.txt",
            "../a.txt",
            "~/a.txt",
            "#a",
            "",
            "file:a.txt",
            "https://a.b/c",
            "[[/a.png]]",
        ] {
            assert_eq!(local_path(url), None, "{url}");
            assert!(!on_another_computer(url), "{url}");
        }
    }

    #[test]
    fn windows_is_only_asked_for_names_a_file_can_have() {
        for (url, looked_for) in [
            ("C:/me/a.txt", vec!["C:/me/a.txt", "C:/me/a.txt"]),
            ("C:/me/a.txt:42:7", vec!["C:/me/a.txt"]),
            ("file:///C:/me/a.txt#L4", vec!["C:/me/a.txt#L4", "C:/me/a.txt"]),
            ("C:/:$i30:$bitmap", vec![]),
            ("C:/%3A$i30%3A$bitmap", vec![]),
            ("C:/me/a.txt:hidden:42", vec![]),
            ("C:/me/a.txt\" /root,", vec![]),
            ("file:///me/a.txt", vec![]),
        ] {
            let path = local_path(url).unwrap();
            assert_eq!(names(&path, true).collect::<Vec<_>>(), looked_for, "{url}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn only_an_image_can_be_embedded() {
        let dir = std::env::temp_dir().join(lb_rs::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let png = crate::widgets::image_cache::encode_png(&egui::ColorImage::example()).unwrap();
        for (name, contents, embedded) in [
            ("a b.png", png.as_slice(), Some("a b.png")),
            ("photo.jpg", &png, Some("photo.png")),
            ("plot", b"<?xml version=\"1.0\"?><!DOCTYPE svg><svg></svg>", Some("plot.svg")),
            ("page.svg", b"<html><svg></svg></html>", None),
            ("settings.svg", b"<?xml version=\"1.0\"?><plist></plist>", None),
            ("key.png", b"-----BEGIN PRIVATE KEY-----", None),
            ("notes.bmp", b"BM is how this note starts", None),
        ] {
            fs::write(dir.join(name), contents).unwrap();
            let link = format!("file://{}/{}", dir.display(), name.replace(' ', "%20"));
            let found = local_embed(&link).map(|(name, _)| name);
            assert_eq!(found.as_deref(), embedded, "{name}");
        }
        fs::remove_dir_all(dir).unwrap();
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
                find(&local_path(&format!("file://{}", at(link))).unwrap()),
                found.map(|f| at(f).into()),
                "{link}"
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
