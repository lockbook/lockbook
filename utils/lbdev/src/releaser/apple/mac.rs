use crate::local::apple_ws_macos;
use crate::releaser::secrets::AppStore;
use crate::utils::CommandRunner;
use cli_rs::cli_error::{CliError, CliResult};
use std::path::Path;
use std::process::Command;

use super::{BUILD, build_number, clean_build_dir, sparkle};

mod packaging;

pub(crate) const ZIP: &str = "lockbook-macos.app.zip";
pub(crate) const DMG: &str = "lockbook-macos.dmg";
const APP_IN_ARCHIVE: &str = "Products/Applications/Lockbook.app";
const TEAM: &str = "39ZS78S25U";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Distribution {
    Store,
    Ci,
    Direct,
}

pub fn app_store(clean_and_build: bool) -> CliResult<()> {
    if clean_and_build {
        apple_ws_macos()?;
        clean_build_dir();
    }
    archive_and_export(Distribution::Store)?;
    if clean_and_build {
        // Master also distributes a notarized ZIP, without production updates.
        archive_and_export(Distribution::Ci)?;
    }
    upload_app_store()
}

pub fn standalone(clean_and_build: bool) -> CliResult<()> {
    if clean_and_build {
        apple_ws_macos()?;
        clean_build_dir();
    }
    sparkle::prepare(true)?;
    archive_and_export(Distribution::Direct)?;
    packaging::package()?;
    notarize(DMG, DMG)
}

fn archive_command(distribution: Distribution, path: &Path) -> Command {
    let channel = match distribution {
        Distribution::Store => "Store",
        Distribution::Ci => "CI",
        Distribution::Direct => "Direct",
    };
    let mut cmd = Command::new("xcodebuild");
    cmd.args([
        "-workspace",
        "clients/apple/lockbook.xcworkspace",
        "-scheme",
        "Lockbook",
        "-destination",
        "generic/platform=macOS",
        "-configuration",
        "Release",
        "-archivePath",
    ])
    .arg(path)
    .arg("archive")
    .arg(format!("LB_DISTRIBUTION={channel}"))
    .arg(format!("CURRENT_PROJECT_VERSION={}", build_number()));
    cmd
}

// Select the archive and export method together. Xcode cannot remove PCC
// from a Store archive when re-signing it for Developer ID.
fn archive_and_export(distribution: Distribution) -> CliResult<()> {
    let (name, options) = match distribution {
        Distribution::Store => ("macOS", "exportOptions.plist"),
        Distribution::Ci | Distribution::Direct => ("Direct", "exportOptionsGHApp.plist"),
    };
    let path = format!("{BUILD}/Lockbook-{name}.xcarchive");
    archive_command(distribution, Path::new(&path))
        .arg("-allowProvisioningUpdates")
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
        .assert_success()?;

    if matches!(distribution, Distribution::Store) {
        return Ok(());
    }
    packaging::verify(&Path::new(BUILD).join("Lockbook.app"), distribution)?;
    notarize_app()
}

fn notarize_app() -> CliResult<()> {
    let zip = || {
        Command::new("ditto")
            .args(["-ck", "--keepParent", "Lockbook.app", ZIP])
            .current_dir(BUILD)
            .assert_success()
    };
    zip()?;
    notarize(ZIP, "Lockbook.app")?;
    // Sparkle signs the final bytes, including the stapled ticket.
    zip()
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
