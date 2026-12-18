#[cfg(all(test, target_os = "macos"))]
use super::APP_IN_ARCHIVE;
use super::{BUILD, DMG, Distribution, TEAM};
use crate::utils::CommandRunner;
use cli_rs::cli_error::CliResult;
use plist::{Dictionary, Value};
use regex::Regex;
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

    if sparkle {
        super::sparkle::verify_settings(&info, std::env::var("SPARKLE_PUBLIC_KEY")?.trim())?;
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

fn verify_developer_id(bundle: &Path, identifier: &str) -> CliResult<()> {
    let output = Command::new("codesign")
        .arg("-dvv")
        .arg(bundle)
        .success_output()?;
    let details = String::from_utf8([output.stderr, output.stdout].concat())?;
    let authority =
        Regex::new(&format!(r"(?m)^Authority=Developer ID Application: .+ \({TEAM}\)$"))?;
    let expected = format!("Identifier={identifier}");
    if !authority.is_match(&details)
        || !details.contains("Runtime Version=")
        || !details.lines().any(|line| line == expected)
    {
        return Err(format!(
            "Unexpected signing identity, identifier or runtime for {}",
            bundle.display()
        )
        .into());
    }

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
    Ok(())
}

fn run(tool: &str, options: &[&str], paths: &[&Path]) -> CliResult<()> {
    Command::new(tool)
        .env_remove("SPARKLE_PRIVATE_KEY")
        .args(options)
        .args(paths)
        .assert_success()
}

pub fn create_image(app: &Path, dmg: &Path) -> CliResult<()> {
    let stage = tempfile::tempdir()?;
    run("ditto", &[], &[app, &stage.path().join("Lockbook.app")])?;
    run("ln", &["-s", "/Applications"], &[&stage.path().join("Applications")])?;
    // Finder's 560 × 280 layout centers 108 pt icons at (136, 118) and (424, 118).
    let assets = crate::places::apple_dir().join("sparkle/dmg");
    fs::copy(assets.join("layout.dsstore"), stage.path().join(".DS_Store"))?;
    fs::copy(assets.join("background.tiff"), stage.path().join(".background.tiff"))?;
    run(
        "hdiutil",
        &["create", "-volname", "Lockbook", "-fs", "APFS", "-format", "ULFO", "-srcfolder"],
        &[stage.path(), dmg],
    )
}

pub fn with_mounted_dmg<T>(
    dmg: &Path, inspect: impl FnOnce(&Path) -> CliResult<T>,
) -> CliResult<T> {
    let tmp = tempfile::tempdir()?;
    let mount = tmp.path().join("volume");
    run("hdiutil", &["attach", "-readonly", "-nobrowse", "-mountpoint"], &[&mount, dmg])?;
    let result = inspect(&mount);
    run("hdiutil", &["detach"], &[&mount])?;
    result
}

pub(super) fn package() -> CliResult<()> {
    let app = Path::new(BUILD).join("Lockbook.app");
    let dmg = Path::new(BUILD).join(DMG);
    run("codesign", &["--verify", "--deep", "--strict"], &[&app])?;
    verify_developer_id(&app, APP)?;
    verify_developer_id(&app.join(EXTENSION), PROVIDER)?;
    // Xcode can cloud-sign the app. Signing the outer DMG would require a local identity.
    create_image(&app, &dmg)
}

#[cfg(all(test, target_os = "macos"))]
#[test]
#[ignore = "requires the Store archive and standalone DMG from the Mac build"]
fn standalone_install() -> CliResult<()> {
    let build = crate::places::root().join(BUILD);
    let store = build.join("Lockbook-macOS.xcarchive").join(APP_IN_ARCHIVE);
    verify(&store, Distribution::Store)?;

    let tmp = tempfile::tempdir()?;
    let installed = tmp.path().join("Applications/Lockbook.app");
    run("ditto", &[], &[&store, &installed])?;
    with_mounted_dmg(&build.join(DMG), |mount| {
        if !mount.join(".DS_Store").is_file() || !mount.join(".background.tiff").is_file() {
            return Err("Missing Finder layout or background in the DMG".into());
        }
        if fs::read_link(mount.join("Applications"))? != Path::new("/Applications") {
            return Err("Unexpected Applications symlink in the DMG".into());
        }
        fs::rename(&installed, tmp.path().join("old.app"))?;
        run("ditto", &[], &[&mount.join("Lockbook.app"), &installed])
    })?;
    verify(&installed, Distribution::Direct)?;
    run("xcrun", &["stapler", "validate"], &[&installed])?;
    run("codesign", &["--verify", "--deep", "--strict"], &[&installed])?;
    run("git", &["diff", "--no-index", "--quiet"], &[&build.join("Lockbook.app"), &installed])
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
