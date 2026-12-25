//! `sampo ci` against a local forge and a local git server.
#![cfg(unix)]

#[path = "../../sampo-core/tests/common/ci_run.rs"]
mod ci_run;
mod git_server;
#[path = "../../sampo-core/tests/common/stand_in.rs"]
mod stand_in;

use ci_run::*;
use git_server::GitServer;
use serde_json::json;
use serde_yaml::Value;
use stand_in::{OpenRequest, StandIn, not_found, ok};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use tempfile::TempDir;

/// Runs `sampo ci` with nothing but `env` in its environment, and a `git` that logs its arguments.
struct Runner {
    home: TempDir,
}

impl Runner {
    fn new() -> Self {
        let home = TempDir::new().unwrap();
        // A fresh cache keeps the update check off the network.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        for cache in ["Library/Caches", ".cache"] {
            let cache = home.path().join(cache).join("sampo");
            fs::create_dir_all(&cache).unwrap();
            fs::write(
                cache.join("version_check"),
                format!("0.0.1\n{}", now.as_secs()),
            )
            .unwrap();
        }
        let path = std::env::var("PATH").unwrap();
        let shim = home.path().join("bin/git");
        fs::create_dir_all(shim.parent().unwrap()).unwrap();
        fs::write(
            &shim,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nPATH='{path}' exec git \"$@\"\n",
                home.path().join("git.log").display()
            ),
        )
        .unwrap();
        fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
        Self { home }
    }

    fn output_file(&self) -> PathBuf {
        self.home.path().join("output")
    }

    fn run(&self, ws: &TestWorkspace, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut sampo = Command::new(env!("CARGO_BIN_EXE_sampo"));
        self.run_command(ws, sampo.arg("ci").args(args), env)
    }

    /// Runs `script` as a job does, with `sampo` on the `PATH`.
    fn run_script(&self, ws: &TestWorkspace, script: &str, env: &[(&str, &str)]) -> Output {
        let sampo = self.home.path().join("bin/sampo");
        if !sampo.exists() {
            std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_sampo"), sampo).unwrap();
        }
        self.run_command(ws, Command::new("/bin/sh").args(["-ec", script]), env)
    }

    fn run_command(
        &self,
        ws: &TestWorkspace,
        command: &mut Command,
        env: &[(&str, &str)],
    ) -> Output {
        self.run_in(ws.path(), command, env)
    }

    fn run_in(&self, dir: &Path, command: &mut Command, env: &[(&str, &str)]) -> Output {
        let path = std::env::var("PATH").unwrap();
        command
            .current_dir(dir)
            .env_clear()
            .env("HOME", self.home.path())
            .env(
                "PATH",
                format!("{}:{path}", self.home.path().join("bin").display()),
            )
            .env("GITHUB_OUTPUT", self.output_file())
            .envs(git_env())
            .envs(toolchain())
            .envs(env.iter().copied())
            .output()
            .unwrap()
    }

    /// Everything a token must stay out of: what the run printed, the arguments it gave to git,
    /// and the configuration of the repository.
    fn traces(&self, ws: &TestWorkspace, output: &Output) -> String {
        [
            String::from_utf8_lossy(&output.stdout).to_string(),
            String::from_utf8_lossy(&output.stderr).to_string(),
            fs::read_to_string(self.home.path().join("git.log")).unwrap(),
            ws.read_file(".git/config"),
        ]
        .concat()
    }
}

/// Where the Rust toolchain is, which `HOME` no longer tells.
fn toolchain() -> [(&'static str, PathBuf); 2] {
    let home = PathBuf::from(std::env::var("HOME").unwrap());
    [("RUSTUP_HOME", ".rustup"), ("CARGO_HOME", ".cargo")].map(|(name, default)| {
        let dir = std::env::var_os(name).map_or_else(|| home.join(default), PathBuf::from);
        (name, dir)
    })
}

/// Keeps the configuration and the credentials of the developer out.
fn git_env() -> [(&'static str, &'static str); 4] {
    [
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_ASKPASS", ""),
    ]
}

/// A repository to publish, checked out from `remote` on a detached commit as most runners do.
fn publish_checkout(remote: &str) -> TestWorkspace {
    let ws = TestWorkspace::new();
    setup_publish_workspace(&ws);
    detach(&ws, remote);
    ws
}

fn detach(ws: &TestWorkspace, remote: &str) {
    git(ws.path(), &["branch", "-M", "main"]);
    git(ws.path(), &["remote", "add", "origin", remote]);
    git(ws.path(), &["checkout", "--quiet", "--detach"]);
}

fn head(ws: &TestWorkspace) -> String {
    let output = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(ws.path())
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

#[test]
fn auto_opens_the_release_pr() {
    let server = GitServer::start(&["x-access-token:s3cret"], &[]);
    let ws = TestWorkspace::new();
    WorkspaceBuilder::new()
        .with_changesets()
        .with_git()
        .build(&ws);
    detach(&ws, &server.remote());
    server.seed(ws.path());
    let (api_url, requests) = serve_github(None, "201 Created");

    // What a job has with `persist-credentials: false`: only the token gives access.
    let runner = Runner::new();
    let output = runner.run(
        &ws,
        &["auto"],
        &[
            ("FORGEJO_ACTIONS", "true"),
            ("GITHUB_ACTIONS", "true"),
            ("GITHUB_SERVER_URL", &server.url),
            ("GITHUB_API_URL", &api_url),
            ("GITHUB_REPOSITORY", "owner/repo"),
            ("GITHUB_REF_NAME", "main"),
            ("GITHUB_TOKEN", "s3cret"),
        ],
    );

    assert_success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("PR created successfully: https://example.com/pulls/1"),
        "{stdout}"
    );
    assert_eq!(server.refs("refs/heads"), "main\nrelease/main");
    let requests = requests.lock().unwrap();
    let [.., look, open] = &requests[..] else {
        panic!("{requests:?}");
    };
    assert!(look.starts_with("GET /repos/owner/repo/pulls?"), "{look}");
    assert!(open.starts_with("POST /repos/owner/repo/pulls {"), "{open}");
    let outputs = parse_outputs(&runner.output_file());
    assert_eq!(outputs.get("released").map(String::as_str), Some("true"));
    assert_eq!(outputs.get("published").map(String::as_str), Some("false"));

    // The steps that follow find the commit they started from.
    assert_eq!(head(&ws), "HEAD");
    assert!(ws.exists(".sampo/changesets/add-feature.md"));
    assert!(!runner.traces(&ws, &output).contains("s3cret"));
}

#[test]
fn a_failed_release_pr_goes_back_to_the_starting_commit() {
    let token = "x-access-token:s3cret";
    let refused_push = GitServer::start(&[], &[token]);
    let refused_pr = GitServer::start(&[token], &[]);
    for (server, expected) in [
        (&refused_push, "git push origin HEAD:release/main --force"),
        (&refused_pr, "pull request"),
    ] {
        let ws = TestWorkspace::new();
        WorkspaceBuilder::new()
            .with_changesets()
            .with_git()
            .build(&ws);
        detach(&ws, &server.remote());
        server.seed(ws.path());

        // The git server refuses every call to an API.
        let env = [&github_job(server)[..], &[("GITHUB_API_URL", &server.url)]].concat();
        let output = Runner::new().run(&ws, &["auto"], &env);

        assert!(!output.status.success());
        let stderr = stderr(&output);
        assert!(
            stderr.contains("Failed to run sampo ci") && stderr.contains(expected),
            "{stderr}"
        );
        assert_eq!(head(&ws), "HEAD");
        assert!(ws.exists(".sampo/changesets/add-feature.md"));
    }
    assert_eq!(refused_pr.refs("refs/heads"), "main\nrelease/main");
}

#[test]
fn publish_completes_the_release_on_a_ci_sampo_does_not_know() {
    let (forge_url, requests) = serve_github(None, "201 Created");
    let origin = TempDir::new().unwrap();
    git(origin.path(), &["init", "--quiet", "--bare"]);
    let ws = publish_checkout(&origin.path().to_string_lossy());
    ws.write_file("dist/a.txt", "a");
    ws.write_file(
        ".sampo/config.toml",
        &format!(
            "[forge]\nkind = \"forgejo\"\nurl = \"{forge_url}\"\nrepository = \"owner/repo\"\n"
        ),
    );

    let runner = Runner::new();
    let outputs = ws.file_path("ci.env");
    let output = runner.run(
        &ws,
        &[
            "publish",
            "--create-release",
            "--release-assets",
            "dist/a.txt",
            "--open-discussion",
            "--output",
            &outputs.to_string_lossy(),
        ],
        &[
            ("CI", "woodpecker"),
            ("CI_COMMIT_BRANCH", "main"),
            ("FORGEJO_TOKEN", "s3cret"),
        ],
    );

    assert_success(&output);
    let stderr = stderr(&output);
    assert!(
        stderr.contains("Warning: open-discussion") && stderr.contains("Forgejo"),
        "{stderr}"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(&format!(
            "Published Forgejo release for foo-v0.1.0: {forge_url}/owner/repo/releases/tag/foo-v0.1.0"
        )),
        "{stdout}"
    );
    assert!(
        requests
            .lock()
            .unwrap()
            .contains(&"POST /repos/owner/repo/releases/2/assets?name=a.txt a".to_string())
    );
    assert_eq!(list_tags(origin.path()), "foo-v0.1.0");
    let outputs = parse_outputs(&outputs);
    assert_eq!(outputs.get("released").map(String::as_str), Some("false"));
    assert_eq!(outputs.get("published").map(String::as_str), Some("true"));
    assert!(!runner.output_file().exists());
}

#[test]
fn a_push_authenticates_with_the_token() {
    let server = GitServer::start(&["x-access-token:s3cret"], &[]);
    let ws = publish_checkout(&server.remote());
    ws.write_file(
        ".sampo/config.toml",
        &format!(
            "[forge]\nkind = \"forgejo\"\nurl = \"{}\"\nrepository = \"owner/repo\"\n",
            server.url
        ),
    );
    // Git gives a credential that worked to every helper, and this one writes it to a file.
    let store = ws.file_path("credentials");
    let helper = format!("store --file={}", store.display());
    git(ws.path(), &["config", "credential.helper", &helper]);
    // Git Credential Manager opens a window unless it is told not to. This helper writes down
    // what it is told when Sampo asks git for the credentials it has.
    let runner = Runner::new();
    let asked = runner.home.path().join("asked");
    let records = format!(
        "!f() {{ test \"$1\" = get && echo \"$GCM_INTERACTIVE\" >> '{}'; }}; f",
        asked.display()
    );
    git(
        ws.path(),
        &["config", "--add", "credential.helper", &records],
    );
    // Git cannot commit with a name alone.
    git(ws.path(), &["config", "--unset", "user.email"]);

    let env = [("CI_COMMIT_BRANCH", "main"), ("FORGEJO_TOKEN", "s3cret")];
    let output = runner.run(&ws, &["publish"], &env);

    assert_success(&output);
    assert_eq!(fs::read_to_string(&asked).unwrap(), "never\n");
    assert_eq!(server.refs("refs/tags"), "foo-v0.1.0");
    let config = ws.read_file(".git/config");
    assert!(config.contains("name = Sampo\n"), "{config}");
    assert!(!runner.traces(&ws, &output).contains("s3cret"));
    assert!(!store.exists());
}

#[test]
fn another_forge_never_sees_the_token() {
    let server = GitServer::start(&[], &[]);
    let ws = publish_checkout(&server.remote());
    ws.write_file(
        ".sampo/config.toml",
        "[forge]\nkind = \"forgejo\"\nurl = \"https://git.example.com\"\nrepository = \"owner/repo\"\n",
    );

    let runner = Runner::new();
    let env = [("CI_COMMIT_BRANCH", "main"), ("FORGEJO_TOKEN", "s3cret")];
    let output = runner.run(&ws, &["publish"], &env);

    assert!(!output.status.success());
    assert_eq!(server.credentials(), Vec::<String>::new());
    assert!(!runner.traces(&ws, &output).contains("s3cret"));
}

/// A job of GitHub Actions whose `GITHUB_TOKEN` is `s3cret`.
fn github_job(server: &GitServer) -> [(&str, &str); 5] {
    [
        ("GITHUB_ACTIONS", "true"),
        ("GITHUB_SERVER_URL", &server.url),
        ("GITHUB_REPOSITORY", "owner/repo"),
        ("GITHUB_REF_NAME", "main"),
        ("GITHUB_TOKEN", "s3cret"),
    ]
}

/// Stores `credentials` as `actions/checkout` does.
fn persist_header(ws: &TestWorkspace, server: &GitServer, credentials: &str) {
    git(
        ws.path(),
        &[
            "config",
            &format!("http.{}/.extraheader", server.url),
            &format!("AUTHORIZATION: basic {}", stand_in::base64(credentials)),
        ],
    );
}

#[test]
fn the_credentials_of_a_github_checkout_go_first() {
    let checkout = "x-access-token:checkout";

    // The header of `actions/checkout`, then a URL and a store a user wrote.
    let server = GitServer::start(&[checkout, "x-access-token:s3cret"], &[]);
    let ws = publish_checkout(&server.remote());
    persist_header(&ws, &server, checkout);
    assert_success(&Runner::new().run(&ws, &["publish"], &github_job(&server)));
    assert_eq!(server.refs("refs/tags"), "foo-v0.1.0");
    assert_eq!(server.credentials(), [checkout]);

    let server = GitServer::start(&["me:checkout", "x-access-token:s3cret"], &[]);
    let ws = publish_checkout(&server.remote_as("me:checkout"));
    assert_success(&Runner::new().run(&ws, &["publish"], &github_job(&server)));
    assert_eq!(server.credentials(), ["me:checkout"]);

    let server = GitServer::start(&["me:checkout", "x-access-token:s3cret"], &[]);
    let ws = publish_checkout(&server.remote());
    let store = ws.file_path("credentials");
    let address = server.url.replacen("http://", "http://me:checkout@", 1);
    fs::write(&store, format!("{address}\n")).unwrap();
    let helper = format!("store --file={}", store.display());
    git(ws.path(), &["config", "credential.helper", &helper]);
    assert_success(&Runner::new().run(&ws, &["publish"], &github_job(&server)));
    assert_eq!(server.credentials(), ["me:checkout"]);
}

#[test]
fn a_refused_github_checkout_does_not_fall_back_on_the_token() {
    let checkout = "x-access-token:checkout";
    let server = GitServer::start(&["x-access-token:s3cret"], &[checkout]);
    let ws = publish_checkout(&server.remote());
    persist_header(&ws, &server, checkout);

    let output = Runner::new().run(&ws, &["publish"], &github_job(&server));

    assert!(!output.status.success());
    assert!(stderr(&output).contains("git push origin foo-v0.1.0 failed"));
    assert_eq!(server.credentials(), [checkout]);
}

#[test]
fn a_dry_run_leaves_the_repository_alone() {
    let origin = TempDir::new().unwrap();
    let ws = publish_checkout(&origin.path().to_string_lossy());
    git(ws.path(), &["config", "--remove-section", "user"]);
    let config = ws.read_file(".git/config");

    let env = [
        ("SAMPO_RELEASE_BRANCH", "main"),
        ("GITHUB_REPOSITORY", "owner/repo"),
    ];
    for command in ["auto", "publish"] {
        assert_success(&Runner::new().run(&ws, &[command, "--dry-run"], &env));
        assert_eq!(ws.read_file(".git/config"), config, "{command}");
    }
}

/// A job of GitLab CI on the default branch, whose `CI_JOB_TOKEN` is `j0b`.
fn gitlab_job(server_url: &str) -> Vec<(&str, &str)> {
    vec![
        ("GITLAB_CI", "true"),
        ("CI_SERVER_URL", server_url),
        ("CI_PROJECT_PATH", "owner/repo"),
        ("CI_COMMIT_BRANCH", "main"),
        ("CI_JOB_TOKEN", "j0b"),
    ]
}

#[test]
fn a_gitlab_job_pushes_as_the_access_token() {
    // GitLab CI leaves in the URL a job token, which can read and not push by default.
    let job = "gitlab-ci-token:j0b";
    let server = GitServer::start(&["oauth2:s3cret"], &[job]);
    let env = gitlab_job(&server.url);
    let with_token = [&env[..], &[("GITLAB_TOKEN", "s3cret")]].concat();

    let runner = Runner::new();
    let ws = publish_checkout(&server.remote_as(job));
    let output = runner.run(&ws, &["publish"], &with_token);
    assert_success(&output);
    assert_eq!(server.refs("refs/tags"), "foo-v0.1.0");
    assert_eq!(server.credentials(), ["oauth2:s3cret"]);
    let traces = runner.traces(&ws, &output);
    assert!(!traces.contains("s3cret"), "{traces}");
    assert!(ws.read_file(".git/config").contains("gitlab-ci-token:j0b@"));

    // Jobs often have git write the job token in every URL, to fetch private dependencies.
    for rule in ["insteadOf", "pushInsteadOf"] {
        let server = GitServer::start(&["oauth2:s3cret"], &[job]);
        let env = [&gitlab_job(&server.url)[..], &[("GITLAB_TOKEN", "s3cret")]].concat();
        let ws = publish_checkout(&server.remote());
        let as_job = server.url.replacen("http://", &format!("http://{job}@"), 1);
        let key = format!("url.{as_job}.{rule}");
        git(ws.path(), &["config", &key, &server.url]);
        assert_success(&Runner::new().run(&ws, &["publish"], &env));
        assert_eq!(server.credentials(), ["oauth2:s3cret"], "{rule}");
    }

    // A runner can keep the job token out of the URL, and answer with it as a credential helper.
    let server = GitServer::start(&["oauth2:s3cret"], &[job]);
    let env = [&gitlab_job(&server.url)[..], &[("GITLAB_TOKEN", "s3cret")]].concat();
    let ws = publish_checkout(&server.remote());
    let key = format!("credential.{}", server.url);
    let helper = "!f(){ if [ \"$1\" = get ]; then echo \"password=$CI_JOB_TOKEN\"; fi; }; f";
    git(
        ws.path(),
        &["config", &format!("{key}.username"), "gitlab-ci-token"],
    );
    git(ws.path(), &["config", &format!("{key}.helper"), helper]);
    assert_success(&Runner::new().run(&ws, &["publish"], &env));
    assert_eq!(server.credentials(), ["oauth2:s3cret"]);

    // Without one, the refusal of the job token says what to do.
    let env = gitlab_job(&server.url);
    let ws = publish_checkout(&server.remote_as(job));
    let output = Runner::new().run(&ws, &["publish"], &env);
    assert!(!output.status.success());
    let stderr = stderr(&output);
    assert!(
        stderr.contains("set GITLAB_TOKEN") && stderr.contains("Allow Git push requests"),
        "{stderr}"
    );
    assert!(!stderr.contains("j0b"), "{stderr}");
    // It comes before anything is published, whose tag a rerun may not bring back.
    assert_eq!(list_tags(ws.path()), "");

    // A refused access token is named too, unless the URL holds another one that git uses.
    for (user, is_named) in [(job, true), ("oauth2:old", false)] {
        let env = [&env[..], &[("GITLAB_TOKEN", "r3voked")]].concat();
        let ws = publish_checkout(&server.remote_as(user));
        let output = Runner::new().run(&ws, &["publish"], &env);
        assert!(!output.status.success());
        let stderr = self::stderr(&output);
        let hint = "GITLAB_TOKEN may be expired or revoked, or lack the write_repository scope";
        assert_eq!(stderr.contains(hint), is_named, "{stderr}");
        assert!(!stderr.contains("r3voked"), "{stderr}");
        assert_eq!(list_tags(ws.path()), "");
    }

    // An access token someone wrote in the URL is not the job's.
    let server = GitServer::start(&["oauth2:theirs"], &[job]);
    let env = gitlab_job(&server.url);
    let ws = publish_checkout(&server.remote_as("oauth2:theirs"));
    assert_success(&Runner::new().run(&ws, &["publish"], &env));
    assert_eq!(server.credentials(), ["oauth2:theirs"]);
}

#[test]
fn a_gitlab_job_opens_its_merge_request_and_links_to_the_repository_set_by_hand() {
    const MERGE_REQUESTS: &str = "/projects/group%2Fproject/merge_requests";
    let server = GitServer::start(&["oauth2:glpat-secret"], &["gitlab-ci-token:job-secret"]);
    let ws = TestWorkspace::new();
    WorkspaceBuilder::new()
        .with_changesets()
        .with_git()
        .build(&ws);
    detach(&ws, &server.remote_as("gitlab-ci-token:job-secret"));
    server.seed(ws.path());
    let gitlab = StandIn::serve_writes(|_, request, _| {
        if request.starts_with(&format!("GET {MERGE_REQUESTS}?")) {
            ok("[]")
        } else if request == format!("POST {MERGE_REQUESTS}") {
            let created = r#"{"web_url":"https://example.com/-/merge_requests/1"}"#;
            ("201 Created", created.into())
        } else {
            not_found()
        }
    });
    let github = StandIn::serve(|_, _| not_found());

    let runner = Runner::new();
    let output_file = ws.file_path(".git/ci.env");
    let output = runner.run(
        &ws,
        &["auto", "--output", &output_file.to_string_lossy()],
        &[
            ("GITLAB_CI", "true"),
            ("CI_SERVER_URL", &server.url),
            ("CI_API_V4_URL", &gitlab.url),
            ("CI_PROJECT_PATH", "group/project"),
            ("CI_COMMIT_BRANCH", "main"),
            ("CI_JOB_TOKEN", "job-secret"),
            ("GITLAB_TOKEN", "glpat-secret"),
            ("GITHUB_REPOSITORY", "upstream/repo"),
            ("GITHUB_API_URL", &github.url),
        ],
    );

    assert_success(&output);
    assert_eq!(server.refs("refs/heads"), "main\nrelease/main");
    let on_gitlab = gitlab.requests();
    let [look, open] = &on_gitlab[..] else {
        panic!("{on_gitlab:?}");
    };
    assert_eq!((&*look.method, &*open.method), ("GET", "POST"));
    for request in [look, open] {
        assert_eq!(request.credentials, ["private-token: glpat-secret"]);
    }
    // Authors are looked up where the links go, where no token of GitLab goes.
    let on_github = github.requests();
    assert!(!on_github.is_empty());
    for request in &on_github {
        assert!(
            request.path.starts_with("/repos/upstream/repo/commits/")
                && request.credentials.is_empty(),
            "{request:?}"
        );
    }

    let link = "](https://github.com/upstream/repo/commit/";
    let changelog = server.file("release/main", "crates/foo/CHANGELOG.md");
    let description = open.json()["description"].as_str().unwrap().to_string();
    assert!(changelog.contains(link), "{changelog}");
    assert!(description.contains(link), "{description}");

    let stderr = stderr(&output);
    assert_eq!(stderr.matches("is deprecated").count(), 1, "{stderr}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let outputs = fs::read_to_string(&output_file).unwrap();
    assert_eq!(outputs, "released=true\npublished=false\n");
    for text in [&*stdout, &outputs, &open.body, &changelog] {
        assert!(!text.contains("deprecated"), "{text}");
    }
}

#[test]
fn a_gitlab_job_distributes_the_releases_of_its_project() {
    let ws = publish_checkout("https://gitlab.example.com/group/project.git");
    ws.write_file(
        ".sampo/config.toml",
        "[[distribute.homebrew]]\npackage = \"foo\"\ntap = \"group/tap\"\ndescription = \"Foo\"\nhomepage = \"https://example.com\"\nlicense = \"MIT\"\n",
    );
    let gitlab = StandIn::serve(|_, _| not_found());
    let github = StandIn::serve(|_, _| not_found());
    let env = [
        ("GITLAB_CI", "true"),
        ("CI_SERVER_URL", "https://gitlab.example.com"),
        ("CI_API_V4_URL", &gitlab.url),
        ("CI_PROJECT_PATH", "group/project"),
        ("CI_COMMIT_BRANCH", "main"),
        ("GITLAB_TOKEN", "glpat-secret"),
        ("GITHUB_REPOSITORY", "upstream/repo"),
        ("GITHUB_API_URL", &github.url),
    ];

    let publish = ["publish", "--create-release", "--dry-run"];
    for args in [&publish[..], &["distribute", "--dry-run"]] {
        let output = Runner::new().run(&ws, args, &env);
        assert_success(&output);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("once the GitLab release is published"),
            "{stdout}"
        );
        git(ws.path(), &["tag", "--force", "foo-v0.1.0"]);
    }
    let release = "GET /projects/group%2Fproject/releases/foo-v0.1.0";
    assert_eq!(gitlab.calls(), [release, release]);
    assert!(github.requests().is_empty());
}

#[test]
fn a_tap_and_its_token_stay_on_the_configured_forge() {
    let archive = "foo-0.1.0-x86_64-unknown-linux-gnu.tar.gz";
    let gitlab = StandIn::serve(move |url, path| match path {
        "/projects/group%2Fproject/releases/foo-v0.1.0" => ok(format!(
            r#"{{"assets":{{"links":[{{"name":"{archive}","url":"{url}/{archive}"}}]}}}}"#
        )),
        path if path == format!("/{archive}") => ok("archive"),
        _ => not_found(),
    });
    let instance = GitServer::start(&[], &[]);
    let taps = GitServer::start(&["x-access-token:t4p"], &[]);
    let ws = publish_checkout(&instance.remote());
    git(ws.path(), &["tag", "foo-v0.1.0"]);
    ws.write_file(
        ".sampo/config.toml",
        &format!(
            "[forge]\nkind = \"github\"\nurl = \"{}\"\nrepository = \"upstream/repo\"\n\n[[distribute.homebrew]]\npackage = \"foo\"\ntap = \"owner/repo\"\ndescription = \"Foo\"\nhomepage = \"https://example.com\"\nlicense = \"MIT\"\n",
            taps.url
        ),
    );

    let output = Runner::new().run(
        &ws,
        &["distribute"],
        &[
            ("GITLAB_CI", "true"),
            ("CI_SERVER_URL", &instance.url),
            ("CI_API_V4_URL", &gitlab.url),
            ("CI_PROJECT_PATH", "group/project"),
            ("GITLAB_TOKEN", "glpat-secret"),
            ("HOMEBREW_TAP_TOKEN", "t4p"),
        ],
    );

    assert_success(&output);
    assert!(
        taps.file("HEAD", "Formula/foo.rb")
            .contains("class Foo < Formula")
    );
    assert_eq!(taps.credentials(), ["x-access-token:t4p"]);
    assert!(instance.credentials().is_empty());
}

/// The job token and the access token of the runs against a GitLab stand-in, which tells a
/// credential from another header by the word they share.
const JOB_TOKEN: &str = "j0b-secret";
const ACCESS_TOKEN: &str = "glpat-secret";

/// A job of the template in `ci/gitlab`, with its default inputs unless `inputs` say otherwise.
struct Template {
    inputs: serde_yaml::Mapping,
    job: Value,
    values: Vec<(String, String)>,
}

impl Template {
    /// The job that releases.
    fn new(inputs: &[(&str, &str)]) -> Self {
        Self::job("sampo", inputs)
    }

    fn job(name: &str, inputs: &[(&str, &str)]) -> Self {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../ci/gitlab/sampo.yml");
        let text = fs::read_to_string(path).unwrap();
        let (header, body) = text.split_once("\n---\n").unwrap();
        let [header, body] =
            [header, body].map(|yaml| serde_yaml::from_str::<Value>(yaml).unwrap());
        let declared = header["spec"]["inputs"].as_mapping().unwrap().clone();
        for (name, _) in inputs {
            assert!(declared.contains_key(name), "{name}");
        }
        let values = declared
            .iter()
            .map(|(name, input)| {
                let name = name.as_str().unwrap();
                let given = inputs.iter().find(|(key, _)| *key == name);
                let value =
                    given.map_or_else(|| input["default"].as_str(), |(_, value)| Some(value));
                (name.to_string(), value.expect(name).to_string())
            })
            .collect();
        Self {
            inputs: declared,
            job: body[name].clone(),
            values,
        }
    }

    fn interpolate(&self, text: &str) -> String {
        let text = self
            .values
            .iter()
            .fold(text.to_string(), |text, (name, value)| {
                text.replace(&format!("$[[ inputs.{name} ]]"), value)
            });
        assert!(!text.contains("$[["), "{text}");
        text
    }

    fn script(&self) -> String {
        let lines = self.job["script"].as_sequence().unwrap().iter();
        let lines: Vec<String> = lines
            .map(|line| self.interpolate(line.as_str().unwrap()))
            .collect();
        lines.join("\n")
    }

    fn variables(&self) -> Vec<(String, String)> {
        let variables = self.job["variables"].as_mapping().unwrap().iter();
        variables
            .map(|(name, value)| {
                let value = self.interpolate(value.as_str().unwrap());
                (name.as_str().unwrap().to_string(), value)
            })
            .collect()
    }

    /// The file whose variables GitLab hands to later jobs.
    fn report(&self, ws: &TestWorkspace) -> PathBuf {
        ws.file_path(self.job["artifacts"]["reports"]["dotenv"].as_str().unwrap())
    }

    /// Runs the job in `ws`, with the variables GitLab gives it and `token` as `GITLAB_TOKEN`.
    fn run(
        &self,
        runner: &Runner,
        ws: &TestWorkspace,
        server: &GitServer,
        api: &StandIn,
        token: Option<&str>,
    ) -> Output {
        let variables = self.variables();
        let mut env: Vec<(&str, &str)> = gitlab_job(&server.url);
        env.retain(|(name, _)| *name != "CI_JOB_TOKEN");
        env.extend([("CI_JOB_TOKEN", JOB_TOKEN), ("CI_API_V4_URL", &api.url)]);
        env.extend(token.map(|token| ("GITLAB_TOKEN", token)));
        env.extend(variables.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        // What an earlier job of a shell runner left there is cleaned up by the runner.
        let _ = fs::remove_file(self.report(ws));
        let output = runner.run_script(ws, &self.script(), &env);
        for secret in [JOB_TOKEN, ACCESS_TOKEN] {
            // The checkout of GitLab writes the job token in the URL of `origin` itself.
            let config = ws.read_file(".git/config");
            let traces = runner.traces(ws, &output).replace(&config, "");
            assert!(!traces.contains(secret), "{traces}");
        }
        assert!(!ws.read_file(".git/config").contains(ACCESS_TOKEN));
        output
    }
}

/// A git server where `writers` push, and the job token reads.
fn gitlab_server(writers: &[&str]) -> GitServer {
    GitServer::start(writers, &[&format!("gitlab-ci-token:{JOB_TOKEN}")])
}

/// A checkout as GitLab CI makes one: a detached commit, and the job token in the remote's URL.
fn gitlab_checkout(server: &GitServer, workspace: WorkspaceBuilder) -> TestWorkspace {
    let ws = TestWorkspace::new();
    workspace.with_git().build(&ws);
    git(ws.path(), &["config", "--remove-section", "user"]);
    detach(
        &ws,
        &server.remote_as(&format!("gitlab-ci-token:{JOB_TOKEN}")),
    );
    server.seed(ws.path());
    ws
}

/// The merge requests of a project, each open from the moment it is created.
fn merge_requests() -> StandIn {
    let open = std::sync::Mutex::new(Vec::<String>::new());
    StandIn::serve_writes(move |_, request, body| {
        const PATH: &str = "/projects/owner%2Frepo/merge_requests";
        let mut open = open.lock().unwrap();
        let answer = |iid: usize| {
            json!({
                "iid": iid, "web_url": format!("https://example.com/-/merge_requests/{iid}"),
                "source_project_id": 1, "target_project_id": 1,
            })
        };
        let branch = |text: &str| text.replace("%2F", "/");
        if let Some(query) = request.strip_prefix(&format!("GET {PATH}?")) {
            let source = query
                .split('&')
                .find_map(|pair| pair.strip_prefix("source_branch="));
            let found = open
                .iter()
                .position(|name| *name == branch(source.unwrap()));
            ok(json!(
                found
                    .map(|at| answer(at + 1))
                    .into_iter()
                    .collect::<Vec<_>>()
            )
            .to_string())
        } else if request == format!("POST {PATH}") {
            let body: serde_json::Value = serde_json::from_str(body).unwrap();
            open.push(body["source_branch"].as_str().unwrap().to_string());
            ("201 Created", answer(open.len()).to_string())
        } else if request.starts_with(&format!("PUT {PATH}/")) {
            ok(answer(open.len()).to_string())
        } else {
            not_found()
        }
    })
}

/// The writes a stand-in received, as `METHOD path`.
fn writes(forge: &StandIn) -> Vec<String> {
    let mut calls = forge.calls();
    calls.retain(|call| !call.starts_with("GET ") && !call.starts_with("HEAD "));
    calls
}

#[test]
fn the_gitlab_template_opens_then_updates_one_merge_request() {
    let server = gitlab_server(&[&format!("oauth2:{ACCESS_TOKEN}")]);
    let ws = gitlab_checkout(&server, WorkspaceBuilder::new().with_changesets());
    let api = merge_requests();
    let template = Template::new(&[("args", "--pr-title \"Next release\"")]);

    let runner = Runner::new();
    for _ in 0..2 {
        let output = template.run(&runner, &ws, &server, &api, Some(ACCESS_TOKEN));
        assert_success(&output);
        let outputs = parse_outputs(&template.report(&ws));
        assert_eq!(outputs.get("released").map(String::as_str), Some("true"));
        assert_eq!(head(&ws), "HEAD");
    }

    assert_eq!(server.refs("refs/heads"), "main\nrelease/main");
    assert_eq!(
        writes(&api),
        [
            "POST /projects/owner%2Frepo/merge_requests",
            "PUT /projects/owner%2Frepo/merge_requests/1",
        ]
    );
    let requests = api.requests();
    let opened = requests.iter().find(|r| r.method == "POST").unwrap().json();
    assert_eq!(opened["title"], "Next release");
    assert_eq!(opened["target_branch"], "main");
    let token = [format!("private-token: {ACCESS_TOKEN}")];
    assert!(requests.iter().all(|request| request.credentials == token));
}

#[test]
fn a_gitlab_pre_release_opens_its_merge_request_and_the_stable_one() {
    let server = gitlab_server(&[&format!("oauth2:{ACCESS_TOKEN}")]);
    let workspace = WorkspaceBuilder::new()
        .crate_version("0.2.0-alpha.1")
        .with_changesets();
    let ws = gitlab_checkout(&server, workspace);
    let api = merge_requests();

    let output = Template::new(&[]).run(&Runner::new(), &ws, &server, &api, Some(ACCESS_TOKEN));

    assert_success(&output);
    assert_eq!(
        server.refs("refs/heads"),
        "main\npre-release/main\nstabilize/main"
    );
    assert_eq!(
        writes(&api),
        ["POST /projects/owner%2Frepo/merge_requests"; 2]
    );
    assert_eq!(head(&ws), "HEAD");
}

#[test]
fn the_artifacts_of_earlier_jobs_stay_out_of_the_release_commits() {
    let server = gitlab_server(&[&format!("oauth2:{ACCESS_TOKEN}")]);
    let workspace = WorkspaceBuilder::new()
        .crate_version("0.2.0-alpha.1")
        .with_changesets();
    let ws = gitlab_checkout(&server, workspace);
    let artifacts = [
        "coverage.xml",
        "dist/linux/app.txt",
        "crates/foo/notes de version (été) [1].txt",
    ];
    for path in artifacts {
        ws.write_file(path, "built before");
    }
    // `git add` fails on a repository without a commit.
    git(ws.path(), &["init", "--quiet", "cache/clone"]);
    let api = merge_requests();

    let output = Template::new(&[]).run(&Runner::new(), &ws, &server, &api, Some(ACCESS_TOKEN));

    assert_success(&output);
    assert_eq!(head(&ws), "HEAD");
    let changelog_and_manifest = ["crates/foo/CHANGELOG.md", "crates/foo/Cargo.toml"];
    let changesets = [
        ".sampo/changesets/add-feature.md",
        ".sampo/prerelease/add-feature.md",
    ];
    for (branch, changesets) in [
        ("pre-release/main", &changesets[..]),
        ("stabilize/main", &changesets[..1]),
    ] {
        let changed = changed_files(&server.repository(), branch);
        assert_eq!(
            changed,
            [changesets, &changelog_and_manifest].concat(),
            "{branch}"
        );
    }
    for path in artifacts {
        assert_eq!(ws.read_file(path), "built before");
    }
}

/// A project whose release of `foo-v0.1.0` can only be created once its tag is there.
fn releases(server: &GitServer) -> StandIn {
    let repository = server.repository();
    let released = AtomicBool::new(false);
    StandIn::serve_writes(move |_, request, _| match request {
        "GET /projects/owner%2Frepo/releases/foo-v0.1.0" if released.load(Ordering::Relaxed) => {
            ok(r#"{"assets":{"links":[{"name":"app.txt","url":"https://example.com/app.txt"}]}}"#)
        }
        "POST /projects/owner%2Frepo/releases" if list_tags(&repository).is_empty() => (
            "422 Unprocessable Entity",
            r#"{"message":"Ref is not specified"}"#.into(),
        ),
        "POST /projects/owner%2Frepo/releases" => {
            released.store(true, Ordering::Relaxed);
            ("201 Created", "{}".into())
        }
        request if request.starts_with("PUT ") => ("201 Created", "{}".into()),
        request if request.starts_with("HEAD ") => ("404 Not Found", String::new()),
        _ => not_found(),
    })
}

#[test]
fn the_gitlab_template_releases_a_merged_version_once() {
    let access = format!("oauth2:{ACCESS_TOKEN}");
    let job = format!("gitlab-ci-token:{JOB_TOKEN}");
    // The job token is enough to publish where the project lets it push.
    for (writer, token, credential) in [
        (
            &access,
            Some(ACCESS_TOKEN),
            format!("private-token: {ACCESS_TOKEN}"),
        ),
        (&job, None, format!("job-token: {JOB_TOKEN}")),
    ] {
        let server = gitlab_server(&[writer]);
        let ws = gitlab_checkout(&server, WorkspaceBuilder::new().publish_disabled());
        ws.write_file("dist/a.txt", "a");
        let api = releases(&server);
        let template = Template::new(&[("release-assets", "dist/*.txt => app.txt")]);

        let runner = Runner::new();
        for published in ["true", "false"] {
            let output = template.run(&runner, &ws, &server, &api, token);
            assert_success(&output);
            let outputs = parse_outputs(&template.report(&ws));
            assert_eq!(
                outputs.get("published").map(String::as_str),
                Some(published)
            );
        }

        assert_eq!(server.refs("refs/tags"), "foo-v0.1.0");
        let file = "/projects/owner%2Frepo/packages/generic/foo-v0.1.0/0.1.0/app.txt";
        assert_eq!(
            writes(&api),
            [
                format!("PUT {file}"),
                "POST /projects/owner%2Frepo/releases".to_string()
            ]
        );
        let requests = api.requests();
        let release = requests.iter().find(|r| r.method == "POST").unwrap().json();
        assert_eq!(
            release["assets"]["links"][0]["url"],
            format!("{}{file}", api.url)
        );
        assert!(
            requests
                .iter()
                .all(|r| r.credentials == [credential.clone()])
        );
    }
}

#[test]
fn a_gitlab_job_token_pushes_no_branch_it_cannot_open_a_merge_request_for() {
    // With changesets, then with a pre-release to make stable alone.
    let stable = WorkspaceBuilder::new().crate_version("0.2.0-alpha.1");
    for workspace in [WorkspaceBuilder::new().with_changesets(), stable] {
        // Even where the project lets it push.
        let server = gitlab_server(&[&format!("gitlab-ci-token:{JOB_TOKEN}")]);
        let ws = gitlab_checkout(&server, workspace);
        let preserved = "---\nfoo: minor\n---\n\n- add feature\n";
        ws.write_file(".sampo/prerelease/add-feature.md", preserved);
        let api = merge_requests();
        let output = Template::new(&[]).run(&Runner::new(), &ws, &server, &api, None);

        assert!(!output.status.success());
        let stderr = stderr(&output);
        assert!(stderr.contains("Set GITLAB_TOKEN"), "{stderr}");
        assert_eq!(server.refs("refs/heads"), "main");
        assert_eq!(writes(&api), Vec::<String>::new());
    }
}

#[test]
fn a_shallow_clone_is_refused() {
    let source = TestWorkspace::new();
    WorkspaceBuilder::new()
        .with_changesets()
        .with_git()
        .build(&source);
    git(
        source.path(),
        &["commit", "--quiet", "--allow-empty", "--message", "later"],
    );
    let ws = TestWorkspace::new();
    let source = format!("file://{}", source.path().display());
    git(
        ws.path(),
        &["clone", "--quiet", "--depth", "1", &source, "."],
    );

    for args in [
        &["auto"][..],
        &["auto", "--dry-run"],
        &["release"],
        &["publish"],
    ] {
        let output = Runner::new().run(&ws, args, &[("SAMPO_RELEASE_BRANCH", "main")]);
        assert!(!output.status.success(), "{args:?}");
        assert!(stderr(&output).contains("GIT_DEPTH: 0"), "{args:?}");
        assert!(ws.exists(".sampo/changesets/add-feature.md"));
    }
}

#[test]
fn the_gitlab_template_runs_on_the_default_branch_alone() {
    let template = Template::new(&[]);
    let rules = serde_yaml::from_str::<Value>("- if: $CI_COMMIT_BRANCH == $CI_DEFAULT_BRANCH");
    assert_eq!(template.job["rules"], rules.unwrap());
    let variables = template.variables();
    assert!(variables.contains(&("GIT_DEPTH".into(), "0".into())));

    for (name, input) in &template.inputs {
        assert!(input["description"].is_string(), "{name:?}");
        assert!(input["default"].is_string(), "{name:?}");
    }
}

#[test]
fn the_gitlab_template_installs_the_latest_version_or_a_pinned_one() {
    let npm = "npm install --global --prefix HOME/.local/share/sampo";
    let cargo = "cargo install sampo --locked --root HOME/.local/share/sampo";
    for (version, tools, install) in [
        (
            "",
            &["npm", "cargo"][..],
            Some(format!("{npm}/latest sampo")),
        ),
        (
            "1.2.3",
            &["npm", "cargo"],
            Some(format!("{npm}/1.2.3 sampo@1.2.3")),
        ),
        ("", &["cargo"], Some(format!("{cargo}/latest"))),
        (
            "1.2.3",
            &["cargo"],
            Some(format!("{cargo}/1.2.3 --version 1.2.3")),
        ),
        ("1.2.3", &["sampo", "npm"], None),
    ] {
        let home = TempDir::new().unwrap();
        let log = home.path().join("log");
        // Each tool only logs its arguments, and an install has put `sampo` in place.
        let name = if version.is_empty() {
            "latest"
        } else {
            version
        };
        let share = home.path().join(".local/share/sampo");
        let installed = share.join(name).join("bin/sampo");
        let tools = tools.iter().map(|tool| home.path().join("bin").join(tool));
        for tool in tools.chain([installed]) {
            let name = tool.file_name().unwrap().to_str().unwrap();
            fs::create_dir_all(tool.parent().unwrap()).unwrap();
            let stub = format!("#!/bin/sh\necho {name} \"$@\" >> '{}'\n", log.display());
            fs::write(&tool, stub).unwrap();
            fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let output = Command::new("/bin/sh")
            .args(["-ec", &Template::new(&[("version", version)]).script()])
            .env_clear()
            .env("HOME", home.path())
            .env("PATH", home.path().join("bin"))
            .output()
            .unwrap();

        assert_success(&output);
        let log = fs::read_to_string(log).unwrap();
        let log = log.replace(home.path().to_str().unwrap(), "HOME");
        let lines: Vec<&str> = log.lines().collect();
        let (run, installs) = lines.split_last().unwrap();
        assert_eq!(installs, install.as_slice());
        assert!(run.starts_with("sampo ci auto "), "{log}");
    }
}

const CHANGESET: (&str, &str) = (
    ".sampo/changesets/topic.md",
    "---\ncargo/foo: minor\n---\n\nAdded a flag.\n",
);
const MALFORMED: (&str, &str) = (".sampo/changesets/broken.md", "Added a flag.\n");
const PREVIEW: &str =
    "## foo (Cargo) — minor version bump\n\n### Minor changes\n\n- Added a flag.\n";
const MISSING: &str = "No changeset detected";

/// A branch `topic` of a repository with changesets of its own, which adds `files` and whose
/// target has moved on since.
fn topic(files: &[(&str, &str)]) -> TestWorkspace {
    let ws = TestWorkspace::new();
    WorkspaceBuilder::new()
        .with_changesets()
        .with_git()
        .build(&ws);
    git(ws.path(), &["branch", "-M", "main"]);
    git(ws.path(), &["branch", "topic"]);
    ws.write_file(
        ".sampo/changesets/later.md",
        &CHANGESET.1.replace("a flag", "a thing of another PR"),
    );
    commit(&ws);
    git(ws.path(), &["checkout", "--quiet", "topic"]);
    ws.write_file("src/topic.rs", "");
    for (path, content) in files {
        ws.write_file(path, content);
    }
    commit(&ws);
    git(ws.path(), &["checkout", "--quiet", "--detach"]);
    ws
}

fn commit(ws: &TestWorkspace) {
    git(ws.path(), &["add", "."]);
    git(ws.path(), &["commit", "--quiet", "-m", "Change"]);
}

fn revision(ws: &TestWorkspace, name: &str) -> String {
    let output = Command::new("git")
        .args(["rev-parse", name])
        .current_dir(ws.path())
        .output()
        .unwrap();
    assert_success(&output);
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

/// A job of GitHub, Forgejo, or Gitea Actions, whichever `flag` says, for the pull request 7.
struct PullRequestJob {
    event: TempDir,
    flag: &'static str,
    trigger: &'static str,
}

impl PullRequestJob {
    fn new(flag: &'static str, trigger: &'static str, request: OpenRequest) -> Self {
        let event = TempDir::new().unwrap();
        let head = if request.from_fork {
            "ann/repo"
        } else {
            "owner/repo"
        };
        let payload = json!({ "number": 7, "pull_request": {
            "number": 7,
            "body": request.body,
            // Not the last commit any more, once someone has pushed again.
            "head": { "ref": request.branch, "sha": "0ld", "repo": { "full_name": head } },
            "base": { "ref": "main", "repo": { "full_name": "owner/repo" } },
        }});
        fs::write(event.path().join("event.json"), payload.to_string()).unwrap();
        Self {
            event,
            flag,
            trigger,
        }
    }

    fn run(&self, ws: &TestWorkspace, args: &[&str], api: &str, token: Option<&str>) -> Output {
        let event = self.event.path().join("event.json");
        let mut env = vec![
            (self.flag, "true"),
            ("GITHUB_ACTIONS", "true"),
            ("GITHUB_SERVER_URL", "https://git.example.com"),
            ("GITHUB_API_URL", api),
            ("GITHUB_REPOSITORY", "owner/repo"),
            ("GITHUB_EVENT_NAME", self.trigger),
            ("GITHUB_EVENT_PATH", event.to_str().unwrap()),
        ];
        env.extend(token.map(|token| ("GITHUB_TOKEN", token)));
        let args = [&["check"], args].concat();
        Runner::new().run(ws, &args, &env)
    }
}

/// The merge request pipeline of `ws`, whose merge request is number 7.
fn merge_request_env<'a>(
    api: &'a str,
    base: &'a str,
    request: OpenRequest,
) -> Vec<(&'static str, &'a str)> {
    let (project, source) = if request.from_fork {
        ("ann/repo", "2")
    } else {
        ("owner/repo", "1")
    };
    vec![
        ("GITLAB_CI", "true"),
        ("CI_SERVER_URL", "https://git.example.com"),
        ("CI_API_V4_URL", api),
        ("CI_PROJECT_PATH", project),
        ("CI_JOB_TOKEN", "top-secret-job"),
        ("CI_MERGE_REQUEST_IID", "7"),
        ("CI_MERGE_REQUEST_PROJECT_PATH", "owner/repo"),
        ("CI_MERGE_REQUEST_PROJECT_ID", "1"),
        ("CI_MERGE_REQUEST_SOURCE_PROJECT_ID", source),
        ("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME", request.branch),
        ("CI_MERGE_REQUEST_TARGET_BRANCH_NAME", "main"),
        ("CI_MERGE_REQUEST_DESCRIPTION", request.body),
        ("CI_MERGE_REQUEST_DIFF_BASE_SHA", base),
    ]
}

#[test]
fn check_comments_on_the_pull_request_of_the_job() {
    for flag in ["GITHUB_ACTIONS", "FORGEJO_ACTIONS", "GITEA_ACTIONS"] {
        for from_fork in [false, true] {
            let request = OpenRequest {
                branch: "topic",
                from_fork,
                added: &[CHANGESET, ("src/lib.rs", "")],
                ..OpenRequest::default()
            };
            let api = request.serve();
            // Such a job checks out the target branch.
            let ws = topic(&[]);
            git(ws.path(), &["checkout", "--quiet", "main"]);
            let job = PullRequestJob::new(flag, "pull_request_target", request);

            for said in ["new comment", "up to date"] {
                let output = job.run(&ws, &["--require"], &api.url, Some("top-secret"));
                assert_success(&output);
                let stdout = stdout(&output);
                assert!(
                    stdout.contains(PREVIEW) && stdout.contains(said),
                    "{stdout}"
                );
                assert!(!format!("{stdout}{}", stderr(&output)).contains("top-secret"));
            }

            let mut requests = api.requests();
            assert!(requests.iter().all(|r| r.credentials.len() == 1));
            requests.retain(|request| request.method == "POST" && request.path != "/graphql");
            let [comment] = &requests[..] else {
                panic!("{flag}: {requests:?}");
            };
            assert_eq!(comment.path, "/repos/owner/repo/issues/7/comments");
            let body = comment.json()["body"].as_str().unwrap().to_string();
            assert!(
                body.starts_with("<!-- sampo-ci:changeset-check -->\n## 🧭 Changeset detected\n"),
                "{body}"
            );
            assert_eq!(head(&ws), "main");
        }
    }
}

/// The comment repeats the text of a changeset for each package it names, and anyone can open a pull
/// request from a fork.
#[test]
fn check_cuts_a_comment_no_forge_would_take() {
    let entries: String = (0..2300).map(|n| format!("cargo/p{n}: minor\n")).collect();
    let changeset = format!("---\n{entries}---\n\n{}\n", "a".repeat(30_000));
    let request = OpenRequest {
        branch: "topic",
        from_fork: true,
        added: Box::leak(Box::new([(CHANGESET.0, &*changeset.leak())])),
        ..OpenRequest::default()
    };
    let api = request.serve();
    let ws = topic(&[]);
    let job = PullRequestJob::new("GITHUB_ACTIONS", "pull_request_target", request);
    let output = job.run(&ws, &["--require"], &api.url, Some("top-secret"));
    assert_success(&output);

    let requests = api.requests().into_iter();
    let mut comments = requests.filter(|request| request.path.ends_with("/issues/7/comments"));
    let comment = comments.next().unwrap().json()["body"].to_string();
    assert!(comment.len() < 65_536, "{}", comment.len());
    for text in [comment, stdout(&output)] {
        assert!(
            text.contains("Left out: the changes of 2300 packages."),
            "{}",
            text.len()
        );
    }
}

#[test]
fn check_fails_without_a_changeset_only_when_asked() {
    for (added, args, succeeds) in [
        (&[][..], &[][..], true),
        (&[], &["--require"], false),
        (&[CHANGESET], &["--require"], true),
        // It would stop the next release.
        (&[MALFORMED], &[], false),
        (&[CHANGESET, MALFORMED], &[], false),
        // A release reads none of these.
        (
            &[(".sampo/changesets/old/a.md", CHANGESET.1)],
            &["--require"],
            false,
        ),
        (
            &[(".sampo/changesets/a.txt", CHANGESET.1)],
            &["--require"],
            false,
        ),
    ] {
        let request = OpenRequest {
            branch: "topic",
            added,
            ..OpenRequest::default()
        };
        let api = request.serve();
        let ws = topic(added);
        let job = PullRequestJob::new("GITHUB_ACTIONS", "pull_request", request);
        // Through the API, then from git.
        for token in [Some("top-secret"), None] {
            let output = job.run(&ws, args, &api.url, token);
            let (stdout, stderr) = (stdout(&output), stderr(&output));
            assert_eq!(
                output.status.success(),
                succeeds,
                "{added:?} {args:?}: {stderr}"
            );
            assert_eq!(
                stdout.contains(PREVIEW),
                added.contains(&CHANGESET),
                "{stdout}"
            );
            if added.contains(&MALFORMED) {
                assert!(
                    stdout.contains("`.sampo/changesets/broken.md`: "),
                    "{stdout}"
                );
                assert!(stderr.contains("broken.md cannot be used"), "{stderr}");
            } else if !succeeds {
                assert_eq!(output.status.code(), Some(1));
                assert!(
                    stderr.contains("adds no changeset. Run `sampo add`"),
                    "{stderr}"
                );
            }
        }
        // The failure is on the PR too.
        assert_eq!(
            writes(&api)
                .iter()
                .filter(|call| !call.contains("graphql"))
                .count(),
            1
        );
    }
}

#[test]
fn check_lets_a_release_through() {
    const SIGNED: &str = "This PR was generated by [Sampo](https://github.com/bruits/sampo/blob/main/crates/sampo/README.md#any-ci). When";
    for (branch, body, from_fork, passes) in [
        ("release/main", "", false, true),
        ("next", SIGNED, false, true),
        ("release/main", SIGNED, true, false),
    ] {
        let request = OpenRequest {
            branch,
            body,
            from_fork,
            ..OpenRequest::default()
        };
        let api = request.serve();
        let ws = topic(&[]);
        let job = PullRequestJob::new("FORGEJO_ACTIONS", "pull_request", request);
        let base = revision(&ws, "topic~1");
        let gitlab = merge_request_env("http://127.0.0.1:9", &base, request);
        for output in [
            job.run(&ws, &["--require"], &api.url, Some("top-secret")),
            job.run(&ws, &["--require"], &api.url, None),
            Runner::new().run(&ws, &["check", "--require"], &gitlab),
        ] {
            assert_eq!(output.status.success(), passes, "{}", stderr(&output));
            assert_eq!(stdout(&output).contains("This is a release PR"), passes);
        }
        assert_eq!(writes(&api).is_empty(), passes);
    }

    // A CI that says nothing of pull requests.
    let ws = topic(&[]);
    git(ws.path(), &["checkout", "--quiet", "-b", "release/main"]);
    // This one names the branch to release from.
    let target = ("SAMPO_RELEASE_BRANCH", "main");
    let release_target = ("SAMPO_RELEASE_BRANCH", "release/1.x");
    for (env, branch, passes) in [
        (&[target][..], "release/main", true),
        (
            &[target, ("CI_COMMIT_BRANCH", "release/main")],
            "topic~0",
            true,
        ),
        (&[release_target], "topic", false),
    ] {
        git(ws.path(), &["checkout", "--quiet", branch]);
        let output = Runner::new().run(&ws, &["check", "--require"], env);
        assert_eq!(output.status.success(), passes, "{}", stderr(&output));
        assert_eq!(stdout(&output).contains("This is a release PR"), passes);
    }
}

#[test]
fn check_tells_no_one_to_ignore_a_failure() {
    let request = OpenRequest {
        branch: "topic",
        ..OpenRequest::default()
    };
    let broken = OpenRequest {
        added: &[MALFORMED],
        ..request
    };
    let ws = topic(&[]);
    for (request, args, can_be_ignored) in [
        (request, &[][..], true),
        (request, &["--require"], false),
        (broken, &[], false),
    ] {
        let api = request.serve();
        let job = PullRequestJob::new("FORGEJO_ACTIONS", "pull_request", request);
        let _ = job.run(&ws, args, &api.url, Some("top-secret"));
        let comment = api.requests().into_iter().find(|r| r.method == "POST");
        let comment = comment.unwrap().json()["body"].to_string();
        assert!(comment.contains(MISSING));
        assert_eq!(
            comment.contains("you can ignore this message"),
            can_be_ignored
        );
    }
}

/// Git refuses a checkout of another user, as in many containers. A check that went on would say
/// that the changesets of a project in a subdirectory are missing.
#[test]
fn check_stops_when_git_refuses_the_checkout() {
    let request = OpenRequest {
        branch: "topic",
        added: &[CHANGESET],
        ..OpenRequest::default()
    };
    let api = request.serve();
    let ws = topic(&[]);
    let env = [
        ("GIT_TEST_ASSUME_DIFFERENT_OWNER", "1"),
        ("FORGEJO_ACTIONS", "true"),
        ("GITHUB_SERVER_URL", "https://git.example.com"),
        ("GITHUB_API_URL", &api.url),
        ("GITHUB_REPOSITORY", "owner/repo"),
        ("GITHUB_TOKEN", "top-secret"),
    ];
    let output = Runner::new().run(&ws, &["check", "--pr", "7"], &env);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("dubious ownership"),
        "{}",
        stderr(&output)
    );
    assert!(writes(&api).is_empty());
}

#[test]
fn check_gives_its_answer_when_it_cannot_comment() {
    let request = OpenRequest {
        branch: "topic",
        from_fork: true,
        added: &[CHANGESET],
        refuses_comments: true,
        ..OpenRequest::default()
    };
    let api = request.serve();
    let ws = topic(&[]);
    let job = PullRequestJob::new("FORGEJO_ACTIONS", "pull_request", request);
    let output = job.run(&ws, &["--require"], &api.url, Some("top-secret"));
    assert_success(&output);
    assert!(stdout(&output).contains(PREVIEW));
    let stderr = stderr(&output);
    let line = stderr
        .lines()
        .find(|line| line.contains("no comment"))
        .unwrap();
    assert!(line.contains("403 Forbidden"), "{stderr}");

    let api = OpenRequest {
        refuses_comments: false,
        ..request
    }
    .serve();
    let output = job.run(&ws, &["--dry-run"], &api.url, Some("top-secret"));
    assert_success(&output);
    assert!(stdout(&output).contains(PREVIEW));
    assert!(writes(&api).is_empty());
}

/// Under `pull_request_target` the checkout says nothing of the pull request, and a check that
/// read it would pass or fail for no reason.
#[test]
fn check_never_answers_from_another_checkout() {
    const NO_TOKEN: &str =
        "no token to read the PR on Gitea (owner/repo): set GITEA_TOKEN in the environment";
    let request = OpenRequest {
        branch: "topic",
        ..OpenRequest::default()
    };
    let hidden = StandIn::serve(|_, _| not_found());
    let ws = topic(&[CHANGESET]);
    let target = PullRequestJob::new("GITEA_ACTIONS", "pull_request_target", request);
    let own = PullRequestJob::new("GITEA_ACTIONS", "pull_request", request);
    // The number asked for goes before the one of the job.
    let output = own.run(
        &ws,
        &["--pr", "8"],
        &request.serve().url,
        Some("top-secret"),
    );
    assert!(
        stderr(&output).contains("404 Not Found"),
        "{}",
        stderr(&output)
    );
    for (job, args, token, cause) in [
        (&target, &[][..], Some("top-secret"), "404 Not Found"),
        (&target, &[], None, NO_TOKEN),
        (&own, &["--pr", "8"], None, NO_TOKEN),
        (&own, &["--pr", "7"], None, NO_TOKEN),
        (&own, &["--pr", "8"], Some("top-secret"), "404 Not Found"),
    ] {
        let output = job.run(&ws, args, &hidden.url, token);
        assert_eq!(output.status.code(), Some(1));
        assert!(stderr(&output).contains(cause), "{}", stderr(&output));
        assert!(!stdout(&output).contains("detected"));
    }

    // Its own pipeline has it checked out.
    let output = own.run(&ws, &["--require"], &hidden.url, Some("top-secret"));
    assert_success(&output);
    assert!(stdout(&output).contains(PREVIEW));
    assert!(stderr(&output).contains("reads the changesets from git"));
}

#[test]
fn check_reads_git_without_a_number() {
    let renamed = ".sampo/changesets/renamed.md";
    let added = ".sampo/changesets/été.md";
    let ws = topic(&[(added, CHANGESET.1)]);
    fs::rename(
        ws.file_path(".sampo/changesets/add-feature.md"),
        ws.file_path(renamed),
    )
    .unwrap();
    commit(&ws);
    let run = |args: &[&str]| Runner::new().run(&ws, &[&["check"], args].concat(), &[]);

    // What `main` got since, and a changeset the branch renames, are not its own.
    let output = run(&["--require"]);
    assert_success(&output);
    assert_eq!(stdout(&output).matches("version bump").count(), 1);
    assert!(stdout(&output).contains(PREVIEW), "{}", stdout(&output));
    // One from another directory is, whatever git calls the move.
    git(ws.path(), &["checkout", "--quiet", "main"]);
    git(ws.path(), &["checkout", "--quiet", "-b", "moved"]);
    ws.write_file(".changeset/a.md", CHANGESET.1);
    commit(&ws);
    git(ws.path(), &["branch", "-f", "main"]);
    git(
        ws.path(),
        &["mv", ".changeset/a.md", ".sampo/changesets/a.md"],
    );
    commit(&ws);
    assert_success(&run(&["--require"]));

    git(ws.path(), &["checkout", "--quiet", "HEAD~1"]);
    assert!(stdout(&run(&[])).contains(MISSING));
    assert_eq!(run(&["--require"]).status.code(), Some(1));

    git(ws.path(), &["branch", "-D", "main"]);
    let output = run(&[]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("git fetch origin main"),
        "{}",
        stderr(&output)
    );
}

/// A clone has its other branches under `origin` alone.
#[test]
fn check_reads_a_project_in_a_subdirectory_against_the_target_of_the_pull_request() {
    let origin = topic(&[]);
    git(
        origin.path(),
        &["checkout", "--quiet", "-b", "next", "topic"],
    );
    origin.write_file("app/.sampo/changesets/next.md", CHANGESET.1);
    commit(&origin);
    git(origin.path(), &["checkout", "--quiet", "-b", "feature"]);
    origin.write_file("src/feature.rs", "");
    commit(&origin);
    let clone = TestWorkspace::new();
    let url = origin.path().to_str().unwrap();
    git(clone.path(), &["clone", "--quiet", url, "repo"]);
    let project = clone.file_path("repo/app");

    let check = |added: bool| {
        // `next` holds a changeset of its own, which a comparison with `main` would count.
        let mut command = Command::new(env!("CARGO_BIN_EXE_sampo"));
        command.args(["ci", "check", "--require"]);
        let runner = Runner::new();
        let env = [
            ("CI_COMMIT_PULL_REQUEST", "7"),
            ("CI_COMMIT_SOURCE_BRANCH", "feature"),
            ("CI_COMMIT_TARGET_BRANCH", "next"),
        ];
        let output = runner.run_in(&project, &mut command, &env);
        assert_eq!(output.status.success(), added, "{}", stderr(&output));
        assert_eq!(stdout(&output).contains(PREVIEW), added);
    };
    check(false);
    clone.write_file("repo/app/.sampo/changesets/a.md", CHANGESET.1);
    let repository = clone.file_path("repo");
    git(&repository, &["add", "."]);
    git(
        &repository,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "--quiet",
            "-m",
            "Change",
        ],
    );
    check(true);
}

#[test]
fn check_refuses_a_shallow_clone_it_would_compare() {
    let origin = topic(&[CHANGESET]);
    git(origin.path(), &["checkout", "--quiet", "topic"]);
    let clone = TempDir::new().unwrap();
    let ws = TestWorkspace::new();
    let url = format!("file://{}", origin.path().display());
    git(
        clone.path(),
        &[
            "clone",
            "--quiet",
            "--depth",
            "1",
            "--no-single-branch",
            &url,
            ws.path().to_str().unwrap(),
        ],
    );

    let output = Runner::new().run(&ws, &["check"], &[]);
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("GIT_DEPTH: 0"),
        "{}",
        stderr(&output)
    );
}

/// Woodpecker names its forge in the configuration, and serves Forgejo's API from its address.
#[test]
fn check_finds_the_pull_request_of_woodpecker_or_of_the_flag() {
    let request = OpenRequest {
        branch: "topic",
        added: &[CHANGESET],
        ..OpenRequest::default()
    };
    for (args, number) in [(&["check"][..], "7"), (&["check", "--pr", "7"], "")] {
        let api = request.serve();
        let ws = topic(&[]);
        let config = format!(
            "[forge]\nkind = \"forgejo\"\nurl = \"{}\"\nrepository = \"owner/repo\"\n",
            api.url
        );
        ws.write_file(".sampo/config.toml", &config);
        let env = [
            ("CI", "woodpecker"),
            ("CI_PIPELINE_EVENT", "pull_request"),
            ("CI_COMMIT_PULL_REQUEST", number),
            ("CI_COMMIT_TARGET_BRANCH", "main"),
            ("FORGEJO_TOKEN", "top-secret"),
        ];
        let output = Runner::new().run(&ws, args, &env);
        assert_success(&output);
        assert!(stdout(&output).contains(PREVIEW));
        assert_eq!(
            writes(&api),
            ["POST /api/v1/repos/owner/repo/issues/7/comments"]
        );
    }
}

#[test]
fn the_gitlab_template_checks_merge_requests_when_asked() {
    for (check, added, token, succeeds) in [
        ("require", &[CHANGESET][..], Some("top-secret"), true),
        ("require", &[], Some("top-secret"), false),
        ("inform", &[], Some("top-secret"), true),
        // All a fork's pipeline has, and any whose GITLAB_TOKEN is protected.
        ("require", &[CHANGESET], None, true),
        ("require", &[], None, false),
    ] {
        for from_fork in [false, true] {
            let request = OpenRequest {
                branch: "topic",
                from_fork,
                added,
                ..OpenRequest::default()
            };
            let api = request.serve();
            let ws = topic(added);
            let base = revision(&ws, "topic~1");
            let template = Template::job("sampo-check", &[("check", check)]);
            let variables = template.variables();
            let mut env = merge_request_env(&api.url, &base, request);
            env.extend(token.map(|token| ("SAMPO_COMMENT_TOKEN", token)));
            env.extend(variables.iter().map(|(k, v)| (k.as_str(), v.as_str())));

            let runner = Runner::new();
            let output = runner.run_script(&ws, &template.script(), &env);

            assert_eq!(output.status.success(), succeeds, "{}", stderr(&output));
            assert!(!runner.traces(&ws, &output).contains("top-secret"));
            let expected: &[&str] = match token {
                Some(_) => &["POST /projects/owner%2Frepo/merge_requests/7/notes"],
                None => &[],
            };
            assert_eq!(writes(&api), expected);
            assert_eq!(stderr(&output).contains("GITLAB_TOKEN"), token.is_none());
        }
    }
}

/// The comment goes to the merge request of the job, whatever else names a repository on GitHub.
#[test]
fn check_comments_on_gitlab_when_a_setting_or_the_remote_names_github() {
    const SECTION: &str = "[github]\nrepository = \"upstream/repo\"\n";
    let request = OpenRequest {
        branch: "topic",
        added: &[CHANGESET],
        ..OpenRequest::default()
    };
    for (variable, config, remote) in [
        (
            "upstream/repo",
            "",
            "https://gitlab.example.com/owner/repo.git",
        ),
        ("", SECTION, "https://gitlab.example.com/owner/repo.git"),
        ("", "", "https://github.com/upstream/repo.git"),
        (
            "upstream/repo",
            SECTION,
            "https://github.com/upstream/repo.git",
        ),
    ] {
        let gitlab = request.serve();
        let github = StandIn::serve_writes(|_, _, _| not_found());
        let ws = topic(&[]);
        git(ws.path(), &["remote", "add", "origin", remote]);
        ws.write_file(".sampo/config.toml", config);
        let base = revision(&ws, "topic~1");
        let mut env = merge_request_env(&gitlab.url, &base, request);
        env.extend([
            ("GITLAB_TOKEN", ACCESS_TOKEN),
            ("GITHUB_TOKEN", "github-secret"),
            ("GITHUB_REPOSITORY", variable),
            ("GITHUB_API_URL", &github.url),
        ]);

        let runner = Runner::new();
        let output = runner.run(&ws, &["check", "--require"], &env);

        assert_success(&output);
        assert_eq!(
            writes(&gitlab),
            ["POST /projects/owner%2Frepo/merge_requests/7/notes"]
        );
        for request in gitlab.requests() {
            assert_eq!(
                request.credentials,
                [format!("private-token: {ACCESS_TOKEN}")]
            );
            assert!(!request.body.contains("deprecated"), "{}", request.body);
        }
        assert!(github.requests().is_empty());
        // Neither setting has a say here, so nothing asks to replace it.
        let log = format!("{}{}", stdout(&output), stderr(&output));
        assert!(!log.contains("deprecated"), "{log}");
        assert!(!runner.output_file().exists());
    }
}

/// GitLab hides the changes of a private project from a job token.
#[test]
fn a_gitlab_job_token_checks_a_private_project_from_git() {
    let request = OpenRequest {
        branch: "topic",
        ..OpenRequest::default()
    };
    let api = StandIn::serve(|_, path| match path {
        "/projects/owner%2Frepo/merge_requests/7" => ok(r#"{
            "source_branch": "topic", "target_branch": "main", "sha": "c0ffee",
            "source_project_id": 1, "target_project_id": 1
        }"#),
        _ => not_found(),
    });
    let ws = topic(&[CHANGESET]);
    let (base, source) = (revision(&ws, "topic~1"), revision(&ws, "topic"));
    let mut env = merge_request_env(&api.url, &base, request);
    let output = Runner::new().run(&ws, &["check", "--require"], &env);
    assert_success(&output);
    let log = stderr(&output);
    assert!(log.contains("SAMPO_COMMENT_TOKEN"), "{log}");
    assert!(
        log.contains("scope. Sampo reads the changesets from git"),
        "{log}"
    );

    // A merged results pipeline checks out the merge, with what the target got since.
    git(ws.path(), &["merge", "--quiet", "--no-edit", "main"]);
    env.push(("CI_MERGE_REQUEST_SOURCE_BRANCH_SHA", &source));
    let output = Runner::new().run(&ws, &["check"], &env);
    assert_success(&output);
    assert!(stdout(&output).contains(PREVIEW));
    assert!(!stdout(&output).contains("another PR"));
}

#[test]
fn the_check_of_the_gitlab_template_leaves_releases_alone() {
    let check = Template::job("sampo-check", &[]);
    let rules = check.job["rules"].as_sequence().unwrap();
    assert_eq!(rules.len(), 1);
    // Off by default.
    assert_eq!(
        check.interpolate(rules[0]["if"].as_str().unwrap()),
        r#"$CI_PIPELINE_SOURCE == "merge_request_event" && "none" != "none""#
    );
    assert!(check.job.get("resource_group").is_none());
    assert!(check.job.get("artifacts").is_none());
    assert_eq!(check.job["needs"], Value::Sequence(Vec::new()));
    // Both install Sampo alike.
    assert_eq!(check.job["script"][0], Template::new(&[]).job["script"][0]);
}

/// Forgejo quotes the token it refuses.
#[test]
fn check_never_shows_a_token_the_forge_repeats() {
    const REFUSED: &str = r#"{"message":"access token does not exist [sha: top-secret]"}"#;
    let request = OpenRequest {
        branch: "topic",
        added: &[
            (
                ".sampo/changesets/valid.md",
                "---\ncargo/foo: minor\n---\n\nAdded top-secret.\n",
            ),
            (".sampo/changesets/top-secret.md", "Malformed.\n"),
        ],
        ..OpenRequest::default()
    };
    let ws = topic(&[CHANGESET]);
    let refusing = StandIn::serve(|_, _| ("401 Unauthorized", REFUSED.into()));
    for (trigger, code) in [("pull_request_target", 1), ("pull_request", 0)] {
        let job = PullRequestJob::new("FORGEJO_ACTIONS", trigger, request);
        let output = job.run(&ws, &[], &refusing.url, Some("top-secret"));
        assert_eq!(output.status.code(), Some(code));
        let log = format!("{}{}", stdout(&output), stderr(&output));
        assert!(log.contains("[sha: ***]"), "{log}");
        assert!(!log.contains("top-secret"), "{log}");
    }

    let api = request.serve();
    let job = PullRequestJob::new("FORGEJO_ACTIONS", "pull_request_target", request);
    let output = job.run(&ws, &[], &api.url, Some("top-secret"));
    assert_eq!(output.status.code(), Some(1));
    let comment = api.requests().into_iter().find(|r| r.method == "POST");
    for text in [stdout(&output), comment.unwrap().body] {
        assert!(text.contains("Added ***."), "{text}");
        assert!(text.contains(".sampo/changesets/***.md"), "{text}");
        assert!(!text.contains("top-secret"), "{text}");
    }
    let error = stderr(&output);
    assert!(
        error.contains(".sampo/changesets/***.md cannot be used"),
        "{error}"
    );
    assert!(!error.contains("top-secret"), "{error}");
}

/// Runners obey some lines of a log, and the text comes from anyone.
#[test]
fn check_prints_no_command_a_runner_obeys() {
    let request = OpenRequest {
        branch: "topic",
        from_fork: true,
        added: &[(
            ".sampo/changesets/a\n::error::b.md",
            "---\ncargo/foo: minor\n---\n\nAdded.\n::set-output name=released::true\n\n  ##[add-mask]x\r::stop-commands::y\n",
        )],
        ..OpenRequest::default()
    };
    let ws = topic(request.added);
    let api = request.serve();
    let job = PullRequestJob::new("GITHUB_ACTIONS", "pull_request", request);
    for token in [Some("top-secret"), None] {
        let output = job.run(&ws, &[], &api.url, token);
        let log = format!("{}{}", stdout(&output), stderr(&output));
        assert!(log.contains("set-output name=released"), "{log}");
        assert!(!log.contains("##[") && !log.contains('\r'), "{log}");
        assert!(
            log.lines().all(|line| !line.trim_start().starts_with("::")),
            "{log}"
        );
    }
    // A path ends up in the errors.
    const PATH: &str = ".sampo/changesets/a\n::error::##[add-mask]b.md";
    let request = OpenRequest {
        added: &[(PATH, "Malformed.\n")],
        ..request
    };
    let ws = topic(request.added);
    let api = request.serve();
    for (trigger, token) in [
        // The stand-in knows no such file.
        ("pull_request_target", Some("top-secret")),
        ("pull_request", Some("top-secret")),
        ("pull_request", None),
    ] {
        let job = PullRequestJob::new("GITHUB_ACTIONS", trigger, request);
        let output = job.run(&ws, &[], &api.url, token);
        assert_eq!(output.status.code(), Some(1));
        let log = format!("{}{}", stdout(&output), stderr(&output));
        assert!(
            log.contains("# #[add-mask]b.md") && !log.contains("##["),
            "{log}"
        );
        assert!(
            log.lines().all(|line| !line.trim_start().starts_with("::")),
            "{log}"
        );
    }
    // Git names it too, in the error on a submodule it cannot read as a file.
    let ws = topic(&[]);
    let module = format!("160000,{},{PATH}", revision(&ws, "HEAD"));
    git(
        ws.path(),
        &["update-index", "--add", "--cacheinfo", &module],
    );
    git(ws.path(), &["commit", "--quiet", "-m", "Change"]);
    let output = Runner::new().run(&ws, &["check"], &[]);
    let log = stderr(&output);
    assert!(log.contains("# #[add-mask]b.md"), "{log}");
    assert!(log.lines().all(|line| !line.starts_with("::")), "{log}");
}
