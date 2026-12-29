use crate::{Error, Harness, antigravity, claude, codex};
use serde_json::Value;
use sha2::{Digest, Sha256, Sha512};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const CLAUDE: &str = "https://downloads.claude.ai/claude-code-releases";
const CODEX: &str = "https://releases.openai.com/codex";
const ANTIGRAVITY: &str = "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app";
const CHUNK: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum Fetch {
    Asking,
    Downloading { got: u64, of: Option<u64> },
    Checking,
    Installing,
}

impl Harness {
    pub fn downloadable(self) -> bool {
        match self {
            Harness::ClaudeCode => platform(Vendor::Claude).is_some(),
            Harness::Antigravity => platform(Vendor::Antigravity).is_some(),
            Harness::Codex => codex_target().is_some(),
        }
    }

    pub fn updatable(self, cli: &Path) -> bool {
        self == Harness::ClaudeCode && linked(cli).is_some()
    }
}

pub fn installed_version(harness: Harness, cli: &Path) -> Option<String> {
    match harness {
        Harness::ClaudeCode => native(cli),
        _ => None,
    }
}

pub fn newer(harness: Harness, cli: &Path) -> Result<Option<String>, Error> {
    if !harness.updatable(cli) {
        return Ok(None);
    }
    let published = published(&client()?, CLAUDE, claude::channel())?;
    Ok((Some(&published) != native(cli).as_ref()).then_some(published))
}

pub fn update(harness: Harness, cli: &Path, on: impl FnMut(Fetch)) -> Result<String, Error> {
    if !harness.updatable(cli) {
        let title = harness.title();
        return Err(failed(&format!("{title} wasn't installed in a way Lockbook can update")));
    }
    update_claude(CLAUDE, claude::channel(), cli, on)
}

fn update_claude(
    base: &str, channel: &str, cli: &Path, mut on: impl FnMut(Fetch),
) -> Result<String, Error> {
    let versions = linked(cli).ok_or_else(|| failed("Claude Code's install can't be found"))?;
    let platform = platform(Vendor::Claude).ok_or_else(|| failed("this device isn't supported"))?;
    on(Fetch::Asking);
    let client = client()?;
    let version = published(&client, base, channel)?;
    let into = versions.join(&version);
    if !into.is_file() {
        let partial = versions.join(format!(".{version}.{}", std::process::id()));
        let got = release(&client, base, &version, &platform, &partial, &mut on)
            .and_then(|()| executable(&partial))
            .and_then(|()| fs::rename(&partial, &into).map_err(io));
        if let Err(err) = got {
            let _ = fs::remove_file(&partial);
            return Err(err);
        }
    }
    on(Fetch::Installing);
    relink(cli, &into)?;
    Ok(version)
}

fn native(cli: &Path) -> Option<String> {
    let real = fs::canonicalize(cli).ok()?;
    let versions = real.parent()?;
    let named = |dir: &Path, name: &str| dir.file_name().is_some_and(|dir| dir == name);
    let own = named(versions, "versions") && named(versions.parent()?, "claude");
    let version = real.file_name()?.to_str()?;
    own.then(|| version.to_string())
}

fn linked(cli: &Path) -> Option<PathBuf> {
    native(cli)?;
    let link = fs::symlink_metadata(cli).ok()?.file_type().is_symlink();
    let real = fs::canonicalize(cli).ok()?;
    link.then(|| real.parent().map(Path::to_path_buf))?
}

#[cfg(unix)]
fn relink(cli: &Path, to: &Path) -> Result<(), Error> {
    let name = cli.file_name().unwrap_or_default().to_string_lossy();
    let fresh = cli.with_file_name(format!(".{name}.{}", std::process::id()));
    let _ = fs::remove_file(&fresh);
    std::os::unix::fs::symlink(to, &fresh).map_err(io)?;
    let placed = fs::rename(&fresh, cli).map_err(io);
    if placed.is_err() {
        let _ = fs::remove_file(&fresh);
    }
    placed
}

#[cfg(not(unix))]
fn relink(_: &Path, _: &Path) -> Result<(), Error> {
    Err(failed("updating isn't supported on this device"))
}

pub fn download(harness: Harness, on: impl FnMut(Fetch)) -> Result<PathBuf, Error> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| failed("there's no home folder to install into"))?;
    match harness {
        Harness::ClaudeCode => {
            fetch_claude(CLAUDE, &home, on)?;
            installed(claude::find(), "Claude Code")
        }
        Harness::Antigravity => {
            fetch_antigravity(ANTIGRAVITY, &home, on)?;
            installed(antigravity::find(), "Antigravity")
        }
        Harness::Codex => {
            let codex_home = std::env::var_os("CODEX_HOME")
                .filter(|at| !at.is_empty())
                .map_or_else(|| home.join(".codex"), PathBuf::from);
            fetch_codex(CODEX, &home, &codex_home, on)?;
            installed(codex::find(), "Codex")
        }
    }
}

fn installed(at: PathBuf, title: &str) -> Result<PathBuf, Error> {
    match at.is_file() {
        true => Ok(at),
        false => Err(failed(&format!("{title} was downloaded but can't be found"))),
    }
}

#[derive(Clone, Copy)]
enum Vendor {
    Claude,
    Antigravity,
}

fn platform(vendor: Vendor) -> Option<String> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "linux" => "linux",
        _ => return None,
    };
    let arch = match (vendor, std::env::consts::ARCH) {
        (Vendor::Claude, "x86_64") => "x64",
        (Vendor::Antigravity, "x86_64") => "amd64",
        (_, "aarch64") => "arm64",
        _ => return None,
    };
    let on_musl = os == "linux"
        && ["/lib/libc.musl-x86_64.so.1", "/lib/libc.musl-aarch64.so.1"]
            .iter()
            .any(|lib| Path::new(lib).exists());
    let (sep, musl) = match vendor {
        Vendor::Claude => ("-", "-musl"),
        Vendor::Antigravity => ("_", "_musl"),
    };
    Some(format!("{os}{sep}{arch}{}", if on_musl { musl } else { "" }))
}

fn codex_target() -> Option<String> {
    let os = match std::env::consts::OS {
        "macos" => "apple-darwin",
        "linux" => "unknown-linux-musl",
        _ => return None,
    };
    let arch = std::env::consts::ARCH;
    matches!(arch, "x86_64" | "aarch64").then(|| format!("{arch}-{os}"))
}

fn fetch_claude(base: &str, home: &Path, mut on: impl FnMut(Fetch)) -> Result<(), Error> {
    let platform = platform(Vendor::Claude).ok_or_else(|| failed("this device isn't supported"))?;
    on(Fetch::Asking);
    let client = client()?;
    let version = published(&client, base, "latest")?;
    let downloads = home.join(".claude/downloads");
    fs::create_dir_all(&downloads).map_err(io)?;
    let binary = downloads.join(format!("claude-{version}-{platform}"));
    if let Err(err) = release(&client, base, &version, &platform, &binary, &mut on) {
        let _ = fs::remove_file(&binary);
        return Err(err);
    }
    executable(&binary)?;

    on(Fetch::Installing);
    let ran = Command::new(&binary)
        .arg("install")
        .current_dir(&downloads)
        .stdin(Stdio::null())
        .output();
    let _ = fs::remove_file(&binary);
    let ran = ran.map_err(io)?;
    if !ran.status.success() {
        let said = String::from_utf8_lossy(&ran.stderr);
        let said = said.lines().rev().find(|line| !line.trim().is_empty());
        return Err(failed(&format!(
            "Claude Code's installer failed{}",
            said.map(|said| format!(": {}", said.trim()))
                .unwrap_or_default()
        )));
    }
    Ok(())
}

fn published(
    client: &reqwest::blocking::Client, base: &str, channel: &str,
) -> Result<String, Error> {
    versioned(text(client, &format!("{base}/{channel}"))?.trim())
}

fn versioned(version: &str) -> Result<String, Error> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+');
    if version.is_empty() || !version.chars().all(plain) {
        return Err(failed("the release server answered with something that isn't a version"));
    }
    Ok(version.to_string())
}

fn release(
    client: &reqwest::blocking::Client, base: &str, version: &str, platform: &str, to: &Path,
    on: &mut impl FnMut(Fetch),
) -> Result<(), Error> {
    let manifest = json(client, &format!("{base}/{version}/manifest.json"))?;
    let checksum = hex_field(&manifest["platforms"][platform], "checksum", 64)
        .ok_or_else(|| failed(&format!("there's no Claude Code for {platform}")))?;
    fetch(client, &format!("{base}/{version}/{platform}/claude"), to, on)?;
    on(Fetch::Checking);
    verify::<Sha256>(to, &checksum)
}

fn fetch_codex(
    base: &str, home: &Path, codex_home: &Path, mut on: impl FnMut(Fetch),
) -> Result<(), Error> {
    let target = codex_target().ok_or_else(|| failed("this device isn't supported"))?;
    on(Fetch::Asking);
    let client = client()?;
    let latest = json(&client, &format!("{base}/channels/latest"))?;
    let tag = latest["tag_name"].as_str().unwrap_or_default();
    let version = versioned(tag.strip_prefix("rust-v").unwrap_or_default())?;
    let asset = format!("codex-package-{target}.tar.gz");
    let listed = latest["assets"]
        .as_array()
        .and_then(|assets| {
            assets
                .iter()
                .find(|listed| listed["name"] == asset.as_str())
        })
        .ok_or_else(|| failed(&format!("there's no Codex for {target}")))?;
    let checksum = listed["digest"]
        .as_str()
        .and_then(|digest| hex_digits(digest.strip_prefix("sha256:")?, 64))
        .ok_or_else(|| failed("the release manifest has no checksum"))?;

    let standalone = codex_home.join("packages/standalone");
    let releases = standalone.join("releases");
    fs::create_dir_all(&releases).map_err(io)?;
    let lock = fs::File::create(standalone.join("install.lock")).map_err(io)?;
    lock.lock().map_err(io)?;

    let name = format!("{version}-{target}");
    let release = releases.join(&name);
    if !release.join("bin/codex").is_file() {
        let staging = releases.join(format!(".staging.{name}.{}", std::process::id()));
        let payload = releases.join(format!(".staging.{name}.{}.tar.gz", std::process::id()));
        let placed = (|| {
            fetch(&client, &format!("{base}/releases/{version}/{asset}"), &payload, &mut on)?;
            on(Fetch::Checking);
            verify::<Sha256>(&payload, &checksum)?;
            on(Fetch::Installing);
            fs::create_dir_all(&staging).map_err(io)?;
            unpack(&payload, &staging, None)?;
            if !staging.join("bin/codex").is_file() {
                return Err(failed("the download has no Codex in it"));
            }
            relink(&staging.join("codex"), Path::new("bin/codex"))?;
            if release.exists() {
                fs::remove_dir_all(&release).map_err(io)?;
            }
            fs::rename(&staging, &release).map_err(io)
        })();
        let _ = fs::remove_file(&payload);
        let _ = fs::remove_dir_all(&staging);
        placed?;
    }

    let current = standalone.join("current");
    relink(&current, &release)?;
    fs::write(standalone.join("auto-update-version"), &name).map_err(io)?;
    let bin = home.join(".local/bin");
    fs::create_dir_all(&bin).map_err(io)?;
    let beside = "codex-code-mode-host";
    if cfg!(target_os = "macos") && release.join("bin").join(beside).is_file() {
        relink(&bin.join(beside), &current.join("bin").join(beside))?;
    }
    relink(&bin.join("codex"), &current.join("bin/codex"))
}

fn fetch_antigravity(base: &str, home: &Path, mut on: impl FnMut(Fetch)) -> Result<(), Error> {
    let platform =
        platform(Vendor::Antigravity).ok_or_else(|| failed("this device isn't supported"))?;
    on(Fetch::Asking);
    let client = client()?;
    let manifest = json(&client, &format!("{base}/manifests/{platform}.json"))?;
    let url = manifest["url"]
        .as_str()
        .filter(|url| secure(url))
        .ok_or_else(|| failed("the release manifest has no download"))?;
    let checksum = hex_field(&manifest, "sha512", 128)
        .ok_or_else(|| failed("the release manifest has no checksum"))?;

    let staging = home.join(".cache/antigravity/staging");
    fs::create_dir_all(&staging).map_err(io)?;
    let packed = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .ends_with(".tar.gz");
    let payload = staging.join(if packed { "agy.tar.gz" } else { "agy" });
    let unpacked = staging.join("antigravity");
    let cleanup = || {
        let _ = fs::remove_file(&payload);
        let _ = fs::remove_file(&unpacked);
    };
    let placed = (|| {
        fetch(&client, url, &payload, &mut on)?;
        on(Fetch::Checking);
        verify::<Sha512>(&payload, &checksum)?;
        on(Fetch::Installing);
        let binary = match packed {
            true => {
                unpack(&payload, &staging, Some("antigravity"))?;
                &unpacked
            }
            false => &payload,
        };
        place(binary, &home.join(".local/bin/agy"))
    })();
    cleanup();
    placed
}

fn unpack(packed: &Path, into: &Path, only: Option<&str>) -> Result<(), Error> {
    let untar = Command::new("tar")
        .arg("-xzf")
        .arg(packed)
        .arg("-C")
        .arg(into)
        .args(only)
        .stdin(Stdio::null())
        .output()
        .map_err(io)?;
    match untar.status.success() {
        true => Ok(()),
        false => Err(failed("the download couldn't be unpacked")),
    }
}

fn secure(url: &str) -> bool {
    url.starts_with("https://") || (cfg!(test) && url.starts_with("http://127.0.0.1:"))
}

fn place(binary: &Path, at: &Path) -> Result<(), Error> {
    let dir = at
        .parent()
        .ok_or_else(|| failed("there's no folder to install into"))?;
    fs::create_dir_all(dir).map_err(io)?;
    let name = at.file_name().unwrap_or_default().to_string_lossy();
    let fresh = dir.join(format!(".{name}.{}", std::process::id()));
    fs::copy(binary, &fresh).map_err(io)?;
    let placed = executable(&fresh).and_then(|()| fs::rename(&fresh, at).map_err(io));
    if placed.is_err() {
        let _ = fs::remove_file(&fresh);
    }
    placed
}

pub(crate) fn executable(path: &Path) -> Result<(), Error> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(io)?;
    }
    Ok(())
}

fn client() -> Result<reqwest::blocking::Client, Error> {
    reqwest::blocking::ClientBuilder::from(lb_rs::io::network::client_builder())
        .connect_timeout(Duration::from_secs(30))
        .timeout(None)
        .build()
        .map_err(|err| failed(&err.to_string()))
}

fn get(
    client: &reqwest::blocking::Client, url: &str,
) -> Result<reqwest::blocking::Response, Error> {
    let response = client
        .get(url)
        .send()
        .map_err(|_| failed("the release server couldn't be reached"))?;
    match response.status().is_success() {
        true => Ok(response),
        false => Err(failed(&format!("the release server answered {}", response.status()))),
    }
}

fn text(client: &reqwest::blocking::Client, url: &str) -> Result<String, Error> {
    get(client, url)?
        .text()
        .map_err(|_| failed("the release server's answer couldn't be read"))
}

fn json(client: &reqwest::blocking::Client, url: &str) -> Result<Value, Error> {
    serde_json::from_str(&text(client, url)?)
        .map_err(|_| failed("the release manifest couldn't be read"))
}

fn hex_field(value: &Value, key: &str, len: usize) -> Option<String> {
    hex_digits(value.get(key)?.as_str()?, len)
}

fn hex_digits(hex: &str, len: usize) -> Option<String> {
    let hex = hex.to_ascii_lowercase();
    let ok = hex.len() == len && hex.chars().all(|c| c.is_ascii_hexdigit());
    ok.then_some(hex)
}

fn fetch(
    client: &reqwest::blocking::Client, url: &str, to: &Path, on: &mut impl FnMut(Fetch),
) -> Result<(), Error> {
    let mut response = get(client, url)?;
    let of = response.content_length();
    let mut file = fs::File::create(to).map_err(io)?;
    let mut buf = vec![0; CHUNK];
    let mut got = 0;
    on(Fetch::Downloading { got, of });
    loop {
        let read = response
            .read(&mut buf)
            .map_err(|_| failed("the download was cut off"))?;
        if read == 0 {
            break;
        }
        file.write_all(&buf[..read]).map_err(io)?;
        got += read as u64;
        on(Fetch::Downloading { got, of });
    }
    file.flush().map_err(io)?;
    if of.is_some_and(|of| of != got) {
        return Err(failed("the download was cut off"));
    }
    Ok(())
}

fn verify<D: Digest>(path: &Path, expected: &str) -> Result<(), Error> {
    let mut file = fs::File::open(path).map_err(io)?;
    let mut hasher = D::new();
    let mut buf = vec![0; CHUNK];
    loop {
        let read = file.read(&mut buf).map_err(io)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    let actual: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    match actual == expected {
        true => Ok(()),
        false => Err(failed("the download doesn't match its checksum, so it wasn't installed")),
    }
}

fn failed(why: &str) -> Error {
    Error::Download(why.to_string())
}

fn io(err: std::io::Error) -> Error {
    Error::Download(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    fn serve(files: Vec<(&'static str, Vec<u8>)>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap() == 0 || header == "\r\n" {
                        break;
                    }
                }
                let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
                let found = files.iter().find(|(at, _)| *at == path);
                let (status, body) = match found {
                    Some((_, body)) => ("200 OK", body.clone()),
                    None => ("404 Not Found", Vec::new()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        base
    }

    fn hex<D: Digest>(bytes: &[u8]) -> String {
        D::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn home() -> PathBuf {
        let home = std::env::temp_dir().join(format!("lb-download-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&home).unwrap();
        home
    }

    fn manifest(url: &str, sha512: &str) -> Vec<u8> {
        serde_json::json!({"version": "1.2.3", "url": url, "sha512": sha512})
            .to_string()
            .into_bytes()
    }

    #[test]
    fn platforms_are_named_the_way_each_vendor_names_them() {
        let (Some(claude), Some(agy)) = (platform(Vendor::Claude), platform(Vendor::Antigravity))
        else {
            return;
        };
        assert!(claude.contains('-') && !claude.contains('_'), "{claude}");
        assert!(agy.contains('_') && !agy.contains('-'), "{agy}");
        assert!(!claude.contains("amd64") && !agy.contains("x64"));
    }

    #[test]
    fn antigravity_is_downloaded_checked_and_put_where_it_is_found() {
        let Some(platform) = platform(Vendor::Antigravity) else { return };
        let manifest_at = Box::leak(format!("/manifests/{platform}.json").into_boxed_str());
        let script = b"#!/bin/sh\necho agy\n".to_vec();

        let packing = home();
        fs::write(packing.join("antigravity"), &script).unwrap();
        let packed = Command::new("tar")
            .args(["-czf", "agy.tar.gz", "antigravity"])
            .current_dir(&packing)
            .status()
            .unwrap();
        assert!(packed.success());
        let tarball = fs::read(packing.join("agy.tar.gz")).unwrap();

        for (file, body) in [("/agy", script.clone()), ("/agy.tar.gz", tarball)] {
            let files = serve(vec![(file, body.clone())]);
            let base = serve(vec![(
                manifest_at,
                manifest(&format!("{files}{file}"), &hex::<Sha512>(&body)),
            )]);
            let home = home();
            let mut seen = Vec::new();
            fetch_antigravity(&base, &home, |fetch| seen.push(fetch)).unwrap();
            let agy = home.join(".local/bin/agy");
            let ran = Command::new(&agy).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&ran.stdout), "agy\n", "{file}");
            assert_eq!(seen.first(), Some(&Fetch::Asking));
            assert_eq!(seen.last(), Some(&Fetch::Installing));
            let staging = home.join(".cache/antigravity/staging");
            assert_eq!(fs::read_dir(staging).unwrap().count(), 0, "{file}");

            let tampered = serve(vec![(
                manifest_at,
                manifest(&format!("{files}{file}"), &hex::<Sha512>(b"x")),
            )]);
            let fresh = super::tests::home();
            let err = fetch_antigravity(&tampered, &fresh, |_| {}).unwrap_err();
            assert!(err.to_string().contains("checksum"), "{err}");
            assert!(!fresh.join(".local/bin/agy").exists());
        }

        let insecure =
            serve(vec![(manifest_at, manifest("ftp://example.com/agy", &hex::<Sha512>(b"x")))]);
        let err = fetch_antigravity(&insecure, &home(), |_| {}).unwrap_err();
        assert!(err.to_string().contains("no download"), "{err}");
    }

    #[cfg(unix)]
    fn codex_server(version: &str, tarball: &[u8], checksum: &[u8]) -> String {
        let asset = format!("codex-package-{}.tar.gz", codex_target().unwrap());
        let latest = serde_json::json!({"tag_name": format!("rust-v{version}"), "assets": [
            {"name": "codex-package_SHA256SUMS", "digest": "sha256:nope"},
            {"name": asset, "digest": format!("sha256:{}", hex::<Sha256>(checksum))},
        ]});
        let tarball_at = Box::leak(format!("/releases/{version}/{asset}").into_boxed_str());
        serve(vec![
            ("/channels/latest", latest.to_string().into_bytes()),
            (tarball_at, tarball.to_vec()),
        ])
    }

    #[cfg(unix)]
    fn codex_package(version: &str) -> Vec<u8> {
        let packing = home();
        fs::create_dir_all(packing.join("bin")).unwrap();
        fs::create_dir_all(packing.join("codex-path")).unwrap();
        for file in ["bin/codex", "bin/codex-code-mode-host", "codex-path/rg"] {
            fs::write(packing.join(file), format!("#!/bin/sh\necho {file} {version}\n")).unwrap();
            executable(&packing.join(file)).unwrap();
        }
        fs::write(packing.join("codex-package.json"), "{}").unwrap();
        let packed = Command::new("tar")
            .args(["-czf", "codex.tar.gz", "bin", "codex-path", "codex-package.json"])
            .current_dir(&packing)
            .status()
            .unwrap();
        assert!(packed.success());
        fs::read(packing.join("codex.tar.gz")).unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn codex_is_downloaded_checked_and_laid_out_the_way_its_installer_does() {
        let Some(target) = codex_target() else { return };
        let (home, codex_home) = (home(), home());
        let standalone = codex_home.join("packages/standalone");
        let codex = home.join(".local/bin/codex");
        let said = |cli: &Path| {
            String::from_utf8_lossy(&Command::new(cli).output().unwrap().stdout).to_string()
        };

        for version in ["1.2.3", "1.3.0-alpha.1"] {
            let tarball = codex_package(version);
            let base = codex_server(version, &tarball, &tarball);
            let mut seen = Vec::new();
            fetch_codex(&base, &home, &codex_home, |fetch| seen.push(fetch)).unwrap();
            assert_eq!(seen.first(), Some(&Fetch::Asking));
            assert_eq!(seen.last(), Some(&Fetch::Installing));

            let release = standalone.join(format!("releases/{version}-{target}"));
            assert_eq!(fs::read_link(standalone.join("current")).unwrap(), release);
            assert_eq!(fs::read_link(&codex).unwrap(), standalone.join("current/bin/codex"));
            assert_eq!(fs::read_link(release.join("codex")).unwrap(), Path::new("bin/codex"));
            assert_eq!(said(&codex), format!("bin/codex {version}\n"));
            assert!(release.join("codex-path/rg").is_file());
            let follows = fs::read_to_string(standalone.join("auto-update-version")).unwrap();
            assert_eq!(follows, format!("{version}-{target}"));
            let beside = home.join(".local/bin/codex-code-mode-host");
            assert_eq!(beside.is_file(), cfg!(target_os = "macos"));

            fs::remove_file(&codex).unwrap();
            let mut again = Vec::new();
            fetch_codex(&base, &home, &codex_home, |fetch| again.push(fetch)).unwrap();
            assert_eq!(again, [Fetch::Asking], "a release that's here isn't downloaded twice");
            assert_eq!(said(&codex), format!("bin/codex {version}\n"));
        }
        assert_eq!(fs::read_dir(standalone.join("releases")).unwrap().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_codex_that_cant_be_trusted_or_unpacked_is_never_installed() {
        if codex_target().is_none() {
            return;
        }
        let empty = {
            let packing = home();
            fs::write(packing.join("README"), "no codex here").unwrap();
            let packed = Command::new("tar")
                .args(["-czf", "empty.tar.gz", "README"])
                .current_dir(&packing)
                .status()
                .unwrap();
            assert!(packed.success());
            fs::read(packing.join("empty.tar.gz")).unwrap()
        };
        let genuine = codex_package("1.2.3");
        for (tarball, checksum, why) in [
            (genuine.as_slice(), b"something else".as_slice(), "checksum"),
            (b"not a tarball", b"not a tarball", "unpacked"),
            (&empty, &empty, "no Codex in it"),
        ] {
            let (home, codex_home) = (home(), home());
            let base = codex_server("1.2.3", tarball, checksum);
            let err = fetch_codex(&base, &home, &codex_home, |_| {}).unwrap_err();
            assert!(err.to_string().contains(why), "{err}");
            assert!(!home.join(".local/bin/codex").exists());
            let standalone = codex_home.join("packages/standalone");
            assert!(!standalone.join("current").exists());
            assert_eq!(fs::read_dir(standalone.join("releases")).unwrap().count(), 0, "{why}");
        }

        let unversioned =
            serve(vec![("/channels/latest", b"{\"tag_name\": \"nightly\"}".to_vec())]);
        let err = fetch_codex(&unversioned, &home(), &home(), |_| {}).unwrap_err();
        assert!(err.to_string().contains("isn't a version"), "{err}");
    }

    #[test]
    fn a_download_that_doesnt_match_its_checksum_is_never_installed() {
        let home = home();
        let payload = home.join("payload");
        fs::write(&payload, b"tampered").unwrap();
        let err = verify::<Sha512>(&payload, &hex::<Sha512>(b"genuine")).unwrap_err();
        assert!(err.to_string().contains("checksum"), "{err}");
        verify::<Sha512>(&payload, &hex::<Sha512>(b"tampered")).unwrap();
    }

    #[test]
    fn a_fetch_reports_its_progress_and_lands_whole() {
        let body = vec![7u8; CHUNK * 3 + 5];
        let base = serve(vec![("/file", body.clone())]);
        let home = home();
        let to = home.join("file");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut on = |fetch: Fetch| seen.lock().unwrap().push(fetch);
        fetch(&client().unwrap(), &format!("{base}/file"), &to, &mut on).unwrap();
        assert_eq!(fs::read(&to).unwrap(), body);
        let seen = seen.lock().unwrap();
        let of = Some(body.len() as u64);
        assert_eq!(seen.first(), Some(&Fetch::Downloading { got: 0, of }));
        assert_eq!(seen.last(), Some(&Fetch::Downloading { got: body.len() as u64, of }));
    }

    #[test]
    fn claude_code_is_checked_before_its_installer_runs() {
        let Some(platform) = platform(Vendor::Claude) else { return };
        let genuine = b"#!/bin/sh\nexit 0\n".to_vec();
        let manifest = serde_json::json!({"platforms": {platform.clone(): {
            "checksum": hex::<Sha256>(b"something else"), "size": genuine.len(),
        }}});
        let binary_at = Box::leak(format!("/9.9.9/{platform}/claude").into_boxed_str());
        let base = serve(vec![
            ("/latest", b"9.9.9\n".to_vec()),
            ("/9.9.9/manifest.json", manifest.to_string().into_bytes()),
            (binary_at, genuine),
        ]);
        let home = home();
        let err = fetch_claude(&base, &home, |_| {}).unwrap_err();
        assert!(err.to_string().contains("checksum"), "{err}");
        let left = fs::read_dir(home.join(".claude/downloads"))
            .unwrap()
            .count();
        assert_eq!(left, 0);
    }

    #[cfg(unix)]
    fn native_claude(home: &Path) -> PathBuf {
        let versions = home.join(".local/share/claude/versions");
        let bin = home.join(".local/bin");
        fs::create_dir_all(&versions).unwrap();
        fs::create_dir_all(&bin).unwrap();
        let installed = versions.join("1.0.0");
        fs::write(&installed, "#!/bin/sh\necho 1.0.0\n").unwrap();
        executable(&installed).unwrap();
        let cli = bin.join("claude");
        std::os::unix::fs::symlink(&installed, &cli).unwrap();
        cli
    }

    #[cfg(unix)]
    fn release_server(version: &'static str, body: &[u8], checksum: &[u8]) -> String {
        let platform = platform(Vendor::Claude).unwrap();
        let manifest = serde_json::json!({"platforms": {platform.clone(): {
            "checksum": hex::<Sha256>(checksum), "size": body.len(),
        }}});
        let manifest_at = Box::leak(format!("/{version}/manifest.json").into_boxed_str());
        let binary_at = Box::leak(format!("/{version}/{platform}/claude").into_boxed_str());
        serve(vec![
            ("/stable", format!("{version}\n").into_bytes()),
            (manifest_at, manifest.to_string().into_bytes()),
            (binary_at, body.to_vec()),
        ])
    }

    #[cfg(unix)]
    #[test]
    fn an_update_downloads_the_release_and_points_claude_code_at_it() {
        if platform(Vendor::Claude).is_none() {
            return;
        }
        let home = home();
        let cli = native_claude(&home);
        assert!(Harness::ClaudeCode.updatable(&cli));
        assert_eq!(installed_version(Harness::ClaudeCode, &cli).as_deref(), Some("1.0.0"));
        let body = b"#!/bin/sh\necho 2.0.0\n".to_vec();
        let base = release_server("2.0.0", &body, &body);
        let mut seen = Vec::new();
        let version = update_claude(&base, "stable", &cli, |fetch| seen.push(fetch)).unwrap();
        assert_eq!(version, "2.0.0");
        assert_eq!(installed_version(Harness::ClaudeCode, &cli).as_deref(), Some("2.0.0"));
        let ran = Command::new(&cli).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&ran.stdout), "2.0.0\n");
        assert_eq!(seen.first(), Some(&Fetch::Asking));
        assert!(
            seen.iter()
                .any(|fetch| matches!(fetch, Fetch::Downloading { .. }))
        );
        assert_eq!(seen.last(), Some(&Fetch::Installing));
        let versions = home.join(".local/share/claude/versions");
        let mut kept: Vec<_> = fs::read_dir(&versions)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        kept.sort();
        assert_eq!(kept, ["1.0.0", "2.0.0"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_tampered_update_leaves_claude_code_as_it_was() {
        if platform(Vendor::Claude).is_none() {
            return;
        }
        let home = home();
        let cli = native_claude(&home);
        let base = release_server("2.0.0", b"#!/bin/sh\necho evil\n", b"genuine");
        let err = update_claude(&base, "stable", &cli, |_| {}).unwrap_err();
        assert!(err.to_string().contains("checksum"), "{err}");
        assert_eq!(installed_version(Harness::ClaudeCode, &cli).as_deref(), Some("1.0.0"));
        let left = fs::read_dir(home.join(".local/share/claude/versions"))
            .unwrap()
            .count();
        assert_eq!(left, 1);
    }

    #[cfg(unix)]
    #[test]
    fn only_a_claude_code_that_installed_itself_is_updated() {
        let home = home();
        let cli = home.join("claude");
        fs::write(&cli, "#!/bin/sh\n").unwrap();
        assert!(!Harness::ClaudeCode.updatable(&cli));
        assert!(update(Harness::ClaudeCode, &cli, |_| {}).is_err());
        let native = native_claude(&home);
        let versioned = fs::canonicalize(&native).unwrap();
        assert!(!Harness::ClaudeCode.updatable(&versioned));
        assert!(!Harness::Codex.updatable(&native));
        assert!(!Harness::Antigravity.updatable(&native));
    }

    #[test]
    fn a_version_that_isnt_one_is_refused() {
        let base = serve(vec![("/latest", b"<html>nope</html>".to_vec())]);
        if platform(Vendor::Claude).is_none() {
            return;
        }
        let err = fetch_claude(&base, &home(), |_| {}).unwrap_err();
        assert!(err.to_string().contains("isn't a version"), "{err}");
    }
}
