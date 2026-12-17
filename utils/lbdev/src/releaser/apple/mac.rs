use crate::local::apple_ws_macos;
use crate::releaser::secrets::{AppStore, Github};
use crate::releaser::utils::{lb_repo, lb_version};
use crate::utils::CommandRunner;
use cli_rs::cli_error::{CliError, CliResult};
use gh_release::ReleaseClient;
use std::fs::File;
use std::process::Command;

use super::{build_number, clean_build_dir};

pub fn release(clean_and_build: bool, gh: bool, app_store: bool) -> CliResult<()> {
    if clean_and_build {
        apple_ws_macos()?;
        clean_build_dir();
    }
    archive()?;
    notarize()?;
    if gh {
        upload_gh()?;
    }

    if app_store {
        upload_app_store()?;
    }
    Ok(())
}

fn archive() -> CliResult<()> {
    Command::new("xcodebuild")
        .args([
            "-allowProvisioningUpdates",
            "-workspace",
            "clients/apple/lockbook.xcworkspace",
            "-scheme",
            "Lockbook",
            "-destination",
            "generic/platform=macOS",
            "-configuration",
            "Release",
            "-archivePath",
            "clients/apple/build/Lockbook-macOS.xcarchive",
            "archive",
        ])
        .arg(format!("CURRENT_PROJECT_VERSION={}", build_number()))
        .assert_success()?;

    // creates .app to upload to github
    Command::new("xcodebuild")
        .args([
            "-allowProvisioningUpdates",
            "-archivePath",
            "clients/apple/build/Lockbook-macOS.xcarchive",
            "-exportPath",
            "clients/apple/build/",
            "-exportOptionsPlist",
            "clients/apple/exportOptionsGHApp.plist",
            "-exportArchive",
        ])
        .assert_success()?;

    // creates .pkg to upload to the app store
    Command::new("xcodebuild")
        .args([
            "-allowProvisioningUpdates",
            "-archivePath",
            "clients/apple/build/Lockbook-macOS.xcarchive",
            "-exportPath",
            "clients/apple/build/",
            "-exportOptionsPlist",
            "clients/apple/exportOptions.plist",
            "-exportArchive",
        ])
        .assert_success()?;

    Ok(())
}

pub(super) fn submit_for_notarization(zip: &str) -> CliResult<()> {
    let asc = AppStore::env();
    let submission = Command::new("xcrun")
        .args([
            "notarytool",
            "submit",
            zip,
            "--apple-id",
            "parth@mehrotra.me",
            "--password",
            &asc.0,
            "--team-id",
            "39ZS78S25U",
            "--wait",
            "--output-format",
            "json",
        ])
        .output()
        .map_err(|err| CliError::from(err.to_string()))?;
    let status =
        serde_json::from_slice::<serde_json::Value>(&submission.stdout).unwrap_or_default();
    if !submission.status.success() || status["status"] != "Accepted" {
        return Err(CliError::from(format!("Notarization failed for {zip} ({status})")));
    }
    Ok(())
}

fn notarize() -> CliResult<()> {
    Command::new("ditto")
        .arg("-c")
        .arg("-k")
        .arg("--keepParent")
        .arg("Lockbook.app")
        .arg("lockbook-macos.app.zip")
        .current_dir("clients/apple/build")
        .assert_success()?;

    submit_for_notarization("clients/apple/build/lockbook-macos.app.zip")?;

    Command::new("xcrun")
        .args(["stapler", "staple", "-v", "clients/apple/build/Lockbook.app"])
        .assert_success()?;

    Command::new("ditto")
        .arg("-c")
        .arg("-k")
        .arg("--keepParent")
        .arg("Lockbook.app")
        .arg("lockbook-macos.app.zip")
        .current_dir("clients/apple/build")
        .assert_success()?;

    Ok(())
}

fn upload_gh() -> CliResult<()> {
    let gh = Github::env();
    let client = ReleaseClient::new(gh.0).unwrap();
    let release = client
        .get_release_by_tag_name(&lb_repo(), &lb_version())
        .unwrap();
    let file = File::open("clients/apple/build/lockbook-macos.app.zip").unwrap();
    client
        .upload_release_asset(
            &lb_repo(),
            release.id,
            "lockbook-macos.app.zip",
            "application/zip",
            file,
            None,
        )
        .unwrap();

    Ok(())
}

fn upload_app_store() -> CliResult<()> {
    let asc = AppStore::env();

    Command::new("xcrun")
        .args([
            "altool",
            "--upload-app",
            "-t",
            "macos",
            "-f",
            "clients/apple/build/Lockbook.pkg",
            "-u",
            "parth@mehrotra.me",
            "-p",
            &asc.0,
        ])
        .assert_success()?;

    Ok(())
}
