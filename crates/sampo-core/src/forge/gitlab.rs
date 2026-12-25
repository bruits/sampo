//! GitLab's REST API (v4).

use super::client::{
    Approval, Asset, ChangeRequest, ChangeRequestDetails, Comment, FileText, ForgeClient, NewFile,
    READ_RETRIES, Release, ReleaseAsset, ReleaseOutcome, ReleaseRequest, ReleaseState, Repository,
    checked_sha256, with_query,
};
use crate::errors::Result;
use reqwest::{Method, StatusCode, Url};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::thread::sleep;
use std::time::Duration;

const PER_PAGE: usize = 100;

/// A merge request took at most 0.2 seconds to get its diff on a local GitLab 19.7.
const PREPARATION: Duration = Duration::from_millis(500);

#[derive(Deserialize)]
struct MergeRequest {
    state: String,
    merged_at: Option<String>,
    author: Option<Account>,
}

#[derive(Deserialize, PartialEq)]
struct Account {
    username: String,
}

#[derive(Deserialize)]
struct ReleaseAnswer {
    #[serde(default)]
    assets: Assets,
}

#[derive(Deserialize, Default)]
struct Assets {
    #[serde(default)]
    links: Vec<AssetLink>,
}

#[derive(Deserialize)]
struct AssetLink {
    name: String,
    url: String,
    link_type: Option<String>,
}

#[derive(Deserialize)]
struct Package {
    id: u64,
    name: String,
    version: Option<String>,
}

#[derive(Deserialize)]
struct PackageFile {
    file_name: String,
    file_sha256: Option<String>,
}

#[derive(Deserialize)]
struct Project {
    web_url: String,
    description: Option<String>,
}

#[derive(Deserialize)]
struct OpenMergeRequest {
    iid: u64,
    source_project_id: u64,
    target_project_id: u64,
}

#[derive(Deserialize)]
struct MergeRequestAnswer {
    description: Option<String>,
    source_branch: String,
    target_branch: String,
    sha: String,
    /// `preparing` until GitLab has computed the diff.
    detailed_merge_status: Option<String>,
    /// Null once the fork is deleted.
    source_project_id: Option<u64>,
    target_project_id: u64,
}

#[derive(Deserialize, PartialEq)]
struct Diff {
    old_path: String,
    new_path: String,
    new_file: bool,
    renamed_file: bool,
}

#[derive(Deserialize)]
struct MergeRequestPage {
    web_url: String,
}

/// A URL under the project, which goes in as one segment: `group/subgroup/project` becomes
/// `group%2Fsubgroup%2Fproject`, as the API expects.
fn project_url(client: &ForgeClient, segments: &[&str]) -> Result<Url> {
    let project = ["projects", client.forge().repository.as_str()];
    client.api_url(project.into_iter().chain(segments.iter().copied()))
}

/// GitLab commits carry a name and an email, no account. The merge request that brought the
/// commit in names one: its author.
pub(super) fn commit_author(client: &ForgeClient, sha: &str) -> Result<Option<String>> {
    let url = project_url(client, &["repository", "commits", sha, "merge_requests"])?;
    let merge_requests: Option<Vec<MergeRequest>> =
        client.json_unless(url, "look up a commit", &[StatusCode::NOT_FOUND])?;
    Ok(merge_requests
        .unwrap_or_default()
        .into_iter()
        .filter(|request| request.state == "merged")
        // The first one brought the commit in. A later one can carry it on, as from `next` to
        // `main`.
        .min_by_key(|request| (request.merged_at.is_none(), request.merged_at.clone()))
        .and_then(|request| request.author)
        .map(|author| author.username))
}

/// The assets of a GitLab release are links, with no digest of their own. A file of the
/// project's generic package registry has one.
pub(super) fn release(client: &ForgeClient, tag: &str) -> Result<Option<Release>> {
    let url = project_url(client, &["releases", tag])?;
    let Some(release): Option<ReleaseAnswer> =
        client.json_unless(url, "read the release", &[StatusCode::NOT_FOUND])?
    else {
        return Ok(None);
    };

    // The assets of a release usually share one package.
    let mut packages = HashMap::new();
    let mut assets = Vec::new();
    for link in release.assets.links {
        // A page to read, or an image in a container registry.
        if matches!(link.link_type.as_deref(), Some("runbook" | "image")) {
            continue;
        }
        let sha256 = match package_file(client, &link.url)? {
            Some([name, version, file]) => {
                let package = (name, version);
                if !packages.contains_key(&package) {
                    let digests = package_digests(client, &package.0, &package.1)?;
                    packages.insert(package.clone(), digests);
                }
                packages[&package].get(&file).cloned()
            }
            None => None,
        };
        assets.push(Asset {
            name: link.name,
            download_url: link.url.clone(),
            url: link.url,
            sha256,
        });
    }
    Ok(Some(Release { assets }))
}

/// The package, version, and file name of the generic package file `link` points at, when it is
/// one of this project's. A link that names the project by its number is not recognised.
fn package_file(client: &ForgeClient, link: &str) -> Result<Option<[String; 3]>> {
    let Ok(link) = Url::parse(link) else {
        return Ok(None);
    };
    let registry = project_url(client, &["packages", "generic"])?;
    if link.origin() != registry.origin() {
        return Ok(None);
    }
    let decoded =
        |url: &Url| -> Option<Vec<String>> { url.path_segments()?.map(percent_decoded).collect() };
    let (Some(link), Some(registry)) = (decoded(&link), decoded(&registry)) else {
        return Ok(None);
    };
    Ok(link
        .strip_prefix(registry.as_slice())
        .and_then(|file| <[String; 3]>::try_from(file.to_vec()).ok()))
}

/// A segment of a URL's path as it was before escaping, however much of it was: GitLab's own
/// tool escapes the dots of a file name.
fn percent_decoded(segment: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(segment.len());
    let mut rest = segment.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        rest = tail;
        if byte == b'%'
            && let Some((hex, tail)) = tail.split_first_chunk::<2>()
            && let Some(escaped) = std::str::from_utf8(hex)
                .ok()
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            bytes.push(escaped);
            rest = tail;
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).ok()
}

/// The sha256 of each file of a generic package, by name. Empty when the registry cannot be
/// read: the caller downloads what it has to hash.
fn package_digests(
    client: &ForgeClient,
    name: &str,
    version: &str,
) -> Result<HashMap<String, String>> {
    const ACTION: &str = "look up the package of a release asset";
    const UNREADABLE: [StatusCode; 3] = [
        StatusCode::UNAUTHORIZED,
        StatusCode::FORBIDDEN,
        StatusCode::NOT_FOUND,
    ];

    let per_page = PER_PAGE.to_string();
    let packages: Option<Vec<Package>> = client.json_unless(
        with_query(
            project_url(client, &["packages"])?,
            &[
                ("package_type", "generic"),
                ("package_name", name),
                ("package_version", version),
                ("per_page", &per_page),
            ],
        ),
        ACTION,
        &UNREADABLE,
    )?;
    let mut digests = HashMap::new();
    // GitLab matches the name loosely (`tool` also finds `tool-extras`), and ignores the version
    // before 16.6.
    let packages = packages.unwrap_or_default();
    let Some(package) = packages
        .iter()
        .find(|package| package.name == name && package.version.as_deref() == Some(version))
    else {
        return Ok(digests);
    };

    let files_url = project_url(
        client,
        &["packages", &package.id.to_string(), "package_files"],
    )?;
    for page in 1u32.. {
        let url = with_query(
            files_url.clone(),
            &[("per_page", &per_page), ("page", &page.to_string())],
        );
        let files: Vec<PackageFile> = client
            .json_unless(url, ACTION, &UNREADABLE)?
            .unwrap_or_default();
        let last_page = files.len() < PER_PAGE;
        for file in files {
            // A file uploaded twice is listed twice, oldest first, and the last one is served.
            match file.file_sha256.as_deref().and_then(checked_sha256) {
                Some(sha256) => digests.insert(file.file_name, sha256),
                None => digests.remove(&file.file_name),
            };
        }
        if last_page {
            break;
        }
    }
    Ok(digests)
}

pub(super) fn check_merge_request_token(client: &ForgeClient) -> Result<()> {
    if client.has_job_token() {
        return Err(client.error(
            "open the merge request",
            "GitLab's CI_JOB_TOKEN cannot write merge requests. Set GITLAB_TOKEN to a project, group, or personal access token with the api and write_repository scopes",
        ));
    }
    Ok(())
}

pub(super) fn ensure_merge_request(
    client: &ForgeClient,
    head: &str,
    base: &str,
    title: &str,
    body: &str,
) -> Result<ChangeRequest> {
    check_merge_request_token(client)?;

    let merge_requests = project_url(client, &["merge_requests"])?;
    let open = with_query(
        merge_requests.clone(),
        &[
            ("state", "opened"),
            ("source_branch", head),
            ("target_branch", base),
            ("per_page", &PER_PAGE.to_string()),
        ],
    );
    let open: Vec<OpenMergeRequest> = client.json(open, "list the open merge requests")?;
    // A fork's merge request can share both branch names.
    let existing = open
        .iter()
        .find(|request| request.source_project_id == request.target_project_id);
    let merge_request: MergeRequestPage = match existing {
        Some(existing) => client.write(
            Method::PUT,
            project_url(client, &["merge_requests", &existing.iid.to_string()])?,
            &json!({ "title": title, "description": body }),
            "update the merge request",
        )?,
        None => client.write(
            Method::POST,
            merge_requests,
            &json!({
                "title": title,
                "description": body,
                "source_branch": head,
                "target_branch": base,
            }),
            "open the merge request",
        )?,
    };
    Ok(ChangeRequest {
        url: merge_request.web_url,
        created: existing.is_none(),
    })
}

pub(super) fn merge_request(client: &ForgeClient, number: u64) -> Result<ChangeRequestDetails> {
    let url = project_url(client, &["merge_requests", &number.to_string()])?;
    let read =
        || -> Result<MergeRequestAnswer> { client.json(url.clone(), "read the merge request") };
    let mut request = read()?;
    // Just after GitLab creates it, the list of its files can still be empty.
    for _ in 0..READ_RETRIES {
        if request.detailed_merge_status.as_deref() != Some("preparing") {
            break;
        }
        sleep(PREPARATION);
        request = read()?;
    }
    Ok(ChangeRequestDetails {
        head_branch: request.source_branch,
        base_branch: request.target_branch,
        head_commit: request.sha,
        body: request.description.unwrap_or_default(),
        from_fork: request.source_project_id != Some(request.target_project_id),
    })
}

/// The job template has a variable of its own, because a protected `GITLAB_TOKEN` does not reach
/// merge requests.
const SET_COMMENT_TOKEN: &str = "Set GITLAB_TOKEN, or SAMPO_COMMENT_TOKEN with Sampo's job template, to a project, group, or personal access token with the api scope";

pub(super) fn added_files(client: &ForgeClient, number: u64) -> Result<Vec<NewFile>> {
    let url = project_url(client, &["merge_requests", &number.to_string(), "diffs"])?;
    // GitLab shows it the merge request, and hides these.
    let hint = client.has_job_token().then(|| {
        format!("GitLab's CI_JOB_TOKEN cannot read the files of a merge request in a private project. {SET_COMMENT_TOKEN}")
    });
    let diffs: Vec<Diff> =
        client.every_page(&url, "list the files of the merge request", hint.as_deref())?;
    Ok(diffs
        .into_iter()
        .filter(|diff| diff.new_file || diff.renamed_file)
        .map(|diff| NewFile {
            path: diff.new_path,
            moved_from: diff.renamed_file.then_some(diff.old_path),
        })
        .collect())
}

pub(super) fn file_at(
    client: &ForgeClient,
    path: &str,
    commit: &str,
    max_bytes: usize,
) -> Result<FileText> {
    let url = project_url(client, &["repository", "files", path])?;
    let url = with_query(url, &[("ref", commit)]);
    client.file(url, &format!("read {path:?} at {commit}"), max_bytes)
}

pub(super) fn check_comment_token(client: &ForgeClient) -> Result<()> {
    if client.has_job_token() {
        return Err(client.error(
            "comment on the merge request",
            format!("GitLab's CI_JOB_TOKEN cannot write comments. {SET_COMMENT_TOKEN}"),
        ));
    }
    Ok(())
}

/// `body` with every line that starts with a slash escaped, which Markdown shows as it was.
/// GitLab runs `/approve` or `/merge` on its own line as the author of the comment, and the text
/// can come from anyone who opens a merge request.
pub(super) fn without_quick_actions(body: &str) -> String {
    let body = body.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<String> = body
        .split('\n')
        .map(|line| {
            let text = line.trim_start();
            if text.starts_with('/') {
                format!("{}\\{text}", &line[..line.len() - text.len()])
            } else {
                line.to_string()
            }
        })
        .collect();
    lines.join("\n")
}

pub(super) fn comments(client: &ForgeClient, number: u64) -> Result<Vec<Comment>> {
    #[derive(Deserialize, PartialEq)]
    struct Note {
        id: u64,
        author: Option<Account>,
        body: String,
    }

    let url = project_url(client, &["merge_requests", &number.to_string(), "notes"])?;
    let url = with_query(url, &[("activity_filter", "only_comments")]);
    let notes: Vec<Note> =
        client.every_page(&url, "list the comments of the merge request", None)?;
    Ok(notes
        .into_iter()
        .map(|note| Comment {
            id: note.id,
            author: note.author.map(|author| author.username),
            body: note.body,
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
    let number = number.to_string();
    let notes = ["merge_requests", &number, "notes"];
    let (method, url) = match id {
        Some(id) => {
            let id = id.to_string();
            let segments: Vec<&str> = notes.into_iter().chain([id.as_str()]).collect();
            (Method::PUT, project_url(client, &segments)?)
        }
        None => (Method::POST, project_url(client, &notes)?),
    };
    client
        .write::<IgnoredAny>(
            method,
            url,
            &json!({ "body": body }),
            "comment on the merge request",
        )
        .map(drop)
}

/// Where the account of the token stands on a merge request.
#[derive(Deserialize)]
struct Approvals {
    user_has_approved: bool,
    /// False once it has approved.
    user_can_approve: bool,
}

fn approvals(client: &ForgeClient, number: u64) -> Result<Approvals> {
    let number = number.to_string();
    let url = project_url(client, &["merge_requests", &number, "approvals"])?;
    client.json(url, "read the approvals of the merge request")
}

pub(super) fn own_approval(client: &ForgeClient, number: u64) -> Result<Option<Approval>> {
    let approvals = approvals(client, number)?;
    Ok(approvals
        .user_has_approved
        .then_some(Approval { review: None }))
}

pub(super) fn can_approve(client: &ForgeClient, number: u64) -> Result<bool> {
    Ok(approvals(client, number)?.user_can_approve)
}

pub(super) fn approve(client: &ForgeClient, number: u64, commit: &str) -> Result<Approval> {
    let url = project_url(client, &["merge_requests", &number.to_string(), "approve"])?;
    client.write::<IgnoredAny>(
        Method::POST,
        url,
        &json!({ "sha": commit }),
        "approve the merge request",
    )?;
    Ok(Approval { review: None })
}

pub(super) fn withdraw_approval(client: &ForgeClient, number: u64) -> Result<()> {
    const ACTION: &str = "take back the approval of the merge request";

    if own_approval(client, number)?.is_none() {
        return Ok(());
    }
    let number = number.to_string();
    let url = project_url(client, &["merge_requests", &number, "unapprove"])?;
    client.send(client.request(Method::POST, url, ACTION)?, ACTION)
}

pub(super) fn account(client: &ForgeClient) -> Result<String> {
    let account: Account = client.json(client.api_url(["user"])?, "read whose token this is")?;
    Ok(account.username)
}

/// A GitLab release has no draft state and no uploads of its own: its assets are links. The files
/// go to the project's generic package registry first, and the release is created with a link to
/// each, so it is never public without them.
pub(super) fn ensure_release(
    client: &ForgeClient,
    request: &ReleaseRequest<'_>,
) -> Result<ReleaseOutcome> {
    let release_url = project_url(client, &["releases", request.tag])?;
    let existing: Option<ReleaseAnswer> = client.json_unless(
        release_url,
        "look for the release",
        &[StatusCode::NOT_FOUND],
    )?;

    let mut links = Vec::new();
    let (mut added, mut failed) = (Vec::new(), Vec::new());
    for asset in request.assets {
        let result = match &existing {
            Some(release) => {
                let mut linked = release.assets.links.iter();
                if linked.any(|link| link.name == asset.name) {
                    continue;
                }
                store_asset(client, request, asset)
                    .and_then(|link| add_link(client, request, &link))
            }
            None => store_asset(client, request, asset).map(|link| links.push(link)),
        };
        match result {
            Ok(()) => added.push(asset.name.clone()),
            Err(error) => failed.push((asset.name.clone(), error)),
        }
    }

    let state = if existing.is_some() {
        ReleaseState::AlreadyPublished
    } else if failed.is_empty() {
        client.write::<IgnoredAny>(
            Method::POST,
            project_url(client, &["releases"])?,
            &json!({
                "tag_name": request.tag,
                "name": request.tag,
                "description": request.body,
                "assets": { "links": links },
            }),
            "create the release",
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

/// Puts the file of an asset in the generic package registry unless it is there, and returns the
/// link a release takes to it.
fn store_asset(
    client: &ForgeClient,
    request: &ReleaseRequest<'_>,
    asset: &ReleaseAsset,
) -> Result<Value> {
    const LOOK: &str = "look for a release asset";

    let file = project_url(
        client,
        &[
            "packages",
            "generic",
            &package_name(request.tag),
            request.version,
            &asset.name,
        ],
    )?;
    // An earlier run may have stored the file and failed before linking it. A second upload would
    // add another file of the same name, or fail where duplicates are refused.
    let looked = client.answer(client.request(Method::HEAD, file.clone(), LOOK)?, LOOK)?;
    match looked.status() {
        StatusCode::NOT_FOUND => client.upload(Method::PUT, file.clone(), asset)?,
        // With object storage, the file is a redirect away, which is not followed.
        status if status.is_success() || status.is_redirection() => {}
        status => return Err(client.error(LOOK, status)),
    }
    let mut link = json!({
        "name": asset.name,
        "url": file.as_str(),
        "link_type": "package",
    });
    if is_link_path(&asset.name) {
        // A stable address under the release: `…/releases/<tag>/downloads/<name>`.
        link["direct_asset_path"] = format!("/{}", asset.name).into();
    }
    Ok(link)
}

/// Whether GitLab takes `/name` as the path of a release link. It refuses the whole release over
/// a path with a character that a stored file may have, such as the `+` of build metadata.
fn is_link_path(name: &str) -> bool {
    (3..=127).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
        && name.ends_with(|c: char| c.is_ascii_alphanumeric())
}

fn add_link(client: &ForgeClient, request: &ReleaseRequest<'_>, link: &Value) -> Result<()> {
    let url = project_url(client, &["releases", request.tag, "assets", "links"])?;
    client
        .write::<IgnoredAny>(Method::POST, url, link, "link a release asset")
        .map(drop)
}

/// The generic package that holds the files of a release. It is named after the tag, since two
/// packages of different ecosystems can share a name and a version. The registry takes fewer
/// characters than a tag, so a digest keeps apart two tags that differ only by the others.
fn package_name(tag: &str) -> String {
    let name = tag.replace(
        |c: char| !(c.is_ascii_alphanumeric() || "._-+".contains(c)),
        "-",
    );
    if name == tag {
        return name;
    }
    let digest: String = Sha256::digest(tag)[..4]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{}-{digest}", name.trim_matches('-'))
}

pub(super) fn repository(client: &ForgeClient) -> Result<Repository> {
    const ACTION: &str = "read the repository";

    let request = client.request(Method::GET, project_url(client, &[])?, ACTION)?;
    let response = client.answer(request, ACTION)?;
    let hint = client.has_job_token().then_some(
        "GitLab's CI_JOB_TOKEN cannot read the project: set GITLAB_TOKEN to an access token that can.",
    );
    let project: Project = client.parsed_or_hint(response, ACTION, hint)?;
    Ok(Repository {
        web_url: project.web_url,
        description: project.description,
        // GitLab has no homepage, and names licences with keys of its own, not SPDX's.
        homepage: None,
        license: None,
    })
}
