//! The repository and the forge of a release run, shared by the tests of its two front ends:
//! the GitHub Action and `sampo ci`.
#![allow(dead_code)]

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

pub struct TestWorkspace {
    temp: TempDir,
}

impl TestWorkspace {
    pub fn new() -> Self {
        Self {
            temp: TempDir::new().expect("Failed to create temp dir"),
        }
    }

    pub fn path(&self) -> &Path {
        self.temp.path()
    }

    pub fn file_path(&self, relative: impl AsRef<Path>) -> PathBuf {
        self.path().join(relative)
    }

    pub fn write_file(&self, relative: impl AsRef<Path>, contents: &str) {
        let path = self.file_path(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("failed to create parent directories");
        }
        fs::write(path, contents).expect("failed to write file");
    }

    pub fn read_file(&self, relative: impl AsRef<Path>) -> String {
        fs::read_to_string(self.file_path(relative)).expect("failed to read file")
    }

    pub fn exists(&self, relative: impl AsRef<Path>) -> bool {
        self.file_path(relative).exists()
    }
}

/// Builder for creating test workspaces with various configurations
pub struct WorkspaceBuilder {
    crate_name: String,
    crate_version: String,
    with_changesets: bool,
    publish_enabled: bool,
    with_git: bool,
}

impl WorkspaceBuilder {
    pub fn new() -> Self {
        Self {
            crate_name: "foo".to_string(),
            crate_version: "0.1.0".to_string(),
            with_changesets: false,
            publish_enabled: true,
            with_git: false,
        }
    }

    pub fn crate_version(mut self, version: &str) -> Self {
        self.crate_version = version.to_string();
        self
    }

    pub fn with_changesets(mut self) -> Self {
        self.with_changesets = true;
        self
    }

    pub fn publish_disabled(mut self) -> Self {
        self.publish_enabled = false;
        self
    }

    pub fn with_git(mut self) -> Self {
        self.with_git = true;
        self
    }

    pub fn build(self, ws: &TestWorkspace) {
        // Create .sampo/ directory (required for discover_workspace)
        fs::create_dir_all(ws.file_path(".sampo")).expect("failed to create .sampo directory");

        // Create workspace Cargo.toml
        ws.write_file(
            "Cargo.toml",
            &format!(
                r#"[workspace]
resolver = "2"
members = ["crates/{}"]
"#,
                self.crate_name
            ),
        );

        // Create crate Cargo.toml
        let publish_line = if self.publish_enabled {
            ""
        } else {
            "publish = false\n"
        };

        ws.write_file(
            format!("crates/{}/Cargo.toml", self.crate_name),
            &format!(
                r#"[package]
name = "{}"
version = "{}"
edition = "2021"
{}
[lib]
path = "src/lib.rs"
"#,
                self.crate_name, self.crate_version, publish_line
            ),
        );

        // Create source files
        ws.write_file(
            format!("crates/{}/src/lib.rs", self.crate_name),
            &format!("pub fn {}() {{}}\n", self.crate_name.replace('-', "_")),
        );

        ws.write_file(
            format!("crates/{}/CHANGELOG.md", self.crate_name),
            "# Changelog\n\n## Unreleased\n\n",
        );

        // Add changesets if requested
        if self.with_changesets {
            ws.write_file(
                ".sampo/changesets/add-feature.md",
                &format!("---\n{}: minor\n---\n\n- add feature\n", self.crate_name),
            );
        }

        // Initialize git if requested
        if self.with_git {
            init_git_repo(ws.path());

            let add_status = Command::new("git")
                .args(["add", "."])
                .current_dir(ws.path())
                .status()
                .expect("failed to run git add");
            assert!(add_status.success(), "git add failed: {:?}", add_status);

            let commit_status = Command::new("git")
                .args(["commit", "-m", "Initial commit"])
                .current_dir(ws.path())
                .status()
                .expect("failed to run git commit");
            assert!(
                commit_status.success(),
                "git commit failed: {:?}",
                commit_status
            );
        }
    }
}

pub fn init_git_repo(path: &Path) {
    git(path, &["init"]);
    git(path, &["config", "user.email", "test@example.com"]);
    git(path, &["config", "user.name", "Test User"]);
}

pub fn parse_outputs(path: &Path) -> HashMap<String, String> {
    let mut outputs = HashMap::new();
    if !path.exists() {
        return outputs;
    }
    let content = fs::read_to_string(path).expect("failed to read outputs file");
    for line in content.lines() {
        if let Some((key, value)) = line.split_once('=') {
            outputs.insert(key.trim().to_string(), value.trim().to_string());
        }
    }
    outputs
}

pub fn setup_publish_workspace(ws: &TestWorkspace) {
    WorkspaceBuilder::new()
        .publish_disabled()
        .with_git()
        .build(ws);
}

pub fn add_bare_origin(ws: &TestWorkspace) -> TempDir {
    let remote_dir = TempDir::new().expect("Failed to create remote dir");
    Command::new("git")
        .args(["init", "--bare"])
        .current_dir(remote_dir.path())
        .status()
        .expect("failed to init bare remote repo");
    Command::new("git")
        .args([
            "remote",
            "add",
            "origin",
            remote_dir.path().to_str().unwrap(),
        ])
        .current_dir(ws.path())
        .status()
        .expect("failed to add remote origin");
    remote_dir
}

pub fn git(repo: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(repo)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

/// The files that differ between `main` and `branch`
pub fn changed_files(repo: &Path, branch: &str) -> Vec<String> {
    let output = Command::new("git")
        .args(["diff", "--name-only", "--no-renames", "-z", "main", branch])
        .current_dir(repo)
        .output()
        .expect("failed to compare branches");
    assert_success(&output);
    String::from_utf8_lossy(&output.stdout)
        .split_terminator('\0')
        .map(str::to_string)
        .collect()
}

pub fn list_tags(repo: &Path) -> String {
    let output = Command::new("git")
        .args(["tag", "--list"])
        .current_dir(repo)
        .output()
        .expect("failed to list tags");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// A GitHub API stand-in holding `existing`, a release (published or draft) as JSON without its
/// URLs, whose uploads answer `upload_status`, and `refused.txt` always an error. Records each
/// request as `METHOD path`, and one to a release endpoint, or that opens a pull request, as
/// `METHOD path body`.
pub fn serve_github(
    existing: Option<&'static str>,
    upload_status: &'static str,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    let listener = TcpListener::bind("127.0.0.1:0").expect("failed to bind GitHub API");
    let base = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&requests);
    let urls =
        format!(r#""upload_url":"{base}/upload{{?name,label}}","html_url":"https://example.com""#);
    let existing = existing.map(|release| release.replacen('{', &format!("{{{urls},"), 1));
    let (draft, published) = match existing {
        Some(release) if release.contains(r#""draft":true"#) => (Some(release), None),
        release => (None, release),
    };
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(&stream);
            let mut request_line = String::new();
            let _ = reader.read_line(&mut request_line);
            let mut content_length = 0;
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                    break;
                }
                if let Some((name, value)) = header.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    content_length = value.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; content_length];
            let _ = reader.read_exact(&mut body);
            let body = String::from_utf8_lossy(&body).to_string();

            let request: String = request_line
                .split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(" ")
                // Where Forgejo and Gitea serve their API, for a run that only knows the instance.
                .replacen(" /api/v1/", " /", 1);
            let (status, response) = match request.as_str() {
                "POST /repos/owner/repo/releases" if published.is_some() => (
                    "422 Unprocessable Entity",
                    r#"{"errors":[{"code":"already_exists"}]}"#.to_string(),
                ),
                "POST /repos/owner/repo/releases" => (
                    "201 Created",
                    format!(
                        r#"{{{urls},"id":2,"tag_name":"foo-v0.1.0","draft":{},"assets":[]}}"#,
                        body.contains(r#""draft":true"#)
                    ),
                ),
                r if r.starts_with("GET /repos/owner/repo/releases/tags/") => match &published {
                    Some(release) => ("200 OK", release.clone()),
                    None => ("404 Not Found", String::new()),
                },
                "GET /repos/owner/repo/releases?per_page=100" => {
                    ("200 OK", format!("[{}]", draft.clone().unwrap_or_default()))
                }
                r if r.starts_with("PATCH /repos/owner/repo/releases/") => {
                    ("200 OK", "{}".to_string())
                }
                "POST /upload?name=refused.txt" => ("500 Internal Server Error", "{}".to_string()),
                r if r.starts_with("POST /upload")
                    || r.starts_with("POST /repos/owner/repo/releases/2/assets?name=") =>
                {
                    (upload_status, "{}".to_string())
                }
                r if r.starts_with("GET /repos/owner/repo/pulls?") => ("200 OK", "[]".to_string()),
                "POST /repos/owner/repo/pulls" => (
                    "201 Created",
                    r#"{"html_url":"https://example.com/pulls/1"}"#.to_string(),
                ),
                _ => ("404 Not Found", String::new()),
            };
            let records_body = request.contains("/repos/owner/repo/releases")
                || request == "POST /repos/owner/repo/pulls";
            let recorded_request = if records_body && !body.is_empty() {
                format!("{request} {body}")
            } else {
                request
            };
            recorded.lock().unwrap().push(recorded_request);
            let _ = (&stream).write_all(
                format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                    response.len()
                )
                .as_bytes(),
            );
        }
    });
    (base, requests)
}

pub fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
