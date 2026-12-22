//! GitHub's REST API, and the Forgejo and Gitea APIs modelled on it.

use super::ForgeKind;
use super::client::{Asset, ForgeClient, Release, Repository, checked_sha256, with_query};
use crate::errors::Result;
use reqwest::{StatusCode, Url};
use serde::Deserialize;

/// Contributors are searched this far.
const MAX_PAGES: u32 = 20;

#[derive(Deserialize)]
struct CommitAnswer {
    /// Null when the email of the commit belongs to no account.
    author: Option<Account>,
}

#[derive(Deserialize)]
struct Account {
    login: String,
}

#[derive(Deserialize)]
struct Contributor {
    /// None for an anonymous one.
    login: Option<String>,
    contributions: u64,
}

#[derive(Deserialize)]
struct ReleaseAnswer {
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<AssetAnswer>,
}

#[derive(Deserialize)]
struct AssetAnswer {
    id: u64,
    name: String,
    browser_download_url: String,
    /// `sha256:<hex>`, absent on Forgejo, and on Gitea and GitHub Enterprise Server versions
    /// that compute none.
    digest: Option<String>,
}

#[derive(Deserialize)]
struct RepositoryAnswer {
    html_url: String,
    description: Option<String>,
    /// `website` on Forgejo and Gitea.
    #[serde(alias = "website")]
    homepage: Option<String>,
    /// GitHub only.
    license: Option<License>,
    /// Gitea only: the SPDX identifiers of the licence files.
    licenses: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct License {
    spdx_id: Option<String>,
}

/// A URL under the repository.
fn repository_url(client: &ForgeClient, segments: &[&str]) -> Result<Url> {
    let repository = client.forge().repository.split('/');
    client.api_url(
        std::iter::once("repos")
            .chain(repository)
            .chain(segments.iter().copied()),
    )
}

pub(super) fn commit_author(client: &ForgeClient, sha: &str) -> Result<Option<String>> {
    // Forgejo has no other route by sha than `git/`, which carries no account on GitHub. GitHub
    // answers 422 for a commit it does not have, such as one that was never pushed.
    let (segments, unknown): (&[_], &[_]) = match client.forge().kind {
        ForgeKind::GitHub => (
            &["commits", sha],
            &[StatusCode::NOT_FOUND, StatusCode::UNPROCESSABLE_ENTITY],
        ),
        _ => (&["git", "commits", sha], &[StatusCode::NOT_FOUND]),
    };
    let url = repository_url(client, segments)?;
    let commit: Option<CommitAnswer> = client.json_unless(url, "look up a commit", unknown)?;
    Ok(commit
        .and_then(|commit| commit.author)
        .map(|author| author.login))
}

pub(super) fn is_first_contribution(client: &ForgeClient, login: &str) -> Result<bool> {
    let contributors = repository_url(client, &["contributors"])?;
    for page in 1..=MAX_PAGES {
        let url = with_query(
            contributors.clone(),
            &[
                ("per_page", "100"),
                ("page", &page.to_string()),
                ("anon", "true"),
            ],
        );
        let page: Vec<Contributor> = client.json(url, "list the contributors")?;
        if page.is_empty() {
            break;
        }
        if let Some(contributor) = page
            .iter()
            .find(|contributor| contributor.login.as_deref() == Some(login))
        {
            return Ok(contributor.contributions == 1);
        }
    }
    Ok(false)
}

pub(super) fn release(client: &ForgeClient, tag: &str) -> Result<Option<Release>> {
    // The tag is one segment: Forgejo and Gitea find none behind an unescaped slash, as in
    // `npm-@scope/name-v1.0.0`.
    let url = repository_url(client, &["releases", "tags", tag])?;
    let release: Option<ReleaseAnswer> =
        client.json_unless(url, "read the release", &[StatusCode::NOT_FOUND])?;
    // GitHub never returns a draft by tag. Forgejo and Gitea do to a token that can write.
    release
        .filter(|release| !release.draft)
        .map(|release| {
            let assets = release.assets.into_iter();
            Ok(Release {
                assets: assets
                    .map(|asset| asset.into_asset(client))
                    .collect::<Result<_>>()?,
            })
        })
        .transpose()
}

impl AssetAnswer {
    fn into_asset(self, client: &ForgeClient) -> Result<Asset> {
        let download_url = match client.forge().kind {
            ForgeKind::GitHub => {
                repository_url(client, &["releases", "assets", &self.id.to_string()])?.into()
            }
            _ => self.browser_download_url.clone(),
        };
        let sha256 = self
            .digest
            .as_deref()
            .and_then(|digest| digest.strip_prefix("sha256:"))
            .and_then(checked_sha256);
        Ok(Asset {
            name: self.name,
            url: self.browser_download_url,
            sha256,
            download_url,
        })
    }
}

pub(super) fn repository(client: &ForgeClient) -> Result<Repository> {
    let url = repository_url(client, &[])?;
    let answer: RepositoryAnswer = client.json(url, "read the repository")?;
    let license = match (answer.license, answer.licenses.as_deref()) {
        (Some(license), _) => license.spdx_id.filter(|id| id != "NOASSERTION"),
        // Several files do not say whether all of them apply, or one of the user's choice.
        (None, Some([only])) => Some(only.clone()),
        (None, _) => None,
    };
    Ok(Repository {
        web_url: answer.html_url,
        description: answer.description,
        homepage: answer.homepage,
        license: license.filter(|id| !id.is_empty()),
    })
}
