use crate::releaser::secrets::Github;
use crate::releaser::utils::{lb_repo, lb_version, sha_file};
use crate::utils::CommandRunner;
use cli_rs::cli_error::{CliError, CliResult};
use gh_release::ReleaseClient;
use std::env::consts::ARCH;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;

const APP_ID: &str = "net.lockbook.Lockbook";
const PACKAGE_DIR: &str = "utils/dev/appimage-package";
const OUT_DIR: &str = "target/appimage";

const APPIMAGETOOL: &str = "https://github.com/AppImage/appimagetool/releases/download/1.9.1";
const RUNTIME: &str = "https://github.com/AppImage/type2-runtime/releases/download/20251108";

const BUNDLED_LIBS: [&str; 8] = [
    "libxkbcommon.so.0",
    "libxkbcommon-x11.so.0",
    "libxcb-xkb.so.1",
    "libXcursor.so.1",
    "libXfixes.so.3",
    "libXrender.so.1",
    "libXi.so.6",
    "libXext.so.6",
];

pub fn release() -> CliResult<()> {
    build()?;
    upload()
}

pub fn build() -> CliResult<()> {
    let (appimagetool_sha, runtime_sha) = match ARCH {
        "x86_64" => (
            "ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0",
            "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d",
        ),
        "aarch64" => (
            "f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158",
            "00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444",
        ),
        _ => return Err(error(format!("no AppImage tooling is pinned for {ARCH}"))),
    };

    let target = format!("{ARCH}-unknown-linux-gnu");
    Command::new("cargo")
        .args(["rustc", "-p", "lockbook-linux", "--release", "--target", &target])
        .args(["--", "-C", "link-arg=-Wl,--disable-new-dtags,-rpath,$ORIGIN/../lib"])
        .assert_success()?;

    let out_dir = Path::new(OUT_DIR);
    let app_dir = out_dir.join("AppDir");
    if app_dir.exists() {
        fs::remove_dir_all(&app_dir).unwrap();
    }

    install(
        format!("target/{target}/release/lockbook-linux"),
        app_dir.join("usr/bin/lockbook-desktop"),
    );
    install(format!("{PACKAGE_DIR}/AppRun"), app_dir.join("AppRun"));
    for lib in BUNDLED_LIBS {
        install(system_lib(lib)?, app_dir.join("usr/lib").join(lib));
    }
    for dest in [format!("{APP_ID}.desktop"), format!("usr/share/applications/{APP_ID}.desktop")] {
        install(format!("{PACKAGE_DIR}/lockbook-desktop.desktop"), app_dir.join(dest));
    }
    for dest in
        [format!("{APP_ID}.png"), format!("usr/share/icons/hicolor/256x256/apps/{APP_ID}.png")]
    {
        install(format!("{PACKAGE_DIR}/{APP_ID}.png"), app_dir.join(dest));
    }
    install(
        format!("utils/dev/flatpak-package/{APP_ID}.metainfo.xml"),
        app_dir.join(format!("usr/share/metainfo/{APP_ID}.appdata.xml")),
    );

    let appimagetool =
        fetch(&format!("{APPIMAGETOOL}/appimagetool-{ARCH}.AppImage"), appimagetool_sha)?;
    let runtime = fetch(&format!("{RUNTIME}/runtime-{ARCH}"), runtime_sha)?;
    Command::new("chmod")
        .arg("+x")
        .arg(&appimagetool)
        .assert_success()?;

    let appimage = appimage_name();
    Command::new(&appimagetool)
        .arg("--appimage-extract-and-run")
        .arg("--runtime-file")
        .arg(&runtime)
        .args([
            "--updateinformation",
            &format!("gh-releases-zsync|lockbook|lockbook|latest|{appimage}.zsync"),
            "AppDir",
            &appimage,
        ])
        .env("ARCH", ARCH)
        .env("VERSION", lb_version())
        .current_dir(out_dir)
        .assert_success()
}

pub fn upload() -> CliResult<()> {
    let gh = Github::env();
    let client = ReleaseClient::new(gh.0).unwrap();
    let release = client
        .get_release_by_tag_name(&lb_repo(), &lb_version())
        .unwrap();

    let appimage = appimage_name();
    for asset in [format!("{appimage}.zsync"), appimage] {
        let file = File::open(Path::new(OUT_DIR).join(&asset)).unwrap();
        client
            .upload_release_asset(
                &lb_repo(),
                release.id,
                &asset,
                "application/octet-stream",
                file,
                None,
            )
            .unwrap();
    }
    Ok(())
}

fn appimage_name() -> String {
    format!("lockbook-linux-{ARCH}.AppImage")
}

fn install(from: impl AsRef<Path>, to: impl AsRef<Path>) {
    fs::create_dir_all(to.as_ref().parent().unwrap()).unwrap();
    fs::copy(from, to).unwrap();
}

fn system_lib(soname: &str) -> CliResult<PathBuf> {
    let output = Command::new("cc")
        .arg(format!("-print-file-name={soname}"))
        .success_output()?;
    let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    if path.is_absolute() { Ok(path) } else { Err(error(format!("{soname} is not installed"))) }
}

fn fetch(url: &str, sha256: &str) -> CliResult<PathBuf> {
    let out_dir = fs::canonicalize(OUT_DIR).unwrap();
    let path = out_dir.join(url.rsplit('/').next().unwrap());
    let verified = |path: &Path| path.exists() && sha_file(path.to_str().unwrap()) == sha256;

    if !verified(&path) {
        Command::new("curl")
            .args(["-fL", url, "-o"])
            .arg(&path)
            .assert_success()?;
    }
    if !verified(&path) {
        return Err(error(format!("{url} does not match its pinned sha256")));
    }
    Ok(path)
}

fn error(msg: String) -> CliError {
    CliError { msg, status: 1 }
}
