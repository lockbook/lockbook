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

pub fn app_store(clean_and_build: bool) -> CliResult<()> {
    if clean_and_build {
        apple_ws_macos()?;
        clean_build_dir();
    }
    let archive = archive("Store", "macOS")?;
    export(&archive, "exportOptions.plist")?;
    if clean_and_build {
        // The non-release Apple workflow also collects a sandboxed test build.
        export_app(&archive)?;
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
    let archive = archive("Direct", "Direct")?;
    export_app(&archive)?;
    Command::new("python3")
        .args(["-B", "clients/apple/sparkle/dmg.py"])
        .assert_success()?;
    notarize(DMG, DMG)
}

fn archive(distribution: &str, name: &str) -> CliResult<String> {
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
        .arg(format!("LB_DISTRIBUTION={distribution}"))
        .arg(format!("CURRENT_PROJECT_VERSION={}", build_number()))
        .assert_success()?;

    let framework = Path::new(&path)
        .join("Products/Applications/Lockbook.app/Contents/Frameworks/Sparkle.framework");
    if framework.exists() != (distribution == "Direct") {
        return Err(CliError { msg: format!("Unexpected Sparkle embedding in {path}"), status: 1 });
    }
    Ok(path)
}

fn export(archive: &str, options: &str) -> CliResult<()> {
    Command::new("xcodebuild")
        .args([
            "-allowProvisioningUpdates",
            "-archivePath",
            archive,
            "-exportPath",
            BUILD,
            "-exportOptionsPlist",
            &format!("clients/apple/{options}"),
            "-exportArchive",
        ])
        .assert_success()
}

fn export_app(archive: &str) -> CliResult<()> {
    export(archive, "exportOptionsGHApp.plist")?;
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
