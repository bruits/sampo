//! Its own test binary: it sets the GitHub and git environment process-wide.
#![cfg(unix)]

use sampo_core::{check_distribute_config, run_distribute};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::{Mutex, MutexGuard};
use tempfile::TempDir;

const SHA: &str = "e062264a502ada4a747585b322023572b0b8812e0a4127ac6f1f030481ee986a";

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn release(tag: &str, version: &str) -> (String, String) {
    let assets: Vec<String> = [
        format!("tool-{version}-aarch64-apple-darwin.tar.gz"),
        format!("tool-{version}-x86_64-unknown-linux-gnu.tar.gz"),
        format!("tool-{version}-x86_64-pc-windows-msvc.tar.gz"),
        "checksums.txt".to_string(),
    ]
    .iter()
    .map(|name| {
        format!(
            r#"{{"name":"{name}","browser_download_url":"https://github.com/owner/repo/releases/download/{tag}/{name}","digest":"sha256:{SHA}"}}"#
        )
    })
    .collect();
    (
        format!("/repos/owner/repo/releases/tags/{tag}"),
        format!(r#"{{"tag_name":"{tag}","assets":[{}]}}"#, assets.join(",")),
    )
}

fn serve_github(mut routes: Vec<(String, String)>) -> String {
    routes.push((
        "/repos/owner/repo".to_string(),
        r#"{"html_url":"https://github.com/owner/repo","description":"A tool that ships binaries.","homepage":"","license":{"spdx_id":"MIT"}}"#.to_string(),
    ));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(&stream);
            let mut request_line = String::new();
            let _ = reader.read_line(&mut request_line);
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                    break;
                }
            }
            let path = request_line.split_whitespace().nth(1).unwrap_or_default();
            let (status, body) = match routes.iter().find(|(route, _)| route == path) {
                Some((_, body)) => ("200 OK", body.as_str()),
                None => ("404 Not Found", "{}"),
            };
            let _ = (&stream).write_all(
                format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
        }
    });
    base
}

struct Fixture {
    workspace: TempDir,
    tap: TempDir,
    // Held for the whole test: the environment is process-wide.
    _environment: MutexGuard<'static, ()>,
}

impl Fixture {
    fn new(routes: Vec<(String, String)>) -> Self {
        static LOCK: Mutex<()> = Mutex::new(());
        let environment = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        unsafe {
            std::env::set_var("GITHUB_API_URL", serve_github(routes));
            std::env::set_var("GITHUB_REPOSITORY", "owner/repo");
            // Keep the developer's git configuration (signing, credentials) out of the tap.
            std::env::set_var("GIT_CONFIG_GLOBAL", "/dev/null");
            std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        }

        let tap = TempDir::new().unwrap();
        git(tap.path(), &["init", "--quiet", "--bare"]);

        let workspace = TempDir::new().unwrap();
        let root = workspace.path();
        fs::create_dir_all(root.join(".sampo")).unwrap();
        fs::create_dir_all(root.join("packages/tool")).unwrap();
        fs::write(
            root.join("package.json"),
            r#"{"name":"root","private":true,"workspaces":["packages/*"]}"#,
        )
        .unwrap();
        let fixture = Self {
            workspace,
            tap,
            _environment: environment,
        };
        fixture.configure("package = \"npm/tool\"");
        git(fixture.root(), &["init", "--quiet"]);
        git(fixture.root(), &["config", "user.name", "Releaser"]);
        git(
            fixture.root(),
            &["config", "user.email", "releaser@example.com"],
        );
        fixture.commit_version("1.0.0");
        fixture
    }

    fn root(&self) -> &Path {
        self.workspace.path()
    }

    fn tap_url(&self) -> String {
        format!("file://{}", self.tap.path().display())
    }

    fn configure(&self, keys: &str) {
        fs::write(
            self.root().join(".sampo/config.toml"),
            format!(
                "[[distribute.homebrew]]\ntap = \"{}\"\n{keys}\n",
                self.tap_url()
            ),
        )
        .unwrap();
    }

    fn commit_version(&self, version: &str) {
        fs::write(
            self.root().join("packages/tool/package.json"),
            format!(r#"{{"name":"tool","version":"{version}"}}"#),
        )
        .unwrap();
        git(self.root(), &["add", "-A"]);
        git(self.root(), &["commit", "--quiet", "-m", version]);
    }

    fn tag(&self, tag: &str) {
        git(self.root(), &["tag", tag]);
    }

    fn tap_commits(&self) -> Vec<String> {
        git(self.tap.path(), &["log", "--all", "--format=%s"])
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn formula(&self) -> String {
        git(self.tap.path(), &["show", "HEAD:Formula/tool.rb"])
    }
}

#[test]
fn pushes_the_formula_of_the_release_at_head_then_only_what_changes() {
    let fixture = Fixture::new(vec![
        release("tool-v1.0.0", "1.0.0"),
        release("tool-v1.1.0", "1.1.0"),
    ]);
    fixture.tag("tool-v1.0.0");

    let output = run_distribute(fixture.root(), false, &[]).unwrap();

    assert_eq!(output.tags, ["tool-v1.0.0"]);
    assert_eq!(fixture.tap_commits(), ["tool 1.0.0"]);
    assert_eq!(
        git(fixture.tap.path(), &["log", "-1", "--format=%an <%ae>"]),
        "Releaser <releaser@example.com>"
    );
    assert_eq!(
        fixture.formula(),
        format!(
            r#"class Tool < Formula
  desc "Tool that ships binaries"
  homepage "https://github.com/owner/repo"
  version "1.0.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/owner/repo/releases/download/tool-v1.0.0/tool-1.0.0-aarch64-apple-darwin.tar.gz"
      sha256 "{SHA}"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/owner/repo/releases/download/tool-v1.0.0/tool-1.0.0-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "{SHA}"
    end
  end

  def install
    bin.install "tool"
  end

  test do
    assert_predicate bin/"tool", :executable?
  end
end"#
        )
    );

    let output = run_distribute(fixture.root(), false, &[]).unwrap();
    assert!(output.tags.is_empty());
    assert_eq!(fixture.tap_commits(), ["tool 1.0.0"]);

    fixture.commit_version("1.1.0");
    fixture.tag("tool-v1.1.0");
    run_distribute(fixture.root(), false, &[]).unwrap();
    assert_eq!(fixture.tap_commits(), ["tool 1.1.0", "tool 1.0.0"]);
    assert_eq!(
        git(fixture.tap.path(), &["rev-list", "--count", "HEAD"]),
        "2"
    );
    assert!(fixture.formula().contains("version \"1.1.0\""));

    let output = run_distribute(fixture.root(), false, &["tool-v1.0.0".to_string()]).unwrap();
    assert!(output.tags.is_empty());
    assert_eq!(fixture.tap_commits(), ["tool 1.1.0", "tool 1.0.0"]);
}

#[test]
fn distributes_a_named_tag_from_a_later_commit_with_the_configuration_of_that_commit() {
    let fixture = Fixture::new(vec![release("tool-v1.0.0", "1.0.0")]);
    fixture.tag("tool-v1.0.0");
    fixture.configure("package = \"npm/tool\"\nname = \"tool-cli\"\nbinaries = [\"tool\", \"toolctl\"]\ndescription = \"Ships binaries\"\nhomepage = \"https://tool.example\"\nlicense = \"Apache-2.0\"");
    git(fixture.root(), &["commit", "--quiet", "-am", "fix the tap"]);

    let output = run_distribute(fixture.root(), false, &[]).unwrap();
    assert!(output.tags.is_empty());
    assert!(fixture.tap_commits().is_empty());

    run_distribute(fixture.root(), false, &["tool-v1.0.0".to_string()]).unwrap();

    assert_eq!(fixture.tap_commits(), ["tool-cli 1.0.0"]);
    let formula = git(fixture.tap.path(), &["show", "HEAD:Formula/tool-cli.rb"]);
    assert!(
        formula.starts_with(
            "class ToolCli < Formula\n  desc \"Ships binaries\"\n  homepage \"https://tool.example\"\n  version \"1.0.0\"\n  license \"Apache-2.0\"\n"
        ) && formula.contains("    bin.install \"tool\", \"toolctl\"\n"),
        "{formula}"
    );
}

#[test]
fn the_git_configuration_of_the_workspace_does_not_reach_the_tap() {
    let fixture = Fixture::new(vec![release("tool-v1.0.0", "1.0.0")]);
    fixture.tag("tool-v1.0.0");
    // Stands for the credentials `actions/checkout` leaves in the workspace: applied to the
    // tap's commands, this rewrite would send them nowhere.
    git(
        fixture.root(),
        &[
            "config",
            "url.file:///nowhere/.insteadOf",
            &format!("file://{}", fixture.tap.path().parent().unwrap().display()),
        ],
    );

    run_distribute(fixture.root(), false, &[]).unwrap();

    assert_eq!(fixture.tap_commits(), ["tool 1.0.0"]);
}

#[test]
fn a_dry_run_and_a_prerelease_push_nothing() {
    let fixture = Fixture::new(vec![release("tool-v1.0.0", "1.0.0")]);
    fixture.tag("tool-v1.0.0");
    fixture.tag("tool-v1.0.0-alpha.1");
    fixture.tag("tool-v2.0.0");

    let mut output = run_distribute(fixture.root(), true, &[]).unwrap();
    output.tags.sort();
    assert_eq!(output.tags, ["tool-v1.0.0", "tool-v2.0.0"]);
    assert!(output.dry_run);
    assert!(fixture.tap_commits().is_empty());

    let output =
        run_distribute(fixture.root(), false, &["tool-v1.0.0-alpha.1".to_string()]).unwrap();
    assert!(output.tags.is_empty());
    assert!(fixture.tap_commits().is_empty());
}

#[test]
fn reports_every_failure_after_trying_every_release() {
    let no_archive = (
        "/repos/owner/repo/releases/tags/tool-v3.0.0".to_string(),
        r#"{"assets":[{"name":"tool.deb","browser_download_url":"https://example.com/tool.deb","digest":"sha256:00"}]}"#.to_string(),
    );
    let fixture = Fixture::new(vec![release("tool-v1.0.0", "1.0.0"), no_archive]);
    let tags = ["tool-v2.0.0", "tool-v3.0.0", "tool-v1.0.0"].map(str::to_string);

    let error = run_distribute(fixture.root(), false, &tags)
        .unwrap_err()
        .to_string();

    assert!(
        error.contains("tool-v2.0.0 to Homebrew tap")
            && error.contains("no published GitHub release")
            && error.contains("tool-v3.0.0 to Homebrew tap")
            && error.contains("holds no macOS or Linux archive")
            && !error.contains("tool-v1.0.0 to"),
        "{error}"
    );
    assert_eq!(fixture.tap_commits(), ["tool 1.0.0"]);
}

#[test]
fn checks_the_entries_against_the_workspace() {
    let fixture = Fixture::new(Vec::new());
    check_distribute_config(fixture.root()).unwrap();

    let error_for = |keys: &str| {
        fixture.configure(keys);
        check_distribute_config(fixture.root())
            .unwrap_err()
            .to_string()
    };
    let error = error_for("package = \"npm/missing\"");
    assert!(
        error.contains("distribute.homebrew entry 1: package 'npm/missing' not found"),
        "{error}"
    );
    let error = error_for("package = \"npm/tool\"\nname = \"Tool\"");
    assert!(
        error.contains("'Tool' is not a valid formula name"),
        "{error}"
    );
    let error = error_for("package = \"npm/tool\"\nbinaries = [\"bin/tool\"]");
    assert!(
        error.contains("'bin/tool' is not a valid binary name"),
        "{error}"
    );

    fs::create_dir_all(fixture.root().join("packages/other")).unwrap();
    fs::write(
        fixture.root().join("packages/other/package.json"),
        r#"{"name":"other","version":"1.0.0"}"#,
    )
    .unwrap();
    let error = error_for("");
    assert!(
        error.contains("package is required in a workspace of several packages"),
        "{error}"
    );
}
