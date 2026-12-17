use cli_rs::cli_error::CliResult;
use gh_release::RepoInfo;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use toml::Value;

use crate::utils::CommandRunner;

pub fn lb_repo() -> RepoInfo<'static> {
    RepoInfo { owner: "lockbook", repo_name: "lockbook" }
}

pub fn lb_version() -> String {
    let lb = fs::read_to_string("libs/lb/lb-rs/Cargo.toml").unwrap();
    lb.parse::<Value>().unwrap()["package"]["version"]
        .as_str()
        .unwrap()
        .to_string()
}

pub fn android_version_code() -> CliResult<i64> {
    let version_bytes = Command::new("./gradlew")
        .args(["-q", "printVersionCode"])
        .current_dir("clients/android")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .success_output()?
        .stdout;

    Ok(String::from_utf8_lossy(version_bytes.as_slice())
        .trim()
        .parse()
        .unwrap())
}

pub fn sha_file(path: impl AsRef<Path>) -> CliResult<String> {
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buf = [0; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(hex::encode(digest.finalize()));
        }
        digest.update(&buf[..n]);
    }
}

pub fn commit_hash() -> String {
    let hash_bytes = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap()
        .stdout;

    String::from_utf8_lossy(hash_bytes.as_slice())
        .trim()
        .to_string()
}
