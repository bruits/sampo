use crate::error::{ActionError, Result};
use reqwest::StatusCode;
use reqwest::blocking::{RequestBuilder, Response};
use serde::de::DeserializeOwned;

mod github_like;
mod gitlab;

use github_like::{PullRequestClient, PullRequestPlatform};

pub(crate) trait ChangeRequestHost {
    fn ensure_change_request(&self, head: &str, base: &str, title: &str, body: &str) -> Result<()>;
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
