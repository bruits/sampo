//! What the bot does on Forgejo, Gitea, and GitLab, from webhooks captured on Forgejo 17.0.4,
//! Gitea 28.5.0, and GitLab 19.7.0, to the requests it makes.

use crate::github_tests::{send, send_together, signature};
use crate::stand_in::{StandIn, base64, not_found, ok};
use crate::webhook::{Account, Webhook};
use axum::http::StatusCode;
use sampo_core::ForgeKind;
use serde_json::{Value, json};
use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const KINDS: [ForgeKind; 3] = [ForgeKind::Forgejo, ForgeKind::Gitea, ForgeKind::GitLab];
const SECRET: &str = "webhook key";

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

/// The webhook of a pull request or merge request opened from a fork on `owner/pub`.
fn opened(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitHub => unreachable!("GitHub has its own tests"),
        ForgeKind::Forgejo => include_str!("payloads/forgejo-opened.json"),
        ForgeKind::Gitea => include_str!("payloads/gitea-opened.json"),
        ForgeKind::GitLab => include_str!("payloads/gitlab-open.json"),
    }
}

/// The same request on the forge, which the tests change between two webhooks.
#[derive(Default)]
struct State {
    release_branch: bool,
    from_repository: bool,
    has_changeset: bool,
    /// Whether that changeset is a submodule in its place.
    is_submodule: bool,
    /// Whether the request also changes the configuration of Sampo.
    has_config: bool,
    /// Whether the account of the bot can write to the repository.
    can_write: bool,
    /// Whether that account opened the request.
    is_author: bool,
    approved: bool,
    comment: Option<String>,
}

struct Instance {
    kind: ForgeKind,
    state: Arc<Mutex<State>>,
    forge: StandIn,
}

impl Instance {
    fn new(kind: ForgeKind, state: State) -> Self {
        let state = Arc::new(Mutex::new(state));
        let served = state.clone();
        let forge = StandIn::serve_writes(move |_, request, body| {
            let (method, path) = request.split_once(' ').unwrap();
            let path = path.split('?').next().unwrap();
            let mut state = served.lock().unwrap();
            match kind {
                ForgeKind::GitLab => gitlab(&mut state, method, path, body),
                _ => rest(&mut state, method, path, body),
            }
        });
        Self { kind, state, forge }
    }

    fn webhook(&self) -> Webhook {
        let account = Account {
            kind: self.kind,
            web_url: self.forge.url.clone(),
            token: "secret-of-the-bot".into(),
        };
        Webhook::instance(SECRET.into(), account)
    }

    async fn receive(&self, body: &str) -> (StatusCode, String) {
        self.receive_together(body, 1).await.remove(0)
    }

    /// Receives `body` `times` at once, and waits for the end of the checks.
    async fn receive_together(&self, body: &str, times: usize) -> Vec<(StatusCode, String)> {
        let signature = signature(SECRET, body);
        let headers = match self.kind {
            ForgeKind::GitLab => [
                ("X-Gitlab-Event", "Merge Request Hook"),
                ("X-Gitlab-Token", SECRET),
            ],
            _ => [
                ("X-GitHub-Event", "pull_request"),
                ("X-Hub-Signature-256", signature.as_str()),
            ],
        };
        let answers = send_together(self.webhook(), &headers, body, times).await;
        // The check goes on after the answer. The connections of the test end by themselves.
        let runtime = tokio::runtime::Handle::current().metrics();
        for _ in 0..1000 {
            if runtime.num_alive_tasks() == 0 {
                return answers;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the check does not end");
    }

    /// The requests that wrote something since the last call, without where the API is.
    async fn written_after(&self, body: &str) -> Vec<String> {
        let before = self.forge.requests().len();
        assert_eq!(self.receive(body).await, accepted());
        let requests = self.forge.requests();
        let credential = match self.kind {
            ForgeKind::GitLab => "private-token: secret-of-the-bot",
            _ => "authorization: token secret-of-the-bot",
        };
        assert!(requests.iter().all(|r| r.credentials == [credential]));
        requests[before..]
            .iter()
            .filter(|request| request.method != "GET")
            .map(|request| {
                let path = request.path.trim_start_matches("/api/v1/repos/owner/pub/");
                let path = path.trim_start_matches("/api/v4/projects/owner%2Fpub/");
                format!("{} {path}", request.method)
            })
            .collect()
    }

    fn comment(&self) -> Option<String> {
        self.state.lock().unwrap().comment.clone()
    }
}

fn accepted() -> (StatusCode, String) {
    (StatusCode::ACCEPTED, "accepted".into())
}

const CHANGESET: &str = ".sampo/changesets/first.md";
const CONFIG: &str = ".sampo/config.toml";
const CONTENT: &str = "---\ncargo/example: minor\n---\n\nAdded a flag.\n";

fn list(item: Option<Value>) -> (&'static str, String) {
    ok(Value::from_iter(item).to_string())
}

/// The files the request adds, as `entry` describes each.
fn added(state: &State, entry: impl Fn(&str) -> Value) -> (&'static str, String) {
    let files = [(state.has_changeset, CHANGESET), (state.has_config, CONFIG)];
    let files = files.into_iter().filter(|(is_added, _)| *is_added);
    ok(Value::from_iter(files.map(|(_, path)| entry(path))).to_string())
}

fn text(body: &str) -> Option<String> {
    let body: Value = serde_json::from_str(body).unwrap();
    body["body"].as_str().map(str::to_string)
}

/// Forgejo and Gitea.
fn rest(state: &mut State, method: &str, path: &str, body: &str) -> (&'static str, String) {
    let bot = json!({ "login": "sampo" });
    let Some(path) = path.strip_prefix("/api/v1") else {
        return not_found();
    };
    if (method, path) == ("GET", "/user") {
        return ok(bot.to_string());
    }
    match (method, path.trim_start_matches("/repos/owner/pub")) {
        ("GET", "") => ok(json!({
            "permissions": { "admin": false, "push": state.can_write, "pull": true },
        })
        .to_string()),
        ("GET", "/pulls/5") => {
            let (head, author) = (
                if state.from_repository {
                    "owner"
                } else {
                    "ann"
                },
                if state.is_author { "sampo" } else { "ann" },
            );
            ok(json!({
                "number": 5, "body": "", "user": { "login": author },
                "head": {
                    "ref": if state.release_branch { "release/main" } else { "topic" },
                    "sha": "c0ffee", "repo": { "full_name": format!("{head}/pub") },
                },
                "base": { "ref": "main", "repo": { "full_name": "owner/pub" } },
            })
            .to_string())
        }
        ("GET", "/pulls/5/files") => {
            added(state, |path| json!({ "filename": path, "status": "added" }))
        }
        ("GET", "/contents/.sampo/changesets/first.md") if state.is_submodule => {
            ok(r#"{"type":"submodule","content":null}"#)
        }
        ("GET", "/contents/.sampo/changesets/first.md") => {
            ok(json!({ "content": base64(CONTENT) }).to_string())
        }
        ("GET", "/issues/5/comments") => list(
            state
                .comment
                .as_ref()
                .map(|body| json!({ "id": 9, "body": body, "user": bot })),
        ),
        ("POST", "/issues/5/comments") | ("PATCH", "/issues/comments/9") => {
            state.comment = text(body);
            ok(r#"{"id":9}"#)
        }
        ("GET", "/pulls/5/reviews") => list(state.approved.then(|| {
            json!({
                "id": 3, "user": bot, "state": "APPROVED", "official": true, "dismissed": false,
            })
        })),
        ("POST", "/pulls/5/reviews") => {
            let sent: Value = serde_json::from_str(body).unwrap();
            assert_eq!(sent, json!({ "event": "APPROVED", "commit_id": "c0ffee" }));
            state.approved = true;
            ok(r#"{"id":3}"#)
        }
        ("DELETE", "/pulls/5/reviews/3") => {
            state.approved = false;
            ("204 No Content", String::new())
        }
        _ => not_found(),
    }
}

fn gitlab(state: &mut State, method: &str, path: &str, body: &str) -> (&'static str, String) {
    let bot = json!({ "username": "sampo" });
    let Some(path) = path.strip_prefix("/api/v4") else {
        return not_found();
    };
    if (method, path) == ("GET", "/user") {
        return ok(bot.to_string());
    }
    match (method, path.trim_start_matches("/projects/owner%2Fpub")) {
        ("GET", "/merge_requests/7") => ok(json!({
            "description": null, "target_branch": "main", "sha": "c0ffee",
            "source_branch": if state.release_branch { "release/main" } else { "topic" },
            "source_project_id": if state.from_repository { 1 } else { 3 },
            "target_project_id": 1,
        })
        .to_string()),
        ("GET", "/merge_requests/7/diffs") => added(state, |path| {
            json!({
                "old_path": path, "new_path": path, "new_file": true, "renamed_file": false,
            })
        }),
        ("GET", "/repository/files/.sampo%2Fchangesets%2Ffirst.md") => {
            ok(json!({ "content": base64(CONTENT) }).to_string())
        }
        ("GET", "/merge_requests/7/notes") => list(
            state
                .comment
                .as_ref()
                .map(|body| json!({ "id": 9, "body": body, "author": bot })),
        ),
        ("POST", "/merge_requests/7/notes") | ("PUT", "/merge_requests/7/notes/9") => {
            state.comment = text(body);
            ok(r#"{"id":9}"#)
        }
        ("GET", "/merge_requests/7/approvals") => ok(json!({
            "user_has_approved": state.approved,
            "user_can_approve": state.can_write && !state.approved,
            "approved_by": [],
        })
        .to_string()),
        ("POST", "/merge_requests/7/approve") => {
            let sent: Value = serde_json::from_str(body).unwrap();
            assert_eq!(sent, json!({ "sha": "c0ffee" }));
            state.approved = true;
            ("201 Created", "{}".into())
        }
        ("POST", "/merge_requests/7/unapprove") => {
            state.approved = false;
            ("201 Created", "{}".into())
        }
        _ => not_found(),
    }
}

#[tokio::test]
async fn a_forks_request_gets_one_comment_kept_up_to_date() {
    for kind in KINDS {
        let instance = Instance::new(kind, State::default());
        let (create, update) = match kind {
            ForgeKind::GitLab => (
                "POST merge_requests/7/notes",
                "PUT merge_requests/7/notes/9",
            ),
            _ => ("POST issues/5/comments", "PATCH issues/comments/9"),
        };
        assert_eq!(instance.written_after(opened(kind)).await, [create]);
        assert_eq!(instance.comment().unwrap(), MISSING);

        let pushed = match kind {
            ForgeKind::GitLab => include_str!("payloads/gitlab-push.json").to_string(),
            _ => opened(kind).replacen(r#""opened""#, r#""synchronized""#, 1),
        };
        instance.state.lock().unwrap().has_changeset = true;
        // The account cannot write to the repository, so it does not approve, and says nothing
        // about it.
        assert_eq!(instance.written_after(&pushed).await, [update]);
        assert_eq!(instance.comment().unwrap(), PRESENT);

        assert_eq!(instance.written_after(&pushed).await, [""; 0]);
    }
}

#[tokio::test]
async fn webhooks_received_together_leave_one_comment() {
    for kind in KINDS {
        let instance = Instance::new(kind, State::default());
        let answers = instance.receive_together(opened(kind), 5).await;
        assert_eq!(answers, vec![accepted(); 5]);
        let requests = instance.forge.requests();
        let writes = requests.iter().filter(|request| request.method != "GET");
        assert_eq!(writes.count(), 1, "{kind}");
    }
}

#[tokio::test]
async fn an_account_that_can_write_approves_once_and_takes_it_back() {
    for kind in KINDS {
        let state = State {
            has_changeset: true,
            can_write: true,
            ..State::default()
        };
        let instance = Instance::new(kind, state);
        let (approve, take_back) = match kind {
            ForgeKind::GitLab => (
                "POST merge_requests/7/approve",
                "POST merge_requests/7/unapprove",
            ),
            _ => ("POST pulls/5/reviews", "DELETE pulls/5/reviews/3"),
        };
        let written = instance.written_after(opened(kind)).await;
        assert_eq!((written.len(), written[0].as_str()), (2, approve));
        assert_eq!(instance.comment().unwrap(), PRESENT);
        assert_eq!(instance.written_after(opened(kind)).await, [""; 0]);

        instance.state.lock().unwrap().has_changeset = false;
        let written = instance.written_after(opened(kind)).await;
        assert_eq!((written.len(), written[0].as_str()), (2, take_back));
        assert_eq!(instance.comment().unwrap(), MISSING);
    }
}

/// A `[forge]` or `[github]` section there names where changelogs link. It comes from the request,
/// so it cannot choose where the bot writes, nor who gets its token.
#[tokio::test]
async fn the_configuration_a_request_brings_is_never_read() {
    for kind in KINDS {
        let state = State {
            has_changeset: true,
            can_write: true,
            has_config: true,
            ..State::default()
        };
        let instance = Instance::new(kind, state);
        assert_eq!(instance.written_after(opened(kind)).await.len(), 2);
        assert_eq!(instance.comment().unwrap(), PRESENT);
        let calls = instance.forge.calls();
        assert!(
            !calls.iter().any(|call| call.contains("config.toml")),
            "{calls:?}"
        );
    }
}

#[tokio::test]
async fn a_submodule_named_like_a_changeset_takes_the_approval_back() {
    for kind in [ForgeKind::Forgejo, ForgeKind::Gitea] {
        let state = State {
            has_changeset: true,
            is_submodule: true,
            can_write: true,
            approved: true,
            ..State::default()
        };
        let instance = Instance::new(kind, state);
        let written = instance.written_after(opened(kind)).await;
        assert_eq!(written[0], "DELETE pulls/5/reviews/3");
        let comment = instance.comment().unwrap();
        assert!(comment.contains("No changeset detected"), "{comment}");
        assert!(comment.contains(CHANGESET), "{comment}");
    }
}

#[tokio::test]
async fn the_bot_does_not_approve_its_own_request() {
    for kind in [ForgeKind::Forgejo, ForgeKind::Gitea] {
        let state = State {
            has_changeset: true,
            can_write: true,
            is_author: true,
            ..State::default()
        };
        let instance = Instance::new(kind, state);
        assert_eq!(instance.written_after(opened(kind)).await.len(), 1);
        assert!(!instance.state.lock().unwrap().approved);
    }
}

#[tokio::test]
async fn a_release_request_is_left_alone_unless_a_fork_opens_it() {
    for kind in KINDS {
        for from_repository in [true, false] {
            let state = State {
                release_branch: true,
                from_repository,
                ..State::default()
            };
            let instance = Instance::new(kind, state);
            assert_eq!(instance.receive(opened(kind)).await, accepted());
            assert_eq!(instance.comment().is_none(), from_repository, "{kind}");
        }
    }
}

#[tokio::test]
async fn a_webhook_that_does_not_know_the_secret_is_refused_unread() {
    let refused = (StatusCode::UNAUTHORIZED, "invalid signature".to_string());
    for kind in KINDS {
        let instance = Instance::new(kind, State::default());
        let name = match kind {
            ForgeKind::GitLab => "X-Gitlab-Token",
            _ => "X-Hub-Signature-256",
        };
        let forged = signature("another key", "not JSON");
        for headers in [
            &[][..],
            &[(name, "")],
            &[(name, "webhook")],
            &[(name, forged.as_str())],
        ] {
            assert_eq!(send(instance.webhook(), headers, "not JSON").await, refused);
        }
        assert!(instance.forge.requests().is_empty());
        // With the secret, the body is read.
        let (status, answer) = instance.receive("not JSON").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(answer.starts_with("invalid JSON"), "{answer}");
    }
}

#[tokio::test]
async fn a_payload_that_names_another_server_sends_nothing_there() {
    let elsewhere = StandIn::serve_writes(|_, _, _| ok("[]"));
    for kind in KINDS {
        let instance = Instance::new(kind, State::default());
        let body = opened(kind);
        let address = ["3410", "3420", "3430"].map(|port| format!("http://127.0.0.1:{port}"));
        let address = address.iter().find(|url| body.contains(*url)).unwrap();
        let body = body.replace(address, &elsewhere.url);
        assert!(body.contains(&elsewhere.url));
        instance.written_after(&body).await;
        assert!(instance.comment().is_some());

        // A repository is a path, and nothing else.
        for repository in ["../../admin", "owner/pub?x=", "http://example.com", "pub"] {
            let body = opened(kind).replace("owner/pub", repository);
            let before = instance.forge.requests().len();
            assert_eq!(instance.receive(&body).await, accepted(), "{repository}");
            assert_eq!(instance.forge.requests().len(), before);
        }
    }
    assert!(elsewhere.requests().is_empty());
}

/// What the bot has logged since the first call, for every test at once.
#[derive(Clone, Default)]
pub struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    pub fn start() -> &'static Self {
        static LOG: OnceLock<Log> = OnceLock::new();
        LOG.get_or_init(|| {
            let log = Log::default();
            let writer = log.clone();
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .init();
            log
        })
    }

    pub fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

/// Forgejo quotes the token it refuses.
#[tokio::test]
async fn a_token_the_forge_repeats_reaches_neither_the_caller_nor_the_log() {
    let log = Log::start();
    for kind in KINDS {
        let forge = StandIn::serve(|_, _| {
            (
                "401 Unauthorized",
                r#"{"message":"no such token [sha: secret-of-the-bot]"}"#.into(),
            )
        });
        let state = Arc::default();
        let instance = Instance { kind, state, forge };
        assert_eq!(instance.receive(opened(kind)).await, accepted());

        let log = log.text();
        let mut lines = log.lines();
        let refused =
            lines.find(|line| line.contains("[sha: ") && line.contains(&kind.to_string()));
        assert!(refused.unwrap().contains("401 Unauthorized"), "{log}");
        assert!(!log.contains("secret-of-the-bot"), "{log}");
        assert!(!log.contains(SECRET), "{log}");
    }
}
