use crate::changeset::{Outcome, check};
use crate::error::{BotError, Failure, Result, VerifyError, failed};
use crate::github_app::GitHubApp;
use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use hmac::{Hmac, KeyInit, Mac};
use sampo_core::{Forge, ForgeClient, ForgeKind, Token};
use serde_json::Value;
use sha2::Sha256;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use tracing::{error, info, warn};

const MAX_BODY: usize = 2 * 1024 * 1024;

type Answer = (StatusCode, String);

/// The webhook of one forge.
pub struct Webhook {
    secret: String,
    identity: Identity,
    turns: Mutex<HashMap<String, Turn>>,
}

/// Held by the check of a pull request while it runs.
type Turn = Arc<tokio::sync::Mutex<()>>;

/// Who the bot is on a forge.
enum Identity {
    GitHubApp(GitHubApp),
    Account(Account),
}

/// A bot account on an instance.
pub struct Account {
    pub kind: ForgeKind,
    pub web_url: String,
    pub token: String,
}

impl Webhook {
    pub fn github(secret: String, app: GitHubApp) -> Self {
        Self {
            secret,
            identity: Identity::GitHubApp(app),
            turns: Mutex::default(),
        }
    }

    pub fn instance(secret: String, account: Account) -> Self {
        Self {
            secret,
            identity: Identity::Account(account),
            turns: Mutex::default(),
        }
    }

    fn kind(&self) -> ForgeKind {
        match &self.identity {
            Identity::GitHubApp(_) => ForgeKind::GitHub,
            Identity::Account(account) => account.kind,
        }
    }

    /// The forge as the log names it.
    pub fn forge(&self) -> String {
        match &self.identity {
            Identity::GitHubApp(_) => "GitHub".into(),
            Identity::Account(account) => format!("{} at {}", account.kind, account.web_url),
        }
    }

    pub fn path(&self) -> &'static str {
        match self.kind() {
            ForgeKind::GitHub => "/webhook",
            ForgeKind::Forgejo => "/webhook/forgejo",
            ForgeKind::Gitea => "/webhook/gitea",
            ForgeKind::GitLab => "/webhook/gitlab",
        }
    }

    /// Whether whoever sent the webhook knows its secret.
    fn verify(&self, headers: &HeaderMap, body: &[u8]) -> std::result::Result<(), VerifyError> {
        match self.kind() {
            ForgeKind::GitLab => verify_token(&self.secret, headers),
            _ => verify_signature(&self.secret, headers, body),
        }
    }

    /// What the checks of the pull request `name` take in turn. The last one to run reads the
    /// request last, so what it writes is right, and no two of them write a first comment.
    fn turn(&self, name: &str) -> Turn {
        let mut turns = self.turns.lock().unwrap_or_else(PoisonError::into_inner);
        turns.retain(|_, turn| Arc::strong_count(turn) > 1);
        turns.entry(name.to_string()).or_default().clone()
    }

    /// A client for `repository`, a path a webhook gives. It is all a webhook decides: the
    /// instance and the token come from the configuration.
    fn client(&self, repository: &str) -> Result<ForgeClient> {
        match &self.identity {
            Identity::GitHubApp(app) => app.client(repository),
            Identity::Account(account) => {
                let forge = Forge::new(account.kind, &account.web_url, repository)
                    .ok_or(BotError::Repository)?;
                let token = Token::Access(account.token.clone());
                Ok(ForgeClient::new(forge, Some(token)))
            }
        }
    }
}

pub fn router(webhooks: Vec<Webhook>) -> Router {
    webhooks.into_iter().fold(Router::new(), |router, webhook| {
        let route = post(receive);
        router.route(webhook.path(), route.with_state(Arc::new(webhook)))
    })
}

async fn receive(State(webhook): State<Arc<Webhook>>, request: Request) -> Answer {
    let kind = webhook.kind();
    let (parts, body) = request.into_parts();
    let body = match axum::body::to_bytes(body, MAX_BODY).await {
        Ok(body) => body,
        Err(e) => return (StatusCode::BAD_REQUEST, format!("invalid body: {e}")),
    };
    if let Err(e) = webhook.verify(&parts.headers, &body) {
        warn!("{kind} webhook refused: {e}");
        return (StatusCode::UNAUTHORIZED, "invalid signature".into());
    }
    let change = match read_event(kind, &parts.headers, &body) {
        Ok(Event::Change(change)) => change,
        Ok(Event::Ignored(why)) => return (StatusCode::OK, why.into()),
        Err(why) => return (StatusCode::BAD_REQUEST, why),
    };

    let Change { repository, number } = change;
    let name = format!("{kind} {} #{number}", repository.escape_debug());
    let keeps_waiting = matches!(webhook.identity, Identity::GitHubApp(_));
    // A task of its own goes on when the forge stops waiting for the answer. The client blocks, so
    // it runs on a thread kept for that, and the server goes on answering.
    let answered = tokio::spawn(async move {
        let turn = webhook.turn(&name);
        let _held = turn.lock().await;
        let checked = tokio::task::spawn_blocking(move || {
            webhook
                .client(&repository)
                .map_err(failed("failed to authenticate with repository"))
                .and_then(|client| check(&client, number))
        });
        let checked = checked.await.unwrap_or_else(|e| {
            let cause = BotError::Internal(e.to_string());
            Err(failed("failed to evaluate changesets")(cause))
        });
        answer(&name, checked)
    });
    if !keeps_waiting {
        // GitLab gives up after a few seconds, and stops sending webhooks to a route that often
        // fails.
        return (StatusCode::ACCEPTED, "accepted".into());
    }
    answered.await.unwrap_or_else(|e| {
        error!("{kind}: {e}");
        let answer = "failed to evaluate changesets";
        (StatusCode::INTERNAL_SERVER_ERROR, answer.into())
    })
}

/// Logs what became of the request `name`, and gives the answer to its webhook.
fn answer(name: &str, checked: std::result::Result<Outcome, Failure>) -> Answer {
    match checked {
        Ok(Outcome::Release) => {
            info!("{name}: release PR, left alone");
            let answer = "ignored release PR from sampo action";
            (StatusCode::OK, answer.into())
        }
        Ok(Outcome::Checked { has_changeset }) => {
            let found = if has_changeset {
                "has a"
            } else {
                "has no valid"
            };
            info!("{name}: {found} changeset");
            (StatusCode::OK, "ok".into())
        }
        Err(Failure { public, cause }) => {
            error!("{name}: {public}: {cause}");
            (StatusCode::INTERNAL_SERVER_ERROR, public.into())
        }
    }
}

/// What a webhook is about.
#[derive(Debug, PartialEq, Eq)]
enum Event {
    /// A pull request or merge request was opened, reopened, or edited, or has new commits.
    Change(Change),
    /// Anything else, with the answer to give.
    Ignored(&'static str),
}

#[derive(Debug, PartialEq, Eq)]
struct Change {
    repository: String,
    number: u64,
}

/// Reads what the forge of `kind` sent. The error is the answer to a body it would not send.
fn read_event(
    kind: ForgeKind,
    headers: &HeaderMap,
    body: &[u8],
) -> std::result::Result<Event, String> {
    // GitLab names its event in the body, which system hooks share with those of a project.
    if kind != ForgeKind::GitLab {
        let event = headers.get("X-GitHub-Event");
        if event.is_none_or(|event| event != "pull_request") {
            return Ok(Event::Ignored("ignored"));
        }
    }
    let payload: Value = serde_json::from_slice(body).map_err(|e| format!("invalid JSON: {e}"))?;
    if kind == ForgeKind::GitLab && payload["object_kind"] != "merge_request" {
        return Ok(Event::Ignored("ignored"));
    }

    let (is_change, repository, number) = match kind {
        ForgeKind::GitLab => {
            let request = &payload["object_attributes"];
            let is_change = match request["action"].as_str() {
                Some("open" | "reopen") => true,
                // Labels, assignees, and a merge are updates too.
                Some("update") => {
                    let edited = |field| payload["changes"].get(field).is_some();
                    request.get("oldrev").is_some()
                        || ["title", "description", "target_branch"]
                            .into_iter()
                            .any(edited)
                }
                _ => false,
            };
            (
                is_change && request["state"] == "opened",
                &payload["project"]["path_with_namespace"],
                &request["iid"],
            )
        }
        ForgeKind::GitHub | ForgeKind::Forgejo | ForgeKind::Gitea => {
            let is_change = matches!(
                payload["action"].as_str(),
                Some(
                    "opened"
                        | "reopened"
                        | "edited"
                        | "ready_for_review"
                        // GitHub, then Forgejo and Gitea.
                        | "synchronize"
                        | "synchronized"
                )
            );
            (
                is_change && payload["pull_request"]["state"] != "closed",
                &payload["repository"]["full_name"],
                &payload["number"],
            )
        }
    };
    if !is_change {
        return Ok(Event::Ignored("ignored action"));
    }
    Ok(Event::Change(Change {
        repository: repository
            .as_str()
            .ok_or("missing repository owner/name")?
            .to_string(),
        number: number.as_u64().ok_or("missing PR number")?,
    }))
}

/// GitLab sends the secret itself. Comparing digests takes the same time whatever they share.
fn verify_token(secret: &str, headers: &HeaderMap) -> std::result::Result<(), VerifyError> {
    let given = headers
        .get("X-Gitlab-Token")
        .ok_or(VerifyError::MissingHeader)?;
    let expected = keyed_digest(secret, secret.as_bytes())?;
    keyed_digest(secret, given.as_bytes())?
        .verify_slice(&expected.finalize().into_bytes())
        .map_err(|_| VerifyError::Mismatch)
}

fn keyed_digest(secret: &str, message: &[u8]) -> std::result::Result<Hmac<Sha256>, VerifyError> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
        .map_err(|_| VerifyError::Internal("bad secret".into()))?;
    mac.update(message);
    Ok(mac)
}

fn verify_signature(
    secret: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> std::result::Result<(), VerifyError> {
    let sig = headers
        .get("X-Hub-Signature-256")
        .ok_or(VerifyError::MissingHeader)?
        .to_str()
        .map_err(|_| VerifyError::InvalidHeader)?;
    let hex = sig
        .strip_prefix("sha256=")
        .ok_or(VerifyError::InvalidHeader)?;
    let given = decode_hex(hex).ok_or(VerifyError::InvalidHeader)?;

    keyed_digest(secret, body)?
        .verify_slice(&given)
        .map_err(|_| VerifyError::Mismatch)
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(10 + (c - b'a')),
            b'A'..=b'F' => Some(10 + (c - b'A')),
            _ => None,
        }
    }
    let bytes = s.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        let hi = val(bytes[i])?;
        let lo = val(bytes[i + 1])?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `payload` is taken for after `edit`.
    fn event(kind: ForgeKind, payload: &str, edit: impl FnOnce(&mut Value)) -> Event {
        let mut payload: Value = serde_json::from_str(payload).unwrap();
        edit(&mut payload);
        let headers = HeaderMap::from_iter([(
            "X-GitHub-Event".parse().unwrap(),
            "pull_request".parse().unwrap(),
        )]);
        read_event(kind, &headers, payload.to_string().as_bytes()).unwrap()
    }

    #[test]
    fn opening_editing_and_pushing_are_changes_on_forgejo_and_gitea() {
        for (kind, payload) in [
            (
                ForgeKind::Forgejo,
                include_str!("payloads/forgejo-opened.json"),
            ),
            (ForgeKind::Gitea, include_str!("payloads/gitea-opened.json")),
        ] {
            let change = Event::Change(Change {
                repository: "owner/pub".into(),
                number: 5,
            });
            for action in ["opened", "edited", "reopened", "synchronized"] {
                let event = event(kind, payload, |payload| payload["action"] = action.into());
                assert_eq!(event, change, "{action}");
            }
            for action in ["closed", "label_updated", "reviewed"] {
                let event = event(kind, payload, |payload| payload["action"] = action.into());
                assert_eq!(event, Event::Ignored("ignored action"), "{action}");
            }
            let edited_after_the_merge = event(kind, payload, |payload| {
                payload["action"] = "edited".into();
                payload["pull_request"]["state"] = "closed".into();
            });
            assert_eq!(edited_after_the_merge, Event::Ignored("ignored action"));
        }
    }

    #[test]
    fn opening_editing_and_pushing_are_changes_on_gitlab() {
        let opened = include_str!("payloads/gitlab-open.json");
        let pushed = include_str!("payloads/gitlab-push.json");
        let updated = |field: &str| {
            event(ForgeKind::GitLab, opened, |payload| {
                payload["object_attributes"]["action"] = "update".into();
                payload["changes"] = serde_json::json!({ field: {}, "updated_at": {} });
            })
        };
        let acted = |action: &str| {
            event(ForgeKind::GitLab, opened, |payload| {
                payload["object_attributes"]["action"] = action.into();
            })
        };
        for event in [
            acted("open"),
            acted("reopen"),
            event(ForgeKind::GitLab, pushed, |_| {}),
            updated("title"),
            updated("description"),
            updated("target_branch"),
        ] {
            let (repository, number) = ("owner/pub".into(), 7);
            assert_eq!(event, Event::Change(Change { repository, number }));
        }
        for event in [
            acted("close"),
            acted("merge"),
            acted("approved"),
            updated("labels"),
            // The second webhook of a merge request that was closed or reopened.
            updated("state_id"),
            event(ForgeKind::GitLab, pushed, |payload| {
                payload["object_attributes"]["state"] = "merged".into();
            }),
        ] {
            assert_eq!(event, Event::Ignored("ignored action"));
        }
        let of_a_push = event(ForgeKind::GitLab, opened, |payload| {
            payload["object_kind"] = "push".into();
        });
        assert_eq!(of_a_push, Event::Ignored("ignored"));
    }

    #[test]
    fn hex_decode_works() {
        assert_eq!(decode_hex("00ff10").unwrap(), vec![0x00, 0xff, 0x10]);
        assert!(decode_hex("0").is_none());
        assert!(decode_hex("zz").is_none());
    }

    #[test]
    fn hex_decode_empty_string() {
        assert_eq!(decode_hex("").unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn hex_decode_lowercase_uppercase() {
        assert_eq!(
            decode_hex("aAbBcCdDeEfF").unwrap(),
            vec![0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]
        );
    }

    #[test]
    fn hex_decode_invalid_characters() {
        assert!(decode_hex("gg").is_none());
        assert!(decode_hex("0g").is_none());
        assert!(decode_hex("g0").is_none());
        assert!(decode_hex("!@").is_none());
    }

    #[test]
    fn hex_decode_odd_length() {
        assert!(decode_hex("abc").is_none());
        assert!(decode_hex("1").is_none());
    }

    #[test]
    fn verify_signature_matches() {
        let secret = "topsecret";
        let body = b"{\"x\":1}";
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(body);
        let tag = mac.finalize().into_bytes();
        let sig = format!("sha256={}", {
            let mut s = String::new();
            for b in tag {
                s.push_str(&format!("{:02x}", b));
            }
            s
        });
        let mut headers = HeaderMap::new();
        headers.insert("X-Hub-Signature-256", sig.parse().unwrap());
        assert!(verify_signature(secret, &headers, body).is_ok());
    }

    #[test]
    fn verify_signature_missing_header() {
        let headers = HeaderMap::new();
        let result = verify_signature("secret", &headers, b"body");
        assert!(matches!(result, Err(VerifyError::MissingHeader)));
    }

    #[test]
    fn verify_signature_invalid_header_format() {
        let mut headers = HeaderMap::new();
        headers.insert("X-Hub-Signature-256", "invalid".parse().unwrap());
        let result = verify_signature("secret", &headers, b"body");
        assert!(matches!(result, Err(VerifyError::InvalidHeader)));
    }

    #[test]
    fn verify_signature_wrong_signature() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Hub-Signature-256",
            "sha256=0000000000000000000000000000000000000000000000000000000000000000"
                .parse()
                .unwrap(),
        );
        let result = verify_signature("secret", &headers, b"body");
        assert!(matches!(result, Err(VerifyError::Mismatch)));
    }

    #[test]
    fn verify_signature_invalid_hex() {
        let mut headers = HeaderMap::new();
        headers.insert("X-Hub-Signature-256", "sha256=invalid_hex".parse().unwrap());
        let result = verify_signature("", &headers, b"body");
        assert!(matches!(result, Err(VerifyError::InvalidHeader)));
    }

    #[test]
    fn verify_signature_different_secrets() {
        let secret1 = "secret1";
        let secret2 = "secret2";
        let body = b"test body";

        let mut mac = Hmac::<Sha256>::new_from_slice(secret1.as_bytes()).unwrap();
        mac.update(body);
        let tag = mac.finalize().into_bytes();
        let sig = format!("sha256={}", {
            let mut s = String::new();
            for b in tag {
                s.push_str(&format!("{:02x}", b));
            }
            s
        });

        let mut headers = HeaderMap::new();
        headers.insert("X-Hub-Signature-256", sig.parse().unwrap());

        // Should fail with different secret
        let result = verify_signature(secret2, &headers, body);
        assert!(matches!(result, Err(VerifyError::Mismatch)));
    }

    #[test]
    fn verify_error_display() {
        let err = VerifyError::MissingHeader;
        assert_eq!(err.to_string(), "missing signature header");

        let err = VerifyError::InvalidHeader;
        assert_eq!(err.to_string(), "invalid signature header");

        let err = VerifyError::Mismatch;
        assert_eq!(err.to_string(), "signature mismatch");

        let err = VerifyError::Internal("test error".to_string());
        assert_eq!(err.to_string(), "internal: test error");
    }
}
