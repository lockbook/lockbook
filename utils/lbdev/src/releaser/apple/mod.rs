pub mod app_store;
pub mod cli;
pub mod ios;
pub mod mac;
pub mod sparkle;

use chrono_tz::America::New_York;
use cli_rs::cli_error::CliResult;
use gh_release::{ReleaseClient, release::ReleaseInfo};
use google_androidpublisher3::chrono::Utc;

use std::fs;
use std::path::Path;
use std::process::Command;

use crate::local::apple_ws_all;
use crate::releaser::secrets::Github;
use crate::releaser::utils::{lb_repo, lb_version};
use crate::utils::CommandRunner;

const BUILD: &str = "clients/apple/build";
const DSYMS: &[(&str, &str)] = &[
    ("iOS", "lockbook-ios-dsyms.zip"),
    ("macOS", "lockbook-macos-dsyms.zip"),
    ("Direct", "lockbook-macos-direct-dsyms.zip"),
];

fn github_release() -> CliResult<(ReleaseClient, ReleaseInfo)> {
    let client = ReleaseClient::new(Github::env().0).unwrap();
    let tag = lb_version();
    let release = client
        .get_release_by_tag_name(&lb_repo(), &tag)
        .map_err(|e| format!("Failed to find release {tag}: {e:?}"))?;
    Ok((client, release))
}

pub fn release() -> CliResult<()> {
    let (_, release) = github_release()?;
    cli::build()?;
    apple_ws_all()?;
    clean_build_dir();
    ios::release(false)?;
    mac::app_store(false)?;
    app_store::submit_for_review()?;
    mac::standalone(false)?;
    fs::write(Path::new(BUILD).join("notes.txt"), release.body.unwrap_or_default())?;
    Ok(())
}

pub fn upload() -> CliResult<()> {
    let (client, release) = github_release()?;
    let build = Path::new(BUILD);
    let upload = |name: &str, mime: &str| -> CliResult<()> {
        let file = fs::File::open(build.join(name))?;
        client
            .upload_release_asset(&lb_repo(), release.id, name, mime, file, None)
            .map_err(|e| format!("Failed to upload {name}: {e:?}"))?;
        Ok(())
    };

    cli::upload(&client, release.id)?;
    for &(platform, name) in DSYMS {
        Command::new("ditto")
            .current_dir(build)
            .args(["-ck", "--keepParent", &format!("Lockbook-{platform}.xcarchive/dSYMs"), name])
            .assert_success()?;
        upload(name, "application/zip")?;
    }
    upload(mac::DMG, "application/x-apple-diskimage")?;
    upload(mac::ZIP, "application/zip")?;
    for entry in fs::read_dir(build)? {
        let name = entry?.file_name();
        if let Some(delta) = name.to_str().filter(|s| s.ends_with(".delta")) {
            upload(delta, "application/octet-stream")?;
        }
    }
    upload(sparkle::APPCAST, "application/xml")
}

pub fn build_number() -> String {
    Utc::now()
        .with_timezone(&New_York)
        .format("%Y%m%d.%H%M%S")
        .to_string()
}

fn clean_build_dir() {
    let build_dir = Path::new(BUILD);
    if build_dir.exists() {
        fs::remove_dir_all(build_dir).unwrap()
    }
}
