//! GitHub's REST API, and the Forgejo and Gitea APIs modelled on it.

use super::ForgeKind;
use super::client::{
    Approval, Asset, ChangeRequest, ChangeRequestDetails, Comment, FileText, ForgeClient, NewFile,
    Release, ReleaseAsset, ReleaseOutcome, ReleaseRequest, ReleaseState, Repository,
    checked_sha256, with_query,
};
use crate::errors::{Result, SampoError};
use reqwest::{Method, StatusCode, Url};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Value, json};

/// Contributors and open pull requests are searched this far.
const MAX_PAGES: u32 = 20;

#[derive(Deserialize)]
struct CommitAnswer {
    /// Null when the email of the commit belongs to no account.
    author: Option<Account>,
}

#[derive(Deserialize, PartialEq)]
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

#[derive(Deserialize)]
struct PullRequest {
    number: u64,
    head: Branch,
    base: Branch,
}

#[derive(Deserialize)]
struct Branch {
    #[serde(rename = "ref")]
    name: String,
    /// Null once a fork is deleted.
    repo: Option<BranchRepository>,
}

#[derive(Deserialize, PartialEq)]
struct BranchRepository {
    full_name: String,
}

#[derive(Deserialize)]
struct PullRequestAnswer {
    body: Option<String>,
    head: Head,
    base: Branch,
}

#[derive(Deserialize)]
struct Head {
    sha: String,
    #[serde(flatten)]
    branch: Branch,
}

#[derive(Deserialize, PartialEq)]
struct ChangedFile {
    filename: String,
    previous_filename: Option<String>,
    status: String,
}

#[derive(Deserialize)]
struct PullRequestPage {
    html_url: String,
}

/// What completing a release needs of it. [`ReleaseAnswer`] is what reading one does.
#[derive(Deserialize)]
struct ReleaseToComplete {
    id: u64,
    tag_name: String,
    upload_url: String,
    #[serde(default)]
    draft: bool,
    /// GitHub only, and absent on GitHub Enterprise Server versions without immutable releases.
    #[serde(default)]
    immutable: bool,
    #[serde(default)]
    assets: Vec<ExistingAsset>,
}

#[derive(Deserialize)]
struct ExistingAsset {
    /// Only an unfinished upload is addressed by it.
    #[serde(default)]
    id: u64,
    name: String,
    /// GitHub only: `uploaded` once the upload completed. Forgejo and Gitea list finished uploads
    /// alone.
    state: Option<String>,
}

impl ExistingAsset {
    fn is_uploaded(&self) -> bool {
        self.state
            .as_deref()
            .is_none_or(|state| state == "uploaded")
    }
}

/// A URL under the repository.
pub(super) fn repository_url(client: &ForgeClient, segments: &[&str]) -> Result<Url> {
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

pub(super) fn ensure_pull_request(
    client: &ForgeClient,
    head: &str,
    base: &str,
    title: &str,
    body: &str,
) -> Result<ChangeRequest> {
    // The forges disagree on the status and the wording of a duplicate, so the open pull request
    // is looked for first.
    if let Some(number) = open_pull_request(client, head, base)? {
        return update_pull_request(client, number, title, body);
    }
    let opened = write_pull_request(
        client,
        Method::POST,
        repository_url(client, &["pulls"])?,
        &json!({ "title": title, "body": body, "head": head, "base": base }),
        "open the pull request",
    );
    match opened {
        Ok(pull) => Ok(ChangeRequest {
            url: pull.html_url,
            created: true,
        }),
        // Another run may have opened it since the lookup.
        Err(refusal) => match open_pull_request(client, head, base) {
            Ok(Some(number)) => update_pull_request(client, number, title, body),
            _ => Err(refusal),
        },
    }
}

fn update_pull_request(
    client: &ForgeClient,
    number: u64,
    title: &str,
    body: &str,
) -> Result<ChangeRequest> {
    let pull = write_pull_request(
        client,
        Method::PATCH,
        repository_url(client, &["pulls", &number.to_string()])?,
        &json!({ "title": title, "body": body }),
        "update the pull request",
    )?;
    Ok(ChangeRequest {
        url: pull.html_url,
        created: false,
    })
}

fn write_pull_request(
    client: &ForgeClient,
    method: Method,
    url: Url,
    payload: &Value,
    action: &str,
) -> Result<PullRequestPage> {
    let response = client.answer(client.request(method, url, action)?.json(payload), action)?;
    // Forgejo lets a job's token push to a private repository, but not open a pull request there.
    let refused = client.forge().kind == ForgeKind::Forgejo
        && response.status() == StatusCode::NOT_FOUND
        && client.has_token();
    client.parsed(response, action).map_err(|error| match error {
        SampoError::Forge(message) if refused => SampoError::Forge(format!(
            "{message}. If this repository is private and the token is the job's own, set FORGEJO_TOKEN in the env of this step (github-token in the Action) to an access token that can write to the repository."
        )),
        error => error,
    })
}

/// The number of the open pull request from `head` into `base`, both in this repository.
///
/// Each forge ignores the filters it does not know, so all are sent and the answer is checked:
/// GitHub wants `head=owner:branch`, Forgejo reads `head` and `base` as branch names from 16.0
/// only, and Gitea filters on `base_branch` alone.
fn open_pull_request(client: &ForgeClient, head: &str, base: &str) -> Result<Option<u64>> {
    let forge = client.forge();
    let head_filter = match forge.kind {
        ForgeKind::GitHub => {
            let owner = forge.repository.split('/').next().unwrap_or_default();
            format!("{owner}:{head}")
        }
        _ => head.to_string(),
    };
    let pulls = repository_url(client, &["pulls"])?;
    for page in 1..=MAX_PAGES {
        let url = with_query(
            pulls.clone(),
            &[
                ("state", "open"),
                ("head", &head_filter),
                ("base", base),
                ("base_branch", base),
                ("per_page", "100"),
                ("limit", "50"),
                ("page", &page.to_string()),
            ],
        );
        let page: Vec<PullRequest> = client.json(url, "list the open pull requests")?;
        if page.is_empty() {
            break;
        }
        // A fork's pull request can share both branch names. Its base is always this repository.
        let found = page.iter().find(|pull| {
            pull.head.name == head && pull.base.name == base && pull.head.repo == pull.base.repo
        });
        if let Some(pull) = found {
            return Ok(Some(pull.number));
        }
    }
    Ok(None)
}

pub(super) fn pull_request(client: &ForgeClient, number: u64) -> Result<ChangeRequestDetails> {
    let url = repository_url(client, &["pulls", &number.to_string()])?;
    let pull: PullRequestAnswer = client.json(url, "read the pull request")?;
    let head = pull.head.branch;
    Ok(ChangeRequestDetails {
        from_fork: head.repo != pull.base.repo || is_agit_branch(&head.name),
        head_branch: head.name,
        base_branch: pull.base.name,
        head_commit: pull.head.sha,
        body: pull.body.unwrap_or_default(),
    })
}

/// Whether a pull request has no branch at its head. Forgejo and Gitea open one for anyone who
/// pushes to `refs/for/<base>` (AGit), and name the repository itself as its origin.
pub(crate) fn is_agit_branch(head_ref: &str) -> bool {
    head_ref.starts_with("refs/pull/")
}

pub(super) fn added_files(client: &ForgeClient, number: u64) -> Result<Vec<NewFile>> {
    let url = repository_url(client, &["pulls", &number.to_string(), "files"])?;
    let files: Vec<ChangedFile> =
        client.every_page(&url, "list the files of the pull request", None)?;
    Ok(files
        .into_iter()
        .filter(|file| {
            file.status == "added" || file.status == "renamed" && file.previous_filename.is_some()
        })
        .map(|file| NewFile {
            path: file.filename,
            moved_from: file.previous_filename,
        })
        .collect())
}

pub(super) fn file_at(
    client: &ForgeClient,
    path: &str,
    commit: &str,
    max_bytes: usize,
) -> Result<FileText> {
    let segments: Vec<&str> = ["contents"].into_iter().chain(path.split('/')).collect();
    let url = with_query(repository_url(client, &segments)?, &[("ref", commit)]);
    client.file(url, &format!("read {path:?} at {commit}"), max_bytes)
}

pub(super) fn comments(client: &ForgeClient, number: u64) -> Result<Vec<Comment>> {
    #[derive(Deserialize, PartialEq)]
    struct CommentAnswer {
        id: u64,
        user: Option<Account>,
        body: Option<String>,
    }

    let url = repository_url(client, &["issues", &number.to_string(), "comments"])?;
    let comments: Vec<CommentAnswer> =
        client.every_page(&url, "list the comments of the pull request", None)?;
    Ok(comments
        .into_iter()
        .map(|comment| Comment {
            id: comment.id,
            author: comment.user.map(|user| user.login),
            body: comment.body.unwrap_or_default(),
        })
        .collect())
}

/// Updates the comment `id`, or creates one.
pub(super) fn write_comment(
    client: &ForgeClient,
    number: u64,
    id: Option<u64>,
    body: &str,
) -> Result<()> {
    let (method, url) = match id {
        Some(id) => (
            Method::PATCH,
            repository_url(client, &["issues", "comments", &id.to_string()])?,
        ),
        None => (
            Method::POST,
            repository_url(client, &["issues", &number.to_string(), "comments"])?,
        ),
    };
    client
        .write::<IgnoredAny>(
            method,
            url,
            &json!({ "body": body }),
            "comment on the pull request",
        )
        .map(drop)
}

#[derive(Deserialize, PartialEq)]
pub(super) struct Review {
    pub(super) id: u64,
    user: Option<Account>,
    state: String,
    /// On Forgejo and Gitea, where the state stays `APPROVED`. GitHub changes the state.
    #[serde(default)]
    dismissed: bool,
    /// On Forgejo and Gitea, whether it is for older commits.
    #[serde(default)]
    pub(super) stale: bool,
}

/// The approvals by the account of the token that were not dismissed, oldest first.
pub(super) fn own_approvals(client: &ForgeClient, number: u64) -> Result<Vec<Review>> {
    let url = repository_url(client, &["pulls", &number.to_string(), "reviews"])?;
    let mut reviews: Vec<Review> =
        client.every_page(&url, "list the reviews of the pull request", None)?;
    reviews.retain(|review| review.state == "APPROVED" && !review.dismissed);
    if reviews.is_empty() {
        return Ok(Vec::new());
    }
    let account = client.account()?;
    Ok(reviews
        .into_iter()
        .filter(|review| {
            let author = review.user.as_ref();
            author.is_some_and(|author| author.login == account)
        })
        .collect())
}

/// On Forgejo and Gitea, anyone can approve, and it counts for an account that can write to the
/// repository. No one can approve their own pull request.
pub(super) fn can_approve(client: &ForgeClient, number: u64) -> Result<bool> {
    #[derive(Deserialize)]
    struct Rights {
        /// Those of the account of the token.
        permissions: Option<Permissions>,
    }
    #[derive(Deserialize)]
    struct Permissions {
        push: bool,
    }
    #[derive(Deserialize)]
    struct Authored {
        user: Option<Account>,
    }

    let action = "read what the account may do";
    let rights: Rights = client.json(repository_url(client, &[])?, action)?;
    if !rights.permissions.is_some_and(|rights| rights.push) {
        return Ok(false);
    }
    let url = repository_url(client, &["pulls", &number.to_string()])?;
    let pull: Authored = client.json(url, "read the pull request")?;
    let account = client.account()?;
    Ok(pull.user.is_none_or(|author| author.login != account))
}

pub(super) fn approve(client: &ForgeClient, number: u64, commit: &str) -> Result<Approval> {
    #[derive(Deserialize)]
    struct Review {
        id: u64,
    }

    let payload = match client.forge().kind {
        ForgeKind::GitHub => json!({ "event": "APPROVE" }),
        _ => json!({ "event": "APPROVED", "commit_id": commit }),
    };
    let review: Review = client.write(
        Method::POST,
        repository_url(client, &["pulls", &number.to_string(), "reviews"])?,
        &payload,
        "approve the pull request",
    )?;
    Ok(Approval {
        review: Some(review.id),
    })
}

/// Every approval goes, those for older commits too.
pub(super) fn withdraw_approvals(client: &ForgeClient, number: u64, reason: &str) -> Result<()> {
    const ACTION: &str = "take back the approval of the pull request";

    let number_segment = number.to_string();
    for review in own_approvals(client, number)? {
        let id = review.id.to_string();
        let review = ["pulls", &number_segment, "reviews", &id];
        let request = match client.forge().kind {
            ForgeKind::GitHub => {
                let url = repository_url(client, &[&review[..], &["dismissals"]].concat())?;
                let request = client.request(Method::PUT, url, ACTION)?;
                request.json(&json!({ "message": reason }))
            }
            // To dismiss a review takes an administrator there. Its author can delete it.
            _ => client.request(Method::DELETE, repository_url(client, &review)?, ACTION)?,
        };
        let response = client.answer(request, ACTION)?;
        // Someone else was faster.
        if !matches!(
            response.status(),
            StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY
        ) {
            client.successful(response, ACTION)?;
        }
    }
    Ok(())
}

pub(super) fn account(client: &ForgeClient) -> Result<String> {
    let account: Account = client.json(client.api_url(["user"])?, "read whose token this is")?;
    Ok(account.login)
}

pub(super) fn ensure_release(
    client: &ForgeClient,
    request: &ReleaseRequest<'_>,
) -> Result<ReleaseOutcome> {
    let release = match find_release(client, request.tag)? {
        Some(release) => release,
        None => {
            // A published release takes no more assets once immutable releases are on, so a
            // release with assets stays a draft until they are all uploaded.
            let draft = !request.assets.is_empty();
            let created = client.write(
                Method::POST,
                repository_url(client, &["releases"])?,
                &json!({
                    "tag_name": request.tag,
                    "name": request.tag,
                    "body": request.body,
                    "draft": draft,
                    "prerelease": request.prerelease,
                }),
                "create the release",
            );
            match created {
                Ok(_) if !draft => {
                    return Ok(ReleaseOutcome {
                        state: ReleaseState::Published,
                        added: Vec::new(),
                        failed: Vec::new(),
                    });
                }
                Ok(release) => release,
                // Another run may have published it since the lookup. A draft that new is one it
                // is still filling.
                Err(refusal) => match find_release(client, request.tag) {
                    Ok(Some(release)) if !release.draft => release,
                    _ => return Err(refusal),
                },
            }
        }
    };

    let missing: Vec<&ReleaseAsset> = request
        .assets
        .iter()
        .filter(|asset| {
            let mut existing = release.assets.iter();
            !existing.any(|existing| existing.name == asset.name && existing.is_uploaded())
        })
        .collect();
    if !release.draft && release.immutable && !missing.is_empty() {
        let names: Vec<String> = missing
            .iter()
            .map(|asset| format!("'{}'", asset.name))
            .collect();
        return Err(client.error(
            "complete the release",
            format!(
                "the release is published and immutable, so it takes no more assets ({}); only a new version can carry them",
                names.join(", ")
            ),
        ));
    }

    let (mut added, mut failed) = (Vec::new(), Vec::new());
    for asset in missing {
        match add_asset(client, &release, asset) {
            Ok(()) => added.push(asset.name.clone()),
            Err(error) => failed.push((asset.name.clone(), error)),
        }
    }
    let state = if !release.draft {
        ReleaseState::AlreadyPublished
    } else if failed.is_empty() {
        client.write::<IgnoredAny>(
            Method::PATCH,
            repository_url(client, &["releases", &release.id.to_string()])?,
            &json!({ "draft": false }),
            "publish the release",
        )?;
        ReleaseState::Published
    } else {
        ReleaseState::Unpublished
    };
    Ok(ReleaseOutcome {
        state,
        added,
        failed,
    })
}

/// The release of a tag, published or draft.
fn find_release(client: &ForgeClient, tag: &str) -> Result<Option<ReleaseToComplete>> {
    let by_tag = repository_url(client, &["releases", "tags", tag])?;
    let found = client.json_unless(by_tag, "look for the release", &[StatusCode::NOT_FOUND])?;
    if found.is_some() || client.forge().kind != ForgeKind::GitHub {
        return Ok(found);
    }
    // GitHub never returns a draft by tag: it is searched among the 100 latest releases.
    let latest = with_query(
        repository_url(client, &["releases"])?,
        &[("per_page", "100")],
    );
    let latest: Vec<ReleaseToComplete> = client.json(latest, "list the releases")?;
    Ok(latest
        .into_iter()
        .find(|release| release.draft && release.tag_name == tag))
}

fn add_asset(
    client: &ForgeClient,
    release: &ReleaseToComplete,
    asset: &ReleaseAsset,
) -> Result<()> {
    // An upload that broke off holds its name on GitHub until it is deleted.
    for unfinished in release.assets.iter().filter(|a| a.name == asset.name) {
        const ACTION: &str = "delete an unfinished release asset";
        let id = unfinished.id.to_string();
        let url = repository_url(client, &["releases", "assets", &id])?;
        client.send(client.request(Method::DELETE, url, ACTION)?, ACTION)?;
    }
    let url = match client.forge().kind {
        // GitHub takes uploads on a domain of its own, which it names in a URI template.
        ForgeKind::GitHub => {
            let url = release.upload_url.split('{').next().unwrap_or_default();
            Url::parse(url).map_err(|e| {
                client.error(
                    "upload a release asset",
                    format!("invalid address {url}: {e}"),
                )
            })?
        }
        _ => repository_url(client, &["releases", &release.id.to_string(), "assets"])?,
    };
    client.upload(
        Method::POST,
        with_query(url, &[("name", &asset.name)]),
        asset,
    )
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
