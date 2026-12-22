use crate::Config;
use crate::errors::{Result, SampoError};
use crate::forge::{Forge, ForgeKind};
use reqwest::blocking::{Client, Response};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::cell::OnceCell;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// An archive takes longer than an API answer.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Deserialize)]
pub(super) struct Release {
    #[serde(default)]
    pub assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
pub(super) struct Asset {
    id: u64,
    pub name: String,
    #[serde(rename = "browser_download_url")]
    pub url: String,
    /// `sha256:<hex>`, absent on GitHub Enterprise Server versions without asset digests.
    #[serde(default)]
    digest: Option<String>,
}

impl Asset {
    /// The sha256 of an asset that [`GitHub::download`] can save under its own name, which
    /// comes from the API and becomes a path.
    pub fn downloadable(&self) -> Result<&str> {
        if Path::new(&self.name).file_name() != Some(self.name.as_ref()) {
            return Err(SampoError::GitHub(format!(
                "the release asset '{}' has a name that is not a file name",
                self.name
            )));
        }
        self.sha256()
    }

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

struct Hashed {
    file: File,
    hasher: Sha256,
}

impl Write for Hashed {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        let written = self.file.write(buffer)?;
        self.hasher.update(&buffer[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

const JSON: &str = "application/vnd.github+json";

pub(super) struct GitHub {
    client: Client,
    api_url: String,
    slug: String,
    token: Option<String>,
    repository: OnceCell<Repository>,
}

impl GitHub {
    pub fn new(root: &Path, config: &Config) -> Result<Self> {
        let forge = match Forge::resolve(root, config) {
            Some(forge) if forge.kind == ForgeKind::GitHub => forge,
            Some(forge) => {
                return Err(SampoError::GitHub(format!(
                    "`sampo distribute` reads GitHub releases only, and this repository is on {} ({}). If its releases are on GitHub, set kind = \"github\", url, and repository under [forge] in .sampo/config.toml",
                    forge.kind, forge.web_url
                )));
            }
            None => {
                return Err(SampoError::GitHub(
                    "cannot tell which GitHub repository holds the releases: set kind = \"github\", url, and repository under [forge] in .sampo/config.toml".into(),
                ));
            }
        };
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent(crate::USER_AGENT)
            .build()
            .map_err(|e| SampoError::GitHub(format!("failed to build HTTP client: {e}")))?;
        let token = forge.token();

        Ok(Self {
            client,
            api_url: forge.api_url,
            slug: forge.repository,
            token,
            repository: OnceCell::new(),
        })
    }

    /// Whether requests carry a token, without which GitHub hides private repositories.
    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    /// The published release of `tag`, since `releases/tags/{tag}` never returns a draft.
    pub fn release(&self, tag: &str) -> Result<Option<Release>> {
        let response = self.get(&format!("/releases/tags/{tag}"), JSON, None)?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        self.parse(response).map(Some)
    }

    /// Asked once, and only by a channel whose entry leaves some metadata out.
    pub fn repository(&self) -> Result<&Repository> {
        if let Some(repository) = self.repository.get() {
            return Ok(repository);
        }
        let repository = self.parse(self.get("", JSON, None)?)?;
        Ok(self.repository.get_or_init(|| repository))
    }

    /// Saves `asset` in `dir` under its own name, and checks it against the digest of the
    /// release. The API serves the assets of a private repository, which the download URL
    /// does not.
    pub fn download(&self, asset: &Asset, dir: &Path) -> Result<PathBuf> {
        let name = asset.name.as_str();
        let expected = asset.downloadable()?;

        let mut response = self.get(
            &format!("/releases/assets/{}", asset.id),
            "application/octet-stream",
            Some(DOWNLOAD_TIMEOUT),
        )?;
        if !response.status().is_success() {
            return Err(SampoError::GitHub(format!(
                "download of the release asset '{name}' responded with {}",
                response.status()
            )));
        }
        let path = dir.join(name);
        let failed = |reason: &dyn std::fmt::Display| {
            SampoError::GitHub(format!(
                "download of the release asset '{name}' failed: {reason}"
            ))
        };
        let mut file = Hashed {
            file: File::create(&path)?,
            hasher: Sha256::new(),
        };
        response
            .copy_to(&mut file)
            .map_err(|error| failed(&error))?;
        let found: String = file
            .hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if !found.eq_ignore_ascii_case(expected) {
            return Err(failed(&format_args!(
                "its sha256 is {found}, and the release says {expected}"
            )));
        }
        Ok(path)
    }

    fn get(&self, path: &str, accept: &str, timeout: Option<Duration>) -> Result<Response> {
        let mut request = self
            .client
            .get(format!("{}/repos/{}{}", self.api_url, self.slug, path))
            .header("Accept", accept)
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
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
