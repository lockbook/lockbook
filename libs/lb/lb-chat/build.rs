use std::env;
use std::path::PathBuf;
use std::process::Command;

const BRIDGE: &str = "swift/bridge.swift";

fn main() {
    println!("cargo::rustc-check-cfg=cfg(apple_models)");
    println!("cargo:rerun-if-changed={BRIDGE}");
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    println!("cargo:rerun-if-env-changed=IPHONEOS_DEPLOYMENT_TARGET");
    match bridge() {
        Ok(Some(dir)) => {
            println!("cargo:rustc-link-search=native={}", dir.display());
            println!("cargo:rustc-link-lib=static=lb_apple_models");
            println!("cargo:rustc-cfg=apple_models");
        }
        Ok(None) => {}
        Err(why) => println!("cargo:warning=building without Apple's models: {why}"),
    }
}

fn bridge() -> Result<Option<PathBuf>, String> {
    let var = |name: &str| env::var(name).unwrap_or_default();
    let simulator = var("CARGO_CFG_TARGET_ABI") == "sim" || var("TARGET").ends_with("-sim");
    let arch = match var("CARGO_CFG_TARGET_ARCH").as_str() {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        _ => return Ok(None),
    };
    let (sdk, os, least) = match var("CARGO_CFG_TARGET_OS").as_str() {
        "macos" => ("macosx", "macos", var("MACOSX_DEPLOYMENT_TARGET")),
        "ios" if simulator || arch == "x86_64" => {
            ("iphonesimulator", "ios", var("IPHONEOS_DEPLOYMENT_TARGET"))
        }
        "ios" => ("iphoneos", "ios", var("IPHONEOS_DEPLOYMENT_TARGET")),
        _ => return Ok(None),
    };
    let least = match (least.is_empty(), os) {
        (false, _) => least,
        (true, "macos") => "13.0".to_string(),
        (true, _) => "16.0".to_string(),
    };
    let suffix = if sdk == "iphonesimulator" { "-simulator" } else { "" };
    let target = format!("{arch}-apple-{os}{least}{suffix}");

    let sdk_path = xcrun(&["--sdk", sdk, "--show-sdk-path"])?;
    let swiftc = xcrun(&["--find", "swiftc"])?;
    let out = PathBuf::from(var("OUT_DIR"));
    let built = Command::new(&swiftc)
        .args(["-emit-library", "-static", "-parse-as-library", "-O"])
        .args(["-swift-version", "5", "-module-name", "LbAppleModels"])
        .args(["-target", &target, "-sdk", &sdk_path, BRIDGE, "-o"])
        .arg(out.join("liblb_apple_models.a"))
        .output()
        .map_err(|err| err.to_string())?;
    if !built.status.success() {
        let said = String::from_utf8_lossy(&built.stderr);
        return Err(said.lines().take(6).collect::<Vec<_>>().join(" | "));
    }
    println!("cargo:rustc-link-search=native={sdk_path}/usr/lib/swift");
    Ok(Some(out))
}

fn xcrun(args: &[&str]) -> Result<String, String> {
    let ran = Command::new("xcrun")
        .args(args)
        .output()
        .map_err(|err| format!("xcrun: {err}"))?;
    match ran.status.success() {
        true => Ok(String::from_utf8_lossy(&ran.stdout).trim().to_string()),
        false => Err(String::from_utf8_lossy(&ran.stderr).trim().to_string()),
    }
}
