use super::{APPCAST, DMG, archive_version, sparkle};
use cli_rs::cli_error::CliResult;
use roxmltree::{Document, Node};
use std::fs;
use std::path::Path;

const NS: &str = "http://www.andymatuschak.org/xml-namespaces/sparkle";
const RELEASES: &str = "https://github.com/lockbook/lockbook/releases/download";

fn field<'a>(parent: Node<'a, '_>, name: &str) -> Option<&'a str> {
    parent
        .children()
        .find(|n| n.has_tag_name((NS, name)))?
        .text()
}

pub(super) fn verify_feed(path: &Path, key: &str) -> CliResult<()> {
    sparkle("sign_update", key, &["--verify".as_ref(), path.as_os_str()])
}

pub(super) fn verify_archive(path: &Path, enclosure: Node<'_, '_>, key: &str) -> CliResult<()> {
    // generate_appcast can exit successfully without a signature for mismatched keys.
    let signature = enclosure
        .attribute((NS, "edSignature"))
        .ok_or("Missing signature")?;
    if enclosure.attribute("length") != Some(fs::metadata(path)?.len().to_string().as_str()) {
        return Err(format!("Incorrect size for {}", path.display()).into());
    }
    sparkle("sign_update", key, &["--verify".as_ref(), path.as_os_str(), signature.as_ref()])
}

pub(super) fn generate(dir: &Path, tag: &str, key: &str) -> CliResult<()> {
    let dmg = dir.join(DMG);
    let version = archive_version(&dmg, tag)?;
    let tmp = tempfile::tempdir_in(dir)?;
    let stage = tmp.path();
    let archive = stage.join(DMG);
    fs::hard_link(&dmg, &archive)?;
    fs::copy(dir.join("notes.txt"), archive.with_extension("txt"))?;
    let prefix = format!("{RELEASES}/{tag}/");
    sparkle(
        "generate_appcast",
        key,
        &[
            "--maximum-deltas".as_ref(),
            "0".as_ref(),
            "--embed-release-notes".as_ref(),
            "--download-url-prefix".as_ref(),
            prefix.as_ref(),
            stage.as_os_str(),
        ],
    )?;

    let output = stage.join(APPCAST);
    verify_feed(&output, key)?;
    let xml = fs::read_to_string(&output)?;
    let doc = Document::parse(&xml)?;
    let channel = doc
        .root_element()
        .children()
        .find(|n| n.has_tag_name("channel"))
        .ok_or("Missing appcast channel")?;
    let mut items = channel.children().filter(|n| n.has_tag_name("item"));
    let item = items.next().ok_or("Missing release")?;
    let full = item
        .children()
        .find(|n| n.has_tag_name("enclosure"))
        .ok_or("Missing DMG")?;
    if items.next().is_some()
        || field(channel, "bundleIdentifier") != Some("app.lockbook")
        || field(item, "version") != Some(&version)
        || field(item, "shortVersionString") != Some(tag)
        || full.attribute("url") != Some(format!("{prefix}{DMG}").as_str())
    {
        return Err("Generated feed does not match this release".into());
    }
    verify_archive(&dmg, full, key)?;
    fs::rename(output, dir.join(APPCAST))?;
    Ok(())
}
