use super::*;

#[test]
fn update_settings_track_the_latest_signed_feed() {
    let settings = update_settings("test");
    assert_eq!(FEED, "https://github.com/lockbook/lockbook/releases/latest/download/appcast.xml");
    assert_eq!(settings["SUFeedURL"].as_string(), Some(FEED));
    for flag in [
        "SUEnableAutomaticChecks",
        "SUAutomaticallyUpdate",
        "SUVerifyUpdateBeforeExtraction",
        "SURequireSignedFeed",
        "SURequireFeedBundleIdentifier",
    ] {
        assert_eq!(settings[flag].as_boolean(), Some(true), "{flag}");
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use crate::utils::CommandRunner;
    use base64::prelude::{BASE64_STANDARD, Engine};
    use ring::rand::{SecureRandom, SystemRandom};
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use sha2::{Digest, Sha256};
    use std::{fs, path::Path, process::Command};

    const NOTES: &str = "Checks < and > & text including ]]>";
    const PREVIOUS: &str = "previous-20261201.121212.zip";
    const DOWNLOAD: &str = "https://github.com/lockbook/lockbook/releases/download";
    const NS: &str = "http://www.andymatuschak.org/xml-namespaces/sparkle";

    fn keypair() -> (String, String) {
        let mut seed = [0; 32];
        SystemRandom::new().fill(&mut seed).unwrap();
        let pair = Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
        (BASE64_STANDARD.encode(seed), BASE64_STANDARD.encode(pair.public_key()))
    }

    fn fixture(root: &Path, public: &str, tag: &str, day: u8, automatic: bool) -> CliResult<()> {
        let tmp = tempfile::tempdir_in(root)?;
        let app = tmp.path().join("Lockbook.app");
        let contents = app.join("Contents");
        fs::create_dir_all(contents.join("MacOS"))?;
        fs::copy("/usr/bin/true", contents.join("MacOS/Lockbook"))?;
        Command::new("ditto")
            .arg(sdk().join("Sparkle.framework"))
            .arg(contents.join("Frameworks/Sparkle.framework"))
            .assert_success()?;
        let mut info = update_settings(public);
        for (key, value) in [
            ("CFBundleIdentifier", "app.lockbook"),
            ("CFBundleExecutable", "Lockbook"),
            ("CFBundlePackageType", "APPL"),
            ("CFBundleShortVersionString", tag),
            ("LSMinimumSystemVersion", "26.0"),
        ] {
            info.insert(key.into(), value.into());
        }
        info.insert("CFBundleVersion".into(), format!("202612{day:02}.121212").into());
        info.insert("SUAllowsAutomaticUpdates".into(), automatic.into());
        plist::Value::Dictionary(info).to_file_xml(contents.join("Info.plist"))?;
        Command::new("codesign")
            .args(["-fs", "-"])
            .arg(&app)
            .assert_success()?;
        Command::new("ditto")
            .args(["-ck", "--keepParent"])
            .arg(app)
            .arg(root.join(ARCHIVE))
            .assert_success()
    }

    fn flip_last_byte(path: &Path) -> CliResult<()> {
        let mut bytes = fs::read(path)?;
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(path, bytes)?;
        Ok(())
    }

    #[test]
    #[ignore = "requires the pinned Sparkle tools"]
    fn signed_updates_preserve_history_and_reconstruct_the_new_app() -> CliResult<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let (key, public) = keypair();
        let feed = root.join("appcast.xml");
        let digest = root.join("previous.sha256");
        let previous = root.join(PREVIOUS);
        fs::write(root.join("notes.txt"), NOTES)?;
        fixture(root, &public, "26.12.1", 1, true)?;
        generate(root, "26.12.1", Mode::Bootstrap, &key)?;
        assert_eq!(fs::read_to_string(&digest)?.trim(), "0");
        fs::hard_link(root.join(ARCHIVE), &previous)?;
        assert!(generate(root, "26.12.1", Mode::Local, &key).is_err());
        fs::remove_file(root.join(ARCHIVE))?;
        fixture(root, &public, "26.12.2", 2, true)?;

        let first = fs::read_to_string(&feed)?;
        assert!(first.contains("Checks"));
        fs::write(&feed, first.replace("Checks", "Broken"))?;
        assert!(generate(root, "26.12.2", Mode::Local, &key).is_err());
        fs::write(&feed, &first)?;
        flip_last_byte(&previous)?;
        assert!(generate(root, "26.12.2", Mode::Local, &key).is_err());
        assert_eq!(fs::read_to_string(&feed)?, first);
        flip_last_byte(&previous)?;

        generate(root, "26.12.2", Mode::Local, &key)?;
        assert_eq!(
            fs::read_to_string(digest)?.trim(),
            hex::encode(Sha256::digest(first.as_bytes()))
        );
        let xml = fs::read_to_string(feed)?;
        let doc = roxmltree::Document::parse(&xml)?;
        let mut items = doc.descendants().filter(|n| n.has_tag_name("item"));
        let latest = items.next().unwrap();
        let old = items.next().unwrap();
        assert!(items.next().is_none());
        let description = latest
            .children()
            .find(|n| n.has_tag_name("description"))
            .unwrap();
        assert_eq!(description.text(), Some(NOTES));
        for (item, tag) in [(latest, "26.12.2"), (old, "26.12.1")] {
            let enclosure = item
                .children()
                .find(|n| n.has_tag_name("enclosure"))
                .unwrap();
            assert_eq!(enclosure.attribute("url").unwrap(), format!("{DOWNLOAD}/{tag}/{ARCHIVE}"));
        }
        let deltas = latest
            .children()
            .find(|n| n.has_tag_name((NS, "deltas")))
            .unwrap();
        let delta = deltas
            .children()
            .find(|n| n.has_tag_name("enclosure"))
            .unwrap();
        assert_eq!(delta.attribute((NS, "deltaFrom")), Some("20261201.121212"));
        let url = delta.attribute("url").unwrap();
        let filename = url.rsplit('/').next().unwrap();
        assert!(filename.ends_with(".delta"));
        assert_eq!(url, format!("{DOWNLOAD}/26.12.2/{filename}"));
        let patch = root.join(filename);
        verify_archive(&patch, delta, &key)?;
        flip_last_byte(&patch)?;
        assert!(verify_archive(&patch, delta, &key).is_err());
        flip_last_byte(&patch)?;

        for (archive, folder) in [(PREVIOUS, "before"), (ARCHIVE, "after")] {
            Command::new("ditto")
                .current_dir(root)
                .args(["-xk", archive, folder])
                .assert_success()?;
        }
        Command::new(sdk().join("bin/BinaryDelta"))
            .current_dir(root)
            .args(["apply", "before/Lockbook.app", "applied.app", filename])
            .assert_success()?;
        Command::new("codesign")
            .current_dir(root)
            .args(["--verify", "--deep", "--strict", "applied.app"])
            .assert_success()?;
        Command::new("git")
            .current_dir(root)
            .args(["diff", "--no-index", "--quiet", "applied.app", "after/Lockbook.app"])
            .assert_success()
    }

    #[test]
    #[ignore = "requires the pinned Sparkle tools"]
    fn refuses_disabled_updates_wrong_tag_or_key_and_older_release() -> CliResult<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let (key, public) = keypair();
        fs::write(root.join("notes.txt"), NOTES)?;
        fixture(root, &public, "26.12.1", 1, false)?;
        assert!(generate(root, "26.12.1", Mode::Bootstrap, &key).is_err());
        fs::remove_file(root.join(ARCHIVE))?;
        fixture(root, &public, "26.12.1", 1, true)?;
        assert!(generate(root, "26.12.2", Mode::Bootstrap, &key).is_err());
        assert!(generate(root, "26.12.1", Mode::Bootstrap, &keypair().0).is_err());
        assert!(!root.join("appcast.xml").exists());

        generate(root, "26.12.1", Mode::Bootstrap, &key)?;
        fs::rename(root.join(ARCHIVE), root.join(PREVIOUS))?;
        fixture(root, &public, "26.11.30", 2, true)?;
        assert!(generate(root, "26.11.30", Mode::Local, &key).is_err());
        Ok(())
    }
}
