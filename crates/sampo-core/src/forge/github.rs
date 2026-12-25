//! What GitHub alone offers: commits built through its Git Data API, which it signs, and
//! Discussions, through GraphQL.

use super::client::ForgeClient;
use super::rest::repository_url;
use crate::errors::{Result, SampoError};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use reqwest::{Method, StatusCode, Url};
use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A path in a tree to build.
#[derive(Debug, Serialize)]
pub struct TreeEntry {
    pub path: String,
    pub mode: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(flatten)]
    pub source: TreeSource,
}

/// What a tree entry holds.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum TreeSource {
    /// An existing object, or a deleted path when `sha` is `None`.
    Sha { sha: Option<String> },
    /// UTF-8 text, which GitHub stores as a blob while it creates the tree.
    Content { content: String },
}

#[derive(Deserialize)]
struct GitObject {
    sha: String,
}

#[derive(Deserialize)]
struct GraphQlAnswer {
    data: Option<Value>,
    errors: Option<Vec<GraphQlError>>,
}

#[derive(Deserialize)]
struct GraphQlError {
    message: String,
}

#[derive(Deserialize)]
struct RepositoryData {
    repository: DiscussionRepository,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscussionRepository {
    id: String,
    discussion_categories: Categories,
}

#[derive(Deserialize)]
struct Categories {
    nodes: Vec<Category>,
}

#[derive(Deserialize)]
struct Category {
    id: String,
    slug: String,
}

pub(super) fn create_blob(client: &ForgeClient, content: &[u8]) -> Result<String> {
    let payload = json!({ "content": BASE64_STANDARD.encode(content), "encoding": "base64" });
    create_git_object(client, "blob", &payload)
}

pub(super) fn create_commit(
    client: &ForgeClient,
    message: &str,
    parent: &str,
    base_tree: &str,
    local_tree: &str,
    entries: &[TreeEntry],
) -> Result<String> {
    let payload = json!({ "base_tree": base_tree, "tree": entries });
    let tree = create_git_object(client, "tree", &payload)?;
    if tree != local_tree {
        return Err(client.error(
            "create a git tree",
            format!(
                "GitHub built tree {tree} where the local commit has {local_tree}, so the branch was not updated"
            ),
        ));
    }
    let payload = json!({ "message": message, "tree": tree, "parents": [parent] });
    create_git_object(client, "commit", &payload)
}

/// Creates a git `blob`, `tree`, or `commit`, and returns its ID.
fn create_git_object(client: &ForgeClient, kind: &str, payload: &Value) -> Result<String> {
    let url = repository_url(client, &["git", &format!("{kind}s")])?;
    let object: GitObject =
        client.write(Method::POST, url, payload, &format!("create a git {kind}"))?;
    Ok(object.sha)
}

pub(super) fn force_branch(client: &ForgeClient, branch: &str, sha: &str) -> Result<()> {
    // Each slash of a branch separates two segments of its ref.
    let branch_url = |refs: &str| {
        let segments: Vec<&str> = ["git", refs, "heads"]
            .into_iter()
            .chain(branch.split('/'))
            .collect();
        repository_url(client, &segments)
    };
    let existing: Option<Value> = client.json_unless(
        branch_url("ref")?,
        &format!("look up branch {branch}"),
        &[StatusCode::NOT_FOUND],
    )?;
    let (method, url, payload, action) = if existing.is_some() {
        (
            Method::PATCH,
            branch_url("refs")?,
            json!({ "sha": sha, "force": true }),
            format!("update branch {branch}"),
        )
    } else {
        (
            Method::POST,
            repository_url(client, &["git", "refs"])?,
            json!({ "ref": format!("refs/heads/{branch}"), "sha": sha }),
            format!("create branch {branch}"),
        )
    };
    client
        .write::<IgnoredAny>(method, url, &payload, &action)
        .map(drop)
}

pub(super) fn open_discussion(
    client: &ForgeClient,
    tag: &str,
    body: &str,
    category: Option<&str>,
) -> Result<()> {
    const ACTION: &str = "open a discussion";

    let forge = client.forge();
    let (owner, name) = forge
        .repository
        .split_once('/')
        .ok_or_else(|| client.error(ACTION, "the repository is not written as owner/repo"))?;
    let query = "query($owner: String!, $name: String!) {
        repository(owner: $owner, name: $name) {
            id
            discussionCategories(first: 100) { nodes { id slug } }
        }
    }";
    let data: RepositoryData = graphql(
        client,
        query,
        json!({ "owner": owner, "name": name }),
        ACTION,
        discussion_hint,
    )?;

    let categories = data.repository.discussion_categories.nodes;
    let by_slug = |slug: &str| categories.iter().find(|category| category.slug == slug);
    let category = category
        .and_then(by_slug)
        .or_else(|| by_slug("announcements"))
        .or_else(|| categories.first())
        .ok_or_else(|| client.error(ACTION, "the repository has no discussion category"))?;

    let mutation =
        "mutation($repositoryId: ID!, $categoryId: ID!, $title: String!, $body: String!) {
        createDiscussion(input: {
            repositoryId: $repositoryId, categoryId: $categoryId, title: $title, body: $body
        }) { discussion { url } }
    }";
    let variables = json!({
        "repositoryId": data.repository.id,
        "categoryId": category.id,
        "title": format!("Release {tag}"),
        "body": format!("{body}\n\n—\nSee release page: {}", forge.release_url(tag)),
    });
    graphql::<Value>(client, mutation, variables, ACTION, discussion_hint).map(drop)
}

fn discussion_hint(status: StatusCode) -> &'static str {
    match status {
        StatusCode::NOT_FOUND => {
            "Discussions may be disabled in the repository's settings, or the token may lack `permissions: discussions: write`"
        }
        StatusCode::FORBIDDEN => "Grant `permissions: discussions: write` in the workflow",
        _ => "",
    }
}

/// The login of the account the token acts as, `github-actions[bot]` for a job's.
pub(super) fn viewer(client: &ForgeClient) -> Result<String> {
    #[derive(Deserialize)]
    struct ViewerData {
        viewer: Viewer,
    }
    #[derive(Deserialize)]
    struct Viewer {
        login: String,
    }

    let action = "read whose token this is";
    let data: ViewerData = graphql(
        client,
        "query { viewer { login } }",
        json!({}),
        action,
        |_| "",
    )?;
    Ok(data.viewer.login)
}

fn graphql<T: DeserializeOwned>(
    client: &ForgeClient,
    query: &str,
    variables: Value,
    action: &str,
    hint: fn(StatusCode) -> &'static str,
) -> Result<T> {
    let payload = json!({ "query": query, "variables": variables });
    let request = client.request(Method::POST, graphql_url(client)?, action)?;
    let response = client.answer(request.json(&payload), action)?;
    let hint = hint(response.status());
    let answer: GraphQlAnswer = client
        .parsed(response, action)
        .map_err(|error| match error {
            SampoError::Forge(message) if !hint.is_empty() => {
                SampoError::Forge(format!("{message}. {hint}"))
            }
            error => error,
        })?;
    // An answer with errors is a 200 whose data is null, in whole or in part.
    if let Some(errors) = answer.errors {
        let messages: Vec<String> = errors.into_iter().map(|error| error.message).collect();
        return Err(client.error(action, messages.join(", ")));
    }
    serde_json::from_value(answer.data.unwrap_or_default())
        .map_err(|e| client.error(action, format!("unexpected response: {e}")))
}

/// GraphQL sits beside the REST API: `/graphql` on GitHub.com, and `/api/graphql` on an
/// Enterprise Server, whose REST API is under `/api/v3`.
fn graphql_url(client: &ForgeClient) -> Result<Url> {
    let mut url = client.api_url([])?;
    if let Some(root) = url.path().strip_suffix("/api/v3").map(str::to_string) {
        url.set_path(&format!("{root}/api/graphql"));
    } else if let Ok(mut path) = url.path_segments_mut() {
        path.push("graphql");
    }
    Ok(url)
}
