//! Links to files on a computer.

use std::sync::LazyLock;

use regex::Regex;
use urlencoding::decode;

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
}
