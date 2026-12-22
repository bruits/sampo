//! GitLab's REST API (v4).

use super::client::{Asset, ForgeClient, Release, Repository, checked_sha256, with_query};
use crate::errors::Result;
use reqwest::{StatusCode, Url};
use serde::Deserialize;
use std::collections::HashMap;

const PER_PAGE: usize = 100;

#[derive(Deserialize)]
struct MergeRequest {
    state: String,
    merged_at: Option<String>,
    author: Option<Account>,
}

#[derive(Deserialize)]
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

pub(super) fn repository(client: &ForgeClient) -> Result<Repository> {
    let project: Project = client.json(project_url(client, &[])?, "read the repository")?;
    Ok(Repository {
        web_url: project.web_url,
        description: project.description,
        // GitLab has no homepage, and names licences with keys of its own, not SPDX's.
        homepage: None,
        license: None,
    })
}
