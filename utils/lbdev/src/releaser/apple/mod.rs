pub mod app_store;
pub mod cli;
pub mod ios;
pub mod mac;

use chrono_tz::America::New_York;
use cli_rs::cli_error::CliResult;
use google_androidpublisher3::chrono::Utc;

use std::fs;
use std::path::Path;
use std::process::Command;

use crate::local::apple_ws_all;
use crate::releaser::github;
use crate::utils::CommandRunner;

pub fn release() -> CliResult<()> {
    let draft = github::release()?;
    if !draft.draft {
        return Err(format!("Expected a draft for {}", draft.tag_name).into());
    }

    cli::build()?;
    apple_ws_all()?;
    clean_build_dir();
    ios::release(false)?;
    mac::app_store(false)?;
    app_store::submit_for_review()?;
    mac::standalone(false)?;
    stage_release(draft)
}

fn stage_release(draft: github::Release) -> CliResult<()> {
    let build = Path::new("clients/apple/build");
    fs::write(build.join("release.id"), draft.id.to_string())?;
    fs::write(build.join("tag.txt"), draft.tag_name)?;
    fs::write(build.join("notes.txt"), draft.body.unwrap_or_default())?;
    fs::copy(cli::tarred_binary(), build.join(cli::CLI_NAME))?;

    for (platform, name) in [
        ("iOS", "lockbook-ios-dsyms.zip"),
        ("macOS", "lockbook-macos-dsyms.zip"),
        ("Direct", "lockbook-macos-direct-dsyms.zip"),
    ] {
        Command::new("ditto")
            .current_dir(build)
            .args(["-ck", "--keepParent", &format!("Lockbook-{platform}.xcarchive/dSYMs"), name])
            .assert_success()?;
    }
    Ok(())
}

pub fn build_number() -> String {
    Utc::now()
        .with_timezone(&New_York)
        .format("%Y%m%d.%H%M%S")
        .to_string()
}

fn clean_build_dir() {
    let build_dir = Path::new("clients/apple/build");
    if build_dir.exists() {
        fs::remove_dir_all("clients/apple/build").unwrap()
    }
}
