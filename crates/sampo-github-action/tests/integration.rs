use rustc_hash::FxHashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

/// Run the action binary with environment variables
fn run_action(args: &[&str], env_vars: &FxHashMap<String, String>, working_dir: &Path) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sampo-github-action"));
    cmd.args(args).current_dir(working_dir);

    // Clear the environment and only set our specified variables
    cmd.env_clear();

    // Set minimal required environment variables for Rust/cargo to work
    if let Ok(path) = std::env::var("PATH") {
        cmd.env("PATH", path);
    }
    if let Ok(home) = std::env::var("HOME") {
        cmd.env("HOME", home);
    }
    if let Ok(cargo_home) = std::env::var("CARGO_HOME") {
        cmd.env("CARGO_HOME", cargo_home);
    }
    if let Ok(rustup_home) = std::env::var("RUSTUP_HOME") {
        cmd.env("RUSTUP_HOME", rustup_home);
    }

    // Add our test-specific environment variables
    cmd.envs(env_vars);

    cmd.output().expect("Failed to execute action binary")
}

struct TestWorkspace {
    temp: TempDir,
}

impl TestWorkspace {
    fn new() -> Self {
        Self {
            temp: TempDir::new().expect("Failed to create temp dir"),
        }
    }

    fn path(&self) -> &Path {
        self.temp.path()
    }

    fn file_path(&self, relative: impl AsRef<Path>) -> PathBuf {
        self.path().join(relative)
    }

    fn write_file(&self, relative: impl AsRef<Path>, contents: &str) {
        let path = self.file_path(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("failed to create parent directories");
        }
        fs::write(path, contents).expect("failed to write file");
    }

    fn read_file(&self, relative: impl AsRef<Path>) -> String {
        fs::read_to_string(self.file_path(relative)).expect("failed to read file")
    }

    fn exists(&self, relative: impl AsRef<Path>) -> bool {
        self.file_path(relative).exists()
    }
}

/// Builder for creating test workspaces with various configurations
struct WorkspaceBuilder {
    crate_name: String,
    crate_version: String,
    with_changesets: bool,
    publish_enabled: bool,
    with_git: bool,
}

impl WorkspaceBuilder {
    fn new() -> Self {
        Self {
            crate_name: "foo".to_string(),
            crate_version: "0.1.0".to_string(),
            with_changesets: false,
            publish_enabled: true,
            with_git: false,
        }
    }

    fn crate_version(mut self, version: &str) -> Self {
        self.crate_version = version.to_string();
        self
    }

    fn with_changesets(mut self) -> Self {
        self.with_changesets = true;
        self
    }

    fn publish_disabled(mut self) -> Self {
        self.publish_enabled = false;
        self
    }

    fn with_git(mut self) -> Self {
        self.with_git = true;
        self
    }

    fn build(self, ws: &TestWorkspace) {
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

fn init_git_repo(path: &Path) {
    git(path, &["init"]);
    git(path, &["config", "user.email", "test@example.com"]);
    git(path, &["config", "user.name", "Test User"]);
}

fn parse_outputs(path: &Path) -> FxHashMap<String, String> {
    let mut outputs = FxHashMap::default();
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

fn setup_release_workspace(ws: &TestWorkspace) {
    WorkspaceBuilder::new().with_changesets().build(ws);
}

fn setup_publish_workspace(ws: &TestWorkspace) {
    WorkspaceBuilder::new()
        .publish_disabled()
        .with_git()
        .build(ws);
}

fn add_bare_origin(ws: &TestWorkspace) -> TempDir {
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

fn write_git_config(ws: &TestWorkspace, contents: &str) {
    let path = ws.file_path(".sampo/config.toml");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("failed to create .sampo directory");
    }
    fs::write(path, contents).expect("failed to write config");
}

#[test]
fn test_missing_workspace_fails() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");

    // Don't set GITHUB_WORKSPACE environment variable
    let mut env_vars = FxHashMap::default();
    env_vars.insert("INPUT_COMMAND".to_string(), "release".to_string());

    let output = run_action(&[], &env_vars, temp_dir.path());

    // Should fail with specific exit code
    assert_eq!(
        output.status.code(),
        Some(1),
        "Action should fail with exit code 1"
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Error: NoWorkingDirectory")
            || stderr.contains("No working directory provided"),
        "Should indicate missing workspace error, got: {}",
        stderr
    );
}

#[test]
fn test_default_command_is_auto() {
    let ws = TestWorkspace::new();
    WorkspaceBuilder::new().with_git().build(&ws);

    let output_file = ws.file_path("github_output");
    let mut env_vars = FxHashMap::default();
    env_vars.insert(
        "GITHUB_WORKSPACE".to_string(),
        ws.path().to_string_lossy().to_string(),
    );
    env_vars.insert(
        "GITHUB_OUTPUT".to_string(),
        output_file.to_string_lossy().to_string(),
    );
    // Don't set INPUT_COMMAND - should default to "auto"
    env_vars.insert("INPUT_DRY_RUN".to_string(), "true".to_string());
    env_vars.insert("SAMPO_RELEASE_BRANCH".to_string(), "main".to_string());

    let output = run_action(&[], &env_vars, ws.path());

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "Default mode should succeed in dry-run"
    );

    let outputs = parse_outputs(&output_file);
    assert_eq!(outputs.get("released").map(String::as_str), Some("false"));
    assert_eq!(outputs.get("published").map(String::as_str), Some("false"));

    assert!(
        stdout.contains("Publish plan:"),
        "Expected auto mode to trigger publish path, got stdout: {}",
        stdout
    );
}

#[test]
fn test_release_updates_versions_and_outputs() {
    let ws = TestWorkspace::new();
    setup_release_workspace(&ws);

    let output_file = ws.file_path("github_output");
    let mut env_vars = FxHashMap::default();
    env_vars.insert(
        "GITHUB_WORKSPACE".to_string(),
        ws.path().to_string_lossy().to_string(),
    );
    env_vars.insert(
        "GITHUB_OUTPUT".to_string(),
        output_file.to_string_lossy().to_string(),
    );
    env_vars.insert("INPUT_COMMAND".to_string(), "release".to_string());
    env_vars.insert("SAMPO_RELEASE_BRANCH".to_string(), "main".to_string());

    let output = run_action(&[], &env_vars, ws.path());
    assert!(output.status.success(), "release command should succeed");

    let outputs = parse_outputs(&output_file);
    assert!(outputs.contains_key("released"));
    assert!(outputs.contains_key("published"));

    let manifest = ws.read_file("crates/foo/Cargo.toml");
    assert!(manifest.contains("version = \"0.2.0\""));
    assert!(manifest.contains("name = \"foo\""));

    let changelog = ws.read_file("crates/foo/CHANGELOG.md");
    assert!(changelog.starts_with("# Changelog\n\n## Unreleased\n\n## 0.2.0"));
    assert!(!ws.exists(".sampo/changesets/add-feature.md"));
}

#[test]
fn test_a_forgejo_job_links_the_changelog_to_its_instance() {
    let ws = TestWorkspace::new();
    WorkspaceBuilder::new()
        .with_changesets()
        .with_git()
        .build(&ws);
    let (api_url, requests) = serve_github(None, "201 Created");

    let mut env_vars = FxHashMap::default();
    for (key, value) in [
        ("GITHUB_WORKSPACE", ws.path().to_string_lossy().to_string()),
        ("INPUT_COMMAND", "release".to_string()),
        ("SAMPO_RELEASE_BRANCH", "main".to_string()),
        ("FORGEJO_ACTIONS", "true".to_string()),
        ("GITHUB_ACTIONS", "true".to_string()),
        ("GITHUB_SERVER_URL", "https://git.example.com".to_string()),
        ("GITHUB_API_URL", api_url),
        ("GITHUB_REPOSITORY", "owner/repo".to_string()),
        ("GITHUB_TOKEN", "token".to_string()),
    ] {
        env_vars.insert(key.to_string(), value);
    }

    let output = run_action(&[], &env_vars, ws.path());

    assert_success(&output);
    let changelog = ws.read_file("crates/foo/CHANGELOG.md");
    assert!(
        changelog.contains("](https://git.example.com/owner/repo/commit/"),
        "{changelog}"
    );
    assert!(changelog.contains("Thanks Test User!"), "{changelog}");
    // The author is looked up where Forgejo serves a commit, and nothing else is asked.
    let requests = requests.lock().unwrap();
    assert!(
        matches!(&requests[..], [only] if only.starts_with("GET /repos/owner/repo/git/commits/")),
        "{requests:?}"
    );
}

#[test]
fn test_publish_dry_run_with_private_packages() {
    let ws = TestWorkspace::new();
    setup_publish_workspace(&ws);

    let output_file = ws.file_path("github_output");
    let mut env_vars = FxHashMap::default();
    env_vars.insert(
        "GITHUB_WORKSPACE".to_string(),
        ws.path().to_string_lossy().to_string(),
    );
    env_vars.insert(
        "GITHUB_OUTPUT".to_string(),
        output_file.to_string_lossy().to_string(),
    );
    env_vars.insert("INPUT_COMMAND".to_string(), "publish".to_string());
    env_vars.insert("INPUT_DRY_RUN".to_string(), "true".to_string());
    env_vars.insert("SAMPO_RELEASE_BRANCH".to_string(), "main".to_string());

    let output = run_action(&[], &env_vars, ws.path());
    assert!(output.status.success(), "publish command should succeed");

    // With private packages (publish = false), sampo publish should still work
    // and create tags for these packages in non-dry-run mode
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("Dry-run complete."),
        "Expected dry-run to complete successfully"
    );

    let outputs = parse_outputs(&output_file);
    assert_eq!(outputs.get("released").map(String::as_str), Some("false"));
    assert_eq!(outputs.get("published").map(String::as_str), Some("false"));
}

#[test]
fn test_publish_private_packages_creates_tags_and_reports_published() {
    let ws = TestWorkspace::new();
    setup_publish_workspace(&ws);

    let _remote_dir = add_bare_origin(&ws);

    let output_file = ws.file_path("github_output");
    let mut env_vars = FxHashMap::default();
    env_vars.insert(
        "GITHUB_WORKSPACE".to_string(),
        ws.path().to_string_lossy().to_string(),
    );
    env_vars.insert(
        "GITHUB_OUTPUT".to_string(),
        output_file.to_string_lossy().to_string(),
    );
    env_vars.insert("INPUT_COMMAND".to_string(), "publish".to_string());
    // Non-dry-run mode to actually create tags
    env_vars.insert("INPUT_DRY_RUN".to_string(), "false".to_string());
    env_vars.insert("SAMPO_RELEASE_BRANCH".to_string(), "main".to_string());

    let output = run_action(&[], &env_vars, ws.path());
    if !output.status.success() {
        eprintln!("stdout: {}", String::from_utf8_lossy(&output.stdout));
        eprintln!("stderr: {}", String::from_utf8_lossy(&output.stderr));
    }
    assert!(output.status.success(), "publish command should succeed");

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("Publish complete."),
        "Expected non-dry-run publish to complete, got stdout: {}",
        stdout
    );

    // Verify outputs - this is the regression test for the original bug
    let outputs = parse_outputs(&output_file);
    assert_eq!(outputs.get("released").map(String::as_str), Some("false"));
    assert_eq!(
        outputs.get("published").map(String::as_str),
        Some("true"),
        "published should be true when private packages are versioned and tagged"
    );

    // Verify that git tags were actually created for the private package
    let tag_output = Command::new("git")
        .args(["tag", "--list", "foo-v*"])
        .current_dir(ws.path())
        .output()
        .expect("failed to list git tags");

    let tags = String::from_utf8_lossy(&tag_output.stdout);
    assert!(
        tags.contains("foo-v0.1.0"),
        "Expected git tag for private package foo@0.1.0, got tags: {}",
        tags
    );
}

#[cfg(unix)]
struct NpmRelease {
    ws: TestWorkspace,
    remote: TempDir,
    _bin: TempDir,
    env_vars: FxHashMap<String, String>,
}

#[cfg(unix)]
fn npm_release(failing: Option<&str>) -> NpmRelease {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;

    let listener = TcpListener::bind("127.0.0.1:0").expect("failed to bind registry");
    let registry = format!("http://{}/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.read(&mut [0; 4096]);
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });

    let ws = TestWorkspace::new();
    fs::create_dir_all(ws.file_path(".sampo")).unwrap();
    ws.write_file(
        "package.json",
        r#"{"name":"root","private":true,"workspaces":["packages/*"]}"#,
    );
    ws.write_file(
        "packages/pkg-a/package.json",
        &format!(
            r#"{{"name":"pkg-a","version":"1.0.0","publishConfig":{{"registry":"{registry}"}}}}"#
        ),
    );
    ws.write_file(
        "packages/pkg-b/package.json",
        &format!(
            r#"{{"name":"pkg-b","version":"1.0.0","dependencies":{{"pkg-a":"1.0.0"}},"publishConfig":{{"registry":"{registry}"}}}}"#
        ),
    );
    init_git_repo(ws.path());
    git(ws.path(), &["add", "."]);
    git(ws.path(), &["commit", "-m", "Initial commit"]);

    let remote = add_bare_origin(&ws);

    let bin = TempDir::new().expect("Failed to create bin dir");
    let npm = bin.path().join("npm");
    let fail = failing
        .map(|name| format!("case \"$(pwd)\" in\n  */{name}) exit 1;;\nesac\n"))
        .unwrap_or_default();
    fs::write(
        &npm,
        format!(
            "#!/bin/sh\n\
             case \"$*\" in\n\
               --version) echo 11.15.0; exit 0;;\n\
               *--dry-run*) exit 0;;\n\
             esac\n\
             {fail}exit 0\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&npm, fs::Permissions::from_mode(0o755)).unwrap();

    let mut env_vars = FxHashMap::default();
    env_vars.insert(
        "GITHUB_WORKSPACE".to_string(),
        ws.path().to_string_lossy().to_string(),
    );
    env_vars.insert(
        "GITHUB_OUTPUT".to_string(),
        ws.file_path("github_output").to_string_lossy().to_string(),
    );
    env_vars.insert("INPUT_COMMAND".to_string(), "publish".to_string());
    env_vars.insert("INPUT_DRY_RUN".to_string(), "false".to_string());
    env_vars.insert("SAMPO_RELEASE_BRANCH".to_string(), "main".to_string());
    env_vars.insert(
        "PATH".to_string(),
        format!(
            "{}:{}",
            bin.path().display(),
            std::env::var("PATH").unwrap_or_default()
        ),
    );

    NpmRelease {
        ws,
        remote,
        _bin: bin,
        env_vars,
    }
}

fn git(repo: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(repo)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

#[cfg(unix)]
fn list_tags(repo: &Path) -> String {
    let output = Command::new("git")
        .args(["tag", "--list"])
        .current_dir(repo)
        .output()
        .expect("failed to list tags");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

#[cfg(unix)]
#[test]
fn test_failed_publish_pushes_the_tags_of_earlier_packages() {
    let release = npm_release(Some("pkg-b"));

    let output = run_action(&[], &release.env_vars, release.ws.path());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "publish of pkg-b must fail");
    assert!(
        stderr.contains("Failed to execute sampo publish"),
        "{stderr}"
    );
    let outputs = parse_outputs(&release.ws.file_path("github_output"));
    assert_eq!(outputs.get("published").map(String::as_str), Some("true"));
    assert_eq!(list_tags(release.remote.path()), "pkg-a-v1.0.0");
}

#[cfg(unix)]
#[test]
fn test_a_rejected_tag_push_still_pushes_the_other_tags() {
    use std::os::unix::fs::PermissionsExt;

    let mut release = npm_release(None);
    let (api_url, requests) = serve_github(Some(PUBLISHED_WITH_A), "201 Created");
    add_github_release_env(&mut release.env_vars, &release.ws, api_url);
    let hook = release.remote.path().join("hooks/pre-receive");
    fs::write(
        &hook,
        "#!/bin/sh\n\
         while read old new ref; do\n\
           [ \"$ref\" = refs/tags/pkg-a-v1.0.0 ] && exit 1\n\
         done\n\
         exit 0\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

    let output = run_action(&[], &release.env_vars, release.ws.path());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "the push of pkg-a's tag must fail"
    );
    assert!(
        stderr.contains("Failed to finish the release") && stderr.contains("pkg-a-v1.0.0"),
        "{stderr}"
    );
    let outputs = parse_outputs(&release.ws.file_path("github_output"));
    assert_eq!(outputs.get("published").map(String::as_str), Some("true"));
    assert_eq!(list_tags(release.remote.path()), "pkg-b-v1.0.0");
    let requests = requests.lock().unwrap();
    assert!(
        requests.contains(&"GET /repos/owner/repo/releases/tags/pkg-b-v1.0.0".to_string())
            && !requests.iter().any(|request| request.contains("pkg-a")),
        "{requests:?}"
    );
}

const RELEASE_ASSETS: &str = "dist/a.txt, dist/b.txt";

const PUBLISHED_WITH_A: &str = r#"{"id":1,"tag_name":"foo-v0.1.0","draft":false,"assets":[{"name":"a.txt","state":"uploaded"}]}"#;

/// A release as Gitea 28.4 returns it: its assets carry no `state`.
const PUBLISHED_ON_GITEA_WITH_A: &str = r#"{"id":1,"tag_name":"foo-v0.1.0","draft":false,"prerelease":false,"assets":[{"id":1,"name":"a.txt","size":2048,"download_count":0,"created_at":"2026-12-10T22:27:46+01:00","uuid":"81cdca0e-5ded-40f2-9ebd-a88fd6c88fe7","browser_download_url":"http://127.0.0.1:3300/attachments/81cdca0e-5ded-40f2-9ebd-a88fd6c88fe7"}]}"#;

const IMMUTABLE_WITH_A: &str = r#"{"id":1,"tag_name":"foo-v0.1.0","draft":false,"immutable":true,"assets":[{"name":"a.txt","state":"uploaded"}]}"#;

/// A GitHub API stand-in holding `existing`, a release (published or draft) as JSON without its
/// URLs, whose uploads answer `upload_status`, and `refused.txt` always an error. Records each
/// request as `METHOD path`, and one to a release endpoint, or that opens a pull request, as
/// `METHOD path body`.
fn serve_github(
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
                .join(" ");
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

fn add_github_release_env(
    env_vars: &mut FxHashMap<String, String>,
    ws: &TestWorkspace,
    api_url: String,
) {
    ws.write_file("dist/a.txt", "a");
    ws.write_file("dist/b.txt", "b");
    env_vars.insert(
        "INPUT_CREATE_GITHUB_RELEASE".to_string(),
        "true".to_string(),
    );
    env_vars.insert(
        "INPUT_RELEASE_ASSETS".to_string(),
        RELEASE_ASSETS.to_string(),
    );
    env_vars.insert("GITHUB_REPOSITORY".to_string(), "owner/repo".to_string());
    env_vars.insert("GITHUB_TOKEN".to_string(), "token".to_string());
    env_vars.insert("GITHUB_API_URL".to_string(), api_url);
}

fn rerun_with_a_tag_at_head(
    existing: Option<&'static str>,
    upload_status: &'static str,
) -> (TestWorkspace, Output, Vec<String>) {
    rerun_with_a_tag_at_head_and_assets(existing, upload_status, RELEASE_ASSETS, "true")
}

fn rerun_with_a_tag_at_head_and_assets(
    existing: Option<&'static str>,
    upload_status: &'static str,
    release_assets: &str,
    create_github_release: &str,
) -> (TestWorkspace, Output, Vec<String>) {
    let ws = TestWorkspace::new();
    setup_publish_workspace(&ws);
    git(
        ws.path(),
        &["tag", "-a", "foo-v0.1.0", "-m", "Release foo 0.1.0"],
    );

    let (api_url, requests) = serve_github(existing, upload_status);
    let mut env_vars = FxHashMap::default();
    env_vars.insert(
        "GITHUB_WORKSPACE".to_string(),
        ws.path().to_string_lossy().to_string(),
    );
    env_vars.insert(
        "GITHUB_OUTPUT".to_string(),
        ws.file_path("github_output").to_string_lossy().to_string(),
    );
    env_vars.insert("INPUT_COMMAND".to_string(), "publish".to_string());
    env_vars.insert("INPUT_DRY_RUN".to_string(), "false".to_string());
    env_vars.insert("SAMPO_RELEASE_BRANCH".to_string(), "main".to_string());
    add_github_release_env(&mut env_vars, &ws, api_url);
    env_vars.insert(
        "INPUT_RELEASE_ASSETS".to_string(),
        release_assets.to_string(),
    );
    env_vars.insert(
        "INPUT_CREATE_GITHUB_RELEASE".to_string(),
        create_github_release.to_string(),
    );

    let output = run_action(&[], &env_vars, ws.path());
    let requests = requests.lock().unwrap().clone();
    (ws, output, requests)
}

#[test]
fn test_rerun_completes_the_release_of_a_tag_at_head() {
    for existing in [PUBLISHED_WITH_A, PUBLISHED_ON_GITEA_WITH_A] {
        let (ws, output, requests) = rerun_with_a_tag_at_head(Some(existing), "201 Created");

        assert_success(&output);
        assert!(
            requests.contains(&"POST /upload?name=b.txt".to_string())
                && !requests.contains(&"POST /upload?name=a.txt".to_string())
                && !requests.iter().any(|request| request.starts_with("PATCH")),
            "{existing}: {requests:?}"
        );
        let outputs = parse_outputs(&ws.file_path("github_output"));
        assert_eq!(outputs.get("published").map(String::as_str), Some("true"));
    }
}

#[test]
fn test_only_listed_packages_get_a_github_release() {
    for (packages, expected_release) in [("bar, foo", true), ("bar", false)] {
        let (_ws, output, requests) =
            rerun_with_a_tag_at_head_and_assets(None, "201 Created", RELEASE_ASSETS, packages);

        assert_success(&output);
        assert_eq!(
            requests
                .iter()
                .any(|request| request.starts_with("POST /repos/owner/repo/releases ")),
            expected_release,
            "{packages:?}: {requests:?}"
        );
    }
}

#[test]
fn test_a_failed_asset_upload_fails_the_run() {
    let (ws, output, _) =
        rerun_with_a_tag_at_head(Some(PUBLISHED_WITH_A), "500 Internal Server Error");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "the upload of b.txt must fail");
    assert!(
        stderr.contains("Failed to finish the release") && stderr.contains("'b.txt'"),
        "{stderr}"
    );
    assert!(!parse_outputs(&ws.file_path("github_output")).contains_key("published"));
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn test_a_release_with_assets_stays_a_draft_until_they_are_uploaded() {
    let (ws, output, requests) = rerun_with_a_tag_at_head(None, "201 Created");

    assert_success(&output);
    let position = |prefix: &str| {
        requests
            .iter()
            .position(|request| request.starts_with(prefix))
            .unwrap_or_else(|| panic!("no {prefix} in {requests:?}"))
    };
    let create = position("POST /repos/owner/repo/releases ");
    assert!(requests[create].contains(r#""draft":true"#), "{requests:?}");
    let publish = position("PATCH /repos/owner/repo/releases/2 ");
    assert!(
        requests[publish].contains(r#""draft":false"#),
        "{requests:?}"
    );
    assert!(
        create < position("POST /upload?name=a.txt")
            && position("POST /upload?name=b.txt") < publish,
        "{requests:?}"
    );
    let outputs = parse_outputs(&ws.file_path("github_output"));
    assert_eq!(outputs.get("published").map(String::as_str), Some("true"));
}

#[test]
fn test_a_rerun_completes_and_publishes_the_draft_left_behind() {
    let (ws, output, requests) = rerun_with_a_tag_at_head(
        Some(
            r#"{"id":1,"tag_name":"foo-v0.1.0","draft":true,"assets":[{"name":"a.txt","state":"uploaded"}]}"#,
        ),
        "201 Created",
    );

    assert_success(&output);
    assert!(
        !requests
            .iter()
            .any(|request| request.starts_with("POST /repos/owner/repo/releases"))
            && !requests.contains(&"POST /upload?name=a.txt".to_string())
            && requests.contains(&"POST /upload?name=b.txt".to_string())
            && requests
                .iter()
                .any(|request| request.starts_with("PATCH /repos/owner/repo/releases/1 ")),
        "{requests:?}"
    );
    let outputs = parse_outputs(&ws.file_path("github_output"));
    assert_eq!(outputs.get("published").map(String::as_str), Some("true"));
}

#[test]
fn test_an_asset_added_to_a_published_release_counts_when_another_fails() {
    let (ws, output, _) = rerun_with_a_tag_at_head_and_assets(
        Some(PUBLISHED_WITH_A),
        "201 Created",
        "dist/b.txt, dist/a.txt => refused.txt",
        "true",
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "one upload must fail");
    assert!(
        stderr.contains("'refused.txt'") && !stderr.contains("'b.txt'"),
        "{stderr}"
    );
    let outputs = parse_outputs(&ws.file_path("github_output"));
    assert_eq!(outputs.get("published").map(String::as_str), Some("true"));
}

#[test]
fn test_a_failed_asset_upload_leaves_the_release_a_draft() {
    let (ws, output, requests) = rerun_with_a_tag_at_head(None, "500 Internal Server Error");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "the uploads must fail");
    assert!(
        stderr.contains("Failed to finish the release") && stderr.contains("'b.txt'"),
        "{stderr}"
    );
    assert!(
        !requests.iter().any(|request| request.starts_with("PATCH")),
        "{requests:?}"
    );
    assert!(!parse_outputs(&ws.file_path("github_output")).contains_key("published"));
}

#[test]
fn test_an_immutable_release_missing_assets_fails_without_uploading() {
    let (_ws, output, requests) = rerun_with_a_tag_at_head(Some(IMMUTABLE_WITH_A), "201 Created");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "b.txt can no longer be added");
    assert!(
        stderr.contains("published and immutable") && stderr.contains("'b.txt'"),
        "{stderr}"
    );
    assert!(
        !requests
            .iter()
            .any(|request| request.starts_with("POST /upload")),
        "{requests:?}"
    );
}

#[test]
fn test_a_rerun_leaves_a_complete_immutable_release_alone() {
    let (ws, output, requests) = rerun_with_a_tag_at_head_and_assets(
        Some(IMMUTABLE_WITH_A),
        "201 Created",
        "dist/a.txt",
        "true",
    );

    assert_success(&output);
    assert!(
        !requests
            .iter()
            .any(|request| request.starts_with("POST") || request.starts_with("PATCH")),
        "{requests:?}"
    );
    let outputs = parse_outputs(&ws.file_path("github_output"));
    assert_eq!(outputs.get("published").map(String::as_str), Some("false"));
}

#[test]
fn test_the_draft_of_another_tag_is_left_alone() {
    let (_ws, output, requests) = rerun_with_a_tag_at_head(
        Some(r#"{"id":1,"tag_name":"bar-v0.1.0","draft":true,"assets":[]}"#),
        "201 Created",
    );

    assert_success(&output);
    assert!(
        requests
            .iter()
            .any(|request| request.starts_with("POST /repos/owner/repo/releases "))
            && requests
                .iter()
                .any(|request| request.starts_with("PATCH /repos/owner/repo/releases/2 "))
            && !requests
                .iter()
                .any(|request| request.starts_with("PATCH /repos/owner/repo/releases/1 ")),
        "{requests:?}"
    );
}

#[test]
fn test_a_release_without_assets_is_published_at_once() {
    let (_ws, output, requests) =
        rerun_with_a_tag_at_head_and_assets(None, "201 Created", "dist/none-*.txt", "true");

    assert_success(&output);
    assert!(
        requests.iter().any(|request| {
            request.starts_with("POST /repos/owner/repo/releases ")
                && request.contains(r#""draft":false"#)
        }) && !requests.iter().any(|request| request.starts_with("PATCH")),
        "{requests:?}"
    );
}

#[test]
fn test_a_rerun_reuses_the_published_release_without_assets() {
    let (_ws, output, requests) = rerun_with_a_tag_at_head_and_assets(
        Some(PUBLISHED_WITH_A),
        "201 Created",
        "dist/none-*.txt",
        "true",
    );

    assert_success(&output);
    assert_eq!(
        requests,
        ["GET /repos/owner/repo/releases/tags/foo-v0.1.0"],
        "the release is found, so nothing is written"
    );
}

#[cfg(unix)]
#[test]
fn test_a_failed_publish_still_completes_the_releases_at_head() {
    let mut release = npm_release(Some("pkg-a"));
    git(
        release.ws.path(),
        &["tag", "-a", "pkg-z-v1.0.0", "-m", "Release pkg-z 1.0.0"],
    );
    let (api_url, requests) = serve_github(Some(PUBLISHED_WITH_A), "201 Created");
    add_github_release_env(&mut release.env_vars, &release.ws, api_url);

    let output = run_action(&[], &release.env_vars, release.ws.path());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "publish of pkg-a must fail");
    assert!(
        stderr.contains("Failed to execute sampo publish"),
        "{stderr}"
    );
    assert!(
        requests
            .lock()
            .unwrap()
            .contains(&"POST /upload?name=b.txt".to_string()),
        "{:?}",
        requests.lock().unwrap()
    );
    let outputs = parse_outputs(&release.ws.file_path("github_output"));
    assert_eq!(outputs.get("published").map(String::as_str), Some("true"));
}

#[cfg(unix)]
const PUBLISHED_WITH_AN_ARCHIVE: &str = r#"{"id":1,"tag_name":"foo-v0.1.0","draft":false,"assets":[{"id":10,"name":"foo-0.1.0-aarch64-apple-darwin.tar.gz","state":"uploaded","browser_download_url":"https://example.com/foo-0.1.0-aarch64-apple-darwin.tar.gz","digest":"sha256:e062264a502ada4a747585b322023572b0b8812e0a4127ac6f1f030481ee986a"}]}"#;

#[cfg(unix)]
struct Distribution {
    ws: TestWorkspace,
    tap: TempDir,
    origin: TempDir,
    env_vars: FxHashMap<String, String>,
}

#[cfg(unix)]
impl Distribution {
    fn new(command: &str, package: &str) -> Self {
        let ws = TestWorkspace::new();
        setup_publish_workspace(&ws);
        let origin = add_bare_origin(&ws);
        let tap = TempDir::new().expect("Failed to create tap dir");
        git(tap.path(), &["init", "--quiet", "--bare"]);
        write_git_config(
            &ws,
            &format!(
                "[[distribute.homebrew]]\npackage = \"{package}\"\ntap = \"file://{}\"\ndescription = \"Foo\"\nhomepage = \"https://example.com\"\nlicense = \"MIT\"\n",
                tap.path().display()
            ),
        );

        let (api_url, _) = serve_github(Some(PUBLISHED_WITH_AN_ARCHIVE), "201 Created");
        let mut env_vars = FxHashMap::default();
        for (key, value) in [
            ("GITHUB_WORKSPACE", ws.path().to_string_lossy().to_string()),
            ("INPUT_COMMAND", command.to_string()),
            ("INPUT_DRY_RUN", "false".to_string()),
            ("INPUT_CREATE_GITHUB_RELEASE", "true".to_string()),
            ("GITHUB_REPOSITORY", "owner/repo".to_string()),
            ("GITHUB_TOKEN", "token".to_string()),
            ("GITHUB_API_URL", api_url),
            // Keep the developer's git configuration (signing, credentials) out of the tap.
            ("GIT_CONFIG_GLOBAL", "/dev/null".to_string()),
            ("GIT_CONFIG_NOSYSTEM", "1".to_string()),
        ] {
            env_vars.insert(key.to_string(), value);
        }
        Self {
            ws,
            tap,
            origin,
            env_vars,
        }
    }

    fn tap_commits(&self) -> Vec<String> {
        let output = Command::new("git")
            .args(["log", "--all", "--format=%s by %an"])
            .current_dir(self.tap.path())
            .output()
            .expect("failed to read the tap");
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::to_string)
            .collect()
    }
}

#[cfg(unix)]
#[test]
fn test_distribute_command_feeds_the_tap_from_a_tag_checkout() {
    let mut distribution = Distribution::new("distribute", "foo");
    git(distribution.ws.path(), &["tag", "foo-v0.1.0"]);
    // A workflow triggered by the tag: no release branch is checked out.
    distribution
        .env_vars
        .insert("GITHUB_REF_NAME".to_string(), "foo-v0.1.0".to_string());

    let output = run_action(&[], &distribution.env_vars, distribution.ws.path());

    assert_success(&output);
    assert_eq!(
        distribution.tap_commits(),
        ["foo 0.1.0 by github-actions[bot]"]
    );
}

#[cfg(unix)]
#[test]
fn test_auto_distributes_once_the_release_is_published() {
    let mut distribution = Distribution::new("auto", "foo");
    distribution
        .env_vars
        .insert("SAMPO_RELEASE_BRANCH".to_string(), "main".to_string());

    distribution
        .env_vars
        .insert("INPUT_DRY_RUN".to_string(), "true".to_string());
    let output = run_action(&[], &distribution.env_vars, distribution.ws.path());
    assert_success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("would push Formula/foo.rb") && stdout.contains("class Foo < Formula"),
        "{stdout}"
    );
    assert!(distribution.tap_commits().is_empty());

    distribution
        .env_vars
        .insert("INPUT_DRY_RUN".to_string(), "false".to_string());
    distribution.env_vars.insert(
        "INPUT_CREATE_GITHUB_RELEASE".to_string(),
        "false".to_string(),
    );
    let output = run_action(&[], &distribution.env_vars, distribution.ws.path());
    assert_success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Skipping distribution"), "{stdout}");
    assert_eq!(list_tags(distribution.origin.path()), "foo-v0.1.0");
    assert!(distribution.tap_commits().is_empty());

    distribution.env_vars.insert(
        "INPUT_CREATE_GITHUB_RELEASE".to_string(),
        "true".to_string(),
    );
    let output = run_action(&[], &distribution.env_vars, distribution.ws.path());
    assert_success(&output);
    assert_eq!(
        distribution.tap_commits(),
        ["foo 0.1.0 by github-actions[bot]"]
    );

    let output = run_action(&[], &distribution.env_vars, distribution.ws.path());
    assert_success(&output);
    assert_eq!(distribution.tap_commits().len(), 1);
}

#[cfg(unix)]
#[test]
fn test_a_wrong_distribute_entry_fails_before_anything_is_published() {
    let mut distribution = Distribution::new("auto", "cargo/missing");
    distribution
        .env_vars
        .insert("SAMPO_RELEASE_BRANCH".to_string(), "main".to_string());

    let output = run_action(&[], &distribution.env_vars, distribution.ws.path());

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "the entry names no package");
    assert!(
        stderr.contains("distribute.homebrew entry 1: package 'cargo/missing' not found"),
        "{stderr}"
    );
    assert_eq!(list_tags(distribution.ws.path()), "");
    assert!(distribution.tap_commits().is_empty());
}

/// Regression test: dry-run mode should NOT push tags or create GitHub releases.
/// This prevents accidental side effects when validating publish commands.
#[test]
fn test_publish_dry_run_does_not_push_tags() {
    let ws = TestWorkspace::new();
    setup_publish_workspace(&ws);

    let remote_dir = add_bare_origin(&ws);

    let output_file = ws.file_path("github_output");
    let mut env_vars = FxHashMap::default();
    env_vars.insert(
        "GITHUB_WORKSPACE".to_string(),
        ws.path().to_string_lossy().to_string(),
    );
    env_vars.insert(
        "GITHUB_OUTPUT".to_string(),
        output_file.to_string_lossy().to_string(),
    );
    env_vars.insert("INPUT_COMMAND".to_string(), "publish".to_string());
    env_vars.insert("INPUT_DRY_RUN".to_string(), "true".to_string());
    env_vars.insert("SAMPO_RELEASE_BRANCH".to_string(), "main".to_string());

    let output = run_action(&[], &env_vars, ws.path());
    assert!(
        output.status.success(),
        "publish dry-run command should succeed"
    );

    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        stdout.contains("Dry-run complete."),
        "Expected dry-run to complete successfully, got stdout: {}",
        stdout
    );
    assert!(
        !stdout.contains("Pushing"),
        "Should not push tags in dry-run mode, got stdout: {}",
        stdout
    );

    let remote_tags = Command::new("git")
        .args(["tag", "--list"])
        .current_dir(remote_dir.path())
        .output()
        .expect("failed to list remote git tags");

    let tags = String::from_utf8_lossy(&remote_tags.stdout);
    assert!(
        tags.trim().is_empty(),
        "Remote should have no tags in dry-run mode, but found: {}",
        tags
    );

    let outputs = parse_outputs(&output_file);
    assert_eq!(
        outputs.get("published").map(String::as_str),
        Some("false"),
        "published should be false in dry-run mode"
    );
}

/// Regression test: dry-run mode should show informative messages about what would happen.
#[test]
fn test_publish_dry_run_shows_would_push_message() {
    let ws = TestWorkspace::new();

    // Package without existing tag triggers "Would push" message
    WorkspaceBuilder::new()
        .publish_disabled()
        .with_git()
        .build(&ws);

    let local_tags_before = Command::new("git")
        .args(["tag", "--list"])
        .current_dir(ws.path())
        .output()
        .expect("failed to list local tags");
    assert!(
        String::from_utf8_lossy(&local_tags_before.stdout)
            .trim()
            .is_empty(),
        "No tags should exist before dry-run"
    );

    let remote_dir = add_bare_origin(&ws);

    let output_file = ws.file_path("github_output");
    let mut env_vars = FxHashMap::default();
    env_vars.insert(
        "GITHUB_WORKSPACE".to_string(),
        ws.path().to_string_lossy().to_string(),
    );
    env_vars.insert(
        "GITHUB_OUTPUT".to_string(),
        output_file.to_string_lossy().to_string(),
    );
    env_vars.insert("INPUT_COMMAND".to_string(), "publish".to_string());
    env_vars.insert("INPUT_DRY_RUN".to_string(), "true".to_string());
    env_vars.insert("SAMPO_RELEASE_BRANCH".to_string(), "main".to_string());

    let output = run_action(&[], &env_vars, ws.path());
    assert!(
        output.status.success(),
        "publish dry-run command should succeed"
    );

    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        stdout.contains("Would push") && stdout.contains("new tags"),
        "Expected 'Would push X new tags' message in dry-run output, got stdout: {}",
        stdout
    );
    assert!(
        stdout.contains("foo-v0.1.0"),
        "Expected tag name 'foo-v0.1.0' in would-push output, got stdout: {}",
        stdout
    );

    let local_tags_after = Command::new("git")
        .args(["tag", "--list"])
        .current_dir(ws.path())
        .output()
        .expect("failed to list local tags");
    assert!(
        String::from_utf8_lossy(&local_tags_after.stdout)
            .trim()
            .is_empty(),
        "No tags should be created in dry-run mode"
    );

    let remote_tags = Command::new("git")
        .args(["tag", "--list"])
        .current_dir(remote_dir.path())
        .output()
        .expect("failed to list remote git tags");

    let remote_tags_str = String::from_utf8_lossy(&remote_tags.stdout);
    assert!(
        remote_tags_str.trim().is_empty(),
        "Remote should have no tags after dry-run, but found: {}",
        remote_tags_str
    );

    let outputs = parse_outputs(&output_file);
    assert_eq!(
        outputs.get("published").map(String::as_str),
        Some("false"),
        "published should be false in dry-run mode"
    );
}

#[test]
fn test_publish_dry_run_releases_only_listed_packages() {
    let ws = TestWorkspace::new();
    WorkspaceBuilder::new()
        .publish_disabled()
        .with_git()
        .build(&ws);

    let mut env_vars = FxHashMap::default();
    env_vars.insert(
        "GITHUB_WORKSPACE".to_string(),
        ws.path().to_string_lossy().to_string(),
    );
    env_vars.insert("INPUT_COMMAND".to_string(), "publish".to_string());
    env_vars.insert("INPUT_DRY_RUN".to_string(), "true".to_string());
    env_vars.insert("SAMPO_RELEASE_BRANCH".to_string(), "main".to_string());
    env_vars.insert("GITHUB_REPOSITORY".to_string(), "owner/repo".to_string());
    env_vars.insert("GITHUB_TOKEN".to_string(), "token".to_string());

    for (packages, expected_release) in [(" bar , foo ", true), ("bar", false)] {
        env_vars.insert(
            "INPUT_CREATE_GITHUB_RELEASE".to_string(),
            packages.to_string(),
        );
        let output = run_action(&[], &env_vars, ws.path());
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{packages:?}, stdout: {stdout}");
        assert!(
            stdout.contains("Would push 1 new tags"),
            "{packages:?}, stdout: {stdout}"
        );
        assert_eq!(
            stdout.contains("Would create"),
            expected_release,
            "{packages:?}, stdout: {stdout}"
        );
        if expected_release {
            assert!(
                stdout.contains(
                    "Would create 1 GitHub releases (skipped in dry-run mode)\n  - foo-v0.1.0"
                ),
                "stdout: {stdout}"
            );
        }
    }
}

#[test]
fn test_auto_mode_detects_changesets() {
    let ws = TestWorkspace::new();
    WorkspaceBuilder::new().with_changesets().build(&ws);

    let output_file = ws.file_path("github_output");
    let mut env_vars = FxHashMap::default();
    env_vars.insert(
        "GITHUB_WORKSPACE".to_string(),
        ws.path().to_string_lossy().to_string(),
    );
    env_vars.insert(
        "GITHUB_OUTPUT".to_string(),
        output_file.to_string_lossy().to_string(),
    );
    env_vars.insert("INPUT_COMMAND".to_string(), "auto".to_string());
    env_vars.insert("SAMPO_RELEASE_BRANCH".to_string(), "main".to_string());

    let output = run_action(&[], &env_vars, ws.path());

    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        stdout.contains("Detected") && stdout.contains("pending release package"),
        "Expected auto mode to announce pending releases, got stdout: {}",
        stdout
    );

    assert!(
        !output.status.success(),
        "Auto mode with changesets should fail without GitHub setup to avoid false positives"
    );
}

/// A run of the action in a job of the instance `flag` names, on a checkout pushed to `origin`.
fn forge_job(ws: &TestWorkspace, flag: &str, inputs: &[(&str, &str)]) -> ForgeJob {
    git(ws.path(), &["branch", "-M", "main"]);
    let origin = add_bare_origin(ws);
    git(ws.path(), &["push", "origin", "main"]);
    let (api_url, requests) = serve_github(None, "201 Created");

    let workspace = ws.path().to_string_lossy().to_string();
    let mut env_vars: FxHashMap<String, String> = [
        ("GITHUB_WORKSPACE", workspace.as_str()),
        ("SAMPO_RELEASE_BRANCH", "main"),
        (flag, "true"),
        ("GITHUB_ACTIONS", "true"),
        ("GITHUB_SERVER_URL", "https://git.example.com"),
        ("GITHUB_API_URL", api_url.as_str()),
        ("GITHUB_REPOSITORY", "owner/repo"),
        ("GITHUB_TOKEN", "token"),
        // Keep the developer's git configuration (signing, hooks) out of the commits.
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
    ]
    .iter()
    .chain(inputs)
    .map(|(name, value)| (name.to_string(), value.to_string()))
    .collect();
    env_vars.insert(
        "GITHUB_OUTPUT".to_string(),
        origin.path().join("output").to_string_lossy().to_string(),
    );

    let output = run_action(&[], &env_vars, ws.path());
    let requests = requests.lock().unwrap().clone();
    ForgeJob {
        origin,
        output,
        requests,
    }
}

struct ForgeJob {
    origin: TempDir,
    output: Output,
    requests: Vec<String>,
}

impl ForgeJob {
    fn branches(&self) -> String {
        let output = Command::new("git")
            .args(["branch", "--format=%(refname:short)"])
            .current_dir(self.origin.path())
            .output()
            .expect("failed to list the origin's branches");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }
}

#[test]
fn test_auto_opens_the_release_pr_on_each_forge() {
    for flag in ["GITHUB_ACTIONS", "FORGEJO_ACTIONS", "GITEA_ACTIONS"] {
        let ws = TestWorkspace::new();
        WorkspaceBuilder::new()
            .with_changesets()
            .with_git()
            .build(&ws);

        let job = forge_job(&ws, flag, &[("INPUT_COMMAND", "auto")]);

        assert_success(&job.output);
        let stdout = String::from_utf8_lossy(&job.output.stdout);
        assert!(
            stdout.contains("PR created successfully: https://example.com/pulls/1"),
            "{flag}: {stdout}"
        );
        assert_eq!(job.branches(), "main\nrelease/main");
        let [.., look, open] = &job.requests[..] else {
            panic!("{flag}: {:?}", job.requests);
        };
        assert!(look.starts_with("GET /repos/owner/repo/pulls?"), "{look}");
        assert!(open.starts_with("POST /repos/owner/repo/pulls {"), "{open}");
        let outputs = parse_outputs(&job.origin.path().join("output"));
        assert_eq!(outputs.get("released").map(String::as_str), Some("true"));
    }
}

#[test]
fn test_auto_writes_to_the_jobs_repository_and_links_to_the_configured_one() {
    for (section, warnings) in [
        ("[github]\nrepository = \"upstream/repo\"\n", 1),
        (
            "[forge]\nkind = \"github\"\nrepository = \"upstream/repo\"\n",
            0,
        ),
    ] {
        let ws = TestWorkspace::new();
        // Before the workspace is built, so the initial commit holds it.
        ws.write_file(".sampo/config.toml", section);
        WorkspaceBuilder::new()
            .with_changesets()
            .with_git()
            .build(&ws);

        let inputs = [
            ("INPUT_COMMAND", "auto"),
            ("GITHUB_SERVER_URL", "https://github.com"),
        ];
        let job = forge_job(&ws, "GITHUB_ACTIONS", &inputs);

        assert_success(&job.output);
        let (reads, writes): (Vec<_>, Vec<_>) = job
            .requests
            .iter()
            .partition(|request| request.starts_with("GET "));
        let [pull_request] = &writes[..] else {
            panic!("{writes:?}");
        };
        assert!(
            pull_request.starts_with("POST /repos/owner/repo/pulls {"),
            "{pull_request}"
        );
        // Authors are looked up where the links go, on the stand-in too.
        assert!(
            reads
                .iter()
                .any(|request| request.starts_with("GET /repos/upstream/repo/commits/")),
            "{reads:?}"
        );

        let changelog = Command::new("git")
            .args(["show", "release/main:crates/foo/CHANGELOG.md"])
            .current_dir(job.origin.path())
            .output()
            .expect("failed to read the released changelog");
        let changelog = String::from_utf8_lossy(&changelog.stdout);
        let link = "](https://github.com/upstream/repo/commit/";
        assert!(changelog.contains(link), "{changelog}");
        assert!(pull_request.contains(link), "{pull_request}");

        let stderr = String::from_utf8_lossy(&job.output.stderr);
        assert_eq!(
            stderr.matches("is deprecated").count(),
            warnings,
            "{stderr}"
        );
        let stdout = String::from_utf8_lossy(&job.output.stdout);
        let outputs = fs::read_to_string(job.origin.path().join("output")).unwrap();
        for text in [&*stdout, &*outputs, &**pull_request, &*changelog] {
            assert!(!text.contains("deprecated"), "{text}");
        }
    }
}

#[test]
fn test_publish_completes_a_release_off_github_and_says_what_it_ignores() {
    for (flag, forge) in [("FORGEJO_ACTIONS", "Forgejo"), ("GITEA_ACTIONS", "Gitea")] {
        let ws = TestWorkspace::new();
        setup_publish_workspace(&ws);
        ws.write_file("dist/a.txt", "a");

        let job = forge_job(
            &ws,
            flag,
            &[
                ("INPUT_COMMAND", "publish"),
                ("INPUT_CREATE_GITHUB_RELEASE", "true"),
                ("INPUT_RELEASE_ASSETS", "dist/a.txt"),
                ("INPUT_OPEN_DISCUSSION", "true"),
            ],
        );

        assert_success(&job.output);
        let stderr = String::from_utf8_lossy(&job.output.stderr);
        assert!(
            stderr.contains("Warning: open-discussion") && stderr.contains(forge),
            "{stderr}"
        );
        let stdout = String::from_utf8_lossy(&job.output.stdout);
        assert!(
            stdout.contains(&format!(
                "Published {forge} release for foo-v0.1.0: https://git.example.com/owner/repo/releases/tag/foo-v0.1.0"
            )),
            "{stdout}"
        );
        assert!(
            job.requests
                .contains(&"POST /repos/owner/repo/releases/2/assets?name=a.txt a".to_string()),
            "{:?}",
            job.requests
        );
        let outputs = parse_outputs(&job.origin.path().join("output"));
        assert_eq!(outputs.get("published").map(String::as_str), Some("true"));
    }
}

#[test]
fn test_commit_via_api_stops_off_github_before_anything_is_written() {
    for flag in ["FORGEJO_ACTIONS", "GITEA_ACTIONS"] {
        let ws = TestWorkspace::new();
        WorkspaceBuilder::new()
            .with_changesets()
            .with_git()
            .build(&ws);

        let inputs = [
            ("INPUT_COMMAND", "auto"),
            ("INPUT_COMMIT_VIA_API", "true"),
            // `origin` reads as a repository on github.com, which must not pass for the job's
            // forge. Git refuses to reach it.
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "url.git@github.com:upstream/.insteadOf"),
            ("GIT_CONFIG_VALUE_0", "/"),
            ("GIT_ALLOW_PROTOCOL", "file"),
        ];
        let job = forge_job(&ws, flag, &inputs);

        assert!(!job.output.status.success());
        let stderr = String::from_utf8_lossy(&job.output.stderr);
        assert!(
            stderr.contains("commit-via-api only works on GitHub"),
            "{stderr}"
        );
        assert!(job.requests.is_empty(), "{:?}", job.requests);
        assert_eq!(job.branches(), "main");
        assert!(ws.exists(".sampo/changesets/add-feature.md"));
    }
}

/// Runs `auto` against a bare origin and a GitHub API that records its requests.
fn run_auto(ws: &TestWorkspace, dry_run: bool) -> (Output, String, Vec<String>) {
    git(ws.path(), &["branch", "-M", "main"]);
    let remote = add_bare_origin(ws);
    git(ws.path(), &["push", "origin", "main"]);
    let (api_url, requests) = serve_github(None, "201 Created");

    let output_file = ws.file_path("github_output");
    let mut env_vars = FxHashMap::default();
    env_vars.insert(
        "GITHUB_WORKSPACE".to_string(),
        ws.path().to_string_lossy().to_string(),
    );
    env_vars.insert(
        "GITHUB_OUTPUT".to_string(),
        output_file.to_string_lossy().to_string(),
    );
    env_vars.insert("INPUT_COMMAND".to_string(), "auto".to_string());
    env_vars.insert("INPUT_DRY_RUN".to_string(), dry_run.to_string());
    env_vars.insert("SAMPO_RELEASE_BRANCH".to_string(), "main".to_string());
    env_vars.insert("GITHUB_REPOSITORY".to_string(), "owner/repo".to_string());
    env_vars.insert("GITHUB_TOKEN".to_string(), "token".to_string());
    env_vars.insert("GITHUB_API_URL".to_string(), api_url);

    let output = run_action(&[], &env_vars, ws.path());
    assert_success(&output);
    let outputs = parse_outputs(&output_file);
    assert_eq!(outputs["released"], (!dry_run).to_string());

    let branches = Command::new("git")
        .args(["branch", "--format=%(refname:short)"])
        .current_dir(remote.path())
        .output()
        .expect("failed to list the origin's branches");
    let branches = String::from_utf8_lossy(&branches.stdout).trim().to_string();
    let requests = requests.lock().unwrap().clone();
    (output, branches, requests)
}

#[test]
fn test_auto_dry_run_prepares_no_release_pr() {
    let ws = TestWorkspace::new();
    WorkspaceBuilder::new()
        .with_changesets()
        .with_git()
        .build(&ws);

    let (output, branches, requests) = run_auto(&ws, true);

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("foo"), "the plan is shown, got: {stdout}");
    assert_eq!(branches, "main", "a dry run must push no branch");
    // The plan credits the author of each changeset, whom it asks GitHub for.
    assert!(
        requests
            .iter()
            .all(|request| request.starts_with("GET /repos/owner/repo/")),
        "a dry run must change nothing on GitHub, got: {requests:?}"
    );
    assert!(ws.exists(".sampo/changesets/add-feature.md"));
    assert!(ws.read_file("crates/foo/Cargo.toml").contains("0.1.0"));
}

#[test]
fn test_a_deprecated_setting_warns_once_on_stderr() {
    let ws = TestWorkspace::new();
    // Before the workspace is built, so the initial commit holds it.
    ws.write_file(
        ".sampo/config.toml",
        "[github]\nrepository = \"owner/repo\"\n",
    );
    WorkspaceBuilder::new()
        .with_changesets()
        .with_git()
        .build(&ws);

    let (output, _, requests) = run_auto(&ws, false);

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr
            .matches("Warning: [github] repository in .sampo/config.toml is deprecated")
            .count(),
        1,
        "{stderr}"
    );
    assert!(!stdout.contains("deprecated"), "{stdout}");
    assert!(!ws.read_file("github_output").contains("deprecated"));
    let pull_request = requests
        .iter()
        .find(|request| request.starts_with("POST /repos/owner/repo/pulls"))
        .expect("the release PR is opened");
    assert!(!pull_request.contains("deprecated"), "{pull_request}");
}

#[test]
fn test_auto_dry_run_prepares_no_stabilize_pr() {
    let ws = TestWorkspace::new();
    // Before the workspace is built, so the initial commit holds it.
    ws.write_file(
        ".sampo/prerelease/add-feature.md",
        "---\nfoo: minor\n---\n\n- add feature\n",
    );
    WorkspaceBuilder::new()
        .crate_version("0.2.0-alpha.1")
        .with_git()
        .build(&ws);

    let (_, branches, requests) = run_auto(&ws, true);

    assert_eq!(branches, "main", "a dry run must push no branch");
    assert!(requests.is_empty(), "a dry run must not call GitHub");
    assert!(ws.exists(".sampo/prerelease/add-feature.md"));
}

#[test]
fn test_action_rejects_non_release_branch() {
    let ws = TestWorkspace::new();
    WorkspaceBuilder::new().with_git().build(&ws);
    write_git_config(&ws, "[git]\nrelease_branches = [\"main\"]\n");

    let output_file = ws.file_path("github_output");
    let mut env_vars = FxHashMap::default();
    env_vars.insert(
        "GITHUB_WORKSPACE".to_string(),
        ws.path().to_string_lossy().to_string(),
    );
    env_vars.insert(
        "GITHUB_OUTPUT".to_string(),
        output_file.to_string_lossy().to_string(),
    );
    env_vars.insert("INPUT_COMMAND".to_string(), "release".to_string());
    env_vars.insert("SAMPO_RELEASE_BRANCH".to_string(), "feature".to_string());

    let output = run_action(&[], &env_vars, ws.path());
    assert!(
        !output.status.success(),
        "action should fail on disallowed branch"
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("not listed in git.release_branches")
            || stderr.contains("not configured for releases"),
        "expected branch guard error, got stderr: {}",
        stderr
    );
}

#[test]
fn test_action_accepts_configured_release_branch() {
    let ws = TestWorkspace::new();
    setup_release_workspace(&ws);
    write_git_config(&ws, "[git]\nrelease_branches = [\"main\", \"3.x\"]\n");

    let output_file = ws.file_path("github_output");
    let mut env_vars = FxHashMap::default();
    env_vars.insert(
        "GITHUB_WORKSPACE".to_string(),
        ws.path().to_string_lossy().to_string(),
    );
    env_vars.insert(
        "GITHUB_OUTPUT".to_string(),
        output_file.to_string_lossy().to_string(),
    );
    env_vars.insert("INPUT_COMMAND".to_string(), "release".to_string());
    env_vars.insert("SAMPO_RELEASE_BRANCH".to_string(), "3.x".to_string());

    let output = run_action(&[], &env_vars, ws.path());
    assert!(
        output.status.success(),
        "action should allow configured branch"
    );

    let outputs = parse_outputs(&output_file);
    assert_eq!(outputs.get("released").map(String::as_str), Some("true"));
    assert_eq!(outputs.get("published").map(String::as_str), Some("false"));

    let manifest = ws.read_file("crates/foo/Cargo.toml");
    assert!(
        manifest.contains("version = \"0.2.0\"") || manifest.contains("version=\"0.2.0\""),
        "release should bump version, manifest was:\n{}",
        manifest
    );
    assert!(
        !ws.exists(".sampo/changesets/add-feature.md"),
        "release should consume the pending changeset"
    );
}

#[test]
fn test_action_accepts_configured_pre_release_branch() {
    let ws = TestWorkspace::new();
    setup_release_workspace(&ws);
    write_git_config(&ws, "[git]\nrelease_branches = [\"main\", \"next\"]\n");

    let output_file = ws.file_path("github_output");
    let mut env_vars = FxHashMap::default();
    env_vars.insert(
        "GITHUB_WORKSPACE".to_string(),
        ws.path().to_string_lossy().to_string(),
    );
    env_vars.insert(
        "GITHUB_OUTPUT".to_string(),
        output_file.to_string_lossy().to_string(),
    );
    env_vars.insert("INPUT_COMMAND".to_string(), "release".to_string());
    env_vars.insert("SAMPO_RELEASE_BRANCH".to_string(), "next".to_string());

    let output = run_action(&[], &env_vars, ws.path());
    assert!(
        output.status.success(),
        "action should allow pre-release branch"
    );

    let outputs = parse_outputs(&output_file);
    assert_eq!(outputs.get("released").map(String::as_str), Some("true"));
    assert_eq!(outputs.get("published").map(String::as_str), Some("false"));
}

#[test]
fn test_auto_mode_without_changesets_attempts_publish() {
    let ws = TestWorkspace::new();
    WorkspaceBuilder::new().with_git().build(&ws);

    let output_file = ws.file_path("github_output");
    let mut env_vars = FxHashMap::default();
    env_vars.insert(
        "GITHUB_WORKSPACE".to_string(),
        ws.path().to_string_lossy().to_string(),
    );
    env_vars.insert(
        "GITHUB_OUTPUT".to_string(),
        output_file.to_string_lossy().to_string(),
    );
    env_vars.insert("INPUT_COMMAND".to_string(), "auto".to_string());
    env_vars.insert("INPUT_DRY_RUN".to_string(), "true".to_string());
    env_vars.insert("SAMPO_RELEASE_BRANCH".to_string(), "main".to_string());

    let output = run_action(&[], &env_vars, ws.path());

    let stdout = String::from_utf8_lossy(&output.stdout);

    // Should succeed in dry-run mode and show expected behavior
    assert!(
        output.status.success(),
        "Auto mode should succeed in dry-run without changesets"
    );

    /*
    Should follow the "no changesets -> try publish" logic path
    */
    assert!(
        stdout.contains("Publish plan:"),
        "Expected auto mode to attempt publish path, got stdout: {}",
        stdout
    );

    let outputs = parse_outputs(&output_file);
    assert_eq!(outputs.get("released").map(String::as_str), Some("false"));
    assert_eq!(outputs.get("published").map(String::as_str), Some("false"));
}
