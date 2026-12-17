#[cfg(all(test, target_os = "macos"))]
use super::APP_IN_ARCHIVE;
use super::{BUILD, DMG, Distribution, TEAM};
use crate::utils::CommandRunner;
use cli_rs::cli_error::CliResult;
use plist::{Dictionary, Value};
use regex::Regex;
#[cfg(all(test, target_os = "macos"))]
use std::fs;
use std::path::Path;
use std::process::Command;

const APP: &str = "app.lockbook";
const PROVIDER: &str = "app.lockbook.FileProvider";
const EXTENSION: &str = "Contents/PlugIns/FileProvider.appex";
const GROUP: &str = "group.app.lockbook";
const PCC: &str = "com.apple.developer.private-cloud-compute";
const SANDBOX: &str = "com.apple.security.app-sandbox";

fn has_group(entitlements: &Dictionary) -> bool {
    entitlements
        .get("com.apple.security.application-groups")
        .and_then(Value::as_array)
        .is_some_and(|groups| groups.iter().any(|g| g.as_string() == Some(GROUP)))
}

fn validate(entitlements: &Dictionary, sandboxed: bool, pcc: bool) -> Result<(), &'static str> {
    if entitlements.get(SANDBOX).unwrap_or(&Value::Boolean(false)) != &Value::Boolean(sandboxed) {
        return Err("Unexpected App Sandbox entitlement");
    }
    if !has_group(entitlements) {
        return Err("Missing group.app.lockbook entitlement");
    }
    // Developer ID profiles require the key to be absent, even when its value is false.
    if entitlements.get(PCC) != pcc.then_some(&Value::Boolean(true)) {
        return Err("Unexpected Private Cloud Compute entitlement");
    }
    Ok(())
}

fn check_entitlements(bundle: &Path, sandboxed: bool, pcc: bool) -> CliResult<()> {
    let output = Command::new("codesign")
        .args(["-d", "--entitlements", "-", "--xml"])
        .arg(bundle)
        .success_output()?;
    let entitlements: Dictionary = plist::from_bytes(&output.stdout)?;
    validate(&entitlements, sandboxed, pcc)
        .map_err(|reason| format!("{reason} for {}", bundle.display()).into())
}

fn bundle_info(bundle: &Path, identifier: &str) -> CliResult<Dictionary> {
    let file = bundle.join("Contents/Info.plist");
    let info: Dictionary =
        plist::from_file(&file).map_err(|e| format!("Reading {} failed ({e})", file.display()))?;
    if info.get("CFBundleIdentifier").and_then(Value::as_string) != Some(identifier) {
        return Err(format!("Unexpected bundle identifier in {}", file.display()).into());
    }
    Ok(info)
}

pub(super) fn verify(app: &Path, distribution: Distribution) -> CliResult<()> {
    let store = distribution == Distribution::Store;
    let sparkle = distribution == Distribution::Direct;
    if !app.ends_with("Lockbook.app") {
        return Err(format!("Unexpected app name for {}", app.display()).into());
    }
    let info = bundle_info(app, APP)?;
    check_entitlements(app, store, store)?;
    let linked = Command::new("otool")
        .arg("-L")
        .arg(app.join("Contents/MacOS/Lockbook"))
        .success_output()?;
    if info.contains_key("SUFeedURL") != sparkle
        || app.join("Contents/Frameworks/Sparkle.framework").exists() != sparkle
        || String::from_utf8_lossy(&linked.stdout).contains("Sparkle.framework") != sparkle
    {
        return Err(format!(
            "Unexpected Sparkle configuration in {distribution:?} app {}",
            app.display()
        )
        .into());
    }

    let extension = app.join(EXTENSION);
    check_entitlements(&extension, true, false)?;
    let provider = bundle_info(&extension, PROVIDER)?;
    let group = provider
        .get("NSExtension")
        .and_then(Value::as_dictionary)
        .and_then(|ext| ext.get("NSExtensionFileProviderDocumentGroup"))
        .and_then(Value::as_string);
    if group != Some(GROUP) {
        return Err(format!("Unexpected File Provider group in {}", extension.display()).into());
    }
    Ok(())
}

fn signing_identity(bundle: &Path, identifier: &str) -> CliResult<String> {
    let output = Command::new("codesign")
        .arg("-dvv")
        .arg(bundle)
        .success_output()?;
    let details = String::from_utf8([output.stderr, output.stdout].concat())?;
    let authority =
        Regex::new(&format!(r"(?m)^Authority=(Developer ID Application: .+ \({TEAM}\))$"))?;
    let expected = format!("Identifier={identifier}");
    let identity = authority
        .captures(&details)
        .filter(|_| details.contains("Runtime Version=") && details.lines().any(|l| l == expected))
        .ok_or_else(|| {
            format!("Unexpected signing identity, identifier or runtime for {}", bundle.display())
        })?;

    // A group.* identifier must also be authorized in the Developer ID profile.
    check_entitlements(bundle, identifier == PROVIDER, false)?;
    let profile = Command::new("security")
        .args(["cms", "-D", "-i"])
        .arg(bundle.join("Contents/embedded.provisionprofile"))
        .success_output()?;
    let profile: Dictionary = plist::from_bytes(&profile.stdout)?;
    if !profile
        .get("Entitlements")
        .and_then(Value::as_dictionary)
        .is_some_and(has_group)
    {
        return Err(format!("Missing {GROUP} authorization for {}", bundle.display()).into());
    }
    Ok(identity[1].to_owned())
}

fn run(tool: &str, options: &[&str], paths: &[&Path]) -> CliResult<()> {
    Command::new(tool)
        .args(options)
        .args(paths)
        .assert_success()
}

fn create_image(app: &Path, dmg: &Path) -> CliResult<()> {
    let stage = tempfile::tempdir()?;
    run("ditto", &[], &[app, &stage.path().join("Lockbook.app")])?;
    run("ln", &["-s", "/Applications"], &[&stage.path().join("Applications")])?;
    run(
        "hdiutil",
        &["create", "-volname", "Lockbook", "-fs", "APFS", "-format", "ULFO", "-srcfolder"],
        &[stage.path(), dmg],
    )
}

pub(super) fn package() -> CliResult<()> {
    let app = Path::new(BUILD).join("Lockbook.app");
    let dmg = Path::new(BUILD).join(DMG);
    run("codesign", &["--verify", "--deep", "--strict"], &[&app])?;
    let identity = signing_identity(&app, APP)?;
    signing_identity(&app.join(EXTENSION), PROVIDER)?;
    create_image(&app, &dmg)?;
    run("codesign", &["--sign", &identity, "--timestamp"], &[&dmg])?;
    run("codesign", &["--verify", "--strict"], &[&dmg])
}

#[cfg(all(test, target_os = "macos"))]
#[test]
#[ignore = "requires an exported standalone app and a stapled DMG"]
fn release_install() -> CliResult<()> {
    let build = crate::places::root().join(BUILD);
    check_install(&build, &build.join("Lockbook.app"), &build.join(DMG))
}

#[cfg(all(test, target_os = "macos"))]
fn check_install(build: &Path, direct: &Path, dmg: &Path) -> CliResult<()> {
    let store = build.join("Lockbook-macOS.xcarchive").join(APP_IN_ARCHIVE);
    verify(&store, Distribution::Store)?;
    let tmp = tempfile::tempdir()?;
    let installed = tmp.path().join("Applications/Lockbook.app");
    run("ditto", &[], &[&store, &installed])?;
    let mount = tmp.path().join("volume");
    run("hdiutil", &["attach", "-readonly", "-nobrowse", "-mountpoint"], &[&mount, dmg])?;
    let replace = || -> CliResult<()> {
        if fs::read_link(mount.join("Applications"))? != Path::new("/Applications") {
            return Err("Unexpected Applications symlink in the DMG".into());
        }
        fs::rename(&installed, tmp.path().join("old.app"))?;
        run("ditto", &[], &[&mount.join("Lockbook.app"), &installed])
    };
    // Always detach, including when the link check or replacement failed.
    replace().and(run("hdiutil", &["detach"], &[&mount]))?;
    verify(&installed, Distribution::Direct)?;
    run("codesign", &["--verify", "--deep", "--strict"], &[&installed])?;
    run("git", &["diff", "--no-index", "--quiet"], &[direct, &installed])
}

#[test]
fn distribution_entitlements() {
    let apple = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../clients/apple");
    for (file, sandboxed, pcc) in [
        ("macOS-Release.entitlements", true, true),
        ("macOS-Direct.entitlements", false, false),
        ("FileProvider/FileProvider.entitlements", true, false),
    ] {
        let mut entitlements: Dictionary = plist::from_file(apple.join(file)).unwrap();
        validate(&entitlements, sandboxed, pcc).unwrap();
        assert!(validate(&entitlements, sandboxed, !pcc).is_err());
        assert!(validate(&entitlements, !sandboxed, pcc).is_err());
        entitlements.insert(PCC.into(), Value::Boolean(false));
        assert!(validate(&entitlements, sandboxed, pcc).is_err());
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
#[ignore = "requires the Swift toolchain"]
fn data_directories() -> CliResult<()> {
    let tmp = tempfile::tempdir()?;
    let test = tmp.path().join("test_data_directory");
    for flags in [None, Some("-DLOCKBOOK_DIRECT")] {
        Command::new("swiftc")
            .current_dir(crate::places::apple_dir())
            .args(flags)
            .args(["App/State/MacDataDirectory.swift", "sparkle/test_data_directory.swift", "-o"])
            .arg(&test)
            .assert_success()?;
        Command::new(&test).assert_success()?;
    }
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
#[test]
#[ignore = "requires ad hoc signed Store and Direct archives in clients/apple/build"]
fn ad_hoc_install() {
    let build = crate::places::root().join(BUILD);
    let direct = build.join("Lockbook-Direct.xcarchive").join(APP_IN_ARCHIVE);
    let tmp = tempfile::tempdir().unwrap();
    let dmg = tmp.path().join(DMG);
    create_image(&direct, &dmg).unwrap();
    check_install(&build, &direct, &dmg).unwrap();
}
