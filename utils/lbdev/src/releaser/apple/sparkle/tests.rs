use super::*;

#[test]
fn update_settings_track_the_latest_signed_feed() {
    let settings = update_settings("test");
    verify_settings(&settings, "test").unwrap();
    assert!(verify_settings(&settings, "wrong").is_err());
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
    use std::{fs, path::Path, process::Command};

    const NOTES: &str = "Checks < and > & text including ]]>";
    const DOWNLOAD: &str = "https://github.com/lockbook/lockbook/releases/download";
    const NS: &str = "http://www.andymatuschak.org/xml-namespaces/sparkle";

    fn keypair() -> (String, String) {
        use ring::rand::{SecureRandom, SystemRandom};
        use ring::signature::{Ed25519KeyPair, KeyPair};

        let mut seed = [0; 32];
        SystemRandom::new().fill(&mut seed).unwrap();
        let pair = Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
        (BASE64_STANDARD.encode(seed), BASE64_STANDARD.encode(pair.public_key()))
    }

    fn fixture(root: &Path, public: &str, automatic: bool) -> CliResult<()> {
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
            ("CFBundleShortVersionString", "26.12.1"),
            ("LSMinimumSystemVersion", "26.0"),
        ] {
            info.insert(key.into(), value.into());
        }
        info.insert("CFBundleVersion".into(), "20261201.121212".into());
        info.insert("SUAllowsAutomaticUpdates".into(), automatic.into());
        plist::Value::Dictionary(info).to_file_xml(contents.join("Info.plist"))?;
        Command::new("codesign")
            .args(["-fs", "-"])
            .arg(&app)
            .assert_success()?;
        packaging::create_image(&app, &root.join(DMG))
    }

    fn flip_last_byte(path: &Path) -> CliResult<()> {
        let mut bytes = fs::read(path)?;
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(path, bytes)?;
        Ok(())
    }

    #[test]
    #[ignore = "requires the pinned Sparkle tools"]
    fn signed_feed_contains_only_the_current_dmg() -> CliResult<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let (key, public) = keypair();
        let feed = root.join(APPCAST);
        let dmg = root.join(DMG);
        fs::write(root.join("notes.txt"), NOTES)?;
        fs::write(&feed, "stale feed")?;
        fixture(root, &public, true)?;
        appcast::generate(root, "26.12.1", &key)?;
        let xml = fs::read_to_string(&feed)?;
        let doc = roxmltree::Document::parse(&xml)?;
        let mut items = doc.descendants().filter(|n| n.has_tag_name("item"));
        let item = items.next().unwrap();
        assert!(items.next().is_none());
        assert!(!item.children().any(|n| n.has_tag_name((NS, "deltas"))));
        let description = item
            .children()
            .find(|n| n.has_tag_name("description"))
            .unwrap();
        assert_eq!(description.text(), Some(NOTES));
        let full = item
            .children()
            .find(|n| n.has_tag_name("enclosure"))
            .unwrap();
        assert_eq!(
            full.attribute("url").unwrap(),
            format!("{DOWNLOAD}/26.12.1/lockbook-macos.dmg")
        );

        fs::write(&feed, xml.replace("Checks", "Broken"))?;
        assert!(appcast::verify_feed(&feed, &key).is_err());
        flip_last_byte(&dmg)?;
        assert!(appcast::verify_archive(&dmg, full, &key).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires the pinned Sparkle tools"]
    fn refuses_disabled_updates_wrong_tag_or_key() -> CliResult<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let (key, public) = keypair();
        fs::write(root.join("notes.txt"), NOTES)?;
        fixture(root, &public, false)?;
        assert!(appcast::generate(root, "26.12.1", &key).is_err());
        fs::remove_file(root.join(DMG))?;
        fixture(root, &public, true)?;
        assert!(appcast::generate(root, "26.12.2", &key).is_err());
        assert!(appcast::generate(root, "26.12.1", &keypair().0).is_err());
        assert!(!root.join(APPCAST).exists());
        Ok(())
    }
}
