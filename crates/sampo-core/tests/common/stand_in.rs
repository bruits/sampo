//! A forge on a local port, shared by the tests of its client and those of `sampo ci`.
#![allow(dead_code)]

use sampo_core::{Forge, ForgeClient, ForgeKind, Token};
use serde_json::Value;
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
