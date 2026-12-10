use crate::error::{ActionError, Result};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::{IntoUrl, Method, StatusCode, Url};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

/// GitHub accepts assets of up to 2 GiB, too large for the client's default timeout.
const ASSET_UPLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Serialize)]
struct CreatePullRequestPayload {
    title: String,
    head: String,
    base: String,
    body: String,
}

#[derive(Debug, Serialize)]
struct UpdatePullRequestPayload {
    title: String,
    body: String,
}

#[derive(Debug, Serialize)]
struct CreateReleasePayload {
    tag_name: String,
    name: String,
    body: String,
    draft: bool,
    prerelease: bool,
}

/// A path in a tree the action builds
#[derive(Debug, Serialize)]
pub struct TreeEntry {
    pub path: String,
    pub mode: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(flatten)]
    pub source: TreeSource,
}

/// What a tree entry holds
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum TreeSource {
    /// An existing object, or a deleted path when `sha` is `None`
    Sha { sha: Option<String> },
    /// UTF-8 text, which GitHub stores as a blob while it creates the tree
    Content { content: String },
}

#[derive(Debug, Serialize)]
struct CreateBlobPayload {
    content: String,
    encoding: &'static str,
}

#[derive(Debug, Serialize)]
struct CreateTreePayload<'a> {
    base_tree: &'a str,
    tree: &'a [TreeEntry],
}

#[derive(Debug, Serialize)]
struct CreateCommitPayload<'a> {
    message: &'a str,
    tree: &'a str,
    parents: [&'a str; 1],
}

#[derive(Debug, Serialize)]
struct UpdateRefPayload<'a> {
    sha: &'a str,
    force: bool,
}

#[derive(Debug, Serialize)]
struct CreateRefPayload<'a> {
    #[serde(rename = "ref")]
    reference: String,
    sha: &'a str,
}

#[derive(Debug, Deserialize)]
struct GitObject {
    sha: String,
}

#[derive(Debug, Serialize)]
struct GraphQLRequest {
    query: String,
    variables: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct PullRequest {
    html_url: String,
}

#[derive(Debug, Deserialize)]
struct ExistingPullRequest {
    number: u64,
    head: PullRequestBranch,
    base: PullRequestBranch,
}

#[derive(Debug, Deserialize)]
struct PullRequestBranch {
    #[serde(rename = "ref")]
    branch: String,
    repo: Option<PullRequestRepository>,
}

#[derive(Debug, Deserialize)]
struct PullRequestRepository {
    full_name: String,
}

#[derive(Debug, Serialize)]
struct PublishReleasePayload {
    draft: bool,
}

#[derive(Debug, Deserialize)]
pub struct Release {
    id: u64,
    tag_name: String,
    pub upload_url: String,
    html_url: String,
    #[serde(default)]
    pub draft: bool,
    /// Absent on GitHub Enterprise Server versions without immutable releases.
    #[serde(default)]
    pub immutable: bool,
    #[serde(default)]
    pub assets: Vec<ReleaseAsset>,
    #[serde(skip)]
    pub created: bool,
}

#[derive(Debug, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    /// `uploaded` on GitHub once the upload completed. Forgejo and Gitea have no such field:
    /// they only list finished uploads.
    state: Option<String>,
}

impl ReleaseAsset {
    pub fn is_uploaded(&self) -> bool {
        self.state
            .as_deref()
            .is_none_or(|state| state == "uploaded")
    }
}

impl Release {
    fn without_upload_url_template(mut self) -> Self {
        self.upload_url = self.upload_url.split('{').next().unwrap_or("").to_string();
        self
    }
}

#[derive(Debug, Deserialize)]
struct DiscussionCategory {
    id: String,
    slug: String,
}

#[derive(Debug, Deserialize)]
struct GraphQLResponse<T> {
    data: Option<T>,
    errors: Option<Vec<GraphQLError>>,
}

#[derive(Debug, Deserialize)]
struct GraphQLError {
    message: String,
}

#[derive(Debug, Deserialize)]
struct RepositoryData {
    repository: RepositoryInfo,
}

#[derive(Debug, Deserialize)]
struct RepositoryInfo {
    id: String,
    #[serde(rename = "discussionCategories")]
    discussion_categories: DiscussionCategoriesConnection,
}

#[derive(Debug, Deserialize)]
struct DiscussionCategoriesConnection {
    nodes: Vec<DiscussionCategory>,
}

pub struct GitHubClient {
    client: Client,
    api_url: String,
    repo: String,
    token: String,
}

impl GitHubClient {
    pub fn new(repo: String, token: String) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent(format!("sampo-github-action/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| ActionError::SampoCommandFailed {
                operation: "http-client-init".to_string(),
                message: format!("Failed to create HTTP client: {}", e),
            })?;

        // Set in every workflow run, including on GitHub Enterprise Server.
        let api_url = std::env::var("GITHUB_API_URL")
            .ok()
            .filter(|url| !url.is_empty())
            .map(|url| url.trim_end_matches('/').to_string())
            .unwrap_or_else(|| "https://api.github.com".to_string());

        Ok(Self {
            client,
            api_url,
            repo,
            token,
        })
    }

    fn auth_header(&self) -> String {
        format!("Bearer {}", self.token)
    }

    fn request(&self, method: Method, url: impl IntoUrl) -> RequestBuilder {
        self.client
            .request(method, url)
            .header("Authorization", self.auth_header())
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
    }

    /// Create or update a GitHub Pull Request
    pub fn ensure_pull_request(
        &self,
        head_branch: &str,
        base_branch: &str,
        title: &str,
        body: &str,
    ) -> Result<()> {
        let api_url = format!("{}/repos/{}/pulls", self.api_url, self.repo);

        println!("Creating/updating PR: {} <- {}", base_branch, head_branch);

        let payload = CreatePullRequestPayload {
            title: title.to_string(),
            head: head_branch.to_string(),
            base: base_branch.to_string(),
            body: body.to_string(),
        };

        // Try to create the PR
        let response = send(
            self.request(Method::POST, &api_url).json(&payload),
            "github-create-pr",
            &format!("HTTP request to {} failed", api_url),
        )?;

        if response.status().is_success() {
            let pr: PullRequest =
                parse_json(response, "github-create-pr", "successful PR response")?;

            println!("PR created successfully: {}", pr.html_url);
            return Ok(());
        }

        // Handle error responses
        let status = response.status();
        let error_text = response
            .text()
            .map_err(|e| ActionError::SampoCommandFailed {
                operation: "github-create-pr".to_string(),
                message: format!("Failed to read error response body: {}", e),
            })?;

        // Check if PR already exists
        let head_filter = if status == 422 && error_text.contains("A pull request already exists") {
            let owner = self.repo.split('/').next().unwrap_or("");
            Some(format!("{}:{}", owner, head_branch))
        } else if status == 409 && error_text.contains("pull request already exists") {
            Some(head_branch.to_string())
        } else {
            None
        };
        if let Some(head_filter) = head_filter {
            println!("PR already exists, attempting to update...");
            return self.find_and_update_existing_pr(
                head_branch,
                base_branch,
                title,
                body,
                &head_filter,
            );
        }

        // Return the GitHub API error with context
        Err(ActionError::SampoCommandFailed {
            operation: "github-create-pr".to_string(),
            message: format!(
                "GitHub API error for {}: {} (status {})",
                self.repo, error_text, status
            ),
        })
    }

    fn find_and_update_existing_pr(
        &self,
        head_branch: &str,
        base_branch: &str,
        title: &str,
        body: &str,
        head_filter: &str,
    ) -> Result<()> {
        let list_url = Url::parse_with_params(
            &format!("{}/repos/{}/pulls", self.api_url, self.repo),
            [
                ("state", "open"),
                ("head", head_filter),
                ("base", base_branch),
            ],
        )
        .map_err(|e| ActionError::SampoCommandFailed {
            operation: "github-list-prs".to_string(),
            message: format!("Invalid PR list URL: {}", e),
        })?;

        let response = send(
            self.request(Method::GET, list_url.as_str()),
            "github-list-prs",
            &format!("HTTP request to {} failed", list_url),
        )?;
        let response = check_status(response, "github-list-prs", |status, error_text| {
            format!("Failed to list PRs ({}): {}", status, error_text)
        })?;

        let prs: Vec<ExistingPullRequest> =
            parse_json(response, "github-list-prs", "PR list response")?;

        if let Some(pr) = prs.iter().find(|pr| {
            pr.head.branch == head_branch
                && pr.base.branch == base_branch
                && pr
                    .head
                    .repo
                    .as_ref()
                    .is_some_and(|repo| repo.full_name.eq_ignore_ascii_case(&self.repo))
        }) {
            println!("Found existing PR #{}, updating...", pr.number);
            self.update_pull_request(pr.number, title, body)
        } else {
            Err(ActionError::SampoCommandFailed {
                operation: "github-list-prs".to_string(),
                message: format!(
                    "No matching open PR found for {}:{} -> {}",
                    self.repo, head_branch, base_branch
                ),
            })
        }
    }

    /// Update an existing Pull Request
    fn update_pull_request(&self, pr_number: u64, title: &str, body: &str) -> Result<()> {
        let api_url = format!("{}/repos/{}/pulls/{}", self.api_url, self.repo, pr_number);

        let payload = UpdatePullRequestPayload {
            title: title.to_string(),
            body: body.to_string(),
        };

        let response = send(
            self.request(Method::PATCH, &api_url).json(&payload),
            "github-update-pr",
            "HTTP request failed",
        )?;
        let response = check_status(response, "github-update-pr", |status, error_text| {
            format!(
                "Failed to update PR #{} ({}): {}",
                pr_number, status, error_text
            )
        })?;

        let pr: PullRequest = parse_json(response, "github-update-pr", "PR response")?;

        println!("PR updated successfully: {}", pr.html_url);
        Ok(())
    }

    /// Upload a file's content and return its blob ID. Text goes inline in the tree instead, as
    /// [`TreeSource::Content`].
    pub fn create_blob(&self, content: &[u8]) -> Result<String> {
        let payload = CreateBlobPayload {
            content: BASE64_STANDARD.encode(content),
            encoding: "base64",
        };
        self.create_git_object("blob", &payload)
    }

    /// Commit `entries` on top of `parent`, whose tree is `base_tree`, and return the commit ID.
    /// GitHub signs a commit it creates this way as the token's identity, such as a GitHub App.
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
        let tree = self.create_git_object(
            "tree",
            &CreateTreePayload {
                base_tree,
                tree: entries,
            },
        )?;
        if tree != local_tree {
            return Err(ActionError::SampoCommandFailed {
                operation: "github-create-tree".to_string(),
                message: format!(
                    "GitHub built tree {} where the local commit has {}, so the branch was not updated",
                    tree, local_tree
                ),
            });
        }
        self.create_git_object(
            "commit",
            &CreateCommitPayload {
                message,
                tree: &tree,
                parents: [parent],
            },
        )
    }

    /// Point `branch` at `sha` in one update, creating the branch when it does not exist
    pub fn force_branch(&self, branch: &str, sha: &str) -> Result<()> {
        let ref_url = format!(
            "{}/repos/{}/git/ref/heads/{}",
            self.api_url, self.repo, branch
        );
        let response = send(
            self.request(Method::GET, &ref_url),
            "github-get-ref",
            &format!("HTTP request to {} failed", ref_url),
        )?;
        if response.status() == StatusCode::NOT_FOUND {
            return self.create_branch(branch, sha);
        }
        check_status(response, "github-get-ref", |status, error_text| {
            format!(
                "Failed to look up branch {} ({}): {}",
                branch, status, error_text
            )
        })?;
        self.update_branch(branch, sha)
    }

    fn update_branch(&self, branch: &str, sha: &str) -> Result<()> {
        let ref_url = format!(
            "{}/repos/{}/git/refs/heads/{}",
            self.api_url, self.repo, branch
        );
        let response = send(
            self.request(Method::PATCH, &ref_url)
                .json(&UpdateRefPayload { sha, force: true }),
            "github-update-ref",
            &format!("HTTP request to {} failed", ref_url),
        )?;
        check_status(response, "github-update-ref", |status, error_text| {
            format!(
                "Failed to update branch {} ({}): {}",
                branch, status, error_text
            )
        })?;
        Ok(())
    }

    fn create_branch(&self, branch: &str, sha: &str) -> Result<()> {
        let refs_url = format!("{}/repos/{}/git/refs", self.api_url, self.repo);
        let response = send(
            self.request(Method::POST, &refs_url)
                .json(&CreateRefPayload {
                    reference: format!("refs/heads/{}", branch),
                    sha,
                }),
            "github-create-ref",
            &format!("HTTP request to {} failed", refs_url),
        )?;
        check_status(response, "github-create-ref", |status, error_text| {
            format!(
                "Failed to create branch {} ({}): {}",
                branch, status, error_text
            )
        })?;
        Ok(())
    }

    /// Create a git `blob`, `tree` or `commit` and return its ID
    fn create_git_object(&self, kind: &str, payload: &impl Serialize) -> Result<String> {
        let url = format!("{}/repos/{}/git/{}s", self.api_url, self.repo, kind);
        let operation = &format!("github-create-{}", kind);
        let response = send(
            self.request(Method::POST, &url).json(payload),
            operation,
            &format!("HTTP request to {} failed", url),
        )?;
        let response = check_status(response, operation, |status, error_text| {
            format!(
                "Failed to create a git {} ({}): {}",
                kind, status, error_text
            )
        })?;
        let object: GitObject = parse_json(response, operation, "git object response")?;
        Ok(object.sha)
    }

    /// Create a GitHub Release for a tag, or return the published one it already has.
    pub fn create_release(
        &self,
        tag: &str,
        body: &str,
        prerelease: bool,
        draft: bool,
    ) -> Result<Release> {
        let api_url = format!("{}/repos/{}/releases", self.api_url, self.repo);

        let payload = CreateReleasePayload {
            tag_name: tag.to_string(),
            name: tag.to_string(),
            body: body.to_string(),
            draft,
            prerelease,
        };

        let response = send(
            self.request(Method::POST, &api_url).json(&payload),
            "github-create-release",
            "HTTP request failed",
        )?;

        if response.status().is_success() {
            let release: Release =
                parse_json(response, "github-create-release", "release response")?;

            let kind = if release.draft { "draft " } else { "" };
            println!(
                "Created {}GitHub release for {}: {}",
                kind, tag, release.html_url
            );

            Ok(Release {
                created: true,
                ..release.without_upload_url_template()
            })
        } else {
            let status = response.status();
            let error_text = response.text().unwrap_or_default();

            // When the tag already has a release, GitHub answers 422 `already_exists` and
            // Forgejo 409. Forgejo's tag lookup also returns drafts, which aren't published.
            if status == 409 || (status == 422 && error_text.contains("already_exists")) {
                println!("Release for {} already exists, fetching it.", tag);
                return self
                    .published_release_by_tag(tag)?
                    .filter(|release| !release.draft)
                    .ok_or_else(|| ActionError::SampoCommandFailed {
                        operation: "github-get-release".to_string(),
                        message: format!(
                            "No published release found for tag {} ({}): {}",
                            tag, status, error_text
                        ),
                    });
            }

            Err(ActionError::SampoCommandFailed {
                operation: "github-create-release".to_string(),
                message: format!("Failed to create release ({}): {}", status, error_text),
            })
        }
    }

    /// Find the release of a tag, published or draft.
    pub fn find_release(&self, tag: &str) -> Result<Option<Release>> {
        match self.published_release_by_tag(tag)? {
            Some(release) => Ok(Some(release)),
            None => self.draft_release_by_tag(tag),
        }
    }

    /// `releases/tags/{tag}` returns published releases only, on GitHub. Forgejo also returns
    /// drafts to writers.
    fn published_release_by_tag(&self, tag: &str) -> Result<Option<Release>> {
        let api_url = format!("{}/repos/{}/releases/tags/{}", self.api_url, self.repo, tag);

        let response = send(
            self.request(Method::GET, &api_url),
            "github-get-release",
            "HTTP request failed",
        )?;

        if response.status() == 404 {
            return Ok(None);
        }
        let response = check_status(response, "github-get-release", |status, error_text| {
            format!(
                "Failed to fetch release for tag {} ({}): {}",
                tag, status, error_text
            )
        })?;

        let release: Release = parse_json(response, "github-get-release", "release response")?;

        println!(
            "Found existing GitHub release for {}: {}",
            tag, release.html_url
        );

        Ok(Some(release.without_upload_url_template()))
    }

    /// Only the 100 most recent releases are searched.
    fn draft_release_by_tag(&self, tag: &str) -> Result<Option<Release>> {
        let api_url = format!("{}/repos/{}/releases?per_page=100", self.api_url, self.repo);

        let response = send(
            self.request(Method::GET, &api_url),
            "github-list-releases",
            "HTTP request failed",
        )?;
        let response = check_status(response, "github-list-releases", |status, error_text| {
            format!("Failed to list releases ({}): {}", status, error_text)
        })?;

        let releases: Vec<Release> =
            parse_json(response, "github-list-releases", "release list response")?;

        let draft = releases
            .into_iter()
            .find(|release| release.draft && release.tag_name == tag);
        if let Some(draft) = &draft {
            println!("Found draft GitHub release for {}: {}", tag, draft.html_url);
        }
        Ok(draft.map(Release::without_upload_url_template))
    }

    pub fn publish_release(&self, release: &Release) -> Result<()> {
        let api_url = format!(
            "{}/repos/{}/releases/{}",
            self.api_url, self.repo, release.id
        );

        let response = send(
            self.request(Method::PATCH, &api_url)
                .json(&PublishReleasePayload { draft: false }),
            "github-publish-release",
            "HTTP request failed",
        )?;
        check_status(response, "github-publish-release", |status, error_text| {
            format!("Failed to publish release ({}): {}", status, error_text)
        })?;

        println!("Published GitHub release {}", release.tag_name);
        Ok(())
    }

    fn graphql<T: DeserializeOwned>(
        &self,
        operation: &str,
        kind: &str,
        query: &str,
        variables: serde_json::Value,
    ) -> Result<Option<T>> {
        let payload = GraphQLRequest {
            query: query.to_string(),
            variables,
        };

        let response = send(
            self.client
                .post("https://api.github.com/graphql")
                .header("Authorization", self.auth_header())
                .header("Accept", "application/vnd.github+json")
                .json(&payload),
            operation,
            "GraphQL request failed",
        )?;
        let response = check_status(response, operation, |status, error_text| {
            let hint = if status.as_u16() == 404 {
                "Hint: Discussions may be disabled on this repository, or the token lacks discussions permissions. Enable Discussions in Settings and grant `permissions: discussions: write` in the workflow."
            } else if status.as_u16() == 403 {
                "Hint: Missing permissions. Grant `permissions: discussions: write` in the workflow."
            } else {
                ""
            };
            format!(
                "GraphQL {} failed ({}): {}{}{}",
                kind,
                status,
                error_text,
                if hint.is_empty() { "" } else { " — " },
                hint
            )
        })?;

        let graphql_response: GraphQLResponse<T> =
            parse_json(response, operation, "GraphQL response")?;

        if let Some(errors) = graphql_response.errors {
            let error_messages: Vec<String> = errors.iter().map(|e| e.message.clone()).collect();
            return Err(ActionError::SampoCommandFailed {
                operation: operation.to_string(),
                message: format!("GraphQL errors: {}", error_messages.join(", ")),
            });
        }

        Ok(graphql_response.data)
    }

    /// Get discussion categories for the repository using GraphQL
    fn get_discussion_categories(&self) -> Result<(String, Vec<DiscussionCategory>)> {
        let parts: Vec<&str> = self.repo.split('/').collect();
        if parts.len() != 2 {
            return Err(ActionError::SampoCommandFailed {
                operation: "github-list-discussion-categories".to_string(),
                message: format!("Invalid repository format: {}", self.repo),
            });
        }
        let (owner, name) = (parts[0], parts[1]);

        let query = r#"
            query($owner: String!, $name: String!) {
                repository(owner: $owner, name: $name) {
                    id
                    discussionCategories(first: 100) {
                        nodes {
                            id
                            slug
                        }
                    }
                }
            }
        "#;

        let variables = serde_json::json!({
            "owner": owner,
            "name": name,
        });

        let data: RepositoryData = self
            .graphql(
                "github-list-discussion-categories",
                "query",
                query,
                variables,
            )?
            .ok_or_else(|| ActionError::SampoCommandFailed {
                operation: "github-list-discussion-categories".to_string(),
                message: "No data in GraphQL response".to_string(),
            })?;

        let repo_id = data.repository.id;
        let categories = data.repository.discussion_categories.nodes;

        Ok((repo_id, categories))
    }

    /// Create a GitHub Discussion using GraphQL
    pub fn create_discussion(
        &self,
        tag: &str,
        body: &str,
        preferred_category: Option<&str>,
    ) -> Result<()> {
        let (repo_id, categories) = self.get_discussion_categories()?;

        let desired_slug = preferred_category
            .filter(|&s| !s.trim().is_empty())
            .unwrap_or("announcements");

        // Find category by slug, with fallbacks
        let category_id = categories
            .iter()
            .find(|cat| cat.slug == desired_slug)
            .or_else(|| categories.iter().find(|cat| cat.slug == "announcements"))
            .or_else(|| categories.first())
            .map(|cat| cat.id.clone())
            .ok_or_else(|| ActionError::SampoCommandFailed {
                operation: "github-find-discussion-category".to_string(),
                message: "No discussion categories available".into(),
            })?;

        let title = format!("Release {}", tag);
        let body_with_link = format!(
            "{}\n\n—\nSee release page: https://github.com/{}/releases/tag/{}",
            body, self.repo, tag
        );

        let mutation = r#"
            mutation($repositoryId: ID!, $categoryId: ID!, $title: String!, $body: String!) {
                createDiscussion(input: {
                    repositoryId: $repositoryId,
                    categoryId: $categoryId,
                    title: $title,
                    body: $body
                }) {
                    discussion {
                        url
                    }
                }
            }
        "#;

        let variables = serde_json::json!({
            "repositoryId": repo_id,
            "categoryId": category_id,
            "title": title,
            "body": body_with_link,
        });

        self.graphql::<serde_json::Value>(
            "github-create-discussion",
            "mutation",
            mutation,
            variables,
        )?;

        println!("Opened GitHub Discussion for {}", tag);
        Ok(())
    }

    /// Upload an existing file as a release asset
    pub fn upload_release_asset(
        &self,
        upload_url: &str,
        asset_path: &Path,
        asset_name: &str,
    ) -> Result<()> {
        if !asset_path.is_file() {
            return Err(ActionError::SampoCommandFailed {
                operation: "release-asset-upload".to_string(),
                message: format!(
                    "Release asset not found or not a file: {}",
                    asset_path.display()
                ),
            });
        }

        let asset_bytes = std::fs::read(asset_path).map_err(ActionError::Io)?;

        let mut url = Url::parse(upload_url).map_err(|e| ActionError::SampoCommandFailed {
            operation: "release-asset-upload".to_string(),
            message: format!("Invalid upload URL '{}': {}", upload_url, e),
        })?;
        url.query_pairs_mut().append_pair("name", asset_name);

        let response = send(
            self.request(Method::POST, url)
                .header("Content-Type", "application/octet-stream")
                .timeout(ASSET_UPLOAD_TIMEOUT)
                .body(asset_bytes),
            "release-asset-upload",
            "HTTP request failed",
        )?;
        check_status(response, "release-asset-upload", |status, error_text| {
            format!("Failed to upload asset ({}): {}", status, error_text)
        })?;

        Ok(())
    }
}

fn send(request: RequestBuilder, operation: &str, failure: &str) -> Result<Response> {
    request.send().map_err(|e| ActionError::SampoCommandFailed {
        operation: operation.to_string(),
        message: format!("{}: {}", failure, e),
    })
}

fn check_status(
    response: Response,
    operation: &str,
    failure: impl FnOnce(StatusCode, &str) -> String,
) -> Result<Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let error_text = response.text().unwrap_or_default();
    Err(ActionError::SampoCommandFailed {
        operation: operation.to_string(),
        message: failure(status, &error_text),
    })
}

fn parse_json<T: DeserializeOwned>(response: Response, operation: &str, what: &str) -> Result<T> {
    response
        .json()
        .map_err(|e| ActionError::SampoCommandFailed {
            operation: operation.to_string(),
            message: format!("Failed to parse {}: {}", what, e),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A GitHub API stand-in that answers each request with the next of `replies`, then refuses
    /// connections. Records each request as `METHOD target`, followed by its body if it has one.
    fn serve_api(
        replies: &[(&str, &str)],
    ) -> (GitHubClient, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = GitHubClient {
            client: Client::new(),
            api_url: format!("http://{}", listener.local_addr().unwrap()),
            repo: "owner/repo".into(),
            token: "token".into(),
        };
        let replies: Vec<(String, String)> = replies
            .iter()
            .map(|&(status, body)| (status.to_string(), body.to_string()))
            .collect();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        std::thread::spawn(move || {
            for ((status, body), mut stream) in
                replies.into_iter().zip(listener.incoming().flatten())
            {
                let mut reader = BufReader::new(&stream);
                let mut request_line = String::new();
                let _ = reader.read_line(&mut request_line);
                let mut content_length = 0;
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = header.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        content_length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut body_bytes = vec![0; content_length];
                let _ = reader.read_exact(&mut body_bytes);
                let mut request = request_line.split_whitespace().take(2).collect::<Vec<_>>();
                let request_body = String::from_utf8_lossy(&body_bytes);
                if !request_body.is_empty() {
                    request.push(&request_body);
                }
                recorded.lock().unwrap().push(request.join(" "));
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (client, requests)
    }

    /// Open PRs that share the release PR's head or base, but not both, or come from a fork.
    const OTHER_PRS: &str = r#"{"number":1,"head":{"ref":"release/main","repo":{"full_name":"other/repo"}},"base":{"ref":"main"}},{"number":3,"head":{"ref":"release/main","repo":{"full_name":"owner/repo"}},"base":{"ref":"next"}},{"number":4,"head":{"ref":"release/next","repo":{"full_name":"owner/repo"}},"base":{"ref":"main"}}"#;
    const RELEASE_PR: &str = r#"{"number":2,"head":{"ref":"release/main","repo":{"full_name":"owner/repo"}},"base":{"ref":"main"}}"#;
    const UPDATED_PR: &str = r#"{"number":2,"html_url":"https://example.com/2"}"#;
    const CREATE_REQUEST: &str = r#"POST /repos/owner/repo/pulls {"title":"title","head":"release/main","base":"main","body":"body"}"#;
    const UPDATE_REQUEST: &str =
        r#"PATCH /repos/owner/repo/pulls/2 {"title":"title","body":"body"}"#;

    #[test]
    fn forgejo_duplicate_updates_only_the_matching_pr() {
        let (client, requests) = serve_api(&[
            (
                "409 Conflict",
                r#"{"message":"pull request already exists for these targets"}"#,
            ),
            ("200 OK", &format!("[{OTHER_PRS},{RELEASE_PR}]")),
            ("200 OK", UPDATED_PR),
        ]);
        client
            .ensure_pull_request("release/main", "main", "title", "body")
            .unwrap();
        assert_eq!(
            *requests.lock().unwrap(),
            [
                CREATE_REQUEST,
                "GET /repos/owner/repo/pulls?state=open&head=release%2Fmain&base=main",
                UPDATE_REQUEST,
            ]
        );
    }

    #[test]
    fn github_duplicate_updates_the_matching_pr() {
        let (client, requests) = serve_api(&[
            (
                "422 Unprocessable Entity",
                r#"{"message":"A pull request already exists"}"#,
            ),
            ("200 OK", &format!("[{OTHER_PRS},{RELEASE_PR}]")),
            ("200 OK", UPDATED_PR),
        ]);
        client
            .ensure_pull_request("release/main", "main", "title", "body")
            .unwrap();
        assert_eq!(
            *requests.lock().unwrap(),
            [
                CREATE_REQUEST,
                "GET /repos/owner/repo/pulls?state=open&head=owner%3Arelease%2Fmain&base=main",
                UPDATE_REQUEST,
            ]
        );
    }

    #[test]
    fn unrelated_conflict_is_an_error() {
        let (client, requests) =
            serve_api(&[("409 Conflict", r#"{"message":"branch is locked"}"#)]);
        let error = client
            .ensure_pull_request("release/main", "main", "title", "body")
            .unwrap_err();
        assert!(error.to_string().contains("branch is locked"));
        assert_eq!(*requests.lock().unwrap(), [CREATE_REQUEST]);
    }

    #[test]
    fn missing_matching_pr_is_an_error() {
        let (client, requests) = serve_api(&[
            (
                "409 Conflict",
                r#"{"message":"pull request already exists"}"#,
            ),
            ("200 OK", &format!("[{OTHER_PRS}]")),
        ]);
        let error = client
            .ensure_pull_request("release/main", "main", "title", "body")
            .unwrap_err();
        assert!(error.to_string().contains("No matching open PR"));
        assert_eq!(
            *requests.lock().unwrap(),
            [
                CREATE_REQUEST,
                "GET /repos/owner/repo/pulls?state=open&head=release%2Fmain&base=main",
            ]
        );
    }

    #[test]
    fn forgejo_existing_release_is_a_successful_retry() {
        let (client, requests) = serve_api(&[
            ("409 Conflict", r#"{"message":"Release has no Tag"}"#),
            (
                "200 OK",
                r#"{"id":1,"tag_name":"example-v1.2.3","upload_url":"https://example.com/upload{?name}","html_url":"https://example.com/release","draft":false}"#,
            ),
        ]);
        let release = client
            .create_release("example-v1.2.3", "notes", false, false)
            .unwrap();
        assert!(!release.created);
        assert_eq!(release.tag_name, "example-v1.2.3");
        assert_eq!(
            requests.lock().unwrap()[1],
            "GET /repos/owner/repo/releases/tags/example-v1.2.3"
        );
    }

    #[test]
    fn github_existing_release_is_a_successful_retry() {
        let (client, requests) = serve_api(&[
            (
                "422 Unprocessable Entity",
                r#"{"errors":[{"code":"already_exists"}]}"#,
            ),
            (
                "200 OK",
                r#"{"id":1,"tag_name":"example-v1.2.3","upload_url":"https://example.com/upload{?name}","html_url":"https://example.com/release","draft":false}"#,
            ),
        ]);
        let release = client
            .create_release("example-v1.2.3", "notes", false, false)
            .unwrap();
        assert!(!release.created);
        assert_eq!(
            requests.lock().unwrap()[1],
            "GET /repos/owner/repo/releases/tags/example-v1.2.3"
        );
    }

    #[test]
    fn conflict_without_published_release_remains_an_error() {
        let (client, requests) = serve_api(&[
            ("409 Conflict", r#"{"message":"Release has no Tag"}"#),
            ("404 Not Found", r#"{"message":"not found"}"#),
        ]);
        let error = client
            .create_release("example-v1.2.3", "notes", false, false)
            .unwrap_err();
        assert!(error.to_string().contains("Release has no Tag"));
        assert_eq!(
            requests.lock().unwrap()[1],
            "GET /repos/owner/repo/releases/tags/example-v1.2.3"
        );
        assert_eq!(requests.lock().unwrap().len(), 2);
    }

    #[test]
    fn forgejo_conflict_with_draft_release_is_an_error() {
        let (client, _) = serve_api(&[
            ("409 Conflict", r#"{"message":"Release has no Tag"}"#),
            (
                "200 OK",
                r#"{"id":1,"tag_name":"example-v1.2.3","upload_url":"https://example.com/upload{?name}","html_url":"https://example.com/release","draft":true}"#,
            ),
        ]);
        let error = client
            .create_release("example-v1.2.3", "notes", false, false)
            .unwrap_err();
        assert!(error.to_string().contains("No published release found"));
    }

    #[test]
    fn test_payload_serialization() {
        let pr_payload = CreatePullRequestPayload {
            title: "Test PR with \"quotes\" and \n newlines".to_string(),
            head: "feature-branch".to_string(),
            base: "main".to_string(),
            body: "This is a test body\nwith multiple lines\nand \"quoted\" text.".to_string(),
        };

        let json =
            serde_json::to_string(&pr_payload).expect("PR payload should serialize to valid JSON");
        // Verify that serde_json properly escapes the content
        assert!(json.contains("Test PR with \\\"quotes\\\" and \\n newlines"));
        assert!(json.contains("with multiple lines\\nand \\\"quoted\\\" text"));

        let release_payload = CreateReleasePayload {
            tag_name: "v1.0.0".to_string(),
            name: "v1.0.0".to_string(),
            body: "Release notes with\nmultiple lines".to_string(),
            draft: false,
            prerelease: true,
        };

        let json = serde_json::to_string(&release_payload)
            .expect("Release payload should serialize to valid JSON");
        assert!(json.contains("v1.0.0"));
        assert!(json.contains("Release notes with\\nmultiple lines"));
        assert!(json.contains("\"prerelease\":true"));
    }

    #[test]
    fn test_github_client_creation() {
        let result = GitHubClient::new("owner/repo".to_string(), "token".to_string());
        assert!(result.is_ok(), "GitHub client creation should succeed");

        let client = result.expect("Client should be created successfully");
        assert_eq!(client.repo, "owner/repo");
        assert_eq!(client.token, "token");
    }

    #[test]
    fn test_graphql_payload_serialization() {
        let payload = GraphQLRequest {
            query: "query { test }".to_string(),
            variables: serde_json::json!({"key": "value"}),
        };

        let json = serde_json::to_string(&payload)
            .expect("GraphQL payload should serialize to valid JSON");
        assert!(json.contains("query"));
        assert!(json.contains("variables"));
        assert!(json.contains("query { test }"));
    }

    #[test]
    fn tree_entries_send_text_inline_and_a_deleted_path_with_a_null_sha() {
        let entry = |path: &str, source| TreeEntry {
            path: path.to_string(),
            mode: "100644".to_string(),
            kind: "blob",
            source,
        };
        let entries = [
            entry(
                "CHANGELOG.md",
                TreeSource::Content {
                    content: "# Changelog\n".to_string(),
                },
            ),
            entry(
                "logo.png",
                TreeSource::Sha {
                    sha: Some("abc".to_string()),
                },
            ),
            entry(".sampo/changesets/done.md", TreeSource::Sha { sha: None }),
        ];
        let payload = CreateTreePayload {
            base_tree: "base",
            tree: &entries,
        };

        assert_eq!(
            serde_json::to_value(&payload).unwrap(),
            serde_json::json!({
                "base_tree": "base",
                "tree": [
                    {"path": "CHANGELOG.md", "mode": "100644", "type": "blob", "content": "# Changelog\n"},
                    {"path": "logo.png", "mode": "100644", "type": "blob", "sha": "abc"},
                    {"path": ".sampo/changesets/done.md", "mode": "100644", "type": "blob", "sha": null},
                ],
            })
        );
    }

    #[test]
    fn force_branch_updates_a_branch_that_exists() {
        let (client, requests) = serve_api(&[("200 OK", "{}"), ("200 OK", "{}")]);
        client.force_branch("release/main", "abc").unwrap();
        assert_eq!(
            *requests.lock().unwrap(),
            [
                "GET /repos/owner/repo/git/ref/heads/release/main",
                r#"PATCH /repos/owner/repo/git/refs/heads/release/main {"sha":"abc","force":true}"#,
            ]
        );
    }

    #[test]
    fn force_branch_creates_a_branch_that_is_missing() {
        let (client, requests) = serve_api(&[
            ("404 Not Found", r#"{"message":"Not Found"}"#),
            ("201 Created", "{}"),
        ]);
        client.force_branch("release/main", "abc").unwrap();
        assert_eq!(
            *requests.lock().unwrap(),
            [
                "GET /repos/owner/repo/git/ref/heads/release/main",
                r#"POST /repos/owner/repo/git/refs {"ref":"refs/heads/release/main","sha":"abc"}"#,
            ]
        );
    }

    #[test]
    fn a_refused_branch_update_is_reported_as_it_is() {
        let (client, requests) = serve_api(&[
            ("200 OK", "{}"),
            (
                "422 Unprocessable Entity",
                r#"{"message":"Cannot force-push to this branch"}"#,
            ),
        ]);
        let error = client.force_branch("release/main", "abc").unwrap_err();
        assert!(error.to_string().contains("Cannot force-push"), "{error}");
        assert_eq!(requests.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_failed_branch_lookup_writes_nothing() {
        let (client, requests) =
            serve_api(&[("403 Forbidden", r#"{"message":"Resource not accessible"}"#)]);
        let error = client.force_branch("release/main", "abc").unwrap_err();
        assert!(error.to_string().contains("Resource not accessible"));
        assert_eq!(requests.lock().unwrap().len(), 1);
    }

    #[test]
    fn create_commit_stops_when_github_builds_another_tree() {
        let (client, requests) = serve_api(&[("201 Created", r#"{"sha":"remote"}"#)]);
        let error = client
            .create_commit("message", "parent", "base", "local", &[])
            .unwrap_err();
        let error = error.to_string();
        assert!(
            error.contains("remote") && error.contains("local"),
            "{error}"
        );
        assert_eq!(
            *requests.lock().unwrap(),
            [r#"POST /repos/owner/repo/git/trees {"base_tree":"base","tree":[]}"#]
        );
    }

    #[test]
    fn create_commit_commits_the_tree_it_checked() {
        let (client, requests) = serve_api(&[
            ("201 Created", r#"{"sha":"local"}"#),
            ("201 Created", r#"{"sha":"commit"}"#),
        ]);
        let commit = client
            .create_commit("message", "parent", "base", "local", &[])
            .unwrap();
        assert_eq!(commit, "commit");
        assert_eq!(
            requests.lock().unwrap()[1],
            r#"POST /repos/owner/repo/git/commits {"message":"message","tree":"local","parents":["parent"]}"#
        );
    }
}
