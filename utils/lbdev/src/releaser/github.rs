use super::secrets::Github;
use super::utils::{commit_hash, lb_repo, lb_version};
use cli_rs::cli_error::CliResult;
use gh_release::ReleaseClient;
use gh_release::release::CreateReleaseInfo;
use serde::Deserialize;
use std::fs::File;
use std::path::Path;

mod publish;
pub(crate) use publish::{publish, write_apple_manifest};

#[derive(Deserialize)]
pub struct Release {
    pub id: u64,
    pub tag_name: String,
    pub body: Option<String>,
    pub draft: bool,
    prerelease: bool,
    target_commitish: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    id: u64,
    name: String,
    state: String,
    digest: Option<String>,
}

impl Asset {
    fn uploaded(&self, hash: Option<&str>) -> bool {
        self.state == "uploaded"
            && hash.is_none_or(|expected| {
                self.digest
                    .as_deref()
                    .and_then(|s| s.strip_prefix("sha256:"))
                    == Some(expected)
            })
    }
}

impl Release {
    pub fn upload(&self, name: &str, mime: &str, path: impl AsRef<Path>) -> CliResult<()> {
        let client = ReleaseClient::new(Github::env().0).unwrap();
        self.upload_asset(&client, name, mime, path.as_ref(), None)
    }

    fn upload_asset(
        &self, client: &ReleaseClient, name: &str, mime: &str, path: &Path, hash: Option<&str>,
    ) -> CliResult<()> {
        // A retry may have already staged some files. Signed Apple assets
        // must also match the exact bytes from the current signing run.
        if self.draft {
            if let Some(asset) = self.assets.iter().find(|a| a.name == name) {
                if asset.uploaded(hash) {
                    return Ok(());
                }
                client
                    .delete_release_asset(&lb_repo(), asset.id)
                    .map_err(|e| format!("Failed to replace draft asset {name}: {e:?}"))?;
            }
        }
        client
            .upload_release_asset(&lb_repo(), self.id, name, mime, File::open(path)?, None)
            .map_err(|e| format!("Failed to upload {name}: {e:?}"))?;
        Ok(())
    }
}

fn releases_url() -> String {
    let repo = lb_repo();
    format!("https://api.github.com/repos/{}/{}/releases", repo.owner, repo.repo_name)
}

// GitHub's releases/tags endpoint only returns published releases. Authenticated
// listing also finds the draft while the platform jobs upload in parallel.
fn find_release(token: &str, tag: &str) -> CliResult<Option<Release>> {
    let url = releases_url();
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
