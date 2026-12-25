//! Enrichment module for changeset messages with commit information and author acknowledgments.
//!
//! Enriches changeset messages with commit links and author thanks. The author is the account the
//! forge names, or the Git author name when it names none.

use crate::forge::{Forge, ForgeClient};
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
    /// Usernames on the forge or Git author names, matched case-insensitively.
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
    client: Option<&ForgeClient>,
    show_commit_hash: bool,
    acknowledgments: Option<Acknowledgments<'_>>,
) -> String {
    let commit = get_commit_info_for_hash(workspace, commit_hash);

    let commit_prefix = if show_commit_hash {
        build_commit_prefix(&commit, client.map(ForgeClient::forge))
    } else {
        String::new()
    };

    let acknowledgment_suffix = match acknowledgments {
        Some(acknowledgments) => build_acknowledgment_suffix(&commit, client, acknowledgments),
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
fn build_acknowledgment_suffix(
    commit: &Option<CommitInfo>,
    client: Option<&ForgeClient>,
    acknowledgments: Acknowledgments<'_>,
) -> String {
    let Some(commit) = commit else {
        return String::new();
    };
    if acknowledgments.excludes(&commit.author_name) {
        return String::new();
    }

    let Some((client, login)) =
        client.and_then(|client| Some((client, commit_account(client, &commit.sha)?)))
    else {
        return format!(" — Thanks {}!", commit.author_name);
    };
    if acknowledgments.excludes(&login) {
        return String::new();
    }
    let handle = acknowledgments.style.render(&login, client.forge());
    if client.is_first_contribution(&login).unwrap_or(false) {
        format!(" — Thanks {handle} for your first contribution 🎉!")
    } else {
        format!(" — Thanks {handle}!")
    }
}

/// The account behind a commit. A failed lookup is no reason to fail a release.
fn commit_account(client: &ForgeClient, sha: &str) -> Option<String> {
    match client.commit_author(sha) {
        // An expired token is refused where a public repository answers without one.
        Err(_) if client.has_token() => client.anonymous().commit_author(sha),
        answer => answer,
    }
    .ok()?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::{ForgeKind, Token};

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

    fn client(forge: Forge, token: Option<&str>) -> ForgeClient {
        ForgeClient::new(forge, token.map(|token| Token::Access(token.into())))
    }

    /// Answers `requests` requests, each with a status and a JSON body, and returns their heads
    /// in lowercase.
    fn stand_in(
        requests: usize,
        answer: fn(&str) -> (&'static str, &'static str),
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
                    let (status, body) = answer(&head);
                    let response = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    stream.write_all(response.as_bytes()).unwrap();
                    head
                })
                .collect()
        });
        (url, served)
    }

    const LINK: Acknowledgments<'static> = Acknowledgments {
        style: AcknowledgmentStyle::Link,
        excluded: &[],
    };

    #[test]
    fn github_credits_the_account_and_its_first_contribution() {
        let (api_url, served) = stand_in(2, |head| {
            if head.starts_with("get /repos/owner/repo/contributors?") {
                ("200 OK", r#"[{"login":"octocat","contributions":1}]"#)
            } else {
                ("200 OK", r#"{"author":{"login":"octocat"}}"#)
            }
        });
        let enterprise = forge(
            ForgeKind::GitHub,
            "https://ghe.example.com",
            &api_url,
            "owner/repo",
        );

        let suffix = build_acknowledgment_suffix(
            &commit("Author"),
            Some(&client(enterprise, Some("secret"))),
            LINK,
        );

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

    #[test]
    fn other_forges_credit_the_account_in_one_request() {
        for kind in [ForgeKind::Forgejo, ForgeKind::Gitea, ForgeKind::GitLab] {
            let (api_url, served) = stand_in(1, |head| {
                if head.starts_with("get /projects/") {
                    (
                        "200 OK",
                        r#"[{"state":"merged","author":{"username":"ada"}}]"#,
                    )
                } else {
                    ("200 OK", r#"{"author":{"login":"ada"}}"#)
                }
            });
            let other = forge(kind, "https://git.example.com", &api_url, "owner/repo");
            let suffix = build_acknowledgment_suffix(
                &commit("Author"),
                Some(&client(other, Some("secret"))),
                LINK,
            );
            assert_eq!(
                suffix, " — Thanks [@ada](https://git.example.com/ada)!",
                "{kind}"
            );
            served.join().unwrap();
        }
    }

    #[test]
    fn a_refused_token_leaves_the_public_answer() {
        let (api_url, served) = stand_in(3, |head| {
            if head.contains("authorization:") {
                ("401 Unauthorized", "{}")
            } else {
                ("200 OK", r#"{"author":{"login":"octocat"}}"#)
            }
        });
        let github = forge(
            ForgeKind::GitHub,
            "https://github.com",
            &api_url,
            "owner/repo",
        );
        let suffix = build_acknowledgment_suffix(
            &commit("Author"),
            Some(&client(github, Some("expired"))),
            MENTION,
        );
        assert_eq!(suffix, " — Thanks @octocat!");
        served.join().unwrap();
    }

    #[test]
    fn the_git_author_is_credited_when_the_forge_names_nobody() {
        for kind in [
            ForgeKind::GitHub,
            ForgeKind::Forgejo,
            ForgeKind::Gitea,
            ForgeKind::GitLab,
        ] {
            let (api_url, served) = stand_in(1, |_| ("404 Not Found", "{}"));
            let unknown = forge(kind, "https://git.example.com", &api_url, "owner/repo");
            for unknown in [
                client(unknown, None),
                // Nothing answers there.
                client(
                    forge(kind, "https://git.example.com", "http://127.0.0.1:9", "o/r"),
                    Some("secret"),
                ),
            ] {
                assert_eq!(
                    build_acknowledgment_suffix(&commit("Author"), Some(&unknown), MENTION),
                    " — Thanks Author!",
                    "{kind}"
                );
            }
            served.join().unwrap();
        }
        assert_eq!(
            build_acknowledgment_suffix(&commit("Author"), None, MENTION),
            " — Thanks Author!"
        );
        assert_eq!(build_acknowledgment_suffix(&None, None, MENTION), "");
    }

    #[test]
    fn an_excluded_account_is_not_credited() {
        let (api_url, served) = stand_in(1, |_| ("200 OK", r#"{"author":{"login":"octocat"}}"#));
        let forgejo = forge(
            ForgeKind::Forgejo,
            "https://codeberg.org",
            &api_url,
            "owner/repo",
        );
        let excluded = ["OctoCat".to_string()];
        let suffix = build_acknowledgment_suffix(
            &commit("Author"),
            Some(&client(forgejo, None)),
            Acknowledgments {
                excluded: &excluded,
                ..MENTION
            },
        );
        assert_eq!(suffix, "");
        served.join().unwrap();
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

        let offline = client(github("owner/repo"), None);

        // Test enrichment with all features enabled
        let enriched = enrich_changeset_message(
            "fix: resolve critical bug",
            &commit_hash,
            repo_path,
            Some(&offline),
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
            Some(&offline),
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
            Some(&offline),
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
}
