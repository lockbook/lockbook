use super::secrets::Github;
use super::utils::{commit_hash, lb_repo, lb_version};
use cli_rs::cli_error::CliResult;
use gh_release::ReleaseClient;
use gh_release::release::CreateReleaseInfo;
use serde::Deserialize;
use std::fs::File;
use std::path::Path;

#[derive(Deserialize)]
pub struct Release {
    pub id: u64,
    pub tag_name: String,
    pub body: Option<String>,
    pub draft: bool,
    target_commitish: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    id: u64,
    name: String,
    state: String,
}

impl Release {
    pub fn upload(&self, name: &str, mime: &str, path: impl AsRef<Path>) -> CliResult<()> {
        let client = ReleaseClient::new(Github::env().0).unwrap();
        // A retry of the same commit can find other platforms already staged.
        // Keep completed uploads and clear only an incomplete draft upload.
        if self.draft {
            if let Some(asset) = self.assets.iter().find(|a| a.name == name) {
                if asset.state == "uploaded" {
                    return Ok(());
                }
                client.delete_release_asset(&lb_repo(), asset.id).unwrap();
            }
        }
        client
            .upload_release_asset(&lb_repo(), self.id, name, mime, File::open(path)?, None)
            .unwrap();
        Ok(())
    }
}

// GitHub's releases/tags endpoint only returns published releases. Authenticated
// listing also finds the draft while the platform jobs upload in parallel.
fn find_release(token: &str, tag: &str) -> CliResult<Option<Release>> {
    let repo = lb_repo();
    let url = format!("https://api.github.com/repos/{}/{}/releases", repo.owner, repo.repo_name);
    let client = reqwest::blocking::Client::builder()
        .user_agent("lbdev")
        .build()?;
    let mut page = 1;
    loop {
        let releases: Vec<Release> = client
            .get(&url)
            .bearer_auth(token)
            .query(&[("page", page), ("per_page", 100)])
            .send()?
            .error_for_status()?
            .json()?;
        let last = releases.len() < 100;
        if let Some(release) = releases.into_iter().find(|r| r.tag_name == tag) {
            if release.draft && release.target_commitish != commit_hash() {
                return Err(format!("Draft {tag} targets a different commit").into());
            }
            return Ok(Some(release));
        }
        if last {
            return Ok(None);
        }
        page += 1;
    }
}

pub fn release() -> CliResult<Release> {
    let tag = lb_version();
    find_release(&Github::env().0, &tag)?.ok_or_else(|| format!("No release for {tag}").into())
}

pub fn create_release() -> CliResult<()> {
    let token = Github::env().0;
    let tag = lb_version();
    if let Some(existing) = find_release(&token, &tag)? {
        if !existing.draft {
            return Err(format!("Release {tag} is already public").into());
        }
        println!("Resuming draft {tag}");
        return Ok(());
    }

    let release_info = CreateReleaseInfo {
        tag_name: tag.clone(),
        target_commitish: Some(commit_hash()),
        name: Some(tag),
        body: None,
        draft: Some(true),
        prerelease: None,
        discussion_category_name: None,
        generate_release_notes: Some(true),
        make_latest: None,
    };
    ReleaseClient::new(token)
        .unwrap()
        .create_a_release(&lb_repo(), &release_info)
        .unwrap();
    Ok(())
}
