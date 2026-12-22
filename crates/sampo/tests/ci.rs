//! `sampo ci` against a local forge and a local git server.
#![cfg(unix)]

#[path = "../../sampo-core/tests/common/ci_run.rs"]
mod ci_run;
mod git_server;
#[path = "../../sampo-core/tests/common/stand_in.rs"]
mod stand_in;

use ci_run::*;
use git_server::GitServer;
use stand_in::{StandIn, not_found, ok};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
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
        let path = std::env::var("PATH").unwrap();
        Command::new(env!("CARGO_BIN_EXE_sampo"))
            .arg("ci")
            .args(args)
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

#[test]
fn a_gitlab_job_pushes_as_the_access_token() {
    // GitLab CI leaves in the URL a job token, which can read and not push by default.
    let job = "gitlab-ci-token:j0b";
    let server = GitServer::start(&["oauth2:s3cret"], &[job]);
    const JOB: [(&str, &str); 4] = [
        ("GITLAB_CI", "true"),
        ("CI_PROJECT_PATH", "owner/repo"),
        ("CI_COMMIT_BRANCH", "main"),
        ("CI_JOB_TOKEN", "j0b"),
    ];
    fn job_on(server_url: &str) -> Vec<(&str, &str)> {
        [&JOB[..], &[("CI_SERVER_URL", server_url)]].concat()
    }
    let env = job_on(server.url.as_str());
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
        let env = [
            &job_on(server.url.as_str())[..],
            &[("GITLAB_TOKEN", "s3cret")],
        ]
        .concat();
        let ws = publish_checkout(&server.remote());
        let as_job = server.url.replacen("http://", &format!("http://{job}@"), 1);
        let key = format!("url.{as_job}.{rule}");
        git(ws.path(), &["config", &key, &server.url]);
        assert_success(&Runner::new().run(&ws, &["publish"], &env));
        assert_eq!(server.credentials(), ["oauth2:s3cret"], "{rule}");
    }

    // Without one, the refusal of the job token says what to do.
    let ws = publish_checkout(&server.remote_as(job));
    let output = Runner::new().run(&ws, &["publish"], &env);
    assert!(!output.status.success());
    let stderr = stderr(&output);
    assert!(
        stderr.contains("set GITLAB_TOKEN") && stderr.contains("Allow Git push requests"),
        "{stderr}"
    );
    assert!(!stderr.contains("j0b"), "{stderr}");

    // An access token someone wrote in the URL is not the job's.
    let server = GitServer::start(&["oauth2:theirs"], &[job]);
    let env = job_on(server.url.as_str());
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
