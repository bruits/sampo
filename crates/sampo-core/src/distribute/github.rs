use crate::Config;
use crate::enrichment::detect_github_repo_slug_with_config;
use crate::errors::{Result, SampoError};
use reqwest::blocking::{Client, Response};
use serde::Deserialize;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Deserialize)]
pub(super) struct Release {
    #[serde(default)]
    pub assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
pub(super) struct Asset {
    pub name: String,
    #[serde(rename = "browser_download_url")]
    pub url: String,
    /// `sha256:<hex>`, absent on GitHub Enterprise Server versions without asset digests.
    #[serde(default)]
    digest: Option<String>,
}

impl Asset {
    pub fn sha256(&self) -> Result<&str> {
        self.digest
            .as_deref()
            .and_then(|digest| digest.strip_prefix("sha256:"))
            .filter(|hex| hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .ok_or_else(|| {
                SampoError::GitHub(format!(
                    "the release asset '{}' has no sha256 digest, which GitHub computes at upload. Upload the asset again, or distribute a later release. A GitHub Enterprise Server version that reports no digests is not supported.",
                    self.name
                ))
            })
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct Repository {
    pub html_url: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    license: Option<License>,
}

#[derive(Debug, Deserialize)]
struct License {
    #[serde(default)]
    spdx_id: Option<String>,
}

impl Repository {
    pub fn license(&self) -> Option<&str> {
        self.license
            .as_ref()
            .and_then(|license| license.spdx_id.as_deref())
            .filter(|id| !id.is_empty() && *id != "NOASSERTION")
    }
}

pub(super) struct GitHub {
    client: Client,
    api_url: String,
    slug: String,
    token: Option<String>,
}

impl GitHub {
    pub fn new(root: &Path, config: &Config) -> Result<Self> {
        let slug = detect_github_repo_slug_with_config(root, config.github_repository.as_deref())
            .ok_or_else(|| {
                SampoError::GitHub(
                    "cannot tell which GitHub repository holds the releases: set [github] repository in .sampo/config.toml".into(),
                )
            })?;
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent(crate::USER_AGENT)
            .build()
            .map_err(|e| SampoError::GitHub(format!("failed to build HTTP client: {e}")))?;
        let api_url = std::env::var("GITHUB_API_URL")
            .ok()
            .filter(|url| !url.is_empty())
            .map(|url| url.trim_end_matches('/').to_string())
            .unwrap_or_else(|| "https://api.github.com".to_string());
        let token = ["GITHUB_TOKEN", "GH_TOKEN"]
            .into_iter()
            .find_map(|key| std::env::var(key).ok().filter(|token| !token.is_empty()));

        Ok(Self {
            client,
            api_url,
            slug,
            token,
        })
    }

    /// Whether requests carry a token, without which GitHub hides private repositories.
    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    /// The published release of `tag`, since `releases/tags/{tag}` never returns a draft.
    pub fn release(&self, tag: &str) -> Result<Option<Release>> {
        let response = self.get(&format!("/releases/tags/{tag}"))?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        self.parse(response).map(Some)
    }

    pub fn repository(&self) -> Result<Repository> {
        let response = self.get("")?;
        self.parse(response)
    }

    fn get(&self, path: &str) -> Result<Response> {
        let mut request = self
            .client
            .get(format!("{}/repos/{}{}", self.api_url, self.slug, path))
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        request
            .send()
            .map_err(|e| SampoError::GitHub(format!("request to {} failed: {e}", self.slug)))
    }

    fn parse<T: serde::de::DeserializeOwned>(&self, response: Response) -> Result<T> {
        let status = response.status();
        if !status.is_success() {
            let body = response.text().unwrap_or_default();
            let snippet: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
            let snippet: String = snippet.chars().take(300).collect();
            return Err(SampoError::GitHub(format!(
                "{} responded with {status}: {snippet}",
                self.slug
            )));
        }
        response
            .json()
            .map_err(|e| SampoError::GitHub(format!("unexpected response from {}: {e}", self.slug)))
    }
}
