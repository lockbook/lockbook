use super::{Release, lb_repo, lb_version, releases_url};
use crate::releaser::apple::{release_assets, sparkle::APPCAST};
use crate::releaser::utils::sha_file;
use cli_rs::cli_error::CliResult;
use gh_release::ReleaseClient;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

// Derive the file set independently on each runner. A missing asset or an
// unexpected delta must fail before any upload, even on the first release.
fn apple_assets(dir: &Path) -> CliResult<Vec<(String, String)>> {
    let mut names = release_assets().map(str::to_owned).collect::<Vec<_>>();
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        if let Some(delta) = name.to_str().filter(|s| s.ends_with(".delta")) {
            names.push(delta.to_owned());
        }
    }
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let path = dir.join(&name);
            let meta = fs::symlink_metadata(&path).map_err(|e| format!("Missing {name}: {e}"))?;
            if !meta.is_file() || meta.len() == 0 {
                return Err(format!("Invalid release asset {name}").into());
            }
            Ok((name, sha_file(&path)?))
        })
        .collect()
}

fn manifest(assets: &[(String, String)]) -> String {
    assets
        .iter()
        .map(|(name, hash)| format!("{hash}  {name}\n"))
        .collect()
}

pub(crate) fn write_apple_manifest(dir: &Path) -> CliResult<()> {
    fs::write(dir.join("assets.sha256"), manifest(&apple_assets(dir)?))?;
    Ok(())
}

fn check_target(
    draft: &Release, latest: &Release, id: u64, tag: &str, sha: &str, previous: &str,
) -> CliResult<()> {
    if draft.id != id
        || !draft.draft
        || draft.prerelease
        || draft.tag_name != tag
        || draft.target_commitish != sha
    {
        return Err(format!("Expected a draft release for {tag} at {sha}").into());
    }
    let feed = latest.assets.iter().find(|a| a.name == APPCAST);
    if !feed.map_or(previous == "0", |a| a.uploaded(Some(previous))) {
        return Err("The latest appcast changed since this build was signed".into());
    }
    Ok(())
}

pub fn publish() -> CliResult<()> {
    let dir = Path::new("mac-sparkle");
    let repo = lb_repo();
    let tag = lb_version();
    if env::var("GITHUB_REPOSITORY")? != format!("{}/{}", repo.owner, repo.repo_name)
        || fs::read_to_string(dir.join("tag.txt"))?.trim() != tag
    {
        return Err("Release artifacts do not match this repository and version".into());
    }
    let id: u64 = fs::read_to_string(dir.join("release.id"))?.trim().parse()?;
    let previous = fs::read_to_string(dir.join("previous.sha256"))?;
    let assets = apple_assets(dir)?;
    if fs::read_to_string(dir.join("assets.sha256"))? != manifest(&assets) {
        return Err("Apple assets do not match the signing runner's manifest".into());
    }

    let token = env::var("GH_TOKEN")?;
    let sha = env::var("GITHUB_SHA")?;
    let api = reqwest::blocking::Client::builder()
        .user_agent("lbdev")
        .build()?;
    let url = releases_url();
    let target = format!("{url}/{id}");
    let check = || -> CliResult<Release> {
        let get = |url: &str| {
            api.get(url)
                .bearer_auth(&token)
                .send()?
                .error_for_status()?
                .json::<Release>()
        };
        let draft = get(&target)?;
        let latest = get(&format!("{url}/latest"))?;
        check_target(&draft, &latest, id, &tag, &sha, previous.trim())?;
        Ok(draft)
    };

    let draft = check()?;
    let client = ReleaseClient::new(token.clone()).map_err(|e| format!("{e:?}"))?;
    for (name, hash) in &assets {
        let mime = if name == APPCAST { "application/xml" } else { "application/octet-stream" };
        draft.upload_asset(&client, name, mime, &dir.join(name), Some(hash))?;
    }

    // Guard retries and verify GitHub's actual bytes before switching latest.
    let uploaded = check()?;
    for (name, hash) in &assets {
        if !uploaded
            .assets
            .iter()
            .any(|a| &a.name == name && a.uploaded(Some(hash)))
        {
            return Err(format!("Missing or mismatched upload for {name}").into());
        }
    }
    api.patch(&target)
        .bearer_auth(token)
        .json(&serde_json::json!({"draft": false, "make_latest": "true"}))
        .send()?
        .error_for_status()?;
    if let Some(output) = env::var_os("GITHUB_OUTPUT") {
        writeln!(OpenOptions::new().append(true).create(true).open(output)?, "tag={tag}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_covers_deltas_and_requires_complete_bundles() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for name in release_assets() {
            fs::write(dir.join(name), name).unwrap();
        }
        let delta = dir.join("Lockbook2-1.delta");
        fs::write(&delta, "patch").unwrap();
        write_apple_manifest(dir).unwrap();
        let signed = fs::read_to_string(dir.join("assets.sha256")).unwrap();
        fs::write(&delta, "changed").unwrap();
        assert_ne!(manifest(&apple_assets(dir).unwrap()), signed);
        fs::remove_file(&delta).unwrap();
        assert_ne!(manifest(&apple_assets(dir).unwrap()), signed);
        fs::remove_file(dir.join(APPCAST)).unwrap();
        assert!(apple_assets(dir).is_err());
    }

    #[test]
    fn only_publish_the_expected_draft_and_feed() {
        let fixture = |draft| Release {
            id: 1,
            draft,
            prerelease: false,
            tag_name: "26.12.1".into(),
            target_commitish: "sha".into(),
            body: None,
            assets: vec![],
        };
        let mut draft = fixture(true);
        let mut latest = fixture(false);
        let check = |draft: &Release, latest: &Release, hash: &str| {
            check_target(draft, latest, 1, "26.12.1", "sha", hash)
        };
        assert!(check(&draft, &latest, "0").is_ok());
        latest.assets.push(super::super::Asset {
            id: 2,
            name: APPCAST.into(),
            state: "uploaded".into(),
            digest: Some("sha256:old".into()),
        });
        assert!(check(&draft, &latest, "old").is_ok());
        assert!(check(&draft, &latest, "0").is_err());
        assert!(check(&draft, &latest, "stale").is_err());
        draft.draft = false;
        assert!(check(&draft, &latest, "old").is_err());
        draft.draft = true;
        draft.target_commitish = "wrong".into();
        assert!(check(&draft, &latest, "old").is_err());
    }
}
