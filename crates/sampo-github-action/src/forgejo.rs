use crate::error::Result;
use crate::github::GitHubClient;
use reqwest::StatusCode;

/// Forgejo-specific pull request behavior backed by the shared REST client.
pub(crate) struct ForgejoClient<'a> {
    github: &'a GitHubClient,
}

impl<'a> ForgejoClient<'a> {
    pub(crate) fn new(github: &'a GitHubClient) -> Self {
        Self { github }
    }

    pub(crate) fn is_duplicate_pull_request(status: StatusCode, body: &str) -> bool {
        status == StatusCode::CONFLICT
            && body
                .to_ascii_lowercase()
                .contains("pull request already exists")
    }

    pub(crate) fn update_existing_pull_request(
        &self,
        head: &str,
        base: &str,
        title: &str,
        body: &str,
    ) -> Result<()> {
        self.github
            .find_and_update_existing_pr(head, base, title, body, head)
    }
}
