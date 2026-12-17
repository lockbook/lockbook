//! Prepare the standalone app and sign updates with the pinned Sparkle tools.
use super::{BUILD, mac::ZIP as ARCHIVE};
use crate::releaser::{github, utils::sha_file};
use crate::utils::CommandRunner;
use base64::prelude::{BASE64_STANDARD, Engine};
use cli_rs::cli_error::CliResult;
use plist::{Dictionary, Value};
use std::env;
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

mod appcast;
#[cfg(all(test, target_os = "macos"))]
use appcast::verify_archive;
use appcast::{Mode, generate};
#[cfg(test)]
mod tests;

const VERSION: &str = "2.11.0";
pub(crate) const APPCAST: &str = "appcast.xml";
const SHA256: &str = "34940e60a4f8a0b1c3bcbb8a6ecc15a0708b55d0b667e9a3bfc732df354bb89e";
const FEED: &str = "https://github.com/lockbook/lockbook/releases/latest/download/appcast.xml";

fn sdk() -> PathBuf {
    // Cargo tests start in utils/lbdev. Release commands run at the repository root.
    let root = if cfg!(test) { crate::places::root() } else { PathBuf::new() };
    root.join(BUILD).join("Sparkle")
}

fn download(url: &str, dest: &Path) -> CliResult<()> {
    let client = reqwest::blocking::Client::builder()
        .https_only(true)
        .user_agent("lbdev")
        .build()?;
    for attempt in 1..=3 {
        let mut file = File::create(dest)?;
        let result = client
            .get(url)
            .send()
            .and_then(|response| response.error_for_status())
            .and_then(|mut response| response.copy_to(&mut file));
        match result {
            Ok(_) => return Ok(()),
            Err(e) if attempt == 3 || e.status().is_some_and(|s| s.is_client_error()) => {
                return Err(e.into());
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_secs(attempt)),
        }
    }
    unreachable!()
}

fn prepare_tools() -> CliResult<()> {
    let sdk = sdk();
    fs::create_dir_all(&sdk)?;
    let filename = format!("Sparkle-{VERSION}.tar.xz");
    let archive = sdk.join(&filename);
    if !archive.exists() || sha_file(&archive)? != SHA256 {
        download(
            &format!(
                "https://github.com/sparkle-project/Sparkle/releases/download/{VERSION}/{filename}"
            ),
            &archive,
        )?;
        if sha_file(&archive)? != SHA256 {
            return Err("Sparkle checksum mismatch".into());
        }
    }
    // Preserve executable permissions for the framework helpers on shared Macs.
    Command::new("/usr/bin/tar")
        .current_dir(&sdk)
        .args(["-xpf", &filename, "Sparkle.framework", "bin", "LICENSE"])
        .assert_success()?;
    fs::rename(sdk.join("LICENSE"), sdk.join("Sparkle-LICENSE.txt"))?;
    Ok(())
}

fn update_settings(public_key: &str) -> Dictionary {
    [
        ("SUFeedURL", Value::from(FEED)),
        ("SUPublicEDKey", public_key.into()),
        ("SUEnableAutomaticChecks", true.into()),
        ("SUAutomaticallyUpdate", true.into()),
        ("SUVerifyUpdateBeforeExtraction", true.into()),
        ("SURequireSignedFeed", true.into()),
        ("SURequireFeedBundleIdentifier", true.into()),
        ("SUSignedFeedFailureExpirationInterval", 0.into()),
        ("SUAllowsKeyRotationBeforeExtraction", false.into()),
        ("SUAllowsPackageUpdates", false.into()),
    ]
    .into_iter()
    .collect()
}

pub fn prepare(require_key: bool) -> CliResult<()> {
    let key = env::var("SPARKLE_PUBLIC_KEY").unwrap_or_default();
    if !require_key && key.trim().is_empty() {
        return prepare_tools();
    }
    if !BASE64_STANDARD
        .decode(key.trim())
        .is_ok_and(|k| k.len() == 32)
    {
        return Err("Set SPARKLE_PUBLIC_KEY to the public key from Sparkle's generate_keys".into());
    }
    prepare_tools()?;
    write_info_plist(Path::new("clients/apple/Info.plist"), &sdk().join("Info.plist"), key.trim())
}

pub(super) fn write_info_plist(source: &Path, dest: &Path, public_key: &str) -> CliResult<()> {
    let mut info: Dictionary = plist::from_file(source)?;
    info.extend(update_settings(public_key));
    plist::to_file_xml(dest, &info)?;
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
pub(super) fn keypair() -> (String, String) {
    use ring::rand::{SecureRandom, SystemRandom};
    use ring::signature::{Ed25519KeyPair, KeyPair};

    let mut seed = [0; 32];
    SystemRandom::new().fill(&mut seed).unwrap();
    let pair = Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
    (BASE64_STANDARD.encode(seed), BASE64_STANDARD.encode(pair.public_key()))
}

fn archive_version(path: &Path, tag: &str) -> CliResult<String> {
    let mut archive = zip::ZipArchive::new(File::open(path)?)?;
    let mut bytes = Vec::new();
    archive
        .by_name("Lockbook.app/Contents/Info.plist")?
        .read_to_end(&mut bytes)?;
    let info: Dictionary = plist::from_reader(Cursor::new(bytes))?;
    let string = |field| info.get(field).and_then(Value::as_string);
    if string("CFBundleIdentifier") != Some("app.lockbook")
        || string("CFBundleShortVersionString") != Some(tag)
    {
        return Err("Archive does not match the Lockbook release tag".into());
    }
    let public = string("SUPublicEDKey").unwrap_or_default();
    if public.is_empty()
        || info
            .get("SUAllowsAutomaticUpdates")
            .is_some_and(|v| v.as_boolean() != Some(true))
        || update_settings(public)
            .iter()
            .any(|(k, v)| info.get(k) != Some(v))
    {
        return Err("Expected a direct Lockbook build with automatic signed updates enabled".into());
    }
    Ok(string("CFBundleVersion")
        .ok_or("Missing CFBundleVersion")?
        .to_owned())
}

// Only the signing process reads the secret. Keep it out of arguments and logs.
fn sparkle(tool: &str, key: &str, args: &[&std::ffi::OsStr]) -> CliResult<()> {
    let mut child = Command::new(sdk().join("bin").join(tool))
        .args(["--ed-key-file", "-"])
        .args(args)
        .env_remove("SPARKLE_PRIVATE_KEY")
        .stdin(Stdio::piped())
        .spawn()?;
    let written = child.stdin.take().unwrap().write_all(key.as_bytes());
    if !child.wait()?.success() {
        return Err(format!("Sparkle {tool} failed").into());
    }
    written?;
    Ok(())
}

pub fn sign_updates(local: bool) -> CliResult<()> {
    let dir = Path::new(BUILD);
    let tag = fs::read_to_string(dir.join("tag.txt"))?;
    let key = env::var("SPARKLE_PRIVATE_KEY").unwrap_or_default();
    if key.trim().is_empty() {
        return Err("SPARKLE_PRIVATE_KEY is required".into());
    }
    let mode = if local {
        Mode::Local
    } else if env::var("SPARKLE_FIRST_RELEASE").as_deref() == Ok(tag.trim()) {
        Mode::Bootstrap
    } else {
        Mode::Release
    };
    generate(dir, tag.trim(), mode, key.trim())?;
    github::write_apple_manifest(dir)
}
