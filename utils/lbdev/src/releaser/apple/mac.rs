use crate::local::apple_ws_macos;
use crate::releaser::secrets::AppStore;
use crate::utils::CommandRunner;
use cli_rs::cli_error::{CliError, CliResult};
use std::path::Path;
use std::process::Command;

use super::{build_number, clean_build_dir};

const BUILD: &str = "clients/apple/build";
const ZIP: &str = "lockbook-macos.app.zip";
const DMG: &str = "lockbook-macos.dmg";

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
    Command::new("python3")
        .arg("clients/apple/sparkle/prepare.py")
        .assert_success()?;
    archive_and_export(Distribution::Direct)?;
    Command::new("python3")
        .args(["-B", "clients/apple/sparkle/dmg.py"])
        .assert_success()?;
    notarize(DMG, DMG)
}

// Select the archive and export method together. Xcode cannot remove PCC
// from a Store archive when re-signing it for Developer ID.
fn archive_and_export(distribution: Distribution) -> CliResult<()> {
    let channel = match distribution {
        Distribution::Store => "Store",
        Distribution::Ci => "CI",
        Distribution::Direct => "Direct",
    };
    let (name, options) = match distribution {
        Distribution::Store => ("macOS", "exportOptions.plist"),
        Distribution::Ci | Distribution::Direct => ("Direct", "exportOptionsGHApp.plist"),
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

    let verify = |app: &Path| {
        Command::new("python3")
            .args(["-B", "clients/apple/sparkle/verify.py", channel])
            .arg(app)
            .assert_success()
    };
    verify(&Path::new(&path).join("Products/Applications/Lockbook.app"))?;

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
    verify(&Path::new(BUILD).join("Lockbook.app"))?;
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
    // Avoid CommandRunner's debug rendering and retry on credential-bearing failures.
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
            "39ZS78S25U",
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
