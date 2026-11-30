use crate::releaser::secrets::Github;
use crate::releaser::utils::{commit_hash, lb_repo, lb_version, sha_file};
use crate::utils::CommandRunner;
use cli_rs::cli_error::{CliError, CliResult};
use gh_release::ReleaseClient;
use gh_release::release::CreateReleaseInfo;
use std::env;
use std::env::consts::ARCH;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

const APPIMAGE_ID: &str = "net.lockbook.Lockbook";
const APPIMAGE_PACKAGE: &str = "utils/dev/appimage-package";
const APPIMAGE_OUT: &str = "target/appimage";
const APPIMAGE_CONTINUOUS: &str = "continuous";
const APPIMAGETOOL: &str = "https://github.com/AppImage/appimagetool/releases/download/1.9.1";
const APPIMAGE_RUNTIME: &str =
    "https://github.com/AppImage/type2-runtime/releases/download/20251108";
const APPIMAGE_LIBS: [&str; 8] = [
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
    update_aur()?;
    update_snap()?;
    upload_gh()?;
    upload_appimage_gh()?;
    update_flatpak()?;
    Ok(())
}

pub fn update_snap() -> CliResult<()> {
    let version = lb_version();
    let snap_name = format!("lockbook-desktop_{version}_amd64.snap");

    let new_content = format!(
        r#"
name: lockbook-desktop
base: core26
version: '{version}'
title: Lockbook
summary: Write, sketch, and share privately
description: |
  Lockbook is an open-source notebook for **Markdown** notes and drawings, encrypted on your device and shared only by invitation.

  Notes are `.md` files and drawings are `.svg` files, kept in ordinary folders. Open them in any other app and you'll find nothing missing.

  **What's inside**

  * **Markdown editor:** Type punctuation and watch plain text turn into headings, lists, tables, and `code`. The toolbar knows every style so you don't have to.
  * **Drawing:** Sketch, handwrite, and diagram on an infinite canvas with pen, highlighter, and shapes. Drawings are SVG and look sharp at any size, in any app.
  * **Links and backlinks:** Mention one note in another and see which notes mention it back. Start typing a title and pick the note. Links stay intact when notes are renamed or moved.
  * **Search:** Find a note by its name or by what's in it. Search runs on your device: quickly, privately, and offline.
  * **Images, PDFs, and everything else:** One app for everything worth keeping. Photos and PDFs open in the app. Everything else is still private and synced to every device.
  * **Sharing:** Share any note or folder with read or write access. Work in the same note at the same time. Shared files are private to the people you invite and count only toward the owner's storage.
  * **Offline:** Your notes are always on your device. Read, write, draw, and organize wherever you are, without worrying about whether you're connected.
  * **Sync:** Edits to your notes are never dropped, duplicated, or clobbered. You'd think that would go without saying, but it doesn't. Sync is unreasonably hard, so we took it seriously and built it first.
  * **Every device:** Linux, Windows, Mac, iPhone, iPad, and Android, each built for its platform so Lockbook opens fast and works like the other apps on your device.
  * **Command line:** Search your notes with `fzf`, edit them with `vim`, and schedule backups with `cron`. The Lockbook CLI fits right into your favorite chain of piped-together Unix commands: https://snapcraft.io/lockbook

  **Private by design**

  Your notes are encrypted on your device, so no one else can read them, not even us. Sign up with just a username and Lockbook generates your account key. Keep it secret and don't lose it: anyone with the key can read your notes, and anyone without it can't. We never ask for an email, a phone number, or a name.

  **Open source**

  You don't have to trust us. Lockbook's code is public and has been since 2020. Check our work or trust the people who have: https://github.com/lockbook/lockbook

  **Free to start**

  The free tier includes every feature and holds years of plain notes. For room to add images and PDFs, upgrade to premium for $2.99 a month.

  We built Lockbook for everyday use because we use Lockbook every day. In our Discord community you can ask us anything or just see what people are saying: https://discord.gg/lockbook
website: https://lockbook.net
contact: https://discord.gg/lockbook
issues: https://github.com/lockbook/lockbook/issues
source-code: https://github.com/lockbook/lockbook
license: Unlicense
grade: stable
confinement: strict

parts:
  lockbook-desktop:
    plugin: rust
    rust-channel: stable
    source: https://github.com/lockbook/lockbook.git
    source-tag: {version}
    build-environment:
      - LD_LIBRARY_PATH: ""
    build-packages:
      - git
      - libssl-dev
      - pkg-config
      - cmake
      - libfontconfig1-dev
      - libfontconfig
      - libxkbcommon-x11-dev
    stage-packages:
      - libxkbcommon-x11-0
      - libfontconfig1
    rust-path: ["clients/linux"]

apps:
  lockbook-desktop:
    command: bin/lockbook-linux
    extensions: [gnome]
    plugs:
      - network
      - home
    "#
    );

    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open("utils/dev/snap-packages/lockbook-desktop/snap/snapcraft.yaml")
        .unwrap();
    file.write_all(new_content.as_bytes()).unwrap();

    Command::new("sudo")
        .args(["snapcraft", "pack", "--destructive-mode"])
        .current_dir("utils/dev/snap-packages/lockbook-desktop/")
        .assert_success()?;
    Command::new("snapcraft")
        .args(["upload", "--release=stable", &snap_name])
        .current_dir("utils/dev/snap-packages/lockbook-desktop/")
        .assert_success()?;
    Ok(())
}

pub fn build_x86() -> CliResult<()> {
    Command::new("cargo")
        .args(["build", "-p", "lockbook-linux", "--release", "--target=x86_64-unknown-linux-gnu"])
        .assert_success()
}

pub fn upload_deb_gh() -> CliResult<()> {
    let lb_version = &lb_version();
    let gh = Github::env();

    let deb_scripts_location =
        "utils/lbdev/src/releaser/debian-build-scripts/ppa-lockbook-desktop/";
    Command::new("dch")
        .args([
            "--newversion",
            lb_version,
            "see changelog at https://github.com/lockbook/lockbook/releases/latest",
        ])
        .current_dir(deb_scripts_location)
        .env("DEBEMAIL", "Parth<parth@mehrotra.me>")
        .assert_success()?;

    let new_control = format!(
        r#"
Source: lockbook-desktop
Section: utils
Priority: extra
Maintainer: Parth Mehrotra <parth@mehrotra.me>
Standards-Version: {lb_version}
Build-Depends: debhelper (>=10), git, ca-certificates, libxkbcommon

Package: lockbook-desktop
Architecture: any
Depends: ${{shlibs:Depends}}, ${{misc:Depends}}
Description: The private, polished note-taking platform.
"#
    );

    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open("utils/lbdev/src/releaser/debian-build-scripts/ppa-lockbook/debian/control")
        .unwrap();
    file.write_all(new_control.as_bytes()).unwrap();

    Command::new("debuild")
        .current_dir(deb_scripts_location)
        .assert_success()?;

    let client = ReleaseClient::new(gh.0).unwrap();
    let release = client
        .get_release_by_tag_name(&lb_repo(), lb_version)
        .unwrap();

    let deb_file = format!("lockbook_{lb_version}_amd64.deb");

    let output =
        File::open(format!("utils/lbdev/src/releaser/debian-build-scripts/{deb_file}")).unwrap();

    client
        .upload_release_asset(
            &lb_repo(),
            release.id,
            &deb_file,
            "application/octet-stream",
            output,
            None,
        )
        .unwrap();
    Ok(())
}
pub fn upload_gh() -> CliResult<()> {
    build_x86()?;
    let gh = Github::env();
    let client = ReleaseClient::new(gh.0).unwrap();
    let release = client
        .get_release_by_tag_name(&lb_repo(), &lb_version())
        .unwrap();
    let file = File::open("target/x86_64-unknown-linux-gnu/release/lockbook-linux").unwrap();
    client
        .upload_release_asset(
            &lb_repo(),
            release.id,
            "lockbook-linux",
            "application/octet-stream",
            file,
            None,
        )
        .unwrap();
    Ok(())
}

pub fn build_appimage() -> CliResult<()> {
    let updates = format!("gh-releases-zsync|lockbook|lockbook|latest|{}.zsync", appimage_name());
    package_appimage(&lb_version(), &updates)
}

pub fn upload_appimage_gh() -> CliResult<()> {
    build_appimage()?;

    let client = ReleaseClient::new(Github::env().0).unwrap();
    let release = client
        .get_release_by_tag_name(&lb_repo(), &lb_version())
        .unwrap();
    upload_appimage(&client, release.id);
    Ok(())
}

pub fn upload_appimage_continuous_gh() -> CliResult<()> {
    let commit = commit_hash();
    let version = format!("{}-{}", lb_version(), commit.get(..7).unwrap_or(&commit));
    let updates = format!(
        "zsync|https://github.com/lockbook/lockbook/releases/download/{APPIMAGE_CONTINUOUS}/{}.zsync",
        appimage_name()
    );
    package_appimage(&version, &updates)?;

    Command::new("git")
        .args(["push", "--force", "origin", &format!("HEAD:refs/tags/{APPIMAGE_CONTINUOUS}")])
        .assert_success()?;

    let client = ReleaseClient::new(Github::env().0).unwrap();
    if client
        .get_release_by_tag_name(&lb_repo(), APPIMAGE_CONTINUOUS)
        .is_err()
    {
        let release_info = CreateReleaseInfo {
            tag_name: APPIMAGE_CONTINUOUS.to_string(),
            target_commitish: None,
            name: Some("Continuous build".to_string()),
            body: Some("Built from the latest commit on master.".to_string()),
            draft: None,
            prerelease: Some(true),
            discussion_category_name: None,
            generate_release_notes: None,
            make_latest: Some("false".to_string()),
        };
        client.create_a_release(&lb_repo(), &release_info).unwrap();
    }
    let release = client
        .get_release_by_tag_name(&lb_repo(), APPIMAGE_CONTINUOUS)
        .unwrap();
    upload_appimage(&client, release.id);
    Ok(())
}

fn package_appimage(version: &str, updates: &str) -> CliResult<()> {
    let (appimagetool_sha, runtime_sha) = match ARCH {
        "x86_64" => (
            "ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0",
            "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d",
        ),
        "aarch64" => (
            "f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158",
            "00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444",
        ),
        _ => return Err(appimage_error(format!("no AppImage tooling is pinned for {ARCH}"))),
    };

    let target = format!("{ARCH}-unknown-linux-gnu");
    Command::new("cargo")
        .args(["rustc", "-p", "lockbook-linux", "--release", "--target", &target])
        .args(["--", "-C", "link-arg=-Wl,--disable-new-dtags,-rpath,$ORIGIN/../lib"])
        .assert_success()?;

    let out_dir = Path::new(APPIMAGE_OUT);
    let app_dir = out_dir.join("AppDir");
    if app_dir.exists() {
        fs::remove_dir_all(&app_dir).unwrap();
    }

    let id = APPIMAGE_ID;
    appimage_install(
        format!("target/{target}/release/lockbook-linux"),
        app_dir.join("usr/bin/lockbook-desktop"),
    );
    appimage_install(format!("{APPIMAGE_PACKAGE}/AppRun"), app_dir.join("AppRun"));
    for lib in APPIMAGE_LIBS {
        appimage_install(appimage_system_lib(lib)?, app_dir.join("usr/lib").join(lib));
    }
    for dest in [format!("{id}.desktop"), format!("usr/share/applications/{id}.desktop")] {
        appimage_install(
            format!("{APPIMAGE_PACKAGE}/lockbook-desktop.desktop"),
            app_dir.join(dest),
        );
    }
    for dest in [format!("{id}.png"), format!("usr/share/icons/hicolor/256x256/apps/{id}.png")] {
        appimage_install(format!("{APPIMAGE_PACKAGE}/{id}.png"), app_dir.join(dest));
    }
    appimage_install(
        format!("utils/dev/flatpak-package/{id}.metainfo.xml"),
        app_dir.join(format!("usr/share/metainfo/{id}.appdata.xml")),
    );

    let appimagetool =
        appimage_fetch(&format!("{APPIMAGETOOL}/appimagetool-{ARCH}.AppImage"), appimagetool_sha)?;
    let runtime = appimage_fetch(&format!("{APPIMAGE_RUNTIME}/runtime-{ARCH}"), runtime_sha)?;
    Command::new("chmod")
        .arg("+x")
        .arg(&appimagetool)
        .assert_success()?;

    Command::new(&appimagetool)
        .arg("--appimage-extract-and-run")
        .arg("--runtime-file")
        .arg(&runtime)
        .args(["--updateinformation", updates, "AppDir", &appimage_name()])
        .env("ARCH", ARCH)
        .env("VERSION", version)
        .current_dir(out_dir)
        .assert_success()
}

fn upload_appimage(client: &ReleaseClient, release_id: u64) {
    let appimage = appimage_name();
    let assets = [appimage.clone(), format!("{appimage}.zsync")];

    let uploaded = client
        .list_release_assets(&lb_repo(), release_id, Some(100), None)
        .unwrap();
    for asset in uploaded.iter().filter(|asset| assets.contains(&asset.name)) {
        client.delete_release_asset(&lb_repo(), asset.id).unwrap();
    }

    for asset in assets {
        let file = File::open(Path::new(APPIMAGE_OUT).join(&asset)).unwrap();
        client
            .upload_release_asset(
                &lb_repo(),
                release_id,
                &asset,
                "application/octet-stream",
                file,
                None,
            )
            .unwrap();
    }
}

fn appimage_name() -> String {
    format!("lockbook-linux-{ARCH}.AppImage")
}

fn appimage_install(from: impl AsRef<Path>, to: impl AsRef<Path>) {
    fs::create_dir_all(to.as_ref().parent().unwrap()).unwrap();
    fs::copy(from, to).unwrap();
}

fn appimage_system_lib(soname: &str) -> CliResult<PathBuf> {
    let output = Command::new("cc")
        .arg(format!("-print-file-name={soname}"))
        .success_output()?;
    let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(appimage_error(format!("{soname} is not installed")))
    }
}

fn appimage_fetch(url: &str, sha256: &str) -> CliResult<PathBuf> {
    let out_dir = fs::canonicalize(APPIMAGE_OUT).unwrap();
    let path = out_dir.join(url.rsplit('/').next().unwrap());
    let verified = |path: &Path| path.exists() && sha_file(path.to_str().unwrap()) == sha256;

    if !verified(&path) {
        Command::new("curl")
            .args(["-fL", url, "-o"])
            .arg(&path)
            .assert_success()?;
    }
    if !verified(&path) {
        return Err(appimage_error(format!("{url} does not match its pinned sha256")));
    }
    Ok(path)
}

fn appimage_error(msg: String) -> CliError {
    CliError { msg, status: 1 }
}

pub fn update_aur() -> CliResult<()> {
    let temp_dir = env::temp_dir().join("aur-lockbook-desktop");

    if temp_dir.exists() {
        fs::remove_dir_all(&temp_dir).unwrap();
    }

    clone_aur_repo(&temp_dir)?;
    overwrite_lockbook_pkg(&temp_dir);
    push_aur(&temp_dir)?;

    fs::remove_dir_all(&temp_dir).unwrap();
    Ok(())
}

fn clone_aur_repo(temp_dir: &Path) -> CliResult<()> {
    Command::new("git")
        .args([
            "clone",
            "ssh://aur@aur.archlinux.org/lockbook-desktop.git",
            temp_dir.to_str().unwrap(),
        ])
        .assert_success()
}

fn overwrite_lockbook_pkg(temp_dir: &Path) {
    let version = lb_version();

    let new_makepkg_content = format!(
        r#"
pkgname='lockbook-desktop'
_pkgname="lockbook-desktop"
pkgver={version}
pkgrel=1
arch=('x86_64' 'i686')
url="https://github.com/lockbook/lockbook"
pkgdesc="The private, polished note-taking platform."
license=('BSD-3-Clause')
makedepends=('cargo' 'git' 'cmake' 'base-devel' 'gtk3')
depends=()
provides=('lockbook-desktop')
conflicts=('lockbook-desktop')
source=("git+https://github.com/lockbook/lockbook.git#tag=$pkgver")
sha256sums=('SKIP')
groups=('lockbook')
options=(!lto)

pkgver() {{
  echo "{version}"
}}

build() {{
  echo $_pkgname
  cd $srcdir/lockbook/clients/linux
  cargo build --release --locked
}}

package() {{
  install -D -m755 "$srcdir/lockbook/target/release/lockbook-linux" "$pkgdir/usr/bin/lockbook-desktop"
  install -D -m644 "$srcdir/lockbook/docs/graphics/logo.svg" "$pkgdir/usr/share/pixmaps/logo.svg"
  install -D -m644 "$srcdir/lockbook/utils/dev/aur-package/lockbook-desktop.desktop" "$pkgdir/usr/share/applications/lockbook-desktop.desktop"
}}
"#
    );

    let new_src_info_content = format!(
        r#"
pkgbase = lockbook-desktop
	pkgdesc = The private, polished note-taking platform.
	pkgver = {version}
	pkgrel = 1
	url = https://github.com/lockbook/lockbook
	arch = any
	groups = lockbook
	license = BSD-3-Clause
	makedepends = cargo
	makedepends = git
	makedepends = cmake
	makedepends = base-devel
	provides = lockbook-desktop
	conflicts = lockbook-desktop
	source = git+https://github.com/lockbook/lockbook.git#tag=v{version}
	sha256sums = SKIP

pkgname = lockbook-desktop
        "#
    );

    let pkgbuild_path = temp_dir.join("PKGBUILD");
    let mut file = File::create(pkgbuild_path).unwrap();
    file.write_all(new_makepkg_content.as_bytes()).unwrap();

    let srcinfo_path = temp_dir.join(".SRCINFO");
    let mut file = File::create(srcinfo_path).unwrap();
    file.write_all(new_src_info_content.as_bytes()).unwrap();
}

fn push_aur(temp_dir: &Path) -> CliResult<()> {
    Command::new("git")
        .args(["add", "-A"])
        .current_dir(temp_dir)
        .assert_success()?;
    Command::new("git")
        .args(["commit", "-m", "releaser update"])
        .current_dir(temp_dir)
        .assert_success()?;
    Command::new("git")
        .args(["push", "origin", "master"])
        .current_dir(temp_dir)
        .assert_success()
}

pub fn overwrite_flatpak_manifest(
    url: &str, sha256: &str, manifest_location: &str,
) -> CliResult<()> {
    let manifest = format!(
        r#"{{
    "app-id": "net.lockbook.Lockbook",
    "runtime": "org.freedesktop.Platform",
    "runtime-version": "26.08",
    "sdk": "org.freedesktop.Sdk",
    "sdk-extensions": [
        "org.freedesktop.Sdk.Extension.rust-stable"
    ],
    "build-options": {{
        "append-path": "/usr/lib/sdk/rust-stable/bin"
    }},
    "command": "lockbook-desktop",
    "finish-args": [
       "--socket=x11",
       "--device=dri",
       "--share=network",
       "--share=ipc",
       "--persist=.lockbook"
    ],
    "modules": [
        {{
            "name": "lockbook",
            "buildsystem": "simple",
            "build-options": {{
                "env": {{
                    "CARGO_HOME": "/run/build/lockbook/cargo"
                }}
            }},
            "build-commands": [
                "cargo build --release --offline -p lockbook-linux",
                "install -Dm755 target/release/lockbook-linux /app/bin/lockbook-desktop",
                "install -Dm644 docs/graphics/store-tile.svg /app/share/icons/hicolor/scalable/apps/net.lockbook.Lockbook.svg",
                "install -Dm644 utils/dev/flatpak-package/lockbook-desktop.desktop /app/share/applications/net.lockbook.Lockbook.desktop",
                "install -Dm644 utils/dev/flatpak-package/net.lockbook.Lockbook.metainfo.xml /app/share/metainfo/net.lockbook.Lockbook.metainfo.xml",
                "install -Dm0644 UNLICENSE -t /app/share/licenses/net.lockbook.Lockbook/"
            ],
            "sources": [
                {{
                    "type": "archive",
                    "url": "{url}",
                    "sha256": "{sha256}"
                }},
                "cargo-sources.json"
            ]
        }}
    ]
}}"#
    );

    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(manifest_location)
        .unwrap();
    file.write_all(manifest.as_bytes()).unwrap();
    Ok(())
}

pub fn update_flatpak() -> CliResult<()> {
    let version = lb_version();
    let flatpak_builder_tools_directory = "/tmp/flatpak_builder_tools_directory".to_string();
    let released_lb_tarball_url =
        format!("https://github.com/lockbook/lockbook/archive/refs/tags/{version}.tar.gz");
    let released_lb_tarball_dl_location = format!("/tmp/released_lb_tarball-{version}.tar.gz");
    let flatpak_repo_directory = "/tmp/lb_flatpak_repo".to_string();

    if Path::new(&flatpak_builder_tools_directory).exists() {
        fs::remove_dir_all(&flatpak_builder_tools_directory).unwrap();
    }
    if Path::new(&flatpak_repo_directory).exists() {
        fs::remove_dir_all(&flatpak_repo_directory).unwrap();
    }

    Command::new("git")
        .args([
            "clone",
            "--depth=1",
            "https://github.com/flatpak/flatpak-builder-tools.git",
            &flatpak_builder_tools_directory,
        ])
        .assert_success()?;

    Command::new("git")
        .args([
            "clone",
            "--depth=1",
            &format!("https://parth:{}@github.com/flathub/net.lockbook.Lockbook", Github::env().0),
            &flatpak_repo_directory,
        ])
        .assert_success()?;

    Command::new("curl")
        .args(["-fL", &released_lb_tarball_url, "-o", &released_lb_tarball_dl_location])
        .assert_success()?;

    let sha256_output = Command::new("sh")
        .args(["-c", &format!("sha256sum {released_lb_tarball_dl_location} | awk '{{print $1}}'")])
        .output()
        .unwrap();
    let sha256 = String::from_utf8(sha256_output.stdout)
        .unwrap()
        .trim()
        .to_string();

    overwrite_flatpak_manifest(
        &released_lb_tarball_url,
        &sha256,
        &format!("{flatpak_repo_directory}/net.lockbook.Lockbook.json"),
    )?;

    let lock_file_location = Path::new("Cargo.lock")
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .to_string();

    Command::new("python3")
        .args([
            "flatpak-cargo-generator.py",
            &lock_file_location,
            "-o",
            &format!("{flatpak_repo_directory}/cargo-sources.json"),
        ])
        .current_dir(format!("{flatpak_builder_tools_directory}/cargo"))
        .assert_success()?;

    push_flatpak(&version, &flatpak_repo_directory)?;

    Ok(())
}

pub fn push_flatpak(version: &str, flatpak_repo: &str) -> CliResult<()> {
    Command::new("git")
        .args(["checkout", "-b", version])
        .current_dir(flatpak_repo)
        .assert_success()?;
    Command::new("git")
        .args(["add", "-A"])
        .current_dir(flatpak_repo)
        .assert_success()?;
    Command::new("git")
        .args(["commit", "-m", &format!("release {}", version)])
        .current_dir(flatpak_repo)
        .assert_success()?;
    Command::new("git")
        .args(["push", "origin", version])
        .current_dir(flatpak_repo)
        .assert_success()?;
    Command::new("gh")
        .args([
            "pr",
            "create",
            "--title",
            &format!("update to {}", version),
            "--body",
            "",
            "--base",
            "master",
            "--head",
            version,
            "--repo",
            "flathub/net.lockbook.Lockbook",
        ])
        .current_dir(flatpak_repo)
        .assert_success()?;
    Ok(())
}
