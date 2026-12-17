use std::path::Path;
use std::process::Command;

use cli_rs::cli_error::CliResult;

use crate::releaser::github;
use crate::utils::CommandRunner;

pub fn release() -> CliResult<()> {
    build()?;
    upload(
        "lockbook-windows-setup-x86_64.exe",
        "target/x86_64-pc-windows-msvc/release/winstaller.exe",
    )?;

    Ok(())
}

pub fn release_arm() -> CliResult<()> {
    build_arm()?;
    upload(
        "lockbook-windows-setup-arm64.exe",
        "target/aarch64-pc-windows-msvc/release/winstaller.exe",
    )?;

    Ok(())
}

pub fn build() -> CliResult<()> {
    build_for_target("x86_64-pc-windows-msvc")
}

pub fn build_arm() -> CliResult<()> {
    build_for_target("aarch64-pc-windows-msvc")
}

fn build_for_target(target: &str) -> CliResult<()> {
    Command::new("cargo")
        .args(["build", "-p", "lockbook-windows", "--release", &format!("--target={target}")])
        .assert_success()?;

    Command::new("cargo")
        .env("LB_TARGET", target)
        .args([
            "build",
            "-p",
            "winstaller",
            "--release",
            &format!("--target={target}"),
            "--features",
            "build-winstaller",
        ])
        .assert_success()?;

    Ok(())
}

fn upload<P: AsRef<Path>>(name: &str, fpath: P) -> CliResult<()> {
    github::release()?.upload(name, "application/vnd.microsoft.portable-executable", fpath)
}
