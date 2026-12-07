use crate::error::{ActionError, Result};
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::{IntoUrl, Method, StatusCode, Url};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::time::Duration;

mod gitlab;

pub(crate) trait ChangeRequestHost {
    fn ensure_change_request(&self, head: &str, base: &str, title: &str, body: &str) -> Result<()>;
}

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

struct PullRequestClient {
    client: Client,
    api_url: String,
    repo: String,
    token: String,
    platform: PullRequestPlatform,
}

#[derive(Clone, Copy)]
enum PullRequestPlatform {
    Auto,
    GitHub,
    Forgejo,
    Gitea,
}

impl PullRequestClient {
    fn new(repo: String, token: String, platform: PullRequestPlatform) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent(format!("sampo-github-action/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| ActionError::SampoCommandFailed {
                operation: "http-client-init".into(),
                message: e.to_string(),
            })?;
        let api_url = std::env::var("GITHUB_API_URL")
            .ok()
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| "https://api.github.com".to_string());
        Ok(Self {
            client,
            api_url: api_url.trim_end_matches('/').to_string(),
            repo,
            token,
            platform,
        })
    }
    fn request(&self, method: Method, url: impl IntoUrl) -> RequestBuilder {
        let auth = match self.platform {
            PullRequestPlatform::Gitea => format!("token {}", self.token),
            _ => format!("Bearer {}", self.token),
        };
        self.client
            .request(method, url)
            .header("Authorization", auth)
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
        if matches!(
            self.platform,
            PullRequestPlatform::Auto | PullRequestPlatform::GitHub
        ) && status == 422
            && error_text.contains("A pull request already exists")
        {
            let owner = self.repo.split('/').next().unwrap_or("");
            println!("PR already exists, attempting to update...");
            return self.find_and_update_existing_pr(
                head_branch,
                base_branch,
                title,
                body,
                &format!("{}:{}", owner, head_branch),
            );
        }
        if matches!(
            self.platform,
            PullRequestPlatform::Auto | PullRequestPlatform::Forgejo | PullRequestPlatform::Gitea
        ) && status == 409
            && error_text
                .to_ascii_lowercase()
                .contains("pull request already exists")
        {
            println!("PR already exists, attempting to update...");
            return self.find_and_update_existing_pr(
                head_branch,
                base_branch,
                title,
                body,
                head_branch,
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
        let mut list_url = Url::parse(&format!("{}/repos/{}/pulls", self.api_url, self.repo))
            .map_err(|e| ActionError::SampoCommandFailed {
                operation: "github-list-prs".to_string(),
                message: format!("Invalid PR list URL: {}", e),
            })?;
        list_url
            .query_pairs_mut()
            .append_pair("state", "open")
            .append_pair("head", head_filter)
            .append_pair("base", base_branch);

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
}

impl ChangeRequestHost for PullRequestClient {
    fn ensure_change_request(&self, head: &str, base: &str, title: &str, body: &str) -> Result<()> {
        PullRequestClient::ensure_pull_request(self, head, base, title, body)
    }
}

pub(crate) fn create() -> Result<Box<dyn ChangeRequestHost>> {
    let platform = std::env::var("SAMPO_CODE_HOST").unwrap_or_else(|_| "auto".to_string());
    if platform.eq_ignore_ascii_case("gitlab") {
        let project = std::env::var("CI_PROJECT_PATH")
            .map_err(|_| ActionError::GitLabCredentialsNotAvailable)?;
        let token = std::env::var("GITLAB_TOKEN")
            .map_err(|_| ActionError::GitLabCredentialsNotAvailable)?;
        let api = std::env::var("CI_API_V4_URL")
            .map_err(|_| ActionError::GitLabCredentialsNotAvailable)?;
        if project.is_empty() || token.is_empty() || api.is_empty() {
            return Err(ActionError::GitLabCredentialsNotAvailable);
        }
        return Ok(Box::new(gitlab::GitLabClient::new(project, token, api)?));
    }
    let platform = match platform.to_ascii_lowercase().as_str() {
        "auto" => PullRequestPlatform::Auto,
        "github" => PullRequestPlatform::GitHub,
        "forgejo" => PullRequestPlatform::Forgejo,
        "gitea" => PullRequestPlatform::Gitea,
        _ => {
            return Err(ActionError::SampoCommandFailed {
                operation: "code-host-config".into(),
                message: format!("Unsupported SAMPO_CODE_HOST: {platform}"),
            });
        }
    };
    let repo = std::env::var("GITHUB_REPOSITORY")
        .map_err(|_| ActionError::GitHubCredentialsNotAvailable)?;
    let token =
        std::env::var("GITHUB_TOKEN").map_err(|_| ActionError::GitHubCredentialsNotAvailable)?;
    if repo.is_empty() || token.is_empty() {
        return Err(ActionError::GitHubCredentialsNotAvailable);
    }
    Ok(Box::new(PullRequestClient::new(repo, token, platform)?))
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
    fn serve_pr_responses(
        replies: Vec<(&'static str, &'static str)>,
    ) -> (PullRequestClient, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, body) in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                requests.push(line);
                let mut length = 0;
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = header.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut request_body = vec![0; length];
                reader.read_exact(&mut request_body).unwrap();
                write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
            requests
        });
        let client = PullRequestClient {
            client: Client::new(),
            api_url,
            repo: "owner/repo".into(),
            token: "token".into(),
            platform: PullRequestPlatform::Auto,
        };
        (client, server)
    }

    const MATCHING_PRS: &str = r#"[{"number":1,"head":{"ref":"release/main","repo":{"full_name":"other/repo"}},"base":{"ref":"main"}},{"number":2,"head":{"ref":"release/main","repo":{"full_name":"owner/repo"}},"base":{"ref":"main"}}]"#;
    const UPDATED_PR: &str = r#"{"number":2,"html_url":"https://example.com/2"}"#;

    #[test]
    fn forgejo_duplicate_updates_only_the_matching_pr() {
        let (client, server) = serve_pr_responses(vec![
            (
                "409 Conflict",
                r#"{"message":"pull request already exists for these targets"}"#,
            ),
            ("200 OK", MATCHING_PRS),
            ("200 OK", UPDATED_PR),
        ]);
        client
            .ensure_pull_request("release/main", "main", "title", "body")
            .unwrap();
        let requests = server.join().unwrap();
        assert!(
            requests[1].contains("head=release%2Fmain"),
            "{}",
            requests[1]
        );
        assert!(requests[1].contains("base=main"), "{}", requests[1]);
        assert!(requests[2].starts_with("PATCH /repos/owner/repo/pulls/2 "));
    }

    #[test]
    fn gitea_duplicate_uses_unqualified_head() {
        let (mut client, server) = serve_pr_responses(vec![
            (
                "409 Conflict",
                r#"{"message":"pull request already exists"}"#,
            ),
            ("200 OK", MATCHING_PRS),
            ("200 OK", UPDATED_PR),
        ]);
        client.platform = PullRequestPlatform::Gitea;
        client
            .ensure_pull_request("release/main", "main", "title", "body")
            .unwrap();
        let requests = server.join().unwrap();
        assert!(
            requests[1].contains("head=release%2Fmain"),
            "{}",
            requests[1]
        );
        assert!(requests[2].starts_with("PATCH /repos/owner/repo/pulls/2 "));
    }

    #[test]
    fn github_duplicate_updates_the_matching_pr() {
        let (client, server) = serve_pr_responses(vec![
            (
                "422 Unprocessable Entity",
                r#"{"message":"A pull request already exists"}"#,
            ),
            ("200 OK", MATCHING_PRS),
            ("200 OK", UPDATED_PR),
        ]);
        client
            .ensure_pull_request("release/main", "main", "title", "body")
            .unwrap();
        let requests = server.join().unwrap();
        assert!(
            requests[1].contains("head=owner%3Arelease%2Fmain"),
            "{}",
            requests[1]
        );
        assert!(requests[1].contains("base=main"), "{}", requests[1]);
        assert!(requests[2].starts_with("PATCH /repos/owner/repo/pulls/2 "));
    }

    #[test]
    fn unrelated_conflict_is_an_error() {
        let (client, server) =
            serve_pr_responses(vec![("409 Conflict", r#"{"message":"branch is locked"}"#)]);
        let error = client
            .ensure_pull_request("release/main", "main", "title", "body")
            .unwrap_err();
        assert!(error.to_string().contains("branch is locked"));
        assert_eq!(server.join().unwrap().len(), 1);
    }

    #[test]
    fn missing_matching_pr_is_an_error() {
        let (client, server) = serve_pr_responses(vec![
            (
                "409 Conflict",
                r#"{"message":"pull request already exists"}"#,
            ),
            (
                "200 OK",
                r#"[{"number":1,"head":{"ref":"release/main","repo":{"full_name":"other/repo"}},"base":{"ref":"main"}}]"#,
            ),
        ]);
        let error = client
            .ensure_pull_request("release/main", "main", "title", "body")
            .unwrap_err();
        assert!(error.to_string().contains("No matching open PR"));
        assert_eq!(server.join().unwrap().len(), 2);
    }

    #[test]
    fn gitlab_updates_matching_same_project_merge_request() {
        let (transport, server) = serve_pr_responses(vec![
            (
                "200 OK",
                r#"[{"iid":1,"source_branch":"release/main","target_branch":"main","source_project_id":7,"target_project_id":8,"web_url":"https://example.com/1"},{"iid":2,"source_branch":"release/main","target_branch":"main","source_project_id":8,"target_project_id":8,"web_url":"https://example.com/2"}]"#,
            ),
            (
                "200 OK",
                r#"{"iid":2,"source_branch":"release/main","target_branch":"main","source_project_id":8,"target_project_id":8,"web_url":"https://example.com/2"}"#,
            ),
        ]);
        let client = gitlab::GitLabClient::new(
            "group/subgroup/project".into(),
            "token".into(),
            transport.api_url,
        )
        .unwrap();
        client
            .ensure_change_request("release/main", "main", "title", "body")
            .unwrap();
        let requests = server.join().unwrap();
        assert!(
            requests[0].starts_with("GET /projects/group%2Fsubgroup%2Fproject/merge_requests?"),
            "{}",
            requests[0]
        );
        assert!(
            requests[1].starts_with("PUT /projects/group%2Fsubgroup%2Fproject/merge_requests/2 "),
            "{}",
            requests[1]
        );
    }

    #[test]
    fn gitlab_creates_merge_request_when_none_exists() {
        let (transport, server) = serve_pr_responses(vec![
            ("200 OK", "[]"),
            (
                "201 Created",
                r#"{"iid":3,"source_branch":"release/main","target_branch":"main","source_project_id":8,"target_project_id":8,"web_url":"https://example.com/3"}"#,
            ),
        ]);
        let client =
            gitlab::GitLabClient::new("group/project".into(), "token".into(), transport.api_url)
                .unwrap();
        client
            .ensure_change_request("release/main", "main", "title", "body")
            .unwrap();
        let requests = server.join().unwrap();
        assert!(
            requests[1].starts_with("POST /projects/group%2Fproject/merge_requests "),
            "{}",
            requests[1]
        );
    }
}
