use super::{ChangeRequestHost, check_status, parse_json, send};
use crate::error::{ActionError, Result};
use reqwest::blocking::Client;
use reqwest::{Method, Url};
use serde::Deserialize;
use std::time::Duration;

pub(super) struct GitLabClient {
    client: Client,
    api_url: String,
    project: String,
    token: String,
}

#[derive(Deserialize)]
struct MergeRequest {
    iid: u64,
    source_branch: String,
    target_branch: String,
    source_project_id: u64,
    target_project_id: u64,
    web_url: String,
}

impl GitLabClient {
    pub(super) fn new(project: String, token: String, api_url: String) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent(format!("sampo-github-action/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| ActionError::SampoCommandFailed {
                operation: "http-client-init".into(),
                message: e.to_string(),
            })?;
        Ok(Self {
            client,
            api_url: api_url.trim_end_matches('/').to_string(),
            project,
            token,
        })
    }

    fn endpoint(&self) -> Result<Url> {
        let mut url = Url::parse(&format!("{}/projects/", self.api_url)).map_err(|e| {
            ActionError::SampoCommandFailed {
                operation: "gitlab-merge-request".into(),
                message: e.to_string(),
            }
        })?;
        url.path_segments_mut()
            .map_err(|_| ActionError::SampoCommandFailed {
                operation: "gitlab-merge-request".into(),
                message: "Invalid GitLab API URL".into(),
            })?
            .pop_if_empty()
            .push(&self.project)
            .push("merge_requests");
        Ok(url)
    }
}

impl ChangeRequestHost for GitLabClient {
    fn ensure_change_request(&self, head: &str, base: &str, title: &str, body: &str) -> Result<()> {
        let endpoint = self.endpoint()?;
        let mut list_url = endpoint.clone();
        list_url
            .query_pairs_mut()
            .append_pair("state", "opened")
            .append_pair("source_branch", head)
            .append_pair("target_branch", base);
        let response = send(
            self.client
                .request(Method::GET, list_url.clone())
                .bearer_auth(&self.token),
            "gitlab-list-mrs",
            "GitLab merge request listing failed",
        )?;
        let response = check_status(response, "gitlab-list-mrs", |status, text| {
            format!("GitLab merge request listing failed ({status}): {text}")
        })?;
        let requests: Vec<MergeRequest> =
            parse_json(response, "gitlab-list-mrs", "merge request list")?;
        let existing = requests.iter().find(|mr| {
            mr.source_branch == head
                && mr.target_branch == base
                && mr.source_project_id == mr.target_project_id
        });
        let payload = serde_json::json!({"source_branch":head,"target_branch":base,"title":title,"description":body});
        let (method, url) = if let Some(mr) = existing {
            let mut url = endpoint.clone();
            url.path_segments_mut()
                .map_err(|_| ActionError::SampoCommandFailed {
                    operation: "gitlab-update-mr".into(),
                    message: "Invalid GitLab API URL".into(),
                })?
                .push(&mr.iid.to_string());
            (Method::PUT, url)
        } else {
            (Method::POST, endpoint)
        };
        let response = send(
            self.client
                .request(method, url)
                .bearer_auth(&self.token)
                .json(&payload),
            "gitlab-save-mr",
            "GitLab merge request write failed",
        )?;
        let response = check_status(response, "gitlab-save-mr", |status, text| {
            format!("GitLab merge request write failed ({status}): {text}")
        })?;
        let mr: MergeRequest = parse_json(response, "gitlab-save-mr", "merge request response")?;
        println!("Merge request created or updated: {}", mr.web_url);
        Ok(())
    }
}
