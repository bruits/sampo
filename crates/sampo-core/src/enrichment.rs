//! Enrichment module for changeset messages with commit information and author acknowledgments.
//!
//! Enriches changeset messages with commit links and author thanks using a fallback strategy:
//! GitHub API (with token) → GitHub public API → Git author name.
//!
//! Only GitHub is asked who wrote a commit.

use crate::USER_AGENT;
use crate::forge::{Forge, ForgeKind};
use serde::Deserialize;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone)]
pub struct CommitInfo {
    pub sha: String,
    pub short_sha: String,
    pub author_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcknowledgmentStyle {
    /// Subscribes the person to wherever it appears.
    Mention,
    Link,
}

impl AcknowledgmentStyle {
    fn render(self, login: &str, forge: &Forge) -> String {
        match self {
            Self::Mention => format!("@{login}"),
            Self::Link => format!("[@{login}]({})", forge.user_url(login)),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Acknowledgments<'a> {
    pub style: AcknowledgmentStyle,
    /// GitHub usernames or Git author names, matched case-insensitively.
    pub excluded: &'a [String],
}

impl Acknowledgments<'_> {
    fn excludes(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        self.excluded.iter().any(|entry| {
            let entry = entry.trim();
            entry.strip_prefix('@').unwrap_or(entry).to_lowercase() == name
        })
    }
}

#[derive(Debug, Clone)]
pub struct GitHubUserInfo {
    /// GitHub username (login)
    pub login: String,
    /// Whether this appears to be the user's first contribution to the repository
    pub is_first_contribution: bool,
}

/// GitHub API response structures
#[derive(Deserialize)]
struct CommitAuthor {
    login: String,
}

#[derive(Deserialize)]
struct CommitApiResponse {
    author: Option<CommitAuthor>,
}

#[derive(Deserialize)]
struct Contributor {
    login: Option<String>,
    contributions: u64,
}

/// Get the commit hash for a specific file path
pub fn get_commit_hash_for_path(repo_root: &Path, file_path: &Path) -> Option<String> {
    let output = Command::new("git")
        .current_dir(repo_root)
        .args([
            "log",
            "--diff-filter=A",
            "-1",
            "--format=%H",
            "--",
            &file_path.to_string_lossy(),
        ])
        .output()
        .ok()?;

    if output.status.success() {
        let hash = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !hash.is_empty() { Some(hash) } else { None }
    } else {
        None
    }
}

/// Enrich a changeset message with commit information and author acknowledgments
pub fn enrich_changeset_message(
    message: &str,
    commit_hash: &str,
    workspace: &Path,
    forge: Option<&Forge>,
    token: Option<&str>,
    show_commit_hash: bool,
    acknowledgments: Option<Acknowledgments<'_>>,
) -> String {
    // Create a tokio runtime for this blocking call
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(enrich_changeset_message_async(
        message,
        commit_hash,
        workspace,
        forge,
        token,
        show_commit_hash,
        acknowledgments,
    ))
}

/// Async version of enrich_changeset_message for internal use
async fn enrich_changeset_message_async(
    message: &str,
    commit_hash: &str,
    workspace: &Path,
    forge: Option<&Forge>,
    token: Option<&str>,
    show_commit_hash: bool,
    acknowledgments: Option<Acknowledgments<'_>>,
) -> String {
    let commit = get_commit_info_for_hash(workspace, commit_hash);

    let commit_prefix = if show_commit_hash {
        build_commit_prefix(&commit, forge)
    } else {
        String::new()
    };

    let acknowledgment_suffix = match acknowledgments {
        Some(acknowledgments) => {
            build_acknowledgment_suffix(&commit, forge, token, acknowledgments).await
        }
        None => String::new(),
    };

    crate::markdown::compose_markdown_with_affixes(message, &commit_prefix, &acknowledgment_suffix)
}

/// Get commit information for a specific commit hash
fn get_commit_info_for_hash(repo_root: &Path, commit_hash: &str) -> Option<CommitInfo> {
    // Use \x1f (Unit Separator) to avoid conflicts with user content
    let format_arg = "--format=%H\x1f%h\x1f%an";
    let output = Command::new("git")
        .current_dir(repo_root)
        .args(["show", "--no-patch", format_arg, commit_hash])
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let parts: Vec<&str> = stdout.trim().split('\x1f').collect();
    if parts.len() != 3 {
        return None;
    }

    Some(CommitInfo {
        sha: parts[0].to_string(),
        short_sha: parts[1].to_string(),
        author_name: parts[2].to_string(),
    })
}

/// Build commit prefix for enhanced messages
fn build_commit_prefix(commit: &Option<CommitInfo>, forge: Option<&Forge>) -> String {
    if let Some(commit) = commit {
        if let Some(forge) = forge {
            format!("[{}]({}) ", commit.short_sha, forge.commit_url(&commit.sha))
        } else {
            format!("{} ", commit.short_sha)
        }
    } else {
        String::new()
    }
}

/// Build acknowledgment suffix for enhanced messages
async fn build_acknowledgment_suffix(
    commit: &Option<CommitInfo>,
    forge: Option<&Forge>,
    token: Option<&str>,
    acknowledgments: Acknowledgments<'_>,
) -> String {
    let Some(commit) = commit else {
        return String::new();
    };
    if acknowledgments.excludes(&commit.author_name) {
        return String::new();
    }
    let style = acknowledgments.style;
    // The lookups below speak GitHub's API, and a token goes to no other forge.
    let forge = forge.filter(|forge| forge.kind == ForgeKind::GitHub);

    // If we have both GitHub repo and token, try to get GitHub user info with first contribution detection
    if let (Some(forge), Some(token)) = (forge, token)
        && let Some(github_user) = get_github_user_for_commit(forge, &commit.sha, token).await
    {
        if acknowledgments.excludes(&github_user.login) {
            return String::new();
        }
        let handle = style.render(&github_user.login, forge);
        return if github_user.is_first_contribution {
            format!(" — Thanks {handle} for your first contribution 🎉!")
        } else {
            format!(" — Thanks {handle}!")
        };
    }

    // Public repositories serve their commits without a token
    if let Some(forge) = forge
        && let Some(github_user) = get_github_user_for_commit_public(forge, &commit.sha).await
    {
        if acknowledgments.excludes(&github_user.login) {
            return String::new();
        }
        return format!(" — Thanks {}!", style.render(&github_user.login, forge));
    }

    // Fallback to just the Git author name
    format!(" — Thanks {}!", commit.author_name)
}

/// Get GitHub user information for a commit
async fn get_github_user_for_commit(
    forge: &Forge,
    commit_sha: &str,
    token: &str,
) -> Option<GitHubUserInfo> {
    let commit_url = format!(
        "{}/repos/{}/commits/{}",
        forge.api_url, forge.repository, commit_sha
    );

    let commit_json = github_api_get(&commit_url, token).await?;
    let commit: CommitApiResponse = serde_json::from_str(&commit_json).ok()?;
    let login = commit.author?.login;

    // Check if first contribution when we have a token
    let is_first_contribution = check_first_contribution(forge, &login, token).await;

    Some(GitHubUserInfo {
        login,
        is_first_contribution,
    })
}

/// Get GitHub user information for a commit from public API (no token required)
async fn get_github_user_for_commit_public(
    forge: &Forge,
    commit_sha: &str,
) -> Option<GitHubUserInfo> {
    let commit_url = format!(
        "{}/repos/{}/commits/{}",
        forge.api_url, forge.repository, commit_sha
    );

    let commit_json = github_api_get_public(&commit_url).await?;
    let commit: CommitApiResponse = serde_json::from_str(&commit_json).ok()?;
    let login = commit.author?.login;

    Some(GitHubUserInfo {
        login,
        is_first_contribution: false, // Cannot detect without token
    })
}

/// Check if a user is making their first contribution to a repository
async fn check_first_contribution(forge: &Forge, login: &str, token: &str) -> bool {
    const PER_PAGE: u32 = 100;
    const MAX_PAGES: u32 = 20; // Safety bound to avoid excessive paging

    for page in 1..=MAX_PAGES {
        let contributors_url = format!(
            "{}/repos/{}/contributors?per_page={}&page={}&anon=true",
            forge.api_url, forge.repository, PER_PAGE, page
        );

        let Some(body) = github_api_get(&contributors_url, token).await else {
            break;
        };

        let Ok(contributors): Result<Vec<Contributor>, _> = serde_json::from_str(&body) else {
            break;
        };

        if contributors.is_empty() {
            break;
        }

        if let Some(contributor) = contributors
            .into_iter()
            .find(|c| c.login.as_deref() == Some(login))
        {
            return contributor.contributions == 1;
        }
    }

    // If we can't find the user in contributors, assume it's not their first contribution
    // This is a conservative approach for cases where the API might have issues
    false
}

/// Perform a GET request to GitHub API and return the response body as String
///
/// Uses reqwest to make HTTP requests to the GitHub API with proper authentication
/// and headers. Returns None if the request fails or returns empty content.
async fn github_api_get(url: &str, token: &str) -> Option<String> {
    let client = reqwest::Client::new();

    let response = client
        .get(url)
        .header("Authorization", format!("Bearer {}", token))
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .header("User-Agent", USER_AGENT)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .ok()?;

    if !response.status().is_success() {
        return None;
    }

    let body = response.text().await.ok()?;
    if body.trim().is_empty() {
        None
    } else {
        Some(body)
    }
}

/// Perform a GET request to GitHub API without authentication (for public repos)
///
/// Similar to github_api_get but without authorization header.
/// Only works with public repositories and endpoints.
async fn github_api_get_public(url: &str) -> Option<String> {
    let client = reqwest::Client::new();

    let response = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .header("User-Agent", USER_AGENT)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .ok()?;

    if !response.status().is_success() {
        return None;
    }

    let body = response.text().await.ok()?;
    if body.trim().is_empty() {
        None
    } else {
        Some(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MENTION: Acknowledgments<'static> = Acknowledgments {
        style: AcknowledgmentStyle::Mention,
        excluded: &[],
    };

    fn forge(kind: ForgeKind, web_url: &str, api_url: &str, repository: &str) -> Forge {
        Forge {
            kind,
            web_url: web_url.into(),
            api_url: api_url.into(),
            repository: repository.into(),
        }
    }

    /// GitHub with an API nothing answers at, so that lookups fail without leaving the machine.
    fn github(repository: &str) -> Forge {
        forge(
            ForgeKind::GitHub,
            "https://github.com",
            "http://127.0.0.1:9",
            repository,
        )
    }

    fn commit(author_name: &str) -> Option<CommitInfo> {
        Some(CommitInfo {
            sha: "abcd1234".to_string(),
            short_sha: "abcd".to_string(),
            author_name: author_name.to_string(),
        })
    }

    fn stand_in(
        requests: usize,
        answer: fn(&str) -> &'static str,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            (0..requests)
                .map(|_| {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut head = Vec::new();
                    let mut buffer = [0u8; 1024];
                    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
                        match stream.read(&mut buffer) {
                            Ok(0) | Err(_) => break,
                            Ok(read) => head.extend_from_slice(&buffer[..read]),
                        }
                    }
                    let head = String::from_utf8_lossy(&head).to_lowercase();
                    let body = answer(head.split(' ').nth(1).unwrap_or_default());
                    let response = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    stream.write_all(response.as_bytes()).unwrap();
                    head
                })
                .collect()
        });
        (url, served)
    }

    #[tokio::test]
    async fn credits_ask_the_api_the_github_forge_names() {
        let (api_url, served) = stand_in(2, |path| {
            if path.starts_with("/repos/owner/repo/contributors") {
                r#"[{"login":"octocat","contributions":1}]"#
            } else {
                r#"{"author":{"login":"octocat"}}"#
            }
        });
        let enterprise = forge(
            ForgeKind::GitHub,
            "https://ghe.example.com",
            &api_url,
            "owner/repo",
        );

        let link = Acknowledgments {
            style: AcknowledgmentStyle::Link,
            ..MENTION
        };
        let suffix =
            build_acknowledgment_suffix(&commit("Author"), Some(&enterprise), Some("secret"), link)
                .await;

        assert_eq!(
            suffix,
            " — Thanks [@octocat](https://ghe.example.com/octocat) for your first contribution 🎉!"
        );
        let requests = served.join().unwrap();
        assert!(requests[0].starts_with("get /repos/owner/repo/commits/abcd1234 "));
        assert!(requests[1].starts_with("get /repos/owner/repo/contributors?"));
        assert!(
            requests
                .iter()
                .all(|request| request.contains("authorization: bearer secret"))
        );
    }

    #[tokio::test]
    async fn another_forge_is_linked_but_never_asked() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());

        for kind in [ForgeKind::Forgejo, ForgeKind::Gitea, ForgeKind::GitLab] {
            let other = forge(kind, "https://git.example.com", &api_url, "owner/repo");
            for token in [Some("secret"), None] {
                let suffix =
                    build_acknowledgment_suffix(&commit("Author"), Some(&other), token, MENTION)
                        .await;
                assert_eq!(suffix, " — Thanks Author!");
            }
            assert!(
                build_commit_prefix(&commit("Author"), Some(&other))
                    .starts_with("[abcd](https://git.example.com/owner/repo/")
            );
        }

        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn build_commit_prefix_with_repo() {
        let commit = Some(CommitInfo {
            sha: "abcd1234".to_string(),
            short_sha: "abcd".to_string(),
            author_name: "Author".to_string(),
        });

        let prefix = build_commit_prefix(&commit, Some(&github("owner/repo")));
        assert_eq!(
            prefix,
            "[abcd](https://github.com/owner/repo/commit/abcd1234) "
        );
    }

    #[test]
    fn build_commit_prefix_without_repo() {
        let commit = Some(CommitInfo {
            sha: "abcd1234".to_string(),
            short_sha: "abcd".to_string(),
            author_name: "Author".to_string(),
        });

        let prefix = build_commit_prefix(&commit, None);
        assert_eq!(prefix, "abcd ");
    }

    #[test]
    fn format_enriched_message_complete_is_covered_in_markdown_tests() {}

    #[test]
    fn enrich_changeset_message_integration() {
        use std::fs;
        use tempfile::TempDir;

        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        // Initialize a git repo
        std::process::Command::new("git")
            .arg("init")
            .current_dir(repo_path)
            .output()
            .unwrap();

        // Configure git user
        std::process::Command::new("git")
            .args(["config", "user.name", "Test User"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        std::process::Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        // Create a test file and commit it
        let test_file = repo_path.join("test.md");
        fs::write(&test_file, "initial content").unwrap();

        std::process::Command::new("git")
            .args(["add", "test.md"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        std::process::Command::new("git")
            .args(["commit", "-m", "initial commit"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        // Get the commit hash
        let commit_hash = get_commit_hash_for_path(repo_path, &test_file)
            .expect("Should find commit hash for test file");

        // Test enrichment with all features enabled
        let enriched = enrich_changeset_message(
            "fix: resolve critical bug",
            &commit_hash,
            repo_path,
            Some(&github("owner/repo")),
            None, // no GitHub token for this test
            true, // show commit hash
            Some(MENTION),
        );

        // Should contain the commit hash link and author thanks
        assert!(
            enriched.contains(&commit_hash[..8]),
            "Should contain short commit hash"
        );
        assert!(
            enriched.contains("Thanks Test User!"),
            "Should contain author thanks"
        );
        assert!(
            enriched.contains("fix: resolve critical bug"),
            "Should contain original message"
        );

        // Test with features disabled
        let plain = enrich_changeset_message(
            "fix: resolve critical bug",
            &commit_hash,
            repo_path,
            Some(&github("owner/repo")),
            None,
            false, // no commit hash
            None,
        );

        assert_eq!(
            plain, "fix: resolve critical bug",
            "Should be unchanged when features disabled"
        );

        let excluded = ["test user".to_string()];
        let unthanked = enrich_changeset_message(
            "fix: resolve critical bug",
            &commit_hash,
            repo_path,
            Some(&github("owner/repo")),
            None,
            true,
            Some(Acknowledgments {
                excluded: &excluded,
                ..MENTION
            }),
        );
        assert!(unthanked.contains(&commit_hash[..8]));
        assert!(!unthanked.contains("Thanks"));
    }

    #[test]
    fn get_commit_hash_returns_creation_commit_not_modification() {
        use std::fs;
        use tempfile::TempDir;

        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        // Initialize a git repo
        std::process::Command::new("git")
            .arg("init")
            .current_dir(repo_path)
            .output()
            .unwrap();

        // Configure git user for initial commit
        std::process::Command::new("git")
            .args(["config", "user.name", "Original Author"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        std::process::Command::new("git")
            .args(["config", "user.email", "original@example.com"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        // Create and commit file
        let test_file = repo_path.join("changeset.md");
        fs::write(&test_file, "initial content").unwrap();

        std::process::Command::new("git")
            .args(["add", "changeset.md"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        std::process::Command::new("git")
            .args(["commit", "-m", "create changeset"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        // Record the creation commit hash
        let creation_commit =
            get_commit_hash_for_path(repo_path, &test_file).expect("Should find creation commit");

        // Now modify the file with a different author
        std::process::Command::new("git")
            .args(["config", "user.name", "Editor"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        std::process::Command::new("git")
            .args(["config", "user.email", "editor@example.com"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        fs::write(&test_file, "modified content").unwrap();

        std::process::Command::new("git")
            .args(["add", "changeset.md"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        std::process::Command::new("git")
            .args(["commit", "-m", "edit changeset"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        // After modification, get_commit_hash_for_path should still return the creation commit
        let hash_after_modification = get_commit_hash_for_path(repo_path, &test_file)
            .expect("Should find commit after modification");

        assert_eq!(
            hash_after_modification, creation_commit,
            "Should return creation commit, not modification commit"
        );

        // Verify we can get the correct author from the creation commit
        let commit_info =
            get_commit_info_for_hash(repo_path, &creation_commit).expect("Should get commit info");
        assert_eq!(
            commit_info.author_name, "Original Author",
            "Should credit original author, not editor"
        );
    }

    #[test]
    fn get_commit_hash_returns_latest_creation_after_delete_recreate() {
        use std::fs;
        use tempfile::TempDir;

        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        // Initialize a git repo
        std::process::Command::new("git")
            .arg("init")
            .current_dir(repo_path)
            .output()
            .unwrap();

        // Configure git user for first creation
        std::process::Command::new("git")
            .args(["config", "user.name", "First Author"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        std::process::Command::new("git")
            .args(["config", "user.email", "first@example.com"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        // Create and commit file
        let test_file = repo_path.join("changeset.md");
        fs::write(&test_file, "first version").unwrap();

        std::process::Command::new("git")
            .args(["add", "changeset.md"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        std::process::Command::new("git")
            .args(["commit", "-m", "first creation"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        let first_creation_commit = get_commit_hash_for_path(repo_path, &test_file)
            .expect("Should find first creation commit");

        // Delete the file
        fs::remove_file(&test_file).unwrap();

        std::process::Command::new("git")
            .args(["add", "changeset.md"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        std::process::Command::new("git")
            .args(["commit", "-m", "delete changeset"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        // Re-create the file with a different author
        std::process::Command::new("git")
            .args(["config", "user.name", "Second Author"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        std::process::Command::new("git")
            .args(["config", "user.email", "second@example.com"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        fs::write(&test_file, "second version").unwrap();

        std::process::Command::new("git")
            .args(["add", "changeset.md"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        std::process::Command::new("git")
            .args(["commit", "-m", "recreate changeset"])
            .current_dir(repo_path)
            .output()
            .unwrap();

        // Should return the latest creation commit (second author's)
        let latest_creation_commit = get_commit_hash_for_path(repo_path, &test_file)
            .expect("Should find latest creation commit");

        assert_ne!(
            latest_creation_commit, first_creation_commit,
            "Should return different commit after delete/recreate"
        );

        // Verify we credit the second author (current file creator)
        let commit_info = get_commit_info_for_hash(repo_path, &latest_creation_commit)
            .expect("Should get commit info");
        assert_eq!(
            commit_info.author_name, "Second Author",
            "Should credit the author who re-created the file"
        );
    }

    #[tokio::test]
    async fn test_github_api_get_with_invalid_token() {
        // Test with invalid token should return None (graceful failure)
        let result = github_api_get(
            "https://api.github.com/repos/bruits/sampo/commits/invalid",
            "invalid_token",
        )
        .await;
        assert!(result.is_none(), "Should return None for invalid requests");
    }

    #[tokio::test]
    async fn test_check_first_contribution_no_token() {
        // Test check_first_contribution without valid token
        let result =
            check_first_contribution(&github("bruits/sampo"), "testuser", "invalid_token").await;
        // Should return false (conservative default) when API calls fail
        assert!(!result, "Should return false when API calls fail");
    }

    #[tokio::test]
    async fn test_build_acknowledgment_suffix_fallback() {
        // Test that acknowledgment falls back to Git author when GitHub API fails
        let commit = Some(CommitInfo {
            sha: "abcd1234".to_string(),
            short_sha: "abcd".to_string(),
            author_name: "Local Developer".to_string(),
        });

        // Test without GitHub repo/token (should use Git author)
        let result = build_acknowledgment_suffix(&commit, None, None, MENTION).await;
        assert_eq!(result, " — Thanks Local Developer!");

        // Test with empty commit
        let result =
            build_acknowledgment_suffix(&None, Some(&github("owner/repo")), Some("token"), MENTION)
                .await;
        assert_eq!(result, "");
    }

    #[tokio::test]
    async fn test_get_github_user_for_commit_public() {
        // Test public API access (should fail gracefully with invalid repo)
        let result =
            get_github_user_for_commit_public(&github("invalid/repo"), "invalid_sha").await;
        assert!(result.is_none(), "Should return None for invalid requests");
    }

    #[tokio::test]
    async fn test_github_api_get_public_with_invalid_url() {
        // Test public API with invalid URL should return None
        let result = github_api_get_public("https://api.github.com/invalid/endpoint").await;
        assert!(result.is_none(), "Should return None for invalid requests");
    }

    #[test]
    fn exclusions_match_logins_and_names_case_insensitively() {
        let excluded = ["@OctoCat".to_string(), " Jane Doe ".to_string()];
        let acknowledgments = Acknowledgments {
            excluded: &excluded,
            ..MENTION
        };
        assert!(acknowledgments.excludes("octocat"));
        assert!(acknowledgments.excludes("jane doe"));
        assert!(!acknowledgments.excludes("octocat2"));
        assert!(!acknowledgments.excludes("Jane"));
    }

    #[test]
    fn link_style_credits_without_mentioning() {
        let forge = github("owner/repo");
        assert_eq!(
            AcknowledgmentStyle::Mention.render("octocat", &forge),
            "@octocat"
        );
        assert_eq!(
            AcknowledgmentStyle::Link.render("octocat", &forge),
            "[@octocat](https://github.com/octocat)"
        );
    }

    #[tokio::test]
    async fn test_build_acknowledgment_suffix_with_public_repo() {
        let commit = Some(CommitInfo {
            sha: "abcd1234".to_string(),
            short_sha: "abcd".to_string(),
            author_name: "Test Author".to_string(),
        });

        // Test with repo_slug but no token (should try public API, fall back to Git author)
        let result =
            build_acknowledgment_suffix(&commit, Some(&github("invalid/repo")), None, MENTION)
                .await;
        assert_eq!(result, " — Thanks Test Author!");

        // Test with neither repo nor token
        let result = build_acknowledgment_suffix(&commit, None, None, MENTION).await;
        assert_eq!(result, " — Thanks Test Author!");
    }
}
