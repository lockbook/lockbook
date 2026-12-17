//! Keep historical URLs pinned to their release tags. Asking generate_appcast to
//! merge the old feed would rewrite them to the current tag and staging filenames.
use super::{APPCAST, ARCHIVE, archive_version, download, sparkle};
use cli_rs::cli_error::CliResult;
use roxmltree::{Document, Node};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

const NS: &str = "http://www.andymatuschak.org/xml-namespaces/sparkle";
const RELEASES: &str = "https://github.com/lockbook/lockbook/releases/download";

#[derive(PartialEq)]
pub(super) enum Mode {
    Bootstrap,
    Release(String),
    Local,
}

fn number<const N: usize>(s: &str) -> CliResult<[u64; N]> {
    let mut parts = s.split('.');
    let mut version = [0; N];
    for part in &mut version {
        let digits = parts.next().ok_or("Incomplete version")?;
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("Invalid version {s}").into());
        }
        *part = digits.parse()?;
    }
    if parts.next().is_some() {
        return Err(format!("Invalid version {s}").into());
    }
    Ok(version)
}

fn field<'a>(parent: Node<'a, '_>, name: &str) -> Option<&'a str> {
    parent
        .children()
        .find(|n| n.has_tag_name((NS, name)))?
        .text()
}

fn enclosure<'a, 'i>(item: Node<'a, 'i>) -> CliResult<Node<'a, 'i>> {
    item.children()
        .find(|n| n.has_tag_name("enclosure"))
        .ok_or_else(|| "Missing enclosure".into())
}

fn items<'a, 'i>(doc: &'a Document<'i>) -> CliResult<Vec<Node<'a, 'i>>> {
    let channel = doc
        .root_element()
        .children()
        .find(|n| n.has_tag_name("channel"))
        .ok_or("Missing appcast channel")?;
    let mut items = Vec::new();
    for item in channel.children().filter(|n| n.has_tag_name("item")) {
        let build = number::<2>(field(item, "version").ok_or("Missing build number")?)?;
        items.push((build, item));
    }
    if items.is_empty() || field(channel, "bundleIdentifier") != Some("app.lockbook") {
        return Err("Expected a Lockbook appcast with at least one release".into());
    }
    items.sort_by_key(|(build, _)| std::cmp::Reverse(*build));
    Ok(items.into_iter().map(|(_, item)| item).collect())
}

fn verify_feed(path: &Path, key: &str) -> CliResult<()> {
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

fn previous_archive(
    dir: &Path, stage: &Path, latest: Node<'_, '_>, version: &str, tag: &str, mode: Mode, key: &str,
) -> CliResult<()> {
    let prior = field(latest, "version").ok_or("Missing previous build")?;
    let prior_tag = field(latest, "shortVersionString").ok_or("Missing previous tag")?;
    if let Mode::Release(expected) = &mode {
        if prior_tag != expected {
            return Err(
                format!("Expected the signed appcast for {expected}, found {prior_tag}").into()
            );
        }
    }
    if number::<2>(version)? <= number::<2>(prior)? || number::<3>(tag)? <= number::<3>(prior_tag)?
    {
        return Err("Build number and release tag must both increase".into());
    }
    let url = format!("{RELEASES}/{prior_tag}/{ARCHIVE}");
    let file = enclosure(latest)?;
    if file.attribute("url") != Some(url.as_str()) {
        return Err("Unexpected previous release URL".into());
    }
    let name = format!("previous-{prior}.zip");
    let path = stage.join(&name);
    if mode == Mode::Local {
        fs::hard_link(dir.join(name), &path)?;
    } else {
        download(&url, &path)?;
    }
    verify_archive(&path, file, key)
}

pub(super) fn generate(dir: &Path, tag: &str, mode: Mode, key: &str) -> CliResult<()> {
    let version = archive_version(&dir.join(ARCHIVE), tag)?;
    number::<2>(&version)?;
    number::<3>(tag)?;
    let tmp = tempfile::tempdir_in(dir)?;
    let stage = tmp.path();
    let feed = dir.join(APPCAST);
    let previous = if mode == Mode::Bootstrap {
        if feed.exists() {
            return Err("Cannot bootstrap over an existing appcast".into());
        }
        None
    } else {
        let path = if let Mode::Release(previous_tag) = &mode {
            number::<3>(previous_tag).map_err(|_| "Expected a previous Sparkle release tag")?;
            let path = stage.join("previous.xml");
            download(&format!("{RELEASES}/{previous_tag}/{APPCAST}"), &path)?;
            path
        } else {
            feed.clone()
        };
        verify_feed(&path, key)?;
        Some(fs::read_to_string(&path)?)
    };
    let old = previous.as_deref().map(Document::parse).transpose()?;
    let history = old.as_ref().map(items).transpose()?.unwrap_or_default();
    if let Some(&latest) = history.first() {
        previous_archive(dir, stage, latest, &version, tag, mode, key)?;
    }

    fs::hard_link(dir.join(ARCHIVE), stage.join(ARCHIVE))?;
    let prefix = format!("{RELEASES}/{tag}/");
    sparkle(
        "generate_appcast",
        key,
        &[
            "--versions".as_ref(),
            version.as_ref(),
            "--download-url-prefix".as_ref(),
            prefix.as_ref(),
            stage.as_os_str(),
        ],
    )?;

    let output = stage.join(APPCAST);
    let xml = fs::read_to_string(&output)?;
    let doc = Document::parse(&xml)?;
    let generated = items(&doc)?;
    let &[item] = generated.as_slice() else {
        return Err("Expected exactly one new release".into());
    };
    let full = enclosure(item)?;
    if field(item, "version") != Some(&version)
        || field(item, "shortVersionString") != Some(tag)
        || full.attribute("url") != Some(format!("{prefix}{ARCHIVE}").as_str())
    {
        return Err("Generated feed does not match this release".into());
    }
    verify_archive(&dir.join(ARCHIVE), full, key)?;

    let mut deltas = Vec::new();
    for delta in item
        .children()
        .filter(|n| n.has_tag_name((NS, "deltas")))
        .flat_map(|n| n.children())
        .filter(|n| n.has_tag_name("enclosure"))
    {
        let name = delta
            .attribute("url")
            .and_then(|url| url.strip_prefix(&prefix))
            .filter(|name| name.ends_with(".delta") && !name.contains(['/', '\\']))
            .ok_or("Unexpected delta URL")?;
        let prior = history
            .first()
            .and_then(|i| field(*i, "version"))
            .ok_or("Unexpected delta")?;
        if delta.attribute((NS, "deltaFrom")) != Some(prior) {
            return Err("Unexpected delta source".into());
        }
        verify_archive(&stage.join(name), delta, key)?;
        deltas.push(name);
    }

    // Preserve Sparkle's XML, including unknown fields, and retain three
    // versions per platform requirement. Insert at parsed element boundaries.
    let mut merged = xml[..full.range().start].to_owned();
    let notes = fs::read_to_string(dir.join("notes.txt"))?;
    merged.push_str(&format!(
        "<description sparkle:format=\"plain-text\">{}</description>\n",
        quick_xml::escape::escape(&notes)
    ));
    merged.push_str(&xml[full.range().start..item.range().end]);
    let mut counts = HashMap::new();
    for entry in std::iter::once(item).chain(history) {
        let group = (field(entry, "minimumSystemVersion"), field(entry, "hardwareRequirements"));
        let count = counts.entry(group).or_insert(0);
        *count += 1;
        if entry != item && *count <= 3 {
            merged.push('\n');
            merged.push_str(&entry.document().input_text()[entry.range()]);
        }
    }
    merged.push_str(&xml[item.range().end..]);
    items(&Document::parse(&merged)?)?;
    fs::write(&output, merged)?;
    sparkle("sign_update", key, &[output.as_os_str()])?;
    verify_feed(&output, key)?;
    for name in deltas {
        fs::rename(stage.join(name), dir.join(name))?;
    }
    fs::rename(output, feed)?;
    Ok(())
}
