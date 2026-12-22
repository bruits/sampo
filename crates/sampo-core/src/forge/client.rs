use super::github::{self, TreeEntry};
use super::{Forge, ForgeKind, Token, gitlab, rest};
use crate::Config;
use crate::errors::{Result, SampoError, io_error_with_path};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::{Method, StatusCode, Url, header, redirect};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::error::Error;
use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

pub(super) const READ_RETRIES: usize = 2;

/// An archive takes longer than an API answer.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const MAX_REDIRECTS: usize = 10;
const MAX_LIST_PAGES: u32 = 100;

/// The published release of a tag.
#[derive(Debug, Clone)]
pub struct Release {
    pub assets: Vec<Asset>,
}

#[derive(Debug, Clone)]
pub struct Asset {
    pub name: String,
    /// Where anyone downloads it from.
    pub url: String,
    /// In hexadecimal, when the forge gives one.
    pub sha256: Option<String>,
    /// Where [`ForgeClient::download`] reads it: the API on GitHub, which serves the assets of a
    /// private repository where `url` does not.
    pub(crate) download_url: String,
}

/// An asset saved by [`ForgeClient::download`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Download {
    pub path: PathBuf,
    pub sha256: String,
}

/// What a forge says of a repository. A field is empty where the forge has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    pub web_url: String,
    pub description: Option<String>,
    pub homepage: Option<String>,
    /// An SPDX identifier.
    pub license: Option<String>,
}

/// A pull request, or a merge request on GitLab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeRequest {
    pub url: String,
    /// False when an open one was updated.
    pub created: bool,
}

/// The release a tag should end up with.
#[derive(Debug, Clone)]
pub struct ReleaseRequest<'a> {
    pub tag: &'a str,
    /// The version of the tag, which GitLab stores the assets under.
    pub version: &'a str,
    pub body: &'a str,
    /// Ignored on GitLab, whose releases have no such flag.
    pub prerelease: bool,
    pub assets: &'a [ReleaseAsset],
}

/// A file to attach to a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub path: PathBuf,
}

/// What [`ForgeClient::ensure_release`] did.
#[derive(Debug)]
#[must_use = "an asset that failed is reported here"]
pub struct ReleaseOutcome {
    pub state: ReleaseState,
    /// The assets this call added, by name.
    pub added: Vec<String>,
    /// The assets that could not be added, by name.
    pub failed: Vec<(String, SampoError)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseState {
    /// Kept from the public because an asset failed: a draft, or no release yet on GitLab.
    Unpublished,
    /// Made public by this call.
    Published,
    AlreadyPublished,
}

/// A pull request or merge request, as its forge describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeRequestDetails {
    pub head_branch: String,
    pub base_branch: String,
    /// The last commit of the head branch.
    pub head_commit: String,
    pub body: String,
    /// Whether someone who cannot push to the repository may have opened it: its head branch is in
    /// another one, which may be deleted, or in none.
    pub from_fork: bool,
}

/// What [`ForgeClient::file_at`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileText {
    Text(String),
    /// Longer than the caller takes.
    TooLong,
    /// Such as a submodule.
    NotAFile,
}

/// What [`ForgeClient::upsert_comment`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommentOutcome {
    Created,
    Updated,
    /// The comment already said the same.
    Unchanged,
}

/// An approval of a change request by the account of the token, which still stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    /// The review that gives it. GitLab has none.
    pub review: Option<u64>,
}

/// A file a change request adds or moves.
pub(super) struct NewFile {
    pub path: String,
    pub moved_from: Option<String>,
}

/// A comment of a change request.
#[derive(PartialEq)]
pub(super) struct Comment {
    pub id: u64,
    /// `None` for a deleted account.
    pub author: Option<String>,
    pub body: String,
}

/// Talks to the API of one repository's forge.
pub struct ForgeClient {
    /// Built at the first request: a system without root certificates fails there, and one that
    /// asks nothing of the forge needs none.
    http: OnceLock<Client>,
    forge: Forge,
    token: Option<Token>,
    repository: OnceLock<Repository>,
    /// The login of the account the token acts as.
    account: OnceLock<String>,
    /// Set once the API has let a request time out.
    timed_out: OnceLock<()>,
}

impl ForgeClient {
    pub fn new(forge: Forge, token: Option<Token>) -> Self {
        Self {
            http: OnceLock::new(),
            forge,
            token,
            repository: OnceLock::new(),
            account: OnceLock::new(),
            timed_out: OnceLock::new(),
        }
    }

    /// Says which account the token acts as, instead of asking the forge.
    pub fn acting_as(mut self, login: &str) -> Self {
        self.account = OnceLock::from(login.to_string());
        self
    }

    /// The client of the repository checked out at `root`, with the token of the environment, or
    /// `None` when nothing names its forge.
    pub fn resolve(root: &Path, config: &Config) -> Option<Self> {
        let forge = Forge::resolve(root, config)?;
        let token = forge.token();
        Some(Self::new(forge, token))
    }

    pub fn forge(&self) -> &Forge {
        &self.forge
    }

    /// Whether requests carry a token, without which a forge hides its private repositories.
    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    /// The account behind a commit, when the forge can tell. A release asks for each changeset,
    /// so once a request has timed out this fails at once.
    pub fn commit_author(&self, sha: &str) -> Result<Option<String>> {
        if self.timed_out.get().is_some() {
            return Err(self.error("look up a commit", "an earlier request timed out"));
        }
        match self.forge.kind {
            ForgeKind::GitLab => gitlab::commit_author(self, sha),
            ForgeKind::GitHub | ForgeKind::Forgejo | ForgeKind::Gitea => {
                rest::commit_author(self, sha)
            }
        }
    }

    /// Whether `login` has a single commit in the repository. Only GitHub can tell, and only a
    /// client with a token asks.
    pub fn is_first_contribution(&self, login: &str) -> Result<bool> {
        match self.forge.kind {
            ForgeKind::GitHub if self.has_token() => rest::is_first_contribution(self, login),
            _ => Ok(false),
        }
    }

    /// The published release of `tag`. A draft is none.
    pub fn release(&self, tag: &str) -> Result<Option<Release>> {
        match self.forge.kind {
            ForgeKind::GitLab => gitlab::release(self, tag),
            ForgeKind::GitHub | ForgeKind::Forgejo | ForgeKind::Gitea => rest::release(self, tag),
        }
    }

    /// Fails when the token can never open a pull request or merge request, whatever its rights.
    /// Asks nothing of the forge, so that a run can check before it pushes a branch.
    pub(crate) fn check_change_request_token(&self) -> Result<()> {
        match self.forge.kind {
            ForgeKind::GitLab => gitlab::check_merge_request_token(self),
            ForgeKind::GitHub | ForgeKind::Forgejo | ForgeKind::Gitea => Ok(()),
        }
    }

    /// Opens the pull request or merge request from `head` into `base`, or updates the open one.
    pub fn ensure_change_request(
        &self,
        head: &str,
        base: &str,
        title: &str,
        body: &str,
    ) -> Result<ChangeRequest> {
        match self.forge.kind {
            ForgeKind::GitLab => gitlab::ensure_merge_request(self, head, base, title, body),
            ForgeKind::GitHub | ForgeKind::Forgejo | ForgeKind::Gitea => {
                rest::ensure_pull_request(self, head, base, title, body)
            }
        }
    }

    /// The pull request or merge request `number` of the repository.
    pub fn change_request(&self, number: u64) -> Result<ChangeRequestDetails> {
        match self.forge.kind {
            ForgeKind::GitLab => gitlab::merge_request(self, number),
            ForgeKind::GitHub | ForgeKind::Forgejo | ForgeKind::Gitea => {
                rest::pull_request(self, number)
            }
        }
    }

    /// The paths under `directory` that a change request adds, or moves there from elsewhere.
    pub fn added_files(&self, number: u64, directory: &str) -> Result<Vec<String>> {
        let files = match self.forge.kind {
            ForgeKind::GitLab => gitlab::added_files(self, number)?,
            ForgeKind::GitHub | ForgeKind::Forgejo | ForgeKind::Gitea => {
                rest::added_files(self, number)?
            }
        };
        let is_inside = |path: &String| Path::new(path).starts_with(directory);
        Ok(files
            .into_iter()
            .filter(|file| {
                is_inside(&file.path) && !file.moved_from.as_ref().is_some_and(is_inside)
            })
            .map(|file| file.path)
            .collect())
    }

    /// The text of the file at `path` in `commit`, of at most `max_bytes`. The commit can be the head
    /// of a fork's change request, which its forge also keeps in the repository the request goes to.
    pub fn file_at(&self, path: &str, commit: &str, max_bytes: usize) -> Result<FileText> {
        match self.forge.kind {
            ForgeKind::GitLab => gitlab::file_at(self, path, commit, max_bytes),
            ForgeKind::GitHub | ForgeKind::Forgejo | ForgeKind::Gitea => {
                rest::file_at(self, path, commit, max_bytes)
            }
        }
    }

    /// Keeps one comment that starts with `marker` on a change request: creates it, or updates
    /// the one the account of the token wrote, when the text differs.
    ///
    /// Anyone can write the marker, so a comment by someone else is left alone, whatever it says.
    /// When a comment has the marker and the forge does not say whose token this is, nothing is
    /// written: it may be ours, and a new one at each run would pile up.
    pub fn upsert_comment(&self, number: u64, marker: &str, text: &str) -> Result<CommentOutcome> {
        let on_gitlab = self.forge.kind == ForgeKind::GitLab;
        if on_gitlab {
            gitlab::check_comment_token(self)?;
        }
        let body = format!("{marker}\n{text}");
        let body = if on_gitlab {
            gitlab::without_quick_actions(&body)
        } else {
            body
        };

        let mut marked = if on_gitlab {
            gitlab::comments(self, number)?
        } else {
            rest::comments(self, number)?
        };
        marked.retain(|comment| comment.body.starts_with(marker));
        let ours = if marked.is_empty() {
            None
        } else {
            let account = self.account()?;
            marked
                .into_iter()
                .find(|comment| comment.author.as_deref() == Some(account))
        };

        let id = match ours {
            Some(ours) if is_same_text(&ours.body, &body) => return Ok(CommentOutcome::Unchanged),
            ours => ours.map(|comment| comment.id),
        };
        if on_gitlab {
            gitlab::write_comment(self, number, id, &body)?;
        } else {
            rest::write_comment(self, number, id, &body)?;
        }
        Ok(match id {
            Some(_) => CommentOutcome::Updated,
            None => CommentOutcome::Created,
        })
    }

    /// The approval the account of the token gave a change request, unless it was taken back or is
    /// outdated: Forgejo and Gitea can stop counting one once there are new commits.
    pub fn own_approval(&self, number: u64) -> Result<Option<Approval>> {
        match self.forge.kind {
            ForgeKind::GitLab => gitlab::own_approval(self, number),
            ForgeKind::GitHub | ForgeKind::Forgejo | ForgeKind::Gitea => {
                let approvals = rest::own_approvals(self, number)?;
                let current = approvals.iter().rfind(|review| !review.stale);
                Ok(current.map(|review| Approval {
                    review: Some(review.id),
                }))
            }
        }
    }

    /// Whether an approval by the account of the token would count. GitHub does not tell, so there
    /// it is always true.
    pub fn can_approve(&self, number: u64) -> Result<bool> {
        match self.forge.kind {
            ForgeKind::GitHub => Ok(true),
            ForgeKind::GitLab => gitlab::can_approve(self, number),
            ForgeKind::Forgejo | ForgeKind::Gitea => rest::can_approve(self, number),
        }
    }

    /// Approves a change request, of which `commit` is the last one the caller has read. GitLab
    /// refuses when there is a newer one. Forgejo and Gitea mark the approval as outdated if the push
    /// changed the diff, Forgejo a few seconds later. They dismiss the one the account gave before.
    pub fn approve(&self, number: u64, commit: &str) -> Result<Approval> {
        match self.forge.kind {
            ForgeKind::GitLab => gitlab::approve(self, number, commit),
            ForgeKind::GitHub | ForgeKind::Forgejo | ForgeKind::Gitea => {
                rest::approve(self, number, commit)
            }
        }
    }

    /// Takes back every approval the account of the token gave a change request. Only GitHub keeps
    /// the `reason`.
    pub fn withdraw_approval(&self, number: u64, reason: &str) -> Result<()> {
        match self.forge.kind {
            ForgeKind::GitLab => gitlab::withdraw_approval(self, number),
            ForgeKind::GitHub | ForgeKind::Forgejo | ForgeKind::Gitea => {
                rest::withdraw_approvals(self, number, reason)
            }
        }
    }

    /// The login of the account the token acts as. Asked once per client.
    pub(super) fn account(&self) -> Result<&str> {
        if let Some(account) = self.account.get() {
            return Ok(account);
        }
        let account = match self.forge.kind {
            // `GET /user` refuses the token of a GitHub Actions job.
            ForgeKind::GitHub => github::viewer(self)?,
            ForgeKind::GitLab => gitlab::account(self)?,
            ForgeKind::Forgejo | ForgeKind::Gitea => rest::account(self)?,
        };
        Ok(self.account.get_or_init(|| account))
    }

    /// Brings the release of a tag to its published state with every asset attached, whatever an
    /// earlier run left. A new release is only public once all of them are. An asset that fails
    /// does not stop the others, see [`ReleaseOutcome::failed`].
    pub fn ensure_release(&self, request: &ReleaseRequest<'_>) -> Result<ReleaseOutcome> {
        match self.forge.kind {
            ForgeKind::GitLab => gitlab::ensure_release(self, request),
            ForgeKind::GitHub | ForgeKind::Forgejo | ForgeKind::Gitea => {
                rest::ensure_release(self, request)
            }
        }
    }

    /// Opens a GitHub Discussion for the release of `tag`, in the category whose slug is
    /// `category`, else in `announcements`, else in the first one. GitHub only.
    pub fn announce_release(&self, tag: &str, body: &str, category: Option<&str>) -> Result<()> {
        self.on_github("open a discussion")?;
        github::open_discussion(self, tag, body, category)
    }

    /// Stores `content` as a git blob and returns its ID. Text goes inline in the tree instead,
    /// as [`TreeSource::Content`](super::TreeSource::Content). GitHub only.
    pub fn create_blob(&self, content: &[u8]) -> Result<String> {
        self.on_github("create a git blob")?;
        github::create_blob(self, content)
    }

    /// Commits `entries` on top of `parent`, whose tree is `base_tree`, and returns the commit
    /// ID. GitHub signs a commit it creates this way as the token's identity, such as a GitHub
    /// App. GitHub only.
    ///
    /// Git names a tree after its content, so the tree GitHub builds must be `local_tree`, the one
    /// of the commit this recreates. If it is not, nothing is committed.
    pub fn create_commit(
        &self,
        message: &str,
        parent: &str,
        base_tree: &str,
        local_tree: &str,
        entries: &[TreeEntry],
    ) -> Result<String> {
        self.on_github("create a git commit")?;
        github::create_commit(self, message, parent, base_tree, local_tree, entries)
    }

    /// Points `branch` at `sha` in one update, creating the branch when it does not exist.
    /// GitHub only.
    pub fn force_branch(&self, branch: &str, sha: &str) -> Result<()> {
        self.on_github("update a branch")?;
        github::force_branch(self, branch, sha)
    }

    fn on_github(&self, action: &str) -> Result<()> {
        match self.forge.kind {
            ForgeKind::GitHub => Ok(()),
            _ => Err(self.error(action, "only GitHub has this API")),
        }
    }

    /// Asked once per client.
    pub fn repository(&self) -> Result<&Repository> {
        if let Some(repository) = self.repository.get() {
            return Ok(repository);
        }
        let repository = match self.forge.kind {
            ForgeKind::GitLab => gitlab::repository(self)?,
            ForgeKind::GitHub | ForgeKind::Forgejo | ForgeKind::Gitea => rest::repository(self)?,
        };
        Ok(self.repository.get_or_init(|| repository))
    }

    /// Checks that the name, which comes from the API and becomes a path, is a file name.
    pub(crate) fn check_name(&self, asset: &Asset) -> Result<()> {
        let name = &asset.name;
        if Path::new(name).file_name() == Some(name.as_ref()) {
            return Ok(());
        }
        Err(self.forge_error(&format!(
            "the release asset '{name}' has a name that is not a file name"
        )))
    }

    /// Saves `asset` in `dir` under its own name, and checks it against the digest the forge
    /// gives, if any.
    pub fn download(&self, asset: &Asset, dir: &Path) -> Result<Download> {
        self.check_name(asset)?;
        let name = &asset.name;
        let action = format!("download the release asset '{name}'");
        let mut response = self.follow(&asset.download_url, &action)?;

        let path = dir.join(name);
        let mut file = Hashed {
            file: File::create(&path)?,
            hasher: Sha256::new(),
        };
        response
            .copy_to(&mut file)
            .map_err(|e| self.error(&action, describe(e)))?;
        let sha256: String = file
            .hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if let Some(expected) = &asset.sha256
            && !sha256.eq_ignore_ascii_case(expected)
        {
            return Err(self.forge_error(&format!(
                "download of the release asset '{name}' failed: its sha256 is {sha256}, and the release says {expected}"
            )));
        }
        Ok(Download { path, sha256 })
    }

    /// Reads `url` through any redirect. The token goes to the instance alone, not to the
    /// object storage it redirects to, nor to an address elsewhere that a release names.
    fn follow(&self, url: &str, action: &str) -> Result<Response> {
        let mut url = Url::parse(url)
            .map_err(|e| self.error(action, format!("its address is not a URL: {e}")))?;
        let mut on_instance = [&self.forge.api_url, &self.forge.web_url]
            .iter()
            .any(|root| Url::parse(root).is_ok_and(|root| root.origin() == url.origin()));
        for _ in 0..=MAX_REDIRECTS {
            let request = self
                .http(action)?
                .get(url)
                .header(header::ACCEPT, "application/octet-stream")
                .timeout(TRANSFER_TIMEOUT);
            let request = if on_instance {
                self.authenticated(request)
            } else {
                request
            };
            let response = request
                .send()
                .map_err(|e| self.error(action, describe(e)))?;
            let status = response.status();
            if status.is_success() {
                return Ok(response);
            }
            let location = response
                .headers()
                .get(header::LOCATION)
                .filter(|_| status.is_redirection())
                .and_then(|location| location.to_str().ok())
                .and_then(|location| response.url().join(location).ok());
            // A storage's error page can hold the signature of the address, so it stays out.
            url = location.ok_or_else(|| {
                // Forgejo lets a job's token read a private release, but not download its assets.
                let refused = self.forge.kind == ForgeKind::Forgejo
                    && status == StatusCode::NOT_FOUND
                    && on_instance
                    && self.has_token();
                let hint = if refused {
                    ". If this repository is private and the token is the job's own, set FORGEJO_TOKEN in the env of this step (github-token in the Action) to an access token that can read the repository."
                } else {
                    ""
                };
                self.error(action, format!("{status}{hint}"))
            })?;
            on_instance = false;
        }
        Err(self.error(action, "too many redirects"))
    }

    /// This client without its token.
    pub(crate) fn anonymous(&self) -> Self {
        Self {
            http: self.http.clone(),
            forge: self.forge.clone(),
            token: None,
            repository: OnceLock::new(),
            account: OnceLock::new(),
            timed_out: self.timed_out.clone(),
        }
    }

    fn http(&self, action: &str) -> Result<&Client> {
        if let Some(http) = self.http.get() {
            return Ok(http);
        }
        // A redirect is followed within the instance and no further: reqwest drops
        // `Authorization` on the way to another host, but not the headers of GitLab's tokens.
        let within_the_instance = redirect::Policy::custom(|attempt| {
            let previous = attempt.previous();
            let same_origin = previous
                .last()
                .is_some_and(|from| from.origin() == attempt.url().origin());
            if same_origin && previous.len() <= MAX_REDIRECTS {
                attempt.follow()
            } else {
                attempt.stop()
            }
        });
        let http = Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(within_the_instance)
            .user_agent(crate::USER_AGENT)
            .build()
            .map_err(|e| self.error(action, format!("no HTTP client: {}", describe(e))))?;
        Ok(self.http.get_or_init(|| http))
    }

    fn authenticated(&self, request: RequestBuilder) -> RequestBuilder {
        let request = match self.forge.kind {
            ForgeKind::GitHub => request.header("X-GitHub-Api-Version", "2022-11-28"),
            _ => request,
        };
        match (self.forge.kind, &self.token) {
            (ForgeKind::GitHub, Some(Token::Access(token))) => request.bearer_auth(token),
            (ForgeKind::Forgejo | ForgeKind::Gitea, Some(Token::Access(token))) => {
                request.header(header::AUTHORIZATION, format!("token {token}"))
            }
            // The header every GitLab endpoint documents, the package registry included.
            (ForgeKind::GitLab, Some(Token::Access(token))) => {
                request.header("PRIVATE-TOKEN", token)
            }
            (ForgeKind::GitLab, Some(Token::GitLabJob(token))) => {
                request.header("JOB-TOKEN", token)
            }
            (_, Some(Token::GitLabJob(_)) | None) => request,
        }
    }

    /// Reads `url`, which the caller builds with [`Self::api_url`]. `action` completes
    /// "failed to …".
    pub(super) fn json<T: DeserializeOwned>(&self, url: Url, action: &str) -> Result<T> {
        self.parsed(self.get(url, action)?, action)
    }

    /// The file that the API gives at `url`. The rest of an answer that is too long stays unread.
    pub(super) fn file(&self, url: Url, action: &str, max_bytes: usize) -> Result<FileText> {
        #[derive(Deserialize)]
        struct FileAnswer {
            content: Option<String>,
        }

        // Base64 on several lines, and what the API says of the file.
        let longest = max_bytes
            .saturating_add(max_bytes / 2)
            .saturating_add(64 * 1024);
        let unreadable =
            |cause: &dyn fmt::Display| self.error(action, format!("unexpected response: {cause}"));
        let mut answer = Vec::new();
        self.successful(self.get(url, action)?, action)?
            .take(longest as u64)
            .read_to_end(&mut answer)
            .map_err(|e| unreadable(&e))?;
        if answer.len() >= longest {
            return Ok(FileText::TooLong);
        }
        let file: FileAnswer = serde_json::from_slice(&answer).map_err(|e| unreadable(&e))?;
        let Some(content) = file.content else {
            return Ok(FileText::NotAFile);
        };
        let text = decoded_text(&content).map_err(|e| self.error(action, e))?;
        Ok(if text.len() > max_bytes {
            FileText::TooLong
        } else {
            FileText::Text(text)
        })
    }

    /// Like [`Self::json`], with any status of `absent` read as "there is none".
    pub(super) fn json_unless<T: DeserializeOwned>(
        &self,
        url: Url,
        action: &str,
        absent: &[StatusCode],
    ) -> Result<Option<T>> {
        let response = self.get(url, action)?;
        if absent.contains(&response.status()) {
            return Ok(None);
        }
        self.parsed(response, action).map(Some)
    }

    /// Reads every page of the list at `url`. A list cut short would look complete, so one that
    /// is too long is an error. `hint` is for [`Self::parsed_or_hint`].
    pub(super) fn every_page<T: DeserializeOwned + PartialEq>(
        &self,
        url: &Url,
        action: &str,
        hint: Option<&str>,
    ) -> Result<Vec<T>> {
        let mut items: Vec<T> = Vec::new();
        for page in 1..=MAX_LIST_PAGES {
            // Each forge reads one of the two sizes, and may give fewer.
            let url = with_query(
                url.clone(),
                &[
                    ("per_page", "100"),
                    ("limit", "50"),
                    ("page", &page.to_string()),
                ],
            );
            // After the last page of files, Forgejo answers `null`.
            let next: Option<Vec<T>> = self.parsed_or_hint(self.get(url, action)?, action, hint)?;
            let next = next.unwrap_or_default();
            // Forgejo and Gitea give all the comments at once, whatever the page.
            if next.is_empty() || items.ends_with(&next) {
                return Ok(items);
            }
            items.extend(next);
        }
        Err(self.error(action, "the list is too long to read"))
    }

    /// Reads `url`, again when the forge has a passing trouble. Writes are never sent twice, which
    /// could leave two comments.
    fn get(&self, url: Url, action: &str) -> Result<Response> {
        for _ in 0..READ_RETRIES {
            let answer = self.answer(self.request(Method::GET, url.clone(), action)?, action);
            let is_final = match &answer {
                Ok(response) => !response.status().is_server_error(),
                Err(_) => self.timed_out.get().is_some(),
            };
            if is_final {
                return answer;
            }
        }
        self.answer(self.request(Method::GET, url, action)?, action)
    }

    /// Sends `payload` and reads the answer.
    pub(super) fn write<T: DeserializeOwned>(
        &self,
        method: Method,
        url: Url,
        payload: &impl Serialize,
        action: &str,
    ) -> Result<T> {
        let request = self.request(method, url, action)?.json(payload);
        self.parsed(self.answer(request, action)?, action)
    }

    /// Sends the file of `asset` to `url`.
    pub(super) fn upload(&self, method: Method, url: Url, asset: &ReleaseAsset) -> Result<()> {
        let action = "upload a release asset";
        let file = File::open(&asset.path).map_err(|e| io_error_with_path(e, &asset.path))?;
        let request = self
            .request(method, url, action)?
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .timeout(TRANSFER_TIMEOUT)
            .body(file);
        self.send(request, action)
    }

    /// A request to the API, with what authenticates it.
    pub(super) fn request(&self, method: Method, url: Url, action: &str) -> Result<RequestBuilder> {
        let request = self.authenticated(self.http(action)?.request(method, url));
        Ok(match self.forge.kind {
            ForgeKind::GitHub => request.header(header::ACCEPT, "application/vnd.github+json"),
            _ => request,
        })
    }

    /// Sends a request whose answer says nothing more than its status.
    pub(super) fn send(&self, request: RequestBuilder, action: &str) -> Result<()> {
        self.successful(self.answer(request, action)?, action)
            .map(drop)
    }

    /// The response to a request, whatever its status.
    pub(super) fn answer(&self, request: RequestBuilder, action: &str) -> Result<Response> {
        request.send().map_err(|e| {
            if e.is_timeout() {
                let _ = self.timed_out.set(());
            }
            self.error(action, describe(e))
        })
    }

    pub(super) fn parsed<T: DeserializeOwned>(
        &self,
        response: Response,
        action: &str,
    ) -> Result<T> {
        self.successful(response, action)?
            .json()
            .map_err(|e| self.error(action, format!("unexpected response: {}", describe(e))))
    }

    /// Like [`Self::parsed`], with `hint` after the error when the forge refuses to answer the token.
    pub(super) fn parsed_or_hint<T: DeserializeOwned>(
        &self,
        response: Response,
        action: &str,
        hint: Option<&str>,
    ) -> Result<T> {
        let is_refused = matches!(
            response.status(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
        );
        self.parsed(response, action)
            .map_err(|error| match (error, hint) {
                (SampoError::Forge(message), Some(hint)) if is_refused => {
                    SampoError::Forge(format!("{message}. {hint}"))
                }
                (error, _) => error,
            })
    }

    pub(super) fn successful(&self, response: Response, action: &str) -> Result<Response> {
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        if let Some(location) = response.headers().get(header::LOCATION) {
            let location = location.to_str().unwrap_or_default();
            let location = location.split(['?', '#']).next().unwrap_or_default();
            return Err(self.error(
                action,
                format!("{status}: the API redirects to {location}, which is not followed"),
            ));
        }
        // Before the cut, which could leave half a token.
        let body = self.redacted(&response.text().unwrap_or_default());
        let detail: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
        let detail: String = detail.chars().take(300).collect();
        Err(self.error(action, format!("{status}: {detail}")))
    }

    /// The API root followed by `segments`, each one escaped: a tag or a GitLab project path
    /// holds slashes that are not separators.
    pub(super) fn api_url<'a>(&self, segments: impl IntoIterator<Item = &'a str>) -> Result<Url> {
        let root = &self.forge.api_url;
        let invalid = |cause: &dyn fmt::Display| self.error("reach the API", cause);
        let mut url = Url::parse(root).map_err(|e| invalid(&format_args!("{root}: {e}")))?;
        url.path_segments_mut()
            .map_err(|()| invalid(&format_args!("{root} cannot hold a path")))?
            .pop_if_empty()
            .extend(segments);
        Ok(url)
    }

    pub(super) fn has_job_token(&self) -> bool {
        matches!(self.token, Some(Token::GitLabJob(_)))
    }

    pub(super) fn error(&self, action: &str, cause: impl fmt::Display) -> SampoError {
        self.forge_error(&format!(
            "failed to {action} on {} ({}): {cause}",
            self.forge.kind, self.forge.repository
        ))
    }

    /// Every error of this client goes through here.
    fn forge_error(&self, message: &str) -> SampoError {
        SampoError::Forge(self.redacted(message))
    }

    /// `text` without the token, which a forge can repeat: Forgejo quotes the one it refuses.
    pub(crate) fn redacted(&self, text: &str) -> String {
        match &self.token {
            // A header loses the spaces around its value.
            Some(Token::Access(token) | Token::GitLabJob(token)) if !token.trim().is_empty() => {
                text.replace(token.trim(), "***")
            }
            _ => text.to_string(),
        }
    }
}

/// Whether a forge stored `sent` as `stored`: they can change line endings and trim the end.
fn is_same_text(stored: &str, sent: &str) -> bool {
    stored.replace("\r\n", "\n").trim_end() == sent.replace("\r\n", "\n").trim_end()
}

/// The text of a file the API gives in base64, on several lines on some forges.
fn decoded_text(content: &str) -> std::result::Result<String, base64::DecodeError> {
    let encoded: String = content.split_ascii_whitespace().collect();
    let bytes = BASE64_STANDARD.decode(encoded)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

struct Hashed {
    file: File,
    hasher: Sha256,
}

impl Write for Hashed {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let written = self.file.write(buffer)?;
        self.hasher.update(&buffer[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// `error` with its root cause, and without its URL, whose query can sign for a download.
fn describe(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut root: &dyn Error = &error;
    while let Some(source) = root.source() {
        root = source;
    }
    let (summary, cause) = (error.to_string(), root.to_string());
    if summary.contains(&cause) {
        summary
    } else {
        format!("{summary}: {cause}")
    }
}

/// A sha256 as a forge gives it, or `None` when it is something else.
pub(super) fn checked_sha256(hex: &str) -> Option<String> {
    (hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| hex.to_string())
}

/// `url` with a query string. `RequestBuilder::query` sits behind a reqwest feature the
/// workspace does not enable.
pub(super) fn with_query(mut url: Url, pairs: &[(&str, &str)]) -> Url {
    url.query_pairs_mut().extend_pairs(pairs);
    url
}
