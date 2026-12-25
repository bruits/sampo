//! Its own test binary: it sets the environment of the forge and of git process-wide.
#![cfg(unix)]

use sampo_core::{check_distribute_config, run_distribute};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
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
    .enumerate()
    .map(|(id, name)| {
        format!(
            r#"{{"id":{id},"name":"{name}","browser_download_url":"https://github.com/owner/repo/releases/download/{tag}/{name}","digest":"sha256:{SHA}"}}"#
        )
    })
    .collect();
    (
        format!("/repos/owner/repo/releases/tags/{tag}"),
        format!(r#"{{"tag_name":"{tag}","assets":[{}]}}"#, assets.join(",")),
    )
}

/// A release whose assets the stand-in API serves too, each with the digest of its contents
/// unless `digest` gives another.
fn served_release(tag: &str, names: &[&str], digest: Option<&str>) -> Vec<(String, String)> {
    let mut routes = Vec::new();
    let mut assets = Vec::new();
    for (index, name) in names.iter().enumerate() {
        let id = index + 1;
        let contents = format!("contents of {name}");
        let sha256 = sha256(&contents);
        assets.push(format!(
            r#"{{"id":{id},"name":"{name}","browser_download_url":"https://github.com/owner/repo/releases/download/{tag}/{name}","digest":"sha256:{}"}}"#,
            digest.unwrap_or(&sha256)
        ));
        routes.push((format!("/repos/owner/repo/releases/assets/{id}"), contents));
    }
    routes.push((
        format!("/repos/owner/repo/releases/tags/{tag}"),
        format!(r#"{{"tag_name":"{tag}","assets":[{}]}}"#, assets.join(",")),
    ));
    routes
}

fn serve_github(mut routes: Vec<(String, String)>) -> String {
    routes.push((
        "/repos/owner/repo".to_string(),
        r#"{"html_url":"https://github.com/owner/repo","description":"A tool that ships binaries.","homepage":"","license":{"spdx_id":"MIT"}}"#.to_string(),
    ));
    serve(routes).0
}

/// Serves `routes` on a local port, whose address stands for `{base}` in a body, and records
/// the paths asked for.
fn serve(mut routes: Vec<(String, String)>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    for (_, body) in &mut routes {
        *body = body.replace("{base}", &base);
    }
    let paths = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&paths);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(&stream);
            let mut request_line = String::new();
            let _ = reader.read_line(&mut request_line);
            let mut wants_bytes = false;
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                    break;
                }
                let header = header.to_ascii_lowercase();
                wants_bytes |= header.starts_with("accept:") && header.contains("octet-stream");
            }
            let path = request_line.split_whitespace().nth(1).unwrap_or_default();
            recorded.lock().unwrap().push(path.to_string());
            let (status, body) = match routes.iter().find(|(route, _)| route == path) {
                // As GitHub does, an asset answers with its description unless its bytes are
                // asked for.
                Some(_) if path.contains("/releases/assets/") && !wants_bytes => ("200 OK", "{}"),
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
    (base, paths)
}

/// Stands for the remote end: it records the key it is given, then runs the git command
/// here. The key path is quoted for the shell, as it may hold spaces.
const FAKE_SSH: &str = r#"#!/bin/sh
log="$(dirname "$0")/ssh.log"
while [ $# -gt 2 ]; do
  if [ "$1" = "-i" ]; then
    printf 'key %s\n' "$2" >> "$log"
    printf 'mode %s\n' "$(ls -l "$2" | cut -c1-10)" >> "$log"
    cat "$2" >> "$log"
  fi
  printf 'argument %s\n' "$1" >> "$log"
  shift
done
printf 'host %s\n' "$1" >> "$log"
eval "$2"
"#;

/// Records where each file would go, and what it holds.
const FAKE_AWS: &str = r#"#!/bin/sh
log="$(dirname "$0")/aws.log"
printf 'arguments %s\n' "$*" | sed 's| /[^ ]*/| |' >> "$log"
for argument; do
  file="$destination"
  destination="$argument"
done
printf '%s: %s\n' "$destination" "$(cat "$file")" >> "$log"
"#;

struct Fixture {
    workspace: TempDir,
    tap: TempDir,
    aur: TempDir,
    tools: TempDir,
    // Held for the whole test: the environment is process-wide.
    _environment: MutexGuard<'static, ()>,
}

impl Fixture {
    fn new(routes: Vec<(String, String)>) -> Self {
        static LOCK: Mutex<()> = Mutex::new(());
        let environment = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        static PATH: OnceLock<String> = OnceLock::new();
        let path = PATH.get_or_init(|| std::env::var("PATH").unwrap());
        let tools = TempDir::new().unwrap();
        for (tool, script) in [("ssh", FAKE_SSH), ("aws", FAKE_AWS)] {
            let file = tools.path().join(tool);
            fs::write(&file, script).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        }
        unsafe {
            // The CI these tests run on, and the developer's tokens, say nothing here.
            for name in [
                "GITHUB_ACTIONS",
                "FORGEJO_ACTIONS",
                "GITEA_ACTIONS",
                "GITLAB_CI",
                "GITHUB_SERVER_URL",
                "GITHUB_TOKEN",
                "GH_TOKEN",
                "GITLAB_TOKEN",
                "FORGEJO_TOKEN",
                "GITEA_TOKEN",
            ] {
                std::env::remove_var(name);
            }
            std::env::set_var("GITHUB_API_URL", serve_github(routes));
            std::env::set_var("GITHUB_REPOSITORY", "owner/repo");
            // Keep the developer's git configuration (signing, credentials) out of the tap.
            std::env::set_var("GIT_CONFIG_GLOBAL", "/dev/null");
            std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
            // No test may reach the real ssh or aws, nor a real key.
            std::env::set_var("PATH", format!("{}:{path}", tools.path().display()));
            std::env::remove_var("AUR_SSH_PRIVATE_KEY");
        }

        let tap = TempDir::new().unwrap();
        git(tap.path(), &["init", "--quiet", "--bare"]);
        let aur = TempDir::new().unwrap();
        git(
            aur.path(),
            &["init", "--quiet", "--bare", "--initial-branch=master"],
        );
        // Without this, an empty repository tells its clones how to name their first branch.
        git(aur.path(), &["config", "lsrefs.unborn", "ignore"]);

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
            aur,
            tools,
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
        self.write_config(&format!(
            "[[distribute.homebrew]]\ntap = \"{}\"\n{keys}\n",
            self.tap_url()
        ));
    }

    fn write_config(&self, text: &str) {
        fs::write(self.root().join(".sampo/config.toml"), text).unwrap();
    }

    fn recorded(&self, tool: &str) -> String {
        fs::read_to_string(self.tools.path().join(format!("{tool}.log"))).unwrap_or_default()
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
        r#"{"assets":[{"id":1,"name":"tool.deb","browser_download_url":"https://example.com/tool.deb","digest":"sha256:00"}]}"#.to_string(),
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

fn sha256(contents: &str) -> String {
    Sha256::digest(contents)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The `[forge]` section of a repository on the stand-in at `base`.
fn forge_section(kind: &str, base: &str, repository: &str) -> String {
    format!("[forge]\nkind = \"{kind}\"\nurl = \"{base}\"\nrepository = \"{repository}\"\n")
}

#[test]
fn hashes_once_the_assets_a_forgejo_or_gitea_release_gives_no_digest_of() {
    let linux = "tool-1.0.0-x86_64-unknown-linux-gnu.tar.gz";
    let mac = "tool-1.0.0-aarch64-apple-darwin.tar.gz";
    for (kind, license) in [("forgejo", ""), ("gitea", r#","licenses":["MIT"]"#)] {
        let asset = |name: &str| {
            format!(
                r#"{{"id":1,"name":"{name}","browser_download_url":"{{base}}/owner/repo/releases/download/tool-v1.0.0/{name}"}}"#
            )
        };
        let file = |name: &str| {
            (
                format!("/owner/repo/releases/download/tool-v1.0.0/{name}"),
                format!("contents of {name}"),
            )
        };
        let (base, paths) = serve(vec![
            (
                "/api/v1/repos/owner/repo/releases/tags/tool-v1.0.0".into(),
                format!(
                    r#"{{"draft":false,"assets":[{},{}]}}"#,
                    asset(linux),
                    asset(mac)
                ),
            ),
            (
                "/api/v1/repos/owner/repo".into(),
                format!(
                    r#"{{"html_url":"{{base}}/owner/repo","description":"A tool","website":""{license}}}"#
                ),
            ),
            file(linux),
            file(mac),
        ]);
        let fixture = Fixture::new(Vec::new());
        fixture.tag("tool-v1.0.0");
        fixture.write_config(&format!(
            "{}[[distribute.homebrew]]\ntap = \"{}\"\n[[distribute.aur]]\nrepository = \"file://{}\"\n[[distribute.s3]]\nbucket = \"releases\"\n",
            forge_section(kind, &base, "owner/repo"),
            fixture.tap_url(),
            fixture.aur.path().display()
        ));

        let output = run_distribute(fixture.root(), true, &[]).unwrap();
        assert_eq!(output.tags, ["tool-v1.0.0"], "{kind}");
        assert!(fixture.tap_commits().is_empty());
        paths.lock().unwrap().clear();

        run_distribute(fixture.root(), false, &[]).unwrap();

        let formula = fixture.formula();
        for name in [linux, mac] {
            let url = format!("{base}/owner/repo/releases/download/tool-v1.0.0/{name}");
            let digest = sha256(&format!("contents of {name}"));
            assert!(
                formula.contains(&format!("url \"{url}\"\n      sha256 \"{digest}\"")),
                "{formula}"
            );
        }
        assert!(formula.contains(&format!("homepage \"{base}/owner/repo\"")));
        assert_eq!(formula.contains("license \"MIT\""), kind == "gitea");
        let pkgbuild = git(fixture.aur.path(), &["show", "master:PKGBUILD"]);
        assert!(
            pkgbuild.contains(&sha256(&format!("contents of {linux}"))),
            "{pkgbuild}"
        );
        assert!(fixture.recorded("aws").contains(&format!(
            "s3://releases/tool-v1.0.0/{linux}: contents of {linux}"
        )));

        let mut paths = paths.lock().unwrap().clone();
        paths.sort();
        assert_eq!(
            paths,
            [
                "/api/v1/repos/owner/repo".to_string(),
                "/api/v1/repos/owner/repo/releases/tags/tool-v1.0.0".to_string(),
                format!("/owner/repo/releases/download/tool-v1.0.0/{mac}"),
                format!("/owner/repo/releases/download/tool-v1.0.0/{linux}"),
            ]
        );
    }
}

#[test]
fn takes_the_digests_of_a_gitlab_release_from_its_package_files() {
    let name = "tool-1.0.0-x86_64-unknown-linux-gnu.tar.gz";
    let project = "/api/v4/projects/group%2Fsub%2Ftool";
    let link = format!("{project}/packages/generic/tool/1.0.0/{name}");
    let (base, paths) = serve(vec![
        (
            format!("{project}/releases/tool-v1.0.0"),
            format!(r#"{{"assets":{{"links":[{{"name":"{name}","url":"{{base}}{link}"}}]}}}}"#),
        ),
        (
            format!(
                "{project}/packages?package_type=generic&package_name=tool&package_version=1.0.0&per_page=100"
            ),
            r#"[{"id":7,"name":"tool","version":"1.0.0"}]"#.into(),
        ),
        (
            format!("{project}/packages/7/package_files?per_page=100&page=1"),
            format!(r#"[{{"file_name":"{name}","file_sha256":"{SHA}"}}]"#),
        ),
        (
            project.into(),
            r#"{"web_url":"https://gitlab.example.com/group/sub/tool","description":"A tool"}"#
                .into(),
        ),
    ]);
    let fixture = Fixture::new(Vec::new());
    fixture.tag("tool-v1.0.0");
    fixture.write_config(&format!(
        "{}[[distribute.homebrew]]\ntap = \"{}\"\n",
        forge_section("gitlab", &base, "group/sub/tool"),
        fixture.tap_url()
    ));

    let output = run_distribute(fixture.root(), true, &[]).unwrap();
    assert_eq!(output.tags, ["tool-v1.0.0"]);
    assert!(fixture.tap_commits().is_empty());

    run_distribute(fixture.root(), false, &[]).unwrap();
    let formula = fixture.formula();
    assert!(
        formula.contains(&format!("url \"{base}{link}\"\n      sha256 \"{SHA}\""))
            && formula.contains("homepage \"https://gitlab.example.com/group/sub/tool\""),
        "{formula}"
    );
    assert!(!paths.lock().unwrap().contains(&link));

    let error = run_distribute(fixture.root(), false, &["tool-v2.0.0".to_string()])
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("no published GitLab release for this tag")
            && error.contains("set GITLAB_TOKEN to a token that can read its releases")
            && !error.contains("the Action"),
        "{error}"
    );
}

#[test]
fn a_server_url_set_by_hand_places_the_tap() {
    let fixture = Fixture::new(vec![release("tool-v1.0.0", "1.0.0")]);
    fixture.tag("tool-v1.0.0");
    let server = TempDir::new().unwrap();
    let tap = server.path().join("owner/homebrew-tap.git");
    fs::create_dir_all(&tap).unwrap();
    git(&tap, &["init", "--quiet", "--bare"]);
    unsafe {
        std::env::set_var(
            "GITHUB_SERVER_URL",
            format!("file://{}/", server.path().display()),
        )
    };
    let entry = "[[distribute.homebrew]]\ntap = \"owner/homebrew-tap\"\n";

    // `GITHUB_REPOSITORY` names the repository first, then the section does.
    for (config, formula) in [
        (entry.to_string(), "Formula/tool.rb"),
        (
            format!("{entry}name = \"other\"\n[github]\nrepository = \"owner/repo\"\n"),
            "Formula/other.rb",
        ),
    ] {
        fixture.write_config(&config);
        run_distribute(fixture.root(), false, &[]).unwrap();
        git(&tap, &["show", &format!("HEAD:{formula}")]);
    }
}

#[test]
fn names_what_to_set_when_nothing_tells_the_forge() {
    let fixture = Fixture::new(Vec::new());
    fixture.tag("tool-v1.0.0");
    unsafe { std::env::remove_var("GITHUB_REPOSITORY") };

    let error = run_distribute(fixture.root(), false, &[])
        .unwrap_err()
        .to_string();

    assert!(
        error.contains("set kind, url, and repository under [forge]"),
        "{error}"
    );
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

    let error_in = |text: &str| {
        fixture.write_config(text);
        check_distribute_config(fixture.root())
            .unwrap_err()
            .to_string()
    };
    let error = error_in("[[distribute.aur]]\nname = \"Tool\"");
    assert!(
        error.contains("distribute.aur entry 1: 'Tool' is not a valid AUR package name"),
        "{error}"
    );
    let error = error_in("[[distribute.aur]]\nbinaries = [\"bin/tool\"]");
    assert!(
        error.contains("distribute.aur entry 1: 'bin/tool' is not a valid binary name"),
        "{error}"
    );
    let error = error_in("[[distribute.s3]]\nbucket = \"s3://releases\"");
    assert!(
        error.contains("distribute.s3 entry 1: 's3://releases' is not a valid bucket name"),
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

#[test]
fn pushes_the_package_to_the_master_branch_of_the_aur_with_the_ssh_key() {
    let fixture = Fixture::new(vec![
        release("tool-v1.0.0", "1.0.0"),
        release("tool-v0.9.0", "0.9.0"),
    ]);
    fixture.tag("tool-v1.0.0");
    fixture.write_config(&format!(
        "[[distribute.aur]]\nrepository = \"ssh://aur@aur.invalid{}\"\n",
        fixture.aur.path().display()
    ));
    // A runner whose git names its first branch otherwise than the AUR wants.
    let gitconfig = fixture.tools.path().join("gitconfig");
    fs::write(&gitconfig, "[init]\n\tdefaultBranch = main\n").unwrap();
    unsafe {
        std::env::set_var("GIT_CONFIG_GLOBAL", gitconfig);
        // As pasted into a CI secret from Windows, without its last line end.
        std::env::set_var(
            "AUR_SSH_PRIVATE_KEY",
            "-----BEGIN KEY-----\r\nc2VjcmV0\r\n-----END KEY-----",
        );
    }

    let output = run_distribute(fixture.root(), false, &[]).unwrap();

    assert_eq!(output.tags, ["tool-v1.0.0"]);
    let aur = fixture.aur.path();
    assert_eq!(
        git(aur, &["log", "--all", "--format=%D %s"]),
        "HEAD -> master tool-bin 1.0.0"
    );
    assert_eq!(
        git(aur, &["ls-tree", "--name-only", "master"]),
        ".SRCINFO\nPKGBUILD"
    );
    let pkgbuild = git(aur, &["show", "master:PKGBUILD"]);
    assert!(
        pkgbuild.starts_with(&format!(
            "pkgname='tool-bin'
pkgver='1.0.0'
pkgrel=1
pkgdesc='A tool that ships binaries.'
arch=('x86_64')
url='https://github.com/owner/repo'
license=('MIT')
provides=('tool=1.0.0')
conflicts=('tool')
source_x86_64=('tool-bin-1.0.0-x86_64.tar.gz::https://github.com/owner/repo/releases/download/tool-v1.0.0/tool-1.0.0-x86_64-unknown-linux-gnu.tar.gz')
sha256sums_x86_64=('{SHA}')
"
        )),
        "{pkgbuild}"
    );
    let srcinfo = git(aur, &["show", "master:.SRCINFO"]);
    assert!(
        srcinfo.starts_with(
            "pkgbase = tool-bin\n\tpkgdesc = A tool that ships binaries.\n\tpkgver = 1.0.0\n"
        ) && srcinfo.ends_with("\npkgname = tool-bin"),
        "{srcinfo}"
    );

    let ssh = fixture.recorded("ssh");
    assert!(
        ssh.contains(
            "mode -rw-------\n-----BEGIN KEY-----\nc2VjcmV0\n-----END KEY-----\nargument -i\n"
        ) && ssh.contains("argument IdentitiesOnly=yes\n")
            && ssh.contains("host aur@aur.invalid\n"),
        "{ssh}"
    );
    let key = ssh
        .lines()
        .find_map(|line| line.strip_prefix("key "))
        .unwrap();
    assert!(!Path::new(key).exists(), "{key}");

    let output = run_distribute(fixture.root(), false, &[]).unwrap();
    assert!(output.tags.is_empty());
    let output = run_distribute(fixture.root(), false, &["tool-v0.9.0".to_string()]).unwrap();
    assert!(output.tags.is_empty());
    assert_eq!(git(aur, &["rev-list", "--count", "master"]), "1");
}

#[test]
fn mirrors_every_asset_of_a_release_to_the_bucket_pre_releases_included() {
    let names = [
        "tool-1.0.0-alpha.1-x86_64-unknown-linux-gnu.tar.gz",
        "tool_1.0.0-alpha.1_amd64.deb",
    ];
    let fixture = Fixture::new(served_release("tool-v1.0.0-alpha.1", &names, None));
    fixture.tag("tool-v1.0.0-alpha.1");
    fixture.write_config(&format!(
        "[[distribute.homebrew]]\ntap = \"{}\"\n\n[[distribute.s3]]\nbucket = \"releases\"\nprefix = \"downloads\"\nendpoint = \"https://store.invalid\"\n",
        fixture.tap_url()
    ));

    let output = run_distribute(fixture.root(), true, &[]).unwrap();
    assert_eq!(output.tags, ["tool-v1.0.0-alpha.1"]);
    assert_eq!(fixture.recorded("aws"), "");

    let output = run_distribute(fixture.root(), false, &[]).unwrap();

    assert_eq!(output.tags, ["tool-v1.0.0-alpha.1"]);
    assert!(fixture.tap_commits().is_empty());
    assert_eq!(
        fixture.recorded("aws"),
        "arguments s3 cp --only-show-errors --endpoint-url https://store.invalid tool-1.0.0-alpha.1-x86_64-unknown-linux-gnu.tar.gz s3://releases/downloads/tool-v1.0.0-alpha.1/tool-1.0.0-alpha.1-x86_64-unknown-linux-gnu.tar.gz
s3://releases/downloads/tool-v1.0.0-alpha.1/tool-1.0.0-alpha.1-x86_64-unknown-linux-gnu.tar.gz: contents of tool-1.0.0-alpha.1-x86_64-unknown-linux-gnu.tar.gz
arguments s3 cp --only-show-errors --endpoint-url https://store.invalid tool_1.0.0-alpha.1_amd64.deb s3://releases/downloads/tool-v1.0.0-alpha.1/tool_1.0.0-alpha.1_amd64.deb
s3://releases/downloads/tool-v1.0.0-alpha.1/tool_1.0.0-alpha.1_amd64.deb: contents of tool_1.0.0-alpha.1_amd64.deb
"
    );
}

#[test]
fn a_failure_never_repeats_the_token_a_release_holds() {
    let names = [
        "tool-secret-x86_64-unknown-linux-gnu.tar.gz",
        "tool-secret-x86_64-unknown-linux-gnu.tgz",
    ];
    let fixture = Fixture::new(served_release("tool-v1.0.0", &names, None));
    fixture.tag("tool-v1.0.0");
    fixture.write_config(&format!(
        "[[distribute.homebrew]]\ntap = \"{}\"\n",
        fixture.tap_url()
    ));
    unsafe { std::env::set_var("GITHUB_TOKEN", "secret") };

    let error = run_distribute(fixture.root(), false, &[])
        .unwrap_err()
        .to_string();

    assert!(
        error.contains("tool-***-x86_64-unknown-linux-gnu.tar.gz") && !error.contains("secret"),
        "{error}"
    );
}

#[test]
fn uploads_a_release_to_each_of_two_buckets() {
    let fixture = Fixture::new(served_release("tool-v1.0.0", &["tool.tar.gz"], None));
    fixture.tag("tool-v1.0.0");
    fixture.write_config(
        "[[distribute.s3]]\nbucket = \"releases\"\n[[distribute.s3]]\nbucket = \"mirror\"\n",
    );

    run_distribute(fixture.root(), false, &[]).unwrap();

    let uploads = fixture.recorded("aws");
    for bucket in ["releases", "mirror"] {
        assert!(
            uploads.contains(&format!(
                "s3://{bucket}/tool-v1.0.0/tool.tar.gz: contents of tool.tar.gz"
            )),
            "{uploads}"
        );
    }
}

#[test]
fn uploads_no_asset_that_differs_from_the_digest_of_its_release() {
    let fixture = Fixture::new(served_release("tool-v1.0.0", &["tool.tar.gz"], Some(SHA)));
    fixture.tag("tool-v1.0.0");
    fixture.write_config("[[distribute.s3]]\nbucket = \"releases\"\n");

    let error = run_distribute(fixture.root(), false, &[])
        .unwrap_err()
        .to_string();

    assert!(
        error.contains("tool-v1.0.0 to S3 bucket releases")
            && error.contains("download of the release asset 'tool.tar.gz' failed: its sha256 is")
            && error.contains(&format!("and the release says {SHA}")),
        "{error}"
    );
    assert_eq!(fixture.recorded("aws"), "");
}

#[test]
fn a_refused_ssh_connection_names_the_key_to_set() {
    let fixture = Fixture::new(vec![release("tool-v1.0.0", "1.0.0")]);
    fixture.tag("tool-v1.0.0");
    fixture.write_config(&format!(
        "[[distribute.aur]]\nrepository = \"ssh://aur@aur.invalid{}\"\n",
        fixture.aur.path().display()
    ));
    fs::write(
        fixture.tools.path().join("ssh"),
        "#!/bin/sh\necho 'Permission denied (publickey).' >&2\nexit 255\n",
    )
    .unwrap();

    let error = run_distribute(fixture.root(), false, &[])
        .unwrap_err()
        .to_string();

    assert!(
        error.contains("Permission denied (publickey)")
            && error.contains(
                "Set AUR_SSH_PRIVATE_KEY to an SSH private key with write access to the repository"
            ),
        "{error}"
    );
}

#[test]
fn refuses_a_release_with_an_asset_whose_name_is_not_a_file_name_before_any_upload() {
    let fixture = Fixture::new(served_release(
        "tool-v1.0.0",
        &["tool.tar.gz", "../tool.tar.gz"],
        None,
    ));
    fixture.tag("tool-v1.0.0");
    fixture.write_config("[[distribute.s3]]\nbucket = \"releases\"\n");

    let error = run_distribute(fixture.root(), false, &[])
        .unwrap_err()
        .to_string();

    assert!(
        error.contains("the release asset '../tool.tar.gz' has a name that is not a file name"),
        "{error}"
    );
    assert_eq!(fixture.recorded("aws"), "");
}
