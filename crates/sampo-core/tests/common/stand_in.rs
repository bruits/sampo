//! A forge on a local port, shared by the tests of its client and those of the two front ends.
#![allow(dead_code)]

use sampo_core::{Forge, ForgeClient, ForgeKind, Token};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub method: String,
    /// `path?query`.
    pub path: String,
    /// The headers that carry a credential, as `name: value`.
    pub credentials: Vec<String>,
    pub accept: Vec<String>,
    pub body: String,
}

impl Request {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

#[derive(Clone)]
pub struct StandIn {
    pub url: String,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl StandIn {
    /// Serves `answer` on a local port. It is given the address of the stand-in and
    /// `path?query`, and returns a status with a body, or with the address to redirect to.
    pub fn serve(answer: impl Fn(&str, &str) -> (&'static str, String) + Send + 'static) -> Self {
        Self::serve_writes(move |url, request, _| {
            let path = request.strip_prefix("GET ").expect(request);
            answer(url, path)
        })
    }

    /// Like [`Self::serve`], for `answer` to take `METHOD path?query` and the body.
    pub fn serve_writes(
        answer: impl Fn(&str, &str, &str) -> (&'static str, String) + Send + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let stand_in = Self {
            url: format!("http://{}", listener.local_addr().unwrap()),
            requests: Arc::default(),
        };
        let served = stand_in.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                let mut words = line.split(' ').map(str::to_string);
                let mut request = Request {
                    method: words.next().unwrap_or_default(),
                    path: words.next().unwrap_or_default(),
                    credentials: Vec::new(),
                    accept: Vec::new(),
                    body: String::new(),
                };
                let mut length = 0;
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                        break;
                    }
                    let (name, value) = header.split_once(':').unwrap();
                    let (name, value) = (name.to_ascii_lowercase(), value.trim().to_string());
                    if value.contains("secret") {
                        request.credentials.push(format!("{name}: {value}"));
                    } else if name == "accept" {
                        request.accept.push(value);
                    } else if name == "content-length" {
                        length = value.parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                request.body = String::from_utf8(body).unwrap();
                let called = format!("{} {}", request.method, request.path);
                let (status, body) = answer(&served.url, &called, &request.body);
                assert!(request.method != "HEAD" || status.starts_with('3') || body.is_empty());
                served.requests.lock().unwrap().push(request);
                let (location, body) = if status.starts_with('3') {
                    (format!("Location: {body}\r\n"), String::new())
                } else {
                    (String::new(), body)
                };
                let _ = (&stream).write_all(
                    format!(
                        "HTTP/1.1 {status}\r\n{location}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
            }
        });
        stand_in
    }

    pub fn client(&self, kind: ForgeKind, repository: &str) -> ForgeClient {
        self.client_with(kind, repository, Some(Token::Access("secret".into())))
    }

    pub fn client_with(
        &self,
        kind: ForgeKind,
        repository: &str,
        token: Option<Token>,
    ) -> ForgeClient {
        ForgeClient::new(
            Forge {
                kind,
                web_url: self.url.clone(),
                api_url: self.url.clone(),
                repository: repository.to_string(),
            },
            token,
        )
    }

    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    /// Each request as `METHOD path?query`.
    pub fn calls(&self) -> Vec<String> {
        let requests = self.requests().into_iter();
        requests
            .map(|r| format!("{} {}", r.method, r.path))
            .collect()
    }

    pub fn paths(&self) -> Vec<String> {
        self.requests().into_iter().map(|r| r.path).collect()
    }
}

pub fn not_found() -> (&'static str, String) {
    ("404 Not Found", r#"{"message":"Not Found"}"#.into())
}

pub fn ok(body: impl Into<String>) -> (&'static str, String) {
    ("200 OK", body.into())
}

/// An open change request of `owner/repo`, whose number is 7 and last commit `c0ffee`.
#[derive(Clone, Copy, Default)]
pub struct OpenRequest {
    pub branch: &'static str,
    pub body: &'static str,
    pub from_fork: bool,
    /// The files it adds, as (path, content).
    pub added: &'static [(&'static str, &'static str)],
    pub refuses_comments: bool,
}

impl OpenRequest {
    /// Serves it as each kind of forge does, with its comments, all by the account of the token.
    pub fn serve(self) -> StandIn {
        let comments = Mutex::new(Vec::<String>::new());
        let head = if self.from_fork {
            "ann/repo"
        } else {
            "owner/repo"
        };
        let encoded = |content: &str| json!({ "content": base64(content) });
        let names = |entry: &dyn Fn(&str) -> Value| {
            Value::from_iter(self.added.iter().map(|(path, _)| entry(path))).to_string()
        };
        let pull = json!({
            "body": self.body,
            "head": { "ref": self.branch, "sha": "c0ffee", "repo": { "full_name": head } },
            "base": { "ref": "main", "repo": { "full_name": "owner/repo" } },
        });
        let merge_request = json!({
            "description": self.body, "source_branch": self.branch, "target_branch": "main",
            "sha": "c0ffee", "target_project_id": 1,
            "source_project_id": if self.from_fork { 2 } else { 1 },
        });
        let files = names(&|path| json!({ "filename": path, "status": "added" }));
        let diffs = names(&|path| {
            json!({
                "old_path": path, "new_path": path, "new_file": true, "renamed_file": false,
            })
        });

        StandIn::serve_writes(move |_, request, body| {
            // Where a forge found by its address alone serves its API.
            let request = request.replacen(" /api/v1/", " /", 1);
            let request = request
                .replacen(
                    "/projects/owner%2Frepo/merge_requests/7/diffs?",
                    "DIFFS?",
                    1,
                )
                .replacen(
                    "/projects/owner%2Frepo/merge_requests/7/notes",
                    "COMMENTS",
                    1,
                )
                .replacen("/repos/owner/repo/issues/7/comments", "COMMENTS", 1)
                .replacen("/repos/owner/repo/issues/comments", "COMMENTS", 1);
            let (method, path) = request.split_once(' ').unwrap();
            let mut comments = comments.lock().unwrap();
            let author = json!({ "login": "sampo", "username": "sampo" });
            let text = || {
                let body: Value = serde_json::from_str(body).unwrap();
                body["body"].as_str().unwrap().to_string()
            };
            match (method, path) {
                ("GET", "/repos/owner/repo/pulls/7") => ok(pull.to_string()),
                ("GET", "/projects/owner%2Frepo/merge_requests/7") => ok(merge_request.to_string()),
                ("GET", _) if path.starts_with("DIFFS?") => ok(diffs.clone()),
                ("GET", _) if path.starts_with("/repos/owner/repo/pulls/7/files?") => {
                    ok(files.clone())
                }
                ("GET", _) if path.starts_with("COMMENTS?") => {
                    let list = comments.iter().enumerate().map(|(id, body)| {
                        json!({ "id": id, "body": body, "user": author, "author": author })
                    });
                    ok(Value::from_iter(list).to_string())
                }
                ("GET", "/user") => ok(author.to_string()),
                ("POST", "/graphql") => ok(r#"{"data":{"viewer":{"login":"sampo"}}}"#),
                ("POST" | "PATCH" | "PUT", _) if self.refuses_comments => (
                    "403 Forbidden",
                    r#"{"message":"Resource not accessible by integration"}"#.into(),
                ),
                ("POST", "COMMENTS") => {
                    comments.push(text());
                    (
                        "201 Created",
                        json!({ "id": comments.len() - 1 }).to_string(),
                    )
                }
                ("PATCH" | "PUT", _) if path.starts_with("COMMENTS/") => {
                    let id: usize = path["COMMENTS/".len()..].parse().unwrap();
                    comments[id] = text();
                    ok(json!({ "id": id }).to_string())
                }
                ("GET", _) => {
                    let path = path.replace("%2F", "/");
                    let path = path.strip_suffix("?ref=c0ffee").unwrap_or_default();
                    let path = path
                        .strip_prefix("/repos/owner/repo/contents/")
                        .or_else(|| path.strip_prefix("/projects/owner/repo/repository/files/"));
                    let added = self.added.iter().find(|(name, _)| Some(*name) == path);
                    added.map_or_else(not_found, |(_, content)| ok(encoded(content).to_string()))
                }
                _ => not_found(),
            }
        })
    }
}

pub fn base64(text: &str) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    text.as_bytes()
        .chunks(3)
        .flat_map(|chunk| {
            let bits = (0..3).fold(0u32, |bits, i| {
                bits << 8 | u32::from(*chunk.get(i).unwrap_or(&0))
            });
            (0..4).map(move |i| {
                if i > chunk.len() {
                    '='
                } else {
                    ALPHABET[(bits >> (18 - 6 * i) & 63) as usize] as char
                }
            })
        })
        .collect()
}
