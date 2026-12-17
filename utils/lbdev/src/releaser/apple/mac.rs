use crate::local::apple_ws_macos;
use crate::releaser::secrets::AppStore;
use crate::utils::CommandRunner;
use cli_rs::cli_error::{CliError, CliResult};
use std::path::Path;
use std::process::Command;

use super::{BUILD, build_number, clean_build_dir, sparkle};

pub(super) mod packaging;

pub(crate) const DMG: &str = "lockbook-macos.dmg";
const APP_IN_ARCHIVE: &str = "Products/Applications/Lockbook.app";
const TEAM: &str = "39ZS78S25U";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Distribution {
    Store,
    Direct,
}

pub fn deploy(include_store: bool) -> CliResult<()> {
    apple_ws_macos()?;
    clean_build_dir();
    if include_store {
        app_store()?;
    }
    standalone()
}

pub(super) fn app_store() -> CliResult<()> {
    archive_and_export(Distribution::Store)?;
    upload_app_store()
}

pub(super) fn standalone() -> CliResult<()> {
    sparkle::prepare(true)?;
    archive_and_export(Distribution::Direct)?;
    packaging::verify(&Path::new(BUILD).join("Lockbook.app"), Distribution::Direct)?;
    notarize_app()?;
    packaging::package()?;
    notarize(DMG, DMG)
}

// Select the archive and export method together. Xcode cannot remove PCC
// from a Store archive when re-signing it for Developer ID.
fn archive_and_export(distribution: Distribution) -> CliResult<()> {
    let (channel, name, options) = match distribution {
        Distribution::Store => ("Store", "macOS", "exportOptions.plist"),
        Distribution::Direct => ("Direct", "Direct", "exportOptionsGHApp.plist"),
    };
    let path = format!("{BUILD}/Lockbook-{name}.xcarchive");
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
            &path,
            "archive",
        ])
        .arg(format!("LB_DISTRIBUTION={channel}"))
        .arg(format!("CURRENT_PROJECT_VERSION={}", build_number()))
        .assert_success()?;

    packaging::verify(&Path::new(&path).join(APP_IN_ARCHIVE), distribution)?;

    Command::new("xcodebuild")
        .args([
            "-allowProvisioningUpdates",
            "-archivePath",
            &path,
            "-exportPath",
            BUILD,
            "-exportOptionsPlist",
            &format!("clients/apple/{options}"),
            "-exportArchive",
        ])
        .assert_success()
}

fn notarize_app() -> CliResult<()> {
    let submission = "notarization.zip";
    Command::new("ditto")
        .args(["-ck", "--keepParent", "Lockbook.app", submission])
        .current_dir(BUILD)
        .assert_success()?;
    let result = notarize(submission, "Lockbook.app");
    std::fs::remove_file(Path::new(BUILD).join(submission))?;
    result
}

fn notarize(submission: &str, staple: &str) -> CliResult<()> {
    // Keep the password out of CommandRunner's error output.
    let status = Command::new("xcrun")
        .current_dir(BUILD)
        .args([
            "notarytool",
            "submit",
            submission,
            "--apple-id",
            "parth@mehrotra.me",
            "--password",
            &AppStore::env().0,
            "--team-id",
            TEAM,
            "--wait",
        ])
        .status()?;
    if !status.success() {
        return Err(CliError {
            msg: format!("Notarization failed for {submission}"),
            status: status.code().unwrap_or(1),
        });
    }
    for action in ["staple", "validate"] {
        Command::new("xcrun")
            .current_dir(BUILD)
            .args(["stapler", action, staple])
            .assert_success()?;
    }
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
