//! A download keeps a file from the web. Searching the web and reading its
//! pages are the provider's own tools.

use std::time::Duration;

use reqwest::Url;

const TIMEOUT: Duration = Duration::from_secs(20);
/// The largest file a download keeps.
const FILE_MAX: usize = 32 * 1024 * 1024;
const AGENT: &str = "Lockbook (+https://lockbook.net)";

/// The file at `url` and a name for it: the one the server gives, else the
/// address's last part, with an extension for its kind when it has none.
pub fn download(url: &str) -> Result<(String, Vec<u8>), String> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(format!("{url} is not a web address"));
    }
    let (kind, served, bytes) = get(url, FILE_MAX)?;
    if bytes.len() >= FILE_MAX {
        return Err(format!("{url} is larger than {} MB", FILE_MAX / (1024 * 1024)));
    }
    let from_url = Url::parse(url)
        .ok()
        .and_then(|u| u.path_segments()?.next_back().map(str::to_string))
        .map(|last| urlencoding::decode(&last).map_or(last.clone(), |name| name.into_owned()))
        .filter(|last| !last.is_empty());
    let mut name = served.or(from_url).unwrap_or_else(|| "download".into());
    let ext = EXTENSIONS.iter().find(|(mime, _)| kind.starts_with(mime));
    if let Some((_, ext)) = ext.filter(|_| !name.contains('.')) {
        name = format!("{name}.{ext}");
    }
    Ok((name, bytes))
}

/// Kinds a download may come as, and the extension a name without one gets.
const EXTENSIONS: &[(&str, &str)] = &[
    ("application/pdf", "pdf"),
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/gif", "gif"),
    ("image/webp", "webp"),
    ("image/svg", "svg"),
    ("text/csv", "csv"),
    ("text/markdown", "md"),
    ("text/html", "html"),
    ("text/plain", "txt"),
    ("application/json", "json"),
];

/// The name a `Content-Disposition` header gives the file, if any.
fn served_name(header: Option<&str>) -> Option<String> {
    let name = header?
        .split(';')
        .map(str::trim)
        .find_map(|part| part.strip_prefix("filename="))?
        .trim_matches('"')
        .rsplit('/')
        .next()?
        .to_string();
    Some(name).filter(|n| !n.is_empty())
}

/// The kind, served name, and up to `max` bytes of what is at `url`.
fn get(url: &str, max: usize) -> Result<(String, Option<String>, Vec<u8>), String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async {
        let request = lb_rs::io::network::client_builder()
            .build()
            .unwrap_or_default()
            .get(url)
            .timeout(TIMEOUT)
            .header("User-Agent", AGENT);
        let mut resp = request.send().await.map_err(crate::wire::unsent)?;
        if !resp.status().is_success() {
            return Err(format!("{url} answered {}", resp.status()));
        }
        let kind = resp.headers().get("content-type");
        let kind = kind
            .and_then(|v| v.to_str().ok())
            .unwrap_or("text/html")
            .to_lowercase();
        let served = resp.headers().get("content-disposition");
        let served = served_name(served.and_then(|v| v.to_str().ok()));
        let mut bytes = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| format!("{url}: {e}"))? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() >= max {
                break;
            }
        }
        Ok((kind, served, bytes))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock;

    /// A download is named by the server, else by its address, with an
    /// extension for its kind; one too large is refused.
    #[test]
    fn a_download_keeps_its_bytes_and_a_name() {
        const NAMED: &str = "HTTP/1.1 200 OK\r\nContent-Type: application/pdf\r\n\
            Content-Disposition: attachment; filename=\"Form 1040.pdf\"\r\nConnection: close\r\n\r\n%PDF-1.4 x";
        const BARE: &str =
            "HTTP/1.1 200 OK\r\nContent-Type: application/pdf\r\nConnection: close\r\n\r\n%PDF";
        let (name, bytes) = download(&mock::serve_once(NAMED)).unwrap();
        assert_eq!((name.as_str(), bytes.as_slice()), ("Form 1040.pdf", b"%PDF-1.4 x".as_slice()));
        let url = format!("{}/irs/f1040%20sr", mock::serve_once(BARE));
        assert_eq!(download(&url).unwrap().0, "f1040 sr.pdf");
        let url = format!("{}/irs/f1040sr.PDF", mock::serve_once(BARE));
        assert_eq!(download(&url).unwrap().0, "f1040sr.PDF");
        assert!(
            download("ftp://x/y")
                .unwrap_err()
                .contains("not a web address")
        );
        let huge = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/pdf\r\nContent-Length: {FILE_MAX}\r\nConnection: close\r\n\r\n{}",
            "x".repeat(FILE_MAX)
        );
        assert!(
            download(&mock::serve_once(huge.leak()))
                .unwrap_err()
                .contains("larger than 32 MB")
        );
    }
}
