//! The forge client against stand-ins that answer as each forge does. The shapes and statuses come
//! from GitHub's documentation, Forgejo 17.0.4 and Gitea 28.5.0 run locally, and gitlab.com's
//! public API.

use sampo_core::{Asset, Forge, ForgeClient, ForgeKind, Repository, Token};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

const KINDS: [ForgeKind; 4] = [
    ForgeKind::GitHub,
    ForgeKind::GitLab,
    ForgeKind::Forgejo,
    ForgeKind::Gitea,
];

#[derive(Debug, Clone, PartialEq)]
struct Request {
    /// `path?query`.
    path: String,
    /// The headers that carry a credential, as `name: value`.
    credentials: Vec<String>,
    accept: Vec<String>,
}

#[derive(Clone)]
struct StandIn {
    url: String,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl StandIn {
    /// Serves `answer` on a local port. It is given the address of the stand-in and
    /// `path?query`, and returns a status with a body, or with the address to redirect to.
    fn serve(answer: impl Fn(&str, &str) -> (&'static str, String) + Send + 'static) -> Self {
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
                let mut request = Request {
                    path: line.split(' ').nth(1).unwrap_or_default().to_string(),
                    credentials: Vec::new(),
                    accept: Vec::new(),
                };
                assert!(line.starts_with("GET "), "{line}");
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
                    }
                }
                let (status, body) = answer(&served.url, &request.path);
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

    fn client(&self, kind: ForgeKind, repository: &str) -> ForgeClient {
        self.client_with(kind, repository, Some(Token::Access("secret".into())))
    }

    fn client_with(&self, kind: ForgeKind, repository: &str, token: Option<Token>) -> ForgeClient {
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

    fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    fn paths(&self) -> Vec<String> {
        self.requests().into_iter().map(|r| r.path).collect()
    }
}

fn not_found() -> (&'static str, String) {
    ("404 Not Found", r#"{"message":"Not Found"}"#.into())
}

fn ok(body: impl Into<String>) -> (&'static str, String) {
    ("200 OK", body.into())
}

fn sha256(contents: &str) -> String {
    Sha256::digest(contents)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn credential(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitHub => "authorization: Bearer secret",
        ForgeKind::GitLab => "private-token: secret",
        ForgeKind::Forgejo | ForgeKind::Gitea => "authorization: token secret",
    }
}

#[test]
fn each_forge_names_the_account_behind_a_commit() {
    let forge = StandIn::serve(|_, path| match path {
        "/repos/owner/repo/commits/abc" | "/repos/owner/repo/git/commits/abc" => {
            ok(r#"{"sha":"abc","author":{"login":"ada"},"commit":{"author":{"name":"Ada"}}}"#)
        }
        // What GitHub answers for a commit it does not have.
        "/repos/owner/repo/commits/unpushed" => (
            "422 Unprocessable Entity",
            r#"{"message":"No commit found for SHA: unpushed","status":"422"}"#.into(),
        ),
        // The email of the commit belongs to no account.
        "/repos/owner/repo/commits/def" | "/repos/owner/repo/git/commits/def" => {
            ok(r#"{"sha":"def","author":null}"#)
        }
        // The newest first: one closed, and two that carried the commit to another branch.
        "/projects/group%2Fsub%2Fproject/repository/commits/abc/merge_requests" => ok(
            r#"[{"iid":1,"state":"closed","author":{"username":"bob"}},{"iid":20,"state":"merged","merged_at":"2026-12-03T00:00:00.000Z","author":{"username":"maintainer"}},{"iid":10,"state":"merged","merged_at":"2026-12-01T00:00:00.000Z","author":{"username":"ada"}},{"iid":5,"state":"merged","merged_at":"2026-12-02T00:00:00.000Z","author":{"username":"maintainer"}}]"#,
        ),
        "/projects/group%2Fsub%2Fproject/repository/commits/def/merge_requests" => {
            ok(r#"[{"iid":1,"state":"opened","author":{"username":"bob"}}]"#)
        }
        _ => not_found(),
    });
    for kind in KINDS {
        let repository = match kind {
            ForgeKind::GitLab => "group/sub/project",
            _ => "owner/repo",
        };
        let client = forge.client(kind, repository);
        let author = |sha| client.commit_author(sha).unwrap();
        assert_eq!(author("abc").as_deref(), Some("ada"), "{kind}");
        assert_eq!(author("def"), None, "{kind}");
        assert_eq!(author("unknown"), None, "{kind}");
        assert_eq!(
            forge.requests().last().unwrap().credentials,
            [credential(kind)]
        );
    }
    let github = forge.client(ForgeKind::GitHub, "owner/repo");
    assert_eq!(github.commit_author("unpushed").unwrap(), None);
}

#[test]
fn only_github_tells_a_first_contribution() {
    let forge = StandIn::serve(|_, path| match path {
        "/repos/owner/repo/contributors?per_page=100&page=1&anon=true" => {
            ok(r#"[{"login":"bob","contributions":4},{"name":"Eve","contributions":1}]"#)
        }
        "/repos/owner/repo/contributors?per_page=100&page=2&anon=true" => {
            ok(r#"[{"login":"ada","contributions":1}]"#)
        }
        _ => ok("[]"),
    });
    let github = forge.client(ForgeKind::GitHub, "owner/repo");
    assert!(github.is_first_contribution("ada").unwrap());
    assert!(!github.is_first_contribution("bob").unwrap());
    assert!(!github.is_first_contribution("nobody").unwrap());

    let asked = forge.requests().len();
    let anonymous = forge.client_with(ForgeKind::GitHub, "owner/repo", None);
    assert!(!anonymous.is_first_contribution("ada").unwrap());
    for kind in [ForgeKind::GitLab, ForgeKind::Forgejo, ForgeKind::Gitea] {
        let client = forge.client(kind, "owner/repo");
        assert!(!client.is_first_contribution("ada").unwrap());
    }
    assert_eq!(forge.requests().len(), asked);
}

/// The release `npm-@scope/tool-v1.0.0` of the GitHub, Forgejo, and Gitea REST API.
fn rest_release(kind: ForgeKind) -> StandIn {
    StandIn::serve(move |url, path| match path {
        "/repos/owner/repo/releases/tags/npm-@scope%2Ftool-v1.0.0" => ok(match kind {
            ForgeKind::GitHub => format!(
                r#"{{"id":5,"draft":false,"assets":[{{"id":1,"name":"a.tar.gz","state":"uploaded","digest":"sha256:{}","browser_download_url":"{url}/web/a.tar.gz"}},{{"id":2,"name":"b.tar.gz","digest":null,"browser_download_url":"{url}/web/b.tar.gz"}}]}}"#,
                sha256("contents of a")
            ),
            // No `state` and no `digest`.
            _ => format!(
                r#"{{"id":5,"draft":false,"assets":[{{"id":1,"name":"a.tar.gz","size":13,"uuid":"u","browser_download_url":"{url}/web/a.tar.gz"}},{{"id":2,"name":"b.tar.gz","size":13,"uuid":"v","browser_download_url":"{url}/web/b.tar.gz"}}]}}"#
            ),
        }),
        "/repos/owner/repo/releases/assets/1" if kind == ForgeKind::GitHub => ok("contents of a"),
        "/repos/owner/repo/releases/assets/2" if kind == ForgeKind::GitHub => ok("contents of b"),
        "/web/a.tar.gz" if kind != ForgeKind::GitHub => ok("contents of a"),
        "/web/b.tar.gz" if kind != ForgeKind::GitHub => ok("contents of b"),
        _ => not_found(),
    })
}

#[test]
fn reads_and_downloads_a_release_whose_tag_holds_a_slash() {
    for kind in [ForgeKind::GitHub, ForgeKind::Forgejo, ForgeKind::Gitea] {
        let forge = rest_release(kind);
        let client = forge.client(kind, "owner/repo");
        let release = client.release("npm-@scope/tool-v1.0.0").unwrap().unwrap();
        let [a, b] = &release.assets[..] else {
            panic!("{release:?}");
        };
        assert_eq!(
            (a.name.as_str(), a.url.clone()),
            ("a.tar.gz", format!("{}/web/a.tar.gz", forge.url))
        );
        let digest = (kind == ForgeKind::GitHub).then(|| sha256("contents of a"));
        assert_eq!((&a.sha256, &b.sha256), (&digest, &None), "{kind}");

        let dir = tempfile::tempdir().unwrap();
        for (asset, contents) in [(a, "contents of a"), (b, "contents of b")] {
            let saved = client.download(asset, dir.path()).unwrap();
            assert_eq!(saved.path, dir.path().join(&asset.name));
            assert_eq!(std::fs::read_to_string(&saved.path).unwrap(), contents);
            assert_eq!(saved.sha256, sha256(contents));
        }
        let requests = forge.requests();
        assert!(
            requests
                .iter()
                .all(|request| request.credentials == [credential(kind)]),
            "{requests:?}"
        );
        // GitHub describes an asset unless its bytes, and nothing else, are asked for.
        assert_eq!(
            requests.last().unwrap().accept,
            ["application/octet-stream"]
        );
        assert!(client.release("missing").unwrap().is_none());
    }
}

#[test]
fn a_draft_is_no_release() {
    let forge = StandIn::serve(|_, _| ok(r#"{"id":5,"draft":true,"assets":[]}"#));
    for kind in [ForgeKind::Forgejo, ForgeKind::Gitea] {
        let client = forge.client(kind, "owner/repo");
        assert!(client.release("v1").unwrap().is_none(), "{kind}");
    }
}

#[test]
fn gitlab_digests_come_from_the_packages_the_release_links() {
    let old = sha256("replaced");
    let (tool, plus) = (sha256("tool"), sha256("plus"));
    let (listed_tool, listed_plus) = (tool.clone(), plus.clone());
    let forge = StandIn::serve(move |url, path| {
        let own = format!("{url}/gitlab/api/v4/projects/group%2Fsub%2Fproject");
        match path.strip_prefix("/gitlab/api/v4/projects/group%2Fsub%2Fproject") {
            Some("/releases/@scope%2Ftool-v1.0.0") => {
                let links = [
                    // As GitLab's own tool writes it.
                    ("tool.tar.gz", format!("{own}/packages/generic/tool/1%2E0%2E0/tool%2Etar%2Egz")),
                    ("renamed", format!("{own}/packages/generic/tool/1.0.0/a+b.tar.gz")),
                    ("absent", format!("{own}/packages/generic/tool/1.0.0/absent")),
                    ("other project", format!("{url}/gitlab/api/v4/projects/7/packages/generic/tool/1.0.0/tool.tar.gz")),
                    ("elsewhere", "https://example.com/tool.tar.gz".into()),
                    ("runbook", "https://example.com/docs".into()),
                    ("image", "https://registry.example.com/tool:1.0.0".into()),
                ]
                .map(|(name, url)| {
                    let link_type = if matches!(name, "runbook" | "image") { name } else { "other" };
                    format!(r#"{{"id":1,"name":"{name}","url":"{url}","direct_asset_url":"https://example.com/-/{name}","link_type":"{link_type}"}}"#)
                });
                ok(format!(
                    r#"{{"tag_name":"@scope/tool-v1.0.0","assets":{{"count":9,"sources":[{{"format":"zip","url":"https://example.com/a.zip"}}],"links":[{}]}}}}"#,
                    links.join(",")
                ))
            }
            Some(
                "/packages?package_type=generic&package_name=tool&package_version=1.0.0&per_page=100",
            ) => ok(
                r#"[{"id":1,"name":"my-tool","version":"1.0.0"},{"id":3,"name":"tool","version":"0.9.0"},{"id":2,"name":"tool","version":"1.0.0"}]"#,
            ),
            Some("/packages/2/package_files?per_page=100&page=1") => {
                let files: Vec<String> = (0..100)
                    .map(|_| {
                        format!(r#"{{"id":1,"file_name":"tool.tar.gz","file_sha256":"{old}"}}"#)
                    })
                    .collect();
                ok(format!("[{}]", files.join(",")))
            }
            Some("/packages/2/package_files?per_page=100&page=2") => ok(format!(
                r#"[{{"id":2,"file_name":"tool.tar.gz","file_sha256":"{listed_tool}"}},{{"id":3,"file_name":"a+b.tar.gz","file_sha256":"{listed_plus}"}}]"#
            )),
            Some("/packages/generic/tool/1.0.0/a+b.tar.gz") => ok("plus"),
            _ => not_found(),
        }
    });
    let client = ForgeClient::new(
        Forge {
            kind: ForgeKind::GitLab,
            web_url: format!("{}/gitlab", forge.url),
            api_url: format!("{}/gitlab/api/v4", forge.url),
            repository: "group/sub/project".into(),
        },
        Some(Token::GitLabJob("secret".into())),
    );

    let release = client.release("@scope/tool-v1.0.0").unwrap().unwrap();

    let digests: Vec<_> = release
        .assets
        .iter()
        .map(|asset| (asset.name.as_str(), asset.sha256.as_deref()))
        .collect();
    assert_eq!(
        digests,
        [
            ("tool.tar.gz", Some(tool.as_str())),
            ("renamed", Some(plus.as_str())),
            ("absent", None),
            ("other project", None),
            ("elsewhere", None),
        ]
    );
    // The package is looked up once for its three files.
    assert_eq!(forge.requests().len(), 4, "{:?}", forge.paths());

    let dir = tempfile::tempdir().unwrap();
    let saved = client.download(&release.assets[1], dir.path()).unwrap();
    assert_eq!(saved.path, dir.path().join("renamed"));
    let requests = forge.requests();
    assert!(
        requests
            .iter()
            .all(|request| request.credentials == ["job-token: secret"]),
        "{requests:?}"
    );
    assert!(client.release("missing").unwrap().is_none());
}

#[test]
fn a_registry_that_hides_its_packages_leaves_the_digest_out() {
    let forge = StandIn::serve(|url, path| match path {
        "/projects/group%2Fproject/releases/v1" => ok(format!(
            r#"{{"assets":{{"links":[{{"name":"a","url":"{url}/projects/group%2Fproject/packages/generic/a/1/a"}}]}}}}"#
        )),
        _ => ("403 Forbidden", "{}".into()),
    });
    let client = forge.client(ForgeKind::GitLab, "group/project");
    let release = client.release("v1").unwrap().unwrap();
    assert_eq!(release.assets[0].sha256, None);
}

#[test]
fn reads_what_each_forge_says_of_the_repository() {
    let forge = StandIn::serve(|_, path| match path {
        "/repos/on/github" => ok(
            r#"{"html_url":"https://github.com/on/github","description":"A tool","homepage":"https://tool.example","license":{"key":"mit","spdx_id":"MIT"}}"#,
        ),
        "/repos/on/github-bare" => ok(
            r#"{"html_url":"https://github.com/on/github-bare","description":null,"homepage":null,"license":{"key":"other","spdx_id":"NOASSERTION"}}"#,
        ),
        "/repos/on/gitea" => ok(
            r#"{"html_url":"https://gitea.com/on/gitea","description":"A tool","website":"https://tool.example","licenses":["MIT"]}"#,
        ),
        "/repos/on/gitea-dual" => ok(
            r#"{"html_url":"https://gitea.com/on/gitea-dual","description":"","website":"","licenses":["Apache-2.0","MIT"]}"#,
        ),
        "/repos/on/forgejo" => ok(
            r#"{"html_url":"https://codeberg.org/on/forgejo","description":"A tool","website":"https://tool.example"}"#,
        ),
        "/projects/on%2Fgitlab" => {
            ok(r#"{"web_url":"https://gitlab.com/on/gitlab","description":"A tool"}"#)
        }
        _ => not_found(),
    });
    let site = Some("https://tool.example");
    for (kind, repository, web_url, description, homepage, license) in [
        (
            ForgeKind::GitHub,
            "on/github",
            "https://github.com/on/github",
            Some("A tool"),
            site,
            Some("MIT"),
        ),
        (
            ForgeKind::GitHub,
            "on/github-bare",
            "https://github.com/on/github-bare",
            None,
            None,
            None,
        ),
        (
            ForgeKind::Gitea,
            "on/gitea",
            "https://gitea.com/on/gitea",
            Some("A tool"),
            site,
            Some("MIT"),
        ),
        (
            ForgeKind::Gitea,
            "on/gitea-dual",
            "https://gitea.com/on/gitea-dual",
            Some(""),
            Some(""),
            None,
        ),
        (
            ForgeKind::Forgejo,
            "on/forgejo",
            "https://codeberg.org/on/forgejo",
            Some("A tool"),
            site,
            None,
        ),
        (
            ForgeKind::GitLab,
            "on/gitlab",
            "https://gitlab.com/on/gitlab",
            Some("A tool"),
            None,
            None,
        ),
    ] {
        let client = forge.client(kind, repository);
        let expected = Repository {
            web_url: web_url.into(),
            description: description.map(str::to_string),
            homepage: homepage.map(str::to_string),
            license: license.map(str::to_string),
        };
        let asked = forge.requests().len();
        assert_eq!(client.repository().unwrap(), &expected);
        assert_eq!(client.repository().unwrap(), &expected);
        assert_eq!(forge.requests().len(), asked + 1);
    }
}

/// The one asset of a release that lists it at `address`, as `kind` answers.
fn asset_at(kind: ForgeKind, address: &str, digest: Option<&str>) -> (&'static str, String) {
    ok(match kind {
        ForgeKind::GitLab => {
            format!(r#"{{"assets":{{"links":[{{"name":"a.tar.gz","url":"{address}"}}]}}}}"#)
        }
        _ => format!(
            r#"{{"assets":[{{"id":1,"name":"a.tar.gz","digest":"sha256:{}","browser_download_url":"{address}"}}]}}"#,
            digest.unwrap_or_default()
        ),
    })
}

fn only_asset(client: &ForgeClient) -> Asset {
    let release = client.release("v1").unwrap().unwrap();
    release.assets.into_iter().next().unwrap()
}

#[test]
fn a_download_reaches_the_object_storage_without_the_token() {
    let tokens = KINDS
        .map(|kind| (kind, Token::Access("secret".into())))
        .into_iter()
        .chain([(ForgeKind::GitLab, Token::GitLabJob("secret".into()))]);
    for (kind, token) in tokens {
        let storage = StandIn::serve(|_, path| match path {
            "/bucket/a?signature=s" => ("302 Found", "/moved/a?signature=s".into()),
            "/moved/a?signature=s" => ok("contents"),
            _ => not_found(),
        });
        let bucket = format!("{}/bucket/a?signature=s", storage.url);
        let forge = StandIn::serve(move |url, path| match path {
            "/repos/owner/repo/releases/tags/v1" | "/projects/owner%2Frepo/releases/v1" => {
                asset_at(kind, &format!("{url}/file"), None)
            }
            // A redirect within the instance keeps the token.
            "/file" | "/repos/owner/repo/releases/assets/1" => {
                ("302 Found", format!("{url}/internal"))
            }
            "/internal" => ("302 Found", bucket.clone()),
            _ => not_found(),
        });
        let client = forge.client_with(kind, "owner/repo", Some(token));

        let dir = tempfile::tempdir().unwrap();
        let saved = client.download(&only_asset(&client), dir.path()).unwrap();

        assert_eq!(saved.sha256, sha256("contents"), "{kind}");
        let on_forge = forge.requests();
        assert_eq!(on_forge.len(), 3, "{on_forge:?}");
        assert!(
            on_forge
                .iter()
                .all(|request| request.credentials.len() == 1)
        );
        let stored = storage.requests();
        assert_eq!(stored.len(), 2);
        assert!(
            stored.iter().all(|request| request.credentials.is_empty()),
            "{stored:?}"
        );
    }
}

#[test]
fn an_asset_hosted_elsewhere_is_downloaded_without_the_token() {
    // A GitLab link and a Forgejo external asset can name any address.
    for kind in [ForgeKind::GitLab, ForgeKind::Forgejo] {
        let elsewhere = StandIn::serve(|_, _| ok("contents"));
        let address = format!("{}/a.tar.gz", elsewhere.url);
        let forge = StandIn::serve(move |_, _| asset_at(kind, &address, None));
        let client = forge.client(kind, "owner/repo");
        let dir = tempfile::tempdir().unwrap();
        client.download(&only_asset(&client), dir.path()).unwrap();
        assert_eq!(elsewhere.requests().len(), 1);
        assert!(elsewhere.requests()[0].credentials.is_empty(), "{kind}");
    }
}

#[test]
fn an_api_answer_is_never_read_from_another_host() {
    for kind in KINDS {
        let elsewhere = StandIn::serve(|_, _| ok("{}"));
        let address = format!("{}/x?signature=s", elsewhere.url);
        let forge = StandIn::serve(move |_, _| ("301 Moved Permanently", address.clone()));
        let client = forge.client(kind, "owner/repo");
        for error in [
            client.commit_author("abc").unwrap_err(),
            client.release("v1").unwrap_err(),
            client.repository().unwrap_err(),
        ] {
            let error = error.to_string();
            assert!(
                error.contains(&format!("on {kind} (owner/repo): 301"))
                    && error.contains("redirects to")
                    && !error.contains("signature")
                    && !error.contains("secret"),
                "{error}"
            );
        }
        assert!(elsewhere.requests().is_empty(), "{kind}");
    }
}

#[test]
fn a_redirect_within_the_instance_is_followed() {
    // What a renamed repository answers on GitHub.
    let forge = StandIn::serve(|url, path| match path {
        "/repos/owner/old/commits/abc" => (
            "301 Moved Permanently",
            format!("{url}/repositories/7/commits/abc"),
        ),
        "/repositories/7/commits/abc" => ok(r#"{"author":{"login":"ada"}}"#),
        _ => not_found(),
    });
    let author = forge
        .client(ForgeKind::GitHub, "owner/old")
        .commit_author("abc")
        .unwrap();
    assert_eq!(author.as_deref(), Some("ada"));
    assert_eq!(
        forge.requests()[1].credentials,
        [credential(ForgeKind::GitHub)]
    );
}

#[test]
fn refuses_a_download_that_differs_from_its_digest_or_is_no_file_name() {
    let forge = StandIn::serve(|url, path| match path {
        "/repos/owner/repo/releases/tags/v1" => {
            asset_at(ForgeKind::GitHub, url, Some(&sha256("expected")))
        }
        _ => ok("tampered"),
    });
    let client = forge.client(ForgeKind::GitHub, "owner/repo");
    let mut asset = only_asset(&client);
    let dir = tempfile::tempdir().unwrap();
    let error = client.download(&asset, dir.path()).unwrap_err().to_string();
    assert!(
        error.contains("download of the release asset 'a.tar.gz' failed")
            && error.contains(&sha256("expected"))
            && error.contains(&sha256("tampered")),
        "{error}"
    );

    let asked = forge.requests().len();
    for name in ["../a.tar.gz", "/etc/passwd", "a/b", "..", ""] {
        asset.name = name.into();
        let error = client.download(&asset, dir.path()).unwrap_err().to_string();
        assert!(error.contains("is not a file name"), "{name}: {error}");
    }
    assert_eq!(forge.requests().len(), asked);
}

#[test]
fn a_failed_download_says_nothing_of_the_address() {
    // A storage that refuses quotes the signature back.
    let storage = StandIn::serve(|_, path| ("403 Forbidden", format!("<Error>{path}</Error>")));
    for address in [
        format!("{}/a?signature=s", storage.url),
        "http://127.0.0.1:9/a?signature=s".to_string(),
    ] {
        let forge = StandIn::serve(move |_, path| match path {
            "/repos/owner/repo/releases/tags/v1" => asset_at(ForgeKind::GitHub, "unused", None),
            _ => ("302 Found", address.clone()),
        });
        let client = forge.client(ForgeKind::GitHub, "owner/repo");
        let dir = tempfile::tempdir().unwrap();
        let error = client
            .download(&only_asset(&client), dir.path())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(
                "failed to download the release asset 'a.tar.gz' on GitHub (owner/repo): "
            ) && !error.contains("signature"),
            "{error}"
        );
    }
}

#[test]
fn an_error_never_repeats_the_token() {
    let tokens = KINDS
        .map(|kind| (kind, Token::Access("secret".into())))
        .into_iter()
        .chain([
            (ForgeKind::GitLab, Token::GitLabJob("secret".into())),
            // The forge receives it without the spaces.
            (ForgeKind::Forgejo, Token::Access(" secret ".into())),
        ]);
    // What Forgejo answers to a token it does not know, one the cut at 300 characters splits, a
    // redirect, and an answer of another shape.
    let refusal = r#"{"message":"access token does not exist [sha: secret]","url":"task with token \"secret\""}"#;
    let split = format!("{}secret", "x".repeat(297));
    let answers = [
        (
            "401 Unauthorized",
            refusal.to_string(),
            r#"[sha: ***]","url":"task with token \"***\""}"#,
        ),
        ("500 Internal Server Error", split, "xxx***"),
        (
            "301 Moved Permanently",
            "http://127.0.0.1:9/secret/x".into(),
            "redirects to http://127.0.0.1:9/***/x",
        ),
        ("200 OK", r#""secret""#.into(), "string \"***\""),
    ];
    for (kind, token) in tokens {
        for (status, body, shown) in answers.clone() {
            let forge = StandIn::serve(move |_, _| (status, body.clone()));
            let client = forge.client_with(kind, "owner/repo", Some(token.clone()));
            for error in [
                client.commit_author("abc").unwrap_err(),
                client.release("v1").unwrap_err(),
                client.repository().unwrap_err(),
            ] {
                let error = error.to_string();
                assert!(!error.contains("sec"), "{kind}: {error}");
                assert!(error.contains(shown), "{kind}: {error}");
            }
        }

        let forge = StandIn::serve(move |url, path| match path {
            "/file" => ok("tampered"),
            _ => asset_at(kind, &format!("{url}/file"), None),
        });
        let client = forge.client_with(kind, "owner/repo", Some(token));
        let mut asset = only_asset(&client);
        asset.sha256 = Some(sha256("expected"));
        let dir = tempfile::tempdir().unwrap();
        for name in ["secret.tar.gz", "a/secret"] {
            asset.name = name.into();
            let error = client.download(&asset, dir.path()).unwrap_err().to_string();
            assert!(
                error.contains("***") && !error.contains("secret"),
                "{error}"
            );
        }
    }

    let forge = StandIn::serve(|_, _| ("401 Unauthorized", "no token".into()));
    for token in ["", " "] {
        let token = Some(Token::Access(token.into()));
        let client = forge.client_with(ForgeKind::Forgejo, "owner/repo", token);
        let error = client.repository().unwrap_err().to_string();
        assert!(error.ends_with("401 Unauthorized: no token"), "{error}");
    }
}

#[test]
fn a_download_forgejo_does_not_find_names_the_token_to_set() {
    let storage = StandIn::serve(|_, _| not_found());
    let elsewhere = format!("{}/file", storage.url);
    for kind in KINDS {
        for (path, status, with_token) in [
            ("missing", "404 Not Found", true),
            ("missing", "404 Not Found", false),
            ("forbidden", "403 Forbidden", true),
            ("moved", "404 Not Found", true),
        ] {
            let elsewhere = elsewhere.clone();
            let forge = StandIn::serve(move |url, asked| match asked {
                "/repos/owner/repo/releases/tags/v1" | "/projects/owner%2Frepo/releases/v1" => {
                    asset_at(kind, &format!("{url}/file"), None)
                }
                _ if path == "moved" => ("302 Found", elsewhere.clone()),
                _ => (status, String::new()),
            });
            let token = with_token.then(|| Token::Access("secret".into()));
            let client = forge.client_with(kind, "owner/repo", token);
            let dir = tempfile::tempdir().unwrap();
            let error = client
                .download(&only_asset(&client), dir.path())
                .unwrap_err()
                .to_string();

            let hint = if kind == ForgeKind::Forgejo && path == "missing" && with_token {
                ". If this repository is private and the token is the job's own, set FORGEJO_TOKEN in the env of this step (github-token in the Action) to an access token that can read the repository."
            } else {
                ""
            };
            assert!(
                error.ends_with(&format!("on {kind} (owner/repo): {status}{hint}")),
                "{path}: {error}"
            );
        }
    }
}

/// Reads a real instance. `SAMPO_LIVE_FORGE` is `kind|web-url|repository|token|sha|login|tag`:
/// `login` is the account expected behind the commit `sha`, and `tag` has a published release
/// with at least one asset. An empty token reads anonymously, and an empty login expects none.
#[test]
#[ignore = "needs a real instance"]
fn live_instance_answers_every_read() {
    let spec = std::env::var("SAMPO_LIVE_FORGE").expect("SAMPO_LIVE_FORGE");
    let parts: Vec<&str> = spec.split('|').collect();
    let [kind, web_url, repository, token, sha, login, tag] = parts[..] else {
        panic!("SAMPO_LIVE_FORGE is kind|web-url|repository|token|sha|login|tag");
    };
    let kind = kind.parse::<ForgeKind>().expect("kind");
    let api_url = match kind {
        ForgeKind::GitHub if web_url == "https://github.com" => "https://api.github.com".into(),
        ForgeKind::GitHub => format!("{web_url}/api/v3"),
        ForgeKind::GitLab => format!("{web_url}/api/v4"),
        ForgeKind::Forgejo | ForgeKind::Gitea => format!("{web_url}/api/v1"),
    };
    let client = ForgeClient::new(
        Forge {
            kind,
            web_url: web_url.into(),
            api_url,
            repository: repository.into(),
        },
        (!token.is_empty()).then(|| Token::Access(token.into())),
    );

    let author = client.commit_author(sha).unwrap();
    assert_eq!(author.as_deref().unwrap_or_default(), login);
    let unknown = "0123456789abcdef0123456789abcdef01234567";
    assert_eq!(client.commit_author(unknown).unwrap(), None);

    println!("{:?}", client.repository().unwrap());

    assert!(client.release("no-such-tag").unwrap().is_none());
    let release = client.release(tag).unwrap().expect("a published release");
    assert!(!release.assets.is_empty());
    let dir = tempfile::tempdir().unwrap();
    for asset in &release.assets {
        // Checked against the digest of the forge, when it gives one.
        let saved = client.download(asset, dir.path()).unwrap();
        println!("{asset:?}\n  {}", saved.sha256);
    }
}
