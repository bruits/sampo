//! What the GitHub App does on GitHub, from a webhook to the requests it makes.

use crate::github_app::GitHubApp;
use crate::instance_tests::Log;
use crate::stand_in::{StandIn, base64, not_found, ok};
use crate::webhook::{Webhook, router};
use axum::http::StatusCode;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use std::time::Duration;

const SECRET: &str = "webhook key";
const BOT: &str = "sampo-s-bot[bot]";

const VALID: (&str, &str) = (
    ".sampo/changesets/first.md",
    "---\ncargo/example: minor\n---\n\nAdded a flag.\n",
);
const MALFORMED: (&str, &str) = (".sampo/changesets/broken.md", "Fixed a bug.\n");

const MISSING: &str = "\
<!-- sampo-bot:changeset-check -->
## ⚠️ No changeset detected

No new `.sampo/changesets/*.md` files were detected in this PR. To add one:

- run `sampo add`
- follow the prompts to pick the affected packages and describe the change
- commit the generated file to this pull request, and it will be detected automatically

If this PR isn't supposed to introduce any changes (e.g., documentation updates), you can ignore this message.
";
const PRESENT: &str = "\
<!-- sampo-bot:changeset-check -->
## 🧭 Changeset detected

Merging this PR will release the following updates:

## example (Cargo) — minor version bump

### Minor changes

- Added a flag.

";
const BROKEN: &str = "\
Detected issues with these files:
- `.sampo/changesets/broken.md`: Changeset error: Failed to parse changeset: missing front matter
";
const NOT_APPROVED: &str =
    "<!-- sampo-bot:review-state {\"approval_review_id\":null,\"approved_head\":null} -->\n";

/// The end of a comment when review 7 approves the pull request at `head`.
fn approved_at(head: &str) -> String {
    format!(
        "<!-- sampo-bot:review-state {{\"approval_review_id\":7,\"approved_head\":\"{head}\"}} -->\n"
    )
}

/// Pull request 7 of `owner/repo`, whose last commit is `c0ffee`.
#[derive(Clone, Default)]
struct Pull {
    branch: &'static str,
    body: Option<&'static str>,
    /// The files it adds, as (path, content).
    added: Vec<(&'static str, &'static str)>,
    /// As (id, author, body).
    comments: Vec<(u64, &'static str, String)>,
    /// As (id, author, state).
    reviews: Vec<(u64, &'static str, &'static str)>,
    from_fork: bool,
    refuses_reviews: bool,
}

fn account(login: &str) -> Value {
    let url = "https://example.com/";
    let mut account = json!({
        "login": login, "id": 1, "node_id": "n", "gravatar_id": "", "type": "User",
        "site_admin": false,
    });
    for name in [
        "avatar_url",
        "url",
        "html_url",
        "followers_url",
        "following_url",
        "gists_url",
        "starred_url",
        "subscriptions_url",
        "organizations_url",
        "repos_url",
        "events_url",
        "received_events_url",
    ] {
        account[name] = url.into();
    }
    account
}

fn comment(id: u64, author: &str, body: &str) -> Value {
    let url = "https://example.com/";
    json!({
        "id": id, "node_id": "n", "body": body, "user": account(author), "url": url,
        "html_url": url, "issue_url": url, "author_association": "NONE",
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
    })
}

fn review(id: u64, author: &str, state: &str) -> Value {
    json!({
        "id": id, "node_id": "n", "html_url": "https://example.com/", "user": account(author),
        "state": state,
    })
}

impl Pull {
    /// The pull request as GitHub describes it, in its API and in a webhook.
    fn json(&self) -> Value {
        let head = if self.from_fork {
            "ann/repo"
        } else {
            "owner/repo"
        };
        json!({
            "number": 7, "body": self.body,
            "head": { "ref": self.branch, "sha": "c0ffee", "repo": { "full_name": head } },
            "base": { "ref": "main", "repo": { "full_name": "owner/repo" } },
        })
    }

    fn payload(&self, action: &str) -> Value {
        json!({
            "action": action, "number": 7, "pull_request": self.json(),
            "repository": {
                "name": "repo", "full_name": "owner/repo", "owner": { "login": "owner" },
            },
        })
    }

    fn serve(self) -> StandIn {
        StandIn::serve_writes(move |_, request, _| {
            let request = request.split('?').next().unwrap();
            let path = request.strip_prefix("GET /repos/owner/repo/");
            let list = |items: Vec<Value>| ok(Value::from(items).to_string());
            match path {
                Some("installation") => ok(r#"{"id":42,"app_slug":"sampo-s-bot"}"#),
                Some("pulls/7") => ok(self.json().to_string()),
                Some("pulls/7/files") => list(
                    self.added
                        .iter()
                        .map(|(path, content)| {
                            let lines = content.lines().map(|line| format!("+{line}\n"));
                            let patch: String = lines.collect();
                            json!({
                                "sha": "f", "filename": path, "status": "added",
                                "additions": 1, "deletions": 0, "changes": 1,
                                "blob_url": "https://example.com/",
                                "raw_url": "https://example.com/",
                                "contents_url": "https://example.com/",
                                "patch": format!("@@ -0,0 +1 @@\n{patch}"),
                            })
                        })
                        .collect(),
                ),
                Some("issues/7/comments") => list(
                    self.comments
                        .iter()
                        .map(|(id, author, body)| comment(*id, author, body))
                        .collect(),
                ),
                Some("pulls/7/reviews") => list(
                    self.reviews
                        .iter()
                        .map(|(id, author, state)| review(*id, author, state))
                        .collect(),
                ),
                Some(path) => {
                    if let Some(id) = path.strip_prefix("pulls/7/reviews/") {
                        let found = self
                            .reviews
                            .iter()
                            .find(|review| review.0.to_string() == id);
                        return found.map_or_else(not_found, |(id, author, state)| {
                            ok(review(*id, author, state).to_string())
                        });
                    }
                    let path = path.strip_prefix("contents/");
                    let added = self.added.iter().find(|added| Some(added.0) == path);
                    added.map_or_else(not_found, |(_, content)| {
                        ok(json!({ "content": base64(content), "encoding": "base64" }).to_string())
                    })
                }
                None => match request {
                    "POST /app/installations/42/access_tokens" => {
                        ("201 Created", r#"{"token":"secret-of-42"}"#.into())
                    }
                    "POST /repos/owner/repo/pulls/7/reviews" if self.refuses_reviews => (
                        "403 Forbidden",
                        r#"{"message":"Resource not accessible by integration"}"#.into(),
                    ),
                    "POST /repos/owner/repo/pulls/7/reviews" => {
                        ok(review(7, BOT, "APPROVED").to_string())
                    }
                    "PUT /repos/owner/repo/pulls/7/reviews/7/dismissals" => {
                        ok(review(7, BOT, "DISMISSED").to_string())
                    }
                    "POST /repos/owner/repo/issues/7/comments" => {
                        ("201 Created", comment(5, BOT, "").to_string())
                    }
                    "PATCH /repos/owner/repo/issues/comments/5"
                    | "POST /repos/owner/repo/issues/comments/5" => {
                        ok(comment(5, BOT, "").to_string())
                    }
                    _ => not_found(),
                },
            }
        })
    }
}

pub fn signature(secret: &str, body: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body.as_bytes());
    let digest = mac.finalize().into_bytes();
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("sha256={hex}")
}

/// Sends a webhook to a bot whose GitHub is `github`, and returns its answer.
async fn deliver(
    github: &StandIn,
    event: &str,
    secret: &str,
    payload: &Value,
) -> (StatusCode, String) {
    let app = GitHubApp::new("1", include_str!("test_app_key.pem"))
        .unwrap()
        .with_api_url(&github.url);
    let body = payload.to_string();
    let headers = [
        ("X-GitHub-Event", event),
        ("X-Hub-Signature-256", &signature(secret, &body)),
    ];
    send(Webhook::github(SECRET.into(), app), &headers, &body).await
}

/// Sends `body` to the route of `webhook`, and returns the answer.
pub async fn send(webhook: Webhook, headers: &[(&str, &str)], body: &str) -> (StatusCode, String) {
    let mut answers = send_together(webhook, headers, body, 1).await;
    answers.remove(0)
}

/// Like [`send`], `times` at once.
pub async fn send_together(
    webhook: Webhook,
    headers: &[(&str, &str)],
    body: &str,
    times: usize,
) -> Vec<(StatusCode, String)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}{}",
        listener.local_addr().unwrap(),
        webhook.path()
    );
    let app = router(vec![webhook]);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });

    let request = reqwest::Client::new().post(url).body(body.to_string());
    let request = headers.iter().fold(request, |request, (name, value)| {
        request.header(*name, *value)
    });
    let sent: Vec<_> = (0..times)
        .map(|_| tokio::spawn(request.try_clone().unwrap().send()))
        .collect();
    let mut answers = Vec::new();
    for answer in sent {
        let answer = answer.await.unwrap().unwrap();
        answers.push((answer.status(), answer.text().await.unwrap()));
    }
    server.abort();
    answers
}

/// The requests that write to the pull request, with their bodies. GitHub documents `PATCH` to
/// update a comment and takes `POST` too, so both read as `PATCH` here.
fn writes(github: &StandIn) -> Vec<(String, String)> {
    let requests = github.requests().into_iter();
    requests
        .filter(|request| request.method != "GET" && !request.path.starts_with("/app/"))
        .map(|request| {
            let updates = request.path.contains("/issues/comments/");
            let method = if updates { "PATCH" } else { &request.method };
            (format!("{method} {}", request.path), request.body.clone())
        })
        .collect()
}

/// Every request, without its query. A list that is not empty is read until a page adds nothing.
fn calls(github: &StandIn) -> Vec<String> {
    let calls = github.calls().into_iter();
    calls
        .map(|call| {
            let call = call.split('?').next().unwrap();
            call.replace("/repos/owner/repo/", "")
        })
        .collect()
}

fn approve() -> (String, String) {
    (
        "POST /repos/owner/repo/pulls/7/reviews".into(),
        r#"{"event":"APPROVE"}"#.into(),
    )
}

fn dismiss() -> (String, String) {
    (
        "PUT /repos/owner/repo/pulls/7/reviews/7/dismissals".into(),
        r#"{"message":"Dismissed by Sampo GitHub Bot: changeset removed from PR."}"#.into(),
    )
}

fn create_comment(body: &str) -> (String, String) {
    (
        "POST /repos/owner/repo/issues/7/comments".into(),
        json!({ "body": body }).to_string(),
    )
}

fn update_comment(body: &str) -> (String, String) {
    (
        "PATCH /repos/owner/repo/issues/comments/5".into(),
        json!({ "body": body }).to_string(),
    )
}

/// What the bot writes for `pull` after `action`. It writes with the token of its installation.
async fn written(pull: Pull, action: &str) -> (Vec<(String, String)>, Vec<String>) {
    let payload = pull.payload(action);
    let github = pull.serve();
    let answer = deliver(&github, "pull_request", SECRET, &payload).await;
    assert_eq!(answer, (StatusCode::OK, "ok".into()));
    let requests = github.requests();
    assert!(
        requests[2..]
            .iter()
            .all(|request| request.credentials == ["authorization: Bearer secret-of-42"]),
        "{requests:?}"
    );
    (writes(&github), calls(&github))
}

#[tokio::test]
async fn a_pull_request_without_a_changeset_gets_a_comment() {
    for action in [
        "opened",
        "synchronize",
        "reopened",
        "ready_for_review",
        "edited",
    ] {
        let (writes, calls) = written(Pull::default(), action).await;
        assert_eq!(
            writes,
            [create_comment(&format!("{MISSING}{NOT_APPROVED}"))]
        );
        assert_eq!(
            calls,
            [
                "GET installation",
                "POST /app/installations/42/access_tokens",
                "GET pulls/7",
                "GET pulls/7/files",
                "GET pulls/7/reviews",
                "GET issues/7/comments",
                "POST issues/7/comments",
            ]
        );
    }
}

#[tokio::test]
async fn a_pull_request_with_a_changeset_is_approved() {
    let pull = Pull {
        added: vec![VALID, ("src/lib.rs", "")],
        ..Pull::default()
    };
    let (writes, calls) = written(pull, "opened").await;
    assert_eq!(
        writes,
        [
            approve(),
            create_comment(&format!("{PRESENT}{}", approved_at("c0ffee")))
        ]
    );
    assert_eq!(
        calls,
        [
            "GET installation",
            "POST /app/installations/42/access_tokens",
            "GET pulls/7",
            "GET pulls/7/files",
            "GET pulls/7/files",
            "GET contents/.sampo/changesets/first.md",
            "GET pulls/7/reviews",
            "POST pulls/7/reviews",
            "GET issues/7/comments",
            "POST issues/7/comments",
        ]
    );
}

#[tokio::test]
async fn the_configuration_a_pull_request_brings_is_never_read() {
    let without = Pull {
        added: vec![VALID],
        ..Pull::default()
    };
    let expected = written(without.clone(), "opened").await;
    let calls = &expected.1;
    assert!(!calls.iter().any(|call| call.contains("config.toml")));
    for config in [
        "[github]\nrepository = \"mallory/repo\"\n",
        "[github]\n",
        "[forge]\nkind = \"gitea\"\nurl = \"https://git.example.com\"\nrepository = \"mallory/repo\"\n",
    ] {
        let mut pull = without.clone();
        pull.added.push((".sampo/config.toml", config));
        assert_eq!(written(pull, "opened").await, expected, "{config}");
    }
}

#[tokio::test]
async fn a_malformed_changeset_is_named_in_the_comment() {
    let malformed = Pull {
        added: vec![MALFORMED],
        ..Pull::default()
    };
    let (writes, _) = written(malformed, "opened").await;
    assert_eq!(
        writes,
        [create_comment(&format!("{MISSING}{BROKEN}{NOT_APPROVED}"))]
    );

    let with_a_valid_one = Pull {
        added: vec![MALFORMED, VALID],
        ..Pull::default()
    };
    let (writes, _) = written(with_a_valid_one, "opened").await;
    assert_eq!(
        writes,
        [
            approve(),
            create_comment(&format!("{PRESENT}{BROKEN}{}", approved_at("c0ffee")))
        ]
    );
}

#[tokio::test]
async fn a_release_pull_request_is_left_alone() {
    for (branch, body) in [
        (
            "next",
            Some(
                "This PR was generated by [Sampo GitHub Action](https://github.com/bruits/sampo/blob/main/crates/sampo-github-action/README.md).",
            ),
        ),
        ("release/sampo", Some("A body someone rewrote.")),
        ("release/custom-name", None),
    ] {
        let pull = Pull {
            branch,
            body,
            ..Pull::default()
        };
        let payload = pull.payload("opened");
        let github = pull.serve();
        let answer = deliver(&github, "pull_request", SECRET, &payload).await;
        assert_eq!(
            answer,
            (
                StatusCode::OK,
                "ignored release PR from sampo action".into()
            )
        );
        assert_eq!(writes(&github), []);
        assert_eq!(
            calls(&github),
            [
                "GET installation",
                "POST /app/installations/42/access_tokens",
                "GET pulls/7",
            ]
        );
    }
}

#[tokio::test]
async fn a_new_push_keeps_the_approval_and_updates_the_comment() {
    let pull = Pull {
        added: vec![VALID],
        comments: vec![(5, BOT, format!("{PRESENT}{}", approved_at("old")))],
        reviews: vec![(7, BOT, "APPROVED")],
        ..Pull::default()
    };
    let (writes, calls) = written(pull, "synchronize").await;
    assert_eq!(
        writes,
        [update_comment(&format!(
            "{PRESENT}{}",
            approved_at("c0ffee")
        ))]
    );
    assert_eq!(
        calls,
        [
            "GET installation",
            "POST /app/installations/42/access_tokens",
            "GET pulls/7",
            "GET pulls/7/files",
            "GET pulls/7/files",
            "GET contents/.sampo/changesets/first.md",
            "GET pulls/7/reviews",
            "GET pulls/7/reviews",
            "GET issues/7/comments",
            "GET issues/7/comments",
            "PATCH issues/comments/5",
        ]
    );
}

#[tokio::test]
async fn an_approval_someone_dismissed_is_given_again() {
    let pull = Pull {
        added: vec![VALID],
        comments: vec![(5, BOT, format!("{PRESENT}{}", approved_at("old")))],
        reviews: vec![(7, BOT, "DISMISSED")],
        ..Pull::default()
    };
    let (writes, _) = written(pull, "synchronize").await;
    assert_eq!(
        writes,
        [
            approve(),
            update_comment(&format!("{PRESENT}{}", approved_at("c0ffee")))
        ]
    );
}

#[tokio::test]
async fn a_removed_changeset_takes_the_approval_back() {
    let pull = Pull {
        comments: vec![(5, BOT, format!("{PRESENT}{}", approved_at("old")))],
        reviews: vec![(7, BOT, "APPROVED")],
        ..Pull::default()
    };
    let (writes, calls) = written(pull, "synchronize").await;
    assert_eq!(
        writes,
        [
            dismiss(),
            update_comment(&format!("{MISSING}{NOT_APPROVED}"))
        ]
    );
    assert_eq!(
        calls,
        [
            "GET installation",
            "POST /app/installations/42/access_tokens",
            "GET pulls/7",
            "GET pulls/7/files",
            "GET pulls/7/reviews",
            "GET pulls/7/reviews",
            "PUT pulls/7/reviews/7/dismissals",
            "GET issues/7/comments",
            "GET issues/7/comments",
            "PATCH issues/comments/5",
        ]
    );
}

/// Anyone can write the bot's marker, and name a review in the state that follows it.
#[tokio::test]
async fn a_forged_comment_changes_nothing() {
    let forged = format!("{PRESENT}{}", approved_at("c0ffee"));
    for (added, expected) in [
        (
            vec![],
            vec![create_comment(&format!("{MISSING}{NOT_APPROVED}"))],
        ),
        (
            vec![VALID],
            vec![
                approve(),
                create_comment(&format!("{PRESENT}{}", approved_at("c0ffee"))),
            ],
        ),
    ] {
        let pull = Pull {
            added,
            comments: vec![(5, "mallory", forged.clone())],
            reviews: vec![(7, "maintainer", "APPROVED")],
            ..Pull::default()
        };
        assert_eq!(written(pull, "synchronize").await.0, expected);
    }
}

#[tokio::test]
async fn what_is_not_a_change_to_a_pull_request_asks_nothing_of_github() {
    let github = Pull::default().serve();
    let payload = Pull::default().payload("closed");
    for (event, secret, status, text) in [
        ("push", SECRET, StatusCode::OK, "ignored"),
        ("pull_request", SECRET, StatusCode::OK, "ignored action"),
        (
            "pull_request",
            "another key",
            StatusCode::UNAUTHORIZED,
            "invalid signature",
        ),
    ] {
        let answer = deliver(&github, event, secret, &payload).await;
        assert_eq!(answer, (status, text.into()));
    }
    assert!(github.requests().is_empty());
}

/// GitHub refuses a comment over 65,536 characters.
#[tokio::test]
async fn a_comment_github_would_refuse_is_cut() {
    let entries: String = (0..2300).map(|n| format!("cargo/p{n}: minor\n")).collect();
    let changeset = format!("---\n{entries}---\n\n{}\n", "a".repeat(20_000));
    let pull = Pull {
        added: vec![(VALID.0, String::leak(changeset))],
        from_fork: true,
        ..Pull::default()
    };
    let (writes, _) = written(pull, "opened").await;
    assert_eq!(writes[0], approve());
    let comment: Value = serde_json::from_str(&writes[1].1).unwrap();
    let comment = comment["body"].as_str().unwrap();
    assert!(comment.len() < 65_536, "{}", comment.len());
    let end =
        "\nThis comment is too long to show everything. Left out: the changes of 2300 packages.\n";
    assert!(comment.ends_with(&format!("{end}{}", approved_at("c0ffee"))));
}

/// The App is public, so a pull request of the repository is trusted no more than a fork's.
#[tokio::test]
async fn changesets_past_the_limit_are_not_read() {
    let paths: Vec<&str> = (0..101)
        .map(|n| &*String::leak(format!(".sampo/changesets/c{n:03}.md")))
        .collect();
    for from_fork in [false, true] {
        let pull = Pull {
            added: paths.iter().map(|path| (*path, VALID.1)).collect(),
            from_fork,
            ..Pull::default()
        };
        let (writes, calls) = written(pull, "opened").await;
        assert_eq!(writes[0], approve());
        let issue = "- `.sampo/changesets/`: too many changesets, or too much text in them. Not counted: 1. Shorten them, or split the PR\n";
        let comment: Value = serde_json::from_str(&writes[1].1).unwrap();
        let comment = comment["body"].as_str().unwrap();
        assert!(comment.contains(issue), "{comment}");
        let read = calls
            .iter()
            .filter(|call| call.starts_with("GET contents/"));
        assert_eq!(read.count(), 100);
    }
}

/// A fork can name its branch as it likes, and copy the text of a release PR.
#[tokio::test]
async fn a_fork_opens_no_release_pull_request() {
    let pull = Pull {
        branch: "release/sampo",
        body: Some("Sampo GitHub Action"),
        from_fork: true,
        ..Pull::default()
    };
    let (writes, _) = written(pull, "opened").await;
    assert_eq!(
        writes,
        [create_comment(&format!("{MISSING}{NOT_APPROVED}"))]
    );
}

#[tokio::test]
async fn a_failed_approval_leaves_the_comment_and_is_reported() {
    let pull = Pull {
        added: vec![VALID],
        refuses_reviews: true,
        ..Pull::default()
    };
    let payload = pull.payload("opened");
    let github = pull.serve();
    let answer = deliver(&github, "pull_request", SECRET, &payload).await;
    assert_eq!(
        answer,
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "failed to submit review".into()
        )
    );
    assert_eq!(
        writes(&github),
        [
            approve(),
            create_comment(&format!("{PRESENT}{NOT_APPROVED}"))
        ]
    );
}

#[tokio::test]
async fn a_check_is_logged_when_github_no_longer_waits() {
    const REFUSAL: &str = "too slow for the caller";
    let log = Log::start();
    let (called, mut calls) = tokio::sync::mpsc::unbounded_channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let github = StandIn::serve_writes(move |_, request, _| match request {
        "GET /repos/owner/repo/installation" => ok(r#"{"id":42,"app_slug":"sampo-s-bot"}"#),
        "POST /app/installations/42/access_tokens" => ok(r#"{"token":"secret"}"#),
        _ => {
            called.send(()).unwrap();
            let _ = released.recv();
            ("403 Forbidden", REFUSAL.into())
        }
    });
    let payload = Pull::default().payload("opened");
    let caller = tokio::spawn(async move {
        deliver(&github, "pull_request", SECRET, &payload).await;
    });
    calls.recv().await.unwrap();
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    drop(release);

    for _ in 0..1000 {
        if log.text().contains(REFUSAL) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("nothing was logged");
}
