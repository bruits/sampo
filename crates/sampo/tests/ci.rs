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
use stand_in::{StandIn, not_found, ok};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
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
        let path = std::env::var("PATH").unwrap();
        command
            .current_dir(ws.path())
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
    // Git cannot commit with a name alone.
    git(ws.path(), &["config", "--unset", "user.email"]);

    let runner = Runner::new();
    let env = [("CI_COMMIT_BRANCH", "main"), ("FORGEJO_TOKEN", "s3cret")];
    let output = runner.run(&ws, &["publish"], &env);

    assert_success(&output);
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
            &format!("AUTHORIZATION: basic {}", git_server::base64(credentials)),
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

/// The job template of `ci/gitlab`, with its default inputs unless `inputs` say otherwise.
struct Template {
    inputs: serde_yaml::Mapping,
    job: Value,
    values: Vec<(String, String)>,
}

impl Template {
    fn new(inputs: &[(&str, &str)]) -> Self {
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
            job: body["sampo"].clone(),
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
