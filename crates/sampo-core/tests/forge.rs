//! The forge client against stand-ins that answer as each forge does. The shapes and statuses come
//! from GitHub's documentation, Forgejo 17.0.4 and Gitea 28.5.0 run locally, and gitlab.com's
//! public API.

#[path = "common/stand_in.rs"]
mod stand_in;

use sampo_core::check::{CHANGESETS_DIR, ReadLimit, added_changesets};
use sampo_core::{
    Approval, Asset, ChangeRequestDetails, CommentOutcome, FileText, Forge, ForgeClient, ForgeKind,
    ReleaseAsset, ReleaseOutcome, ReleaseRequest, ReleaseState, Repository, Token, TreeEntry,
    TreeSource,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use stand_in::{Request, StandIn, not_found, ok};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

const KINDS: [ForgeKind; 4] = [
    ForgeKind::GitHub,
    ForgeKind::GitLab,
    ForgeKind::Forgejo,
    ForgeKind::Gitea,
];

/// The calls of `forge` that are not reads.
fn write_calls(forge: &StandIn) -> Vec<String> {
    let mut calls = forge.calls();
    calls.retain(|call| !call.starts_with("GET "));
    calls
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

#[test]
fn a_project_gitlab_hides_from_a_job_token_names_the_token_to_set() {
    const HINT: &str = ". GitLab's CI_JOB_TOKEN cannot read the project: set GITLAB_TOKEN to an access token that can.";
    let job = || Token::GitLabJob("secret".into());
    for (status, token, is_hinted) in [
        ("404 Not Found", job(), true),
        ("403 Forbidden", job(), true),
        ("500 Internal Server Error", job(), false),
        ("404 Not Found", Token::Access("secret".into()), false),
    ] {
        let forge = StandIn::serve(move |_, _| (status, "{}".into()));
        let client = forge.client_with(ForgeKind::GitLab, "owner/repo", Some(token));
        let error = client.repository().unwrap_err().to_string();
        let hint = if is_hinted { HINT } else { "" };
        assert!(error.ends_with(&format!("{status}: {{}}{hint}")), "{error}");
    }
}

#[test]
fn a_diff_gitlab_hides_from_a_job_token_names_the_tokens_to_set() {
    for (token, is_hinted) in [
        (Token::GitLabJob("secret".into()), true),
        (Token::Access("secret".into()), false),
    ] {
        let forge = StandIn::serve(|_, _| not_found());
        let client = forge.client_with(ForgeKind::GitLab, "owner/repo", Some(token));
        let error = client.added_files(7, ".sampo/changesets/").unwrap_err();
        let error = error.to_string();
        assert!(error.contains("404 Not Found"), "{error}");
        for hint in [
            "CI_JOB_TOKEN cannot read the files of a merge request in a private project",
            "Set GITLAB_TOKEN, or SAMPO_COMMENT_TOKEN",
        ] {
            assert_eq!(error.contains(hint), is_hinted, "{error}");
        }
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

fn pull(number: u64, head: &str, base: &str, repository: &str) -> String {
    format!(
        r#"{{"number":{number},"html_url":"https://example.com/pulls/{number}","head":{{"ref":"{head}","repo":{{"full_name":"{repository}"}}}},"base":{{"ref":"{base}","repo":{{"full_name":"owner/repo"}}}}}}"#
    )
}

/// Open pull requests that share the head or the base of the release's, but not both, or come
/// from a fork, a deleted one included.
fn other_pulls() -> String {
    [
        pull(1, "release/main", "main", "fork/repo"),
        pull(3, "release/main", "next", "owner/repo"),
        pull(4, "release/next", "main", "owner/repo"),
        pull(5, "release/main", "main", "gone").replace(r#"{"full_name":"gone"}"#, "null"),
    ]
    .join(",")
}

/// What each forge answers to a duplicate pull request.
fn duplicate_pull(kind: ForgeKind) -> (&'static str, String) {
    match kind {
        ForgeKind::GitHub => (
            "422 Unprocessable Entity",
            r#"{"message":"Validation Failed","errors":[{"message":"A pull request already exists for owner:release/main."}]}"#.into(),
        ),
        _ => (
            "409 Conflict",
            r#"{"message":"pull request already exists for these targets"}"#.into(),
        ),
    }
}

const REST: [ForgeKind; 3] = [ForgeKind::GitHub, ForgeKind::Forgejo, ForgeKind::Gitea];

#[test]
fn opens_a_pull_request_when_none_is_open() {
    for kind in REST {
        let forge = StandIn::serve_writes(|_, request, _| match request {
            "POST /repos/owner/repo/pulls" => {
                ("201 Created", pull(7, "release/main", "main", "owner/repo"))
            }
            _ => ok("[]"),
        });
        let change = forge
            .client(kind, "owner/repo")
            .ensure_change_request("release/main", "main", "Release", "\"notes\"\n")
            .unwrap();
        assert!(change.created);
        assert_eq!(change.url, "https://example.com/pulls/7");
        let requests = forge.requests();
        assert_eq!(requests.len(), 2, "{:?}", forge.calls());
        assert_eq!(
            requests[1].json(),
            json!({"title": "Release", "body": "\"notes\"\n", "head": "release/main", "base": "main"})
        );
        assert!(requests.iter().all(|r| r.credentials == [credential(kind)]));
    }
}

#[test]
fn a_duplicate_updates_only_the_matching_pull_request() {
    // Gitea ignores the head filter, and Forgejo before 16.0 ignores both, so the list holds
    // other pull requests and spans pages.
    for kind in REST {
        let forge = StandIn::serve_writes(move |_, request, _| match request {
            r if r.starts_with("GET /repos/owner/repo/pulls?") => match r.rsplit_once("&page=") {
                Some((_, "1")) => ok(format!("[{}]", other_pulls())),
                Some((_, "2")) => ok(format!(
                    "[{}]",
                    pull(2, "release/main", "main", "owner/repo")
                )),
                _ => ok("[]"),
            },
            "POST /repos/owner/repo/pulls" => duplicate_pull(kind),
            // Forgejo and Gitea answer an update with 201.
            "PATCH /repos/owner/repo/pulls/2" => {
                ("201 Created", pull(2, "release/main", "main", "owner/repo"))
            }
            _ => not_found(),
        });
        let change = forge
            .client(kind, "owner/repo")
            .ensure_change_request("release/main", "main", "title", "body")
            .unwrap();
        assert!(!change.created);
        assert_eq!(change.url, "https://example.com/pulls/2");
        let calls = forge.calls();
        let head = match kind {
            ForgeKind::GitHub => "head=owner%3Arelease%2Fmain&base=main",
            _ => "head=release%2Fmain&base=main&base_branch=main",
        };
        assert!(
            calls[0].contains("state=open&") && calls[0].contains(head),
            "{calls:?}"
        );
        assert_eq!(calls[2..], ["PATCH /repos/owner/repo/pulls/2"]);
        assert_eq!(
            forge.requests()[2].json(),
            json!({"title": "title", "body": "body"})
        );
    }
}

#[test]
fn a_refused_pull_request_is_an_error_that_updates_no_other() {
    for kind in REST {
        for (refusal, wording) in [
            (duplicate_pull(kind), "pull request already exists"),
            (
                ("409 Conflict", r#"{"message":"branch is locked"}"#.into()),
                "branch is locked",
            ),
        ] {
            let forge = StandIn::serve_writes(move |_, request, _| match request {
                r if r.starts_with("GET ") && r.ends_with("&page=1") => {
                    ok(format!("[{}]", other_pulls()))
                }
                r if r.starts_with("GET ") => ok("[]"),
                _ => refusal.clone(),
            });
            let error = forge
                .client(kind, "owner/repo")
                .ensure_change_request("release/main", "main", "title", "body")
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("failed to open the pull request") && error.contains(wording),
                "{error}"
            );
            assert_eq!(write_calls(&forge), ["POST /repos/owner/repo/pulls"]);
        }
    }
}

#[test]
fn a_pull_request_opened_since_the_lookup_is_updated() {
    for kind in REST {
        let forge = StandIn::serve_writes({
            let is_open = Mutex::new(false);
            move |_, request, _| match request {
                r if r.starts_with("GET ") && r.ends_with("&page=1") => {
                    let own = pull(2, "release/main", "main", "owner/repo");
                    let own = is_open.lock().unwrap().then_some(own);
                    ok(format!("[{}]", own.unwrap_or_else(other_pulls)))
                }
                r if r.starts_with("GET ") => ok("[]"),
                "POST /repos/owner/repo/pulls" => {
                    *is_open.lock().unwrap() = true;
                    duplicate_pull(kind)
                }
                "PATCH /repos/owner/repo/pulls/2" => {
                    ok(pull(2, "release/main", "main", "owner/repo"))
                }
                _ => not_found(),
            }
        });
        let change = forge
            .client(kind, "owner/repo")
            .ensure_change_request("release/main", "main", "title", "body")
            .unwrap();
        assert!(!change.created);
        assert_eq!(change.url, "https://example.com/pulls/2");
        assert_eq!(
            write_calls(&forge),
            [
                "POST /repos/owner/repo/pulls",
                "PATCH /repos/owner/repo/pulls/2"
            ]
        );
    }
}

#[test]
fn a_pull_request_forgejo_does_not_find_names_the_token_to_set() {
    const HINT: &str = ". If this repository is private and the token is the job's own, set FORGEJO_TOKEN in the env of this step (github-token in the Action) to an access token that can write to the repository.";
    for kind in REST {
        for is_open in [true, false] {
            for (status, with_token) in [
                ("404 Not Found", true),
                ("404 Not Found", false),
                ("403 Forbidden", true),
            ] {
                let forge = StandIn::serve_writes(move |_, request, _| match request {
                    r if r.starts_with("GET ") && r.ends_with("&page=1") && is_open => ok(format!(
                        "[{}]",
                        pull(2, "release/main", "main", "owner/repo")
                    )),
                    r if r.starts_with("GET ") => ok("[]"),
                    _ => (status, r#"{"message":"Can't read pulls"}"#.into()),
                });
                let token = with_token.then(|| Token::Access("secret".into()));
                let error = forge
                    .client_with(kind, "owner/repo", token)
                    .ensure_change_request("release/main", "main", "title", "body")
                    .unwrap_err()
                    .to_string();
                assert!(error.contains("Can't read pulls"), "{error}");
                let hinted = kind == ForgeKind::Forgejo && status == "404 Not Found" && with_token;
                assert_eq!(error.ends_with(HINT), hinted, "{error}");
                assert_eq!(error.contains("FORGEJO_TOKEN"), hinted, "{error}");
            }
        }
    }
}

fn merge_request(iid: u64, source_project: u64) -> String {
    format!(
        r#"{{"iid":{iid},"web_url":"https://example.com/-/merge_requests/{iid}","source_project_id":{source_project},"target_project_id":1,"state":"opened"}}"#
    )
}

#[test]
fn gitlab_updates_its_own_merge_request_and_leaves_a_forks_alone() {
    for own_is_open in [true, false] {
        let forge = StandIn::serve_writes(move |_, request, _| match request {
            "GET /projects/group%2Fsub%2Fproject/merge_requests?state=opened&source_branch=release%2Fmain&target_branch=main&per_page=100" =>
            {
                let own = if own_is_open {
                    format!(",{}", merge_request(9, 1))
                } else {
                    String::new()
                };
                ok(format!("[{}{own}]", merge_request(8, 2)))
            }
            "PUT /projects/group%2Fsub%2Fproject/merge_requests/9" => ok(merge_request(9, 1)),
            "POST /projects/group%2Fsub%2Fproject/merge_requests" => {
                ("201 Created", merge_request(10, 1))
            }
            _ => not_found(),
        });
        let change = forge
            .client(ForgeKind::GitLab, "group/sub/project")
            .ensure_change_request("release/main", "main", "Release", "body")
            .unwrap();
        assert_eq!(change.created, !own_is_open);
        let iid = if own_is_open { 9 } else { 10 };
        assert_eq!(
            change.url,
            format!("https://example.com/-/merge_requests/{iid}")
        );
        let requests = forge.requests();
        assert_eq!(requests.len(), 2);
        let mut payload = json!({"title": "Release", "description": "body"});
        if !own_is_open {
            payload["source_branch"] = "release/main".into();
            payload["target_branch"] = "main".into();
        }
        assert_eq!(requests[1].json(), payload);
        assert_eq!(requests[1].credentials, [credential(ForgeKind::GitLab)]);
    }
}

#[test]
fn a_gitlab_job_token_is_refused_before_any_request() {
    let forge = StandIn::serve_writes(|_, _, _| ok("[]"));
    let token = Token::GitLabJob("secret".into());
    let error = forge
        .client_with(ForgeKind::GitLab, "group/project", Some(token))
        .ensure_change_request("release/main", "main", "Release", "body")
        .unwrap_err()
        .to_string();
    assert!(error.contains("Set GITLAB_TOKEN"), "{error}");
    assert!(forge.requests().is_empty());
}

/// Where `kind` keeps the change request 7.
fn change_request_path(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitLab => "/projects/owner%2Frepo/merge_requests/7",
        _ => "/repos/owner/repo/pulls/7",
    }
}

/// The answer to it, from `fork` when that is `Some(repository)`, which is `None` once deleted.
fn change_request(kind: ForgeKind, fork: Option<Option<&str>>) -> String {
    let source = fork.unwrap_or(Some("owner/repo"));
    match kind {
        ForgeKind::GitLab => json!({
            "source_branch": "topic", "target_branch": "main", "sha": "c0ffee",
            "description": null, "target_project_id": 1,
            "source_project_id": source.map(|name| if name == "owner/repo" { 1 } else { 2 }),
        }),
        _ => json!({
            "number": 7, "body": null,
            "head": {
                "ref": "topic", "sha": "c0ffee",
                "repo": source.map(|name| json!({ "full_name": name })),
            },
            "base": { "ref": "main", "sha": "0ff", "repo": { "full_name": "owner/repo" } },
        }),
    }
    .to_string()
}

#[test]
fn a_change_request_says_whether_it_comes_from_a_fork() {
    for kind in KINDS {
        for (fork, from_fork) in [
            (None, false),
            (Some(Some("ann/repo")), true),
            (Some(None), true),
        ] {
            let forge = StandIn::serve(move |_, path| {
                assert_eq!(path, change_request_path(kind));
                ok(change_request(kind, fork))
            });
            let details = forge.client(kind, "owner/repo").change_request(7).unwrap();
            assert_eq!(
                details,
                ChangeRequestDetails {
                    head_branch: "topic".into(),
                    base_branch: "main".into(),
                    head_commit: "c0ffee".into(),
                    body: String::new(),
                    from_fork,
                }
            );
        }
    }
}

/// Anyone who reads the repository can open one there, which names no fork.
#[test]
fn a_pull_request_without_a_branch_counts_as_a_fork() {
    let answer = change_request(ForgeKind::Forgejo, None).replace("topic", "refs/pull/7/head");
    let forge = StandIn::serve(move |_, _| ok(answer.clone()));
    let client = forge.client(ForgeKind::Forgejo, "owner/repo");
    assert!(client.change_request(7).unwrap().from_fork);
}

/// The files of a change request as `kind` lists them, each with what became of it. A renamed one
/// is `old => new`.
fn changed_files(kind: ForgeKind, files: &[(&str, &str)]) -> String {
    let files = files.iter().map(|(path, status)| {
        let (old, path) = path.split_once(" => ").unwrap_or((path, path));
        match kind {
            ForgeKind::GitLab => json!({
                "old_path": old, "new_path": path, "new_file": *status == "added",
                "renamed_file": *status == "renamed", "deleted_file": *status == "removed",
            }),
            _ => json!({
                "filename": path, "status": status,
                "previous_filename": (old != path).then_some(old),
                "contents_url": "https://elsewhere.example/contents",
                "raw_url": "https://elsewhere.example/raw",
            }),
        }
    });
    Value::from_iter(files).to_string()
}

#[test]
fn only_the_files_a_change_request_brings_are_listed_whatever_the_page() {
    for kind in KINDS {
        let forge = StandIn::serve(move |_, path| {
            let suffix = if kind == ForgeKind::GitLab {
                "diffs"
            } else {
                "files"
            };
            let list = format!("{}/{suffix}?", change_request_path(kind));
            assert!(path.starts_with(&list), "{path}");
            let page = path.rsplit_once("&page=").unwrap().1;
            ok(match page {
                "1" => changed_files(
                    kind,
                    &[
                        (".sampo/changesets/one.md", "added"),
                        (
                            ".sampo/changesets/old.md => .sampo/changesets/renamed.md",
                            "renamed",
                        ),
                        (".sampo/changesets/removed.md", "removed"),
                        (".sampo/changesets/edited.md", "modified"),
                        ("src/main.rs", "added"),
                    ],
                ),
                "2" => changed_files(
                    kind,
                    &[
                        (".sampo/changesets-old/no.md", "added"),
                        (".sampo/changesets/two.md", "added"),
                        (
                            ".changeset/moved.md => .sampo/changesets/moved.md",
                            "renamed",
                        ),
                    ],
                ),
                _ if kind == ForgeKind::Forgejo => "null".into(),
                _ => "[]".into(),
            })
        });
        let client = forge.client(kind, "owner/repo");
        assert_eq!(
            client.added_files(7, ".sampo/changesets/").unwrap(),
            [
                ".sampo/changesets/one.md",
                ".sampo/changesets/two.md",
                ".sampo/changesets/moved.md"
            ]
        );
        assert_eq!(forge.calls().len(), 3);
    }
}

#[test]
fn a_list_too_long_to_read_is_an_error() {
    let forge = StandIn::serve(|_, path| {
        let page = path.rsplit_once("&page=").unwrap().1;
        ok(changed_files(ForgeKind::GitHub, &[(page, "added")]))
    });
    let client = forge.client(ForgeKind::GitHub, "owner/repo");
    let error = client.added_files(7, "").unwrap_err().to_string();
    assert!(error.contains("too long"), "{error}");
}

#[test]
fn a_file_is_read_at_a_commit_from_the_repository_itself() {
    const PATH: &str = ".sampo/changesets/été?#1.md";
    // "héllo\n", on two lines as GitHub sends it.
    const ENCODED: &str = "aMOpbG\nxvCg==\n";
    for kind in KINDS {
        let forge = StandIn::serve(move |_, path| {
            let expected = match kind {
                ForgeKind::GitLab => {
                    "/projects/owner%2Frepo/repository/files/.sampo%2Fchangesets%2F%C3%A9t%C3%A9%3F%231.md?ref=c0ffee"
                }
                _ => {
                    "/repos/owner/repo/contents/.sampo/changesets/%C3%A9t%C3%A9%3F%231.md?ref=c0ffee"
                }
            };
            assert_eq!(path, expected);
            ok(json!({ "content": ENCODED, "encoding": "base64" }).to_string())
        });
        let client = forge.client(kind, "owner/repo");
        assert_eq!(
            client.file_at(PATH, "c0ffee", 7).unwrap(),
            FileText::Text("héllo\n".into())
        );
        assert_eq!(
            client.file_at(PATH, "c0ffee", 6).unwrap(),
            FileText::TooLong
        );
        assert_eq!(forge.requests()[0].credentials, [credential(kind)]);
    }

    let submodule = StandIn::serve(|_, _| ok(r#"{"type":"submodule","content":null}"#));
    let client = submodule.client(ForgeKind::Forgejo, "owner/repo");
    assert_eq!(
        client.file_at("a.md", "c0ffee", 7).unwrap(),
        FileText::NotAFile
    );
}

const MARKER: &str = "<!-- marker -->";

/// A forge whose change request 7 has the comments `existing`, as (id, author, body), and whose
/// token is `sampo`'s, unless it does not say.
fn commented(kind: ForgeKind, existing: &[(u64, Option<&str>, &str)], says_who: bool) -> StandIn {
    let login = if kind == ForgeKind::GitLab {
        "username"
    } else {
        "login"
    };
    let account = |name: &str| json!({ "id": 1, login: name });
    let list = Value::from_iter(existing.iter().map(|(id, author, body)| {
        let author = author.map(account);
        json!({ "id": id, "body": body, "user": author, "author": author })
    }))
    .to_string();
    let me = account("sampo").to_string();
    StandIn::serve_writes(move |_, request, _| match request {
        // Forgejo and Gitea answer every page alike.
        r if r.starts_with("GET /repos/owner/repo/issues/7/comments?")
            || r.starts_with("GET /projects/owner%2Frepo/merge_requests/7/notes?") =>
        {
            ok(list.clone())
        }
        "GET /user" | "POST /graphql" if !says_who => (
            "403 Forbidden",
            r#"{"message":"Resource not accessible"}"#.into(),
        ),
        "GET /user" if kind != ForgeKind::GitHub => ok(me.clone()),
        "POST /graphql" => ok(r#"{"data":{"viewer":{"login":"sampo"}}}"#),
        r if r.starts_with("GET ") => not_found(),
        r if r.starts_with("POST ") => ("201 Created", r#"{"id":9}"#.into()),
        _ => ok(r#"{"id":9}"#),
    })
}

/// The requests that write a comment, with its text.
fn comments_written(forge: &StandIn) -> Vec<(String, String)> {
    let requests = forge.requests().into_iter();
    requests
        .filter(|request| request.method != "GET" && request.path != "/graphql")
        .map(|request| {
            let body = request.json()["body"].as_str().unwrap().to_string();
            (format!("{} {}", request.method, request.path), body)
        })
        .collect()
}

#[test]
fn a_change_request_keeps_one_comment() {
    let old = format!("{MARKER}\nold");
    let new = format!("{MARKER}\nnew\n");
    let quoted = format!("> {MARKER}\nold");
    // GitLab trims the end, and some forges store the line endings of a form.
    let stored = format!("{MARKER}\r\nnew");
    for kind in KINDS {
        let (create, update) = match kind {
            ForgeKind::GitLab => (
                "POST /projects/owner%2Frepo/merge_requests/7/notes",
                "PUT /projects/owner%2Frepo/merge_requests/7/notes/5",
            ),
            _ => (
                "POST /repos/owner/repo/issues/7/comments",
                "PATCH /repos/owner/repo/issues/comments/5",
            ),
        };
        for (existing, outcome, call) in [
            (&[][..], CommentOutcome::Created, Some(create)),
            (
                &[(4, Some("sampo"), quoted.as_str())],
                CommentOutcome::Created,
                Some(create),
            ),
            // Anyone can write the marker.
            (
                &[(3, Some("mallory"), old.as_str()), (4, None, &old)],
                CommentOutcome::Created,
                Some(create),
            ),
            (
                &[(3, Some("mallory"), old.as_str()), (5, Some("sampo"), &old)],
                CommentOutcome::Updated,
                Some(update),
            ),
            (
                &[(5, Some("sampo"), stored.as_str())],
                CommentOutcome::Unchanged,
                None,
            ),
        ] {
            let forge = commented(kind, existing, true);
            let client = forge.client(kind, "owner/repo");
            assert_eq!(client.upsert_comment(7, MARKER, "new\n").unwrap(), outcome);
            let expected: Vec<_> = call
                .map(|call| (call.into(), new.clone()))
                .into_iter()
                .collect();
            assert_eq!(comments_written(&forge), expected, "{kind}");
            assert!(
                forge
                    .requests()
                    .iter()
                    .all(|r| r.credentials == [credential(kind)])
            );
        }
    }
}

#[test]
fn no_comment_is_written_when_the_forge_does_not_say_whose_the_marked_one_is() {
    let marked = format!("{MARKER}\nold");
    for kind in KINDS {
        let forge = commented(kind, &[(5, Some("someone"), &marked)], false);
        let client = forge.client(kind, "owner/repo");
        let error = client.upsert_comment(7, MARKER, "new").unwrap_err();
        assert!(error.to_string().contains("whose token this is"), "{error}");
        assert!(comments_written(&forge).is_empty());

        // The first comment needs no answer.
        let forge = commented(kind, &[(5, Some("someone"), "Hello")], false);
        let client = forge.client(kind, "owner/repo");
        let outcome = client.upsert_comment(7, MARKER, "new").unwrap();
        assert_eq!(outcome, CommentOutcome::Created);
    }
}

#[test]
fn a_gitlab_job_token_comments_on_nothing_and_asks_nothing() {
    let forge = StandIn::serve_writes(|_, _, _| ok("[]"));
    let token = Some(Token::GitLabJob("secret".into()));
    let client = forge.client_with(ForgeKind::GitLab, "owner/repo", token);
    let error = client.upsert_comment(7, MARKER, "new").unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Set GITLAB_TOKEN, or SAMPO_COMMENT_TOKEN"),
        "{error}"
    );
    assert!(forge.requests().is_empty());
}

/// GitLab would run them as the account of the token.
#[test]
fn a_comment_holds_no_gitlab_quick_action() {
    let text = "- Added.\n/approve\r\n  /merge\r/close\n\n- a / b\n";
    for kind in KINDS {
        let forge = commented(kind, &[], true);
        let client = forge.client(kind, "owner/repo");
        client.upsert_comment(7, MARKER, text).unwrap();
        let expected = if kind == ForgeKind::GitLab {
            "- Added.\n\\/approve\n  \\/merge\n\\/close\n\n- a / b\n"
        } else {
            text
        };
        assert_eq!(
            comments_written(&forge)[0].1,
            format!("{MARKER}\n{expected}")
        );
    }
}

#[test]
fn a_merge_request_is_read_again_until_gitlab_has_its_diff() {
    // The number of answers that say it is still being prepared, then the requests to expect.
    for (unready, requests) in [(0, 1), (1, 2), (usize::MAX, 3)] {
        let answers = Mutex::new(0);
        let forge = StandIn::serve(move |_, _| {
            let mut answers = answers.lock().unwrap();
            let is_ready = *answers >= unready;
            *answers += 1;
            let mut answer: Value =
                serde_json::from_str(&change_request(ForgeKind::GitLab, None)).unwrap();
            answer["detailed_merge_status"] =
                if is_ready { "unchecked" } else { "preparing" }.into();
            ok(answer.to_string())
        });
        let details = forge
            .client(ForgeKind::GitLab, "owner/repo")
            .change_request(7);
        assert_eq!(details.unwrap().head_branch, "topic");
        assert_eq!(forge.requests().len(), requests);
    }
}

#[test]
fn a_file_that_is_too_long_is_not_downloaded_in_full() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        // The client gives up on an answer that comes before its request.
        let mut request = BufReader::new(stream.try_clone().unwrap()).lines();
        while request.next().is_some_and(|line| !line.unwrap().is_empty()) {}
        let head = "HTTP/1.1 200 OK\r\nContent-Length: 1000000000\r\n\r\n{\"content\":\"";
        stream.write_all(head.as_bytes()).unwrap();
        let _ = stream.write_all(&[b'a'; 200_000]);
        // The rest never comes: the client has to stop by itself.
        let _ = stream.read_to_end(&mut Vec::new());
    });
    let forge = Forge {
        kind: ForgeKind::GitLab,
        web_url: url.clone(),
        api_url: url,
        repository: "owner/repo".into(),
    };
    let text = ForgeClient::new(forge, None).file_at("a.md", "c0ffee", 1000);
    assert_eq!(text.unwrap(), FileText::TooLong);
}

#[test]
fn no_more_changesets_are_read_than_the_limit() {
    let forge = StandIn::serve(|_, path| {
        let path = path.trim_start_matches("/repos/owner/repo/");
        if path.starts_with("contents/") {
            return ok(json!({ "content": "dGV4dA==" }).to_string());
        }
        let files = (0..130)
            .map(|n| json!({ "filename": format!("{CHANGESETS_DIR}{n}.md"), "status": "added" }));
        let is_first = path.starts_with("pulls/7/files?") && !path.contains("page=2");
        ok(Value::from_iter(files.filter(|_| is_first)).to_string())
    });
    let client = forge.client(ForgeKind::GitHub, "owner/repo");
    let details = ChangeRequestDetails {
        head_branch: "topic".into(),
        base_branch: "main".into(),
        head_commit: "c0ffee".into(),
        body: String::new(),
        from_fork: true,
    };
    // Each one is four bytes long.
    let limit = |files, bytes| ReadLimit { files, bytes };
    for (limit, read) in [
        (limit(100, usize::MAX), 100),
        (limit(100, 41), 10),
        (limit(100, 40), 10),
        (limit(100, 3), 0),
        (ReadLimit::NONE, 130),
    ] {
        let changesets = added_changesets(&client, 7, &details, CHANGESETS_DIR, limit);
        let changesets = changesets.unwrap().unwrap();
        let unread = 130 - read;
        assert_eq!((changesets.files.len(), changesets.unread), (read, unread));

        let issues = changesets.check(&[]).issues;
        let found = issues.iter().find(|issue| issue.path == CHANGESETS_DIR);
        let expected = format!(
            "too many changesets, or too much text in them. Not counted: {unread}. Shorten them, or \
             split the PR"
        );
        assert_eq!(
            found.map(|issue| &issue.reason),
            (unread > 0).then_some(&expected)
        );
    }
}

#[test]
fn a_read_is_tried_again_and_a_write_is_not() {
    let forge = StandIn::serve_writes({
        let reads = Mutex::new(0);
        move |_, request, _| {
            let mut reads = reads.lock().unwrap();
            *reads += i32::from(request.starts_with("GET "));
            match *reads {
                3 if request.starts_with("GET ") => ok("[]"),
                _ => ("502 Bad Gateway", String::new()),
            }
        }
    });
    let client = forge.client(ForgeKind::GitHub, "owner/repo");
    assert!(client.approve(7, "c0ffee").is_err());
    assert_eq!(forge.requests().len(), 1);
    assert_eq!(client.own_approval(7).unwrap(), None);
    assert_eq!(forge.requests().len(), 4);

    // A forge that stays down is not asked for ever, and one that refuses is not asked again.
    for (status, requests) in [("502 Bad Gateway", 3), ("403 Forbidden", 1)] {
        let forge = StandIn::serve(move |_, _| (status, String::new()));
        let client = forge.client(ForgeKind::GitHub, "owner/repo");
        assert!(client.own_approval(7).is_err());
        assert_eq!(forge.requests().len(), requests);
    }
}

/// A review as (id, author, state, flag that is set).
type Review = (
    u64,
    Option<&'static str>,
    &'static str,
    Option<&'static str>,
);

/// A forge whose change request 7, opened by `author`, has `reviews`, and whose token is `sampo`'s,
/// with the right to write or not.
fn reviewed(author: &'static str, can_write: bool, reviews: &'static [Review]) -> StandIn {
    StandIn::serve_writes(move |_, request, _| match request {
        "GET /user" => ok(r#"{"login":"sampo"}"#),
        "POST /graphql" => ok(r#"{"data":{"viewer":{"login":"sampo"}}}"#),
        "GET /repos/owner/repo" => {
            ok(json!({ "permissions": { "admin": false, "push": can_write } }).to_string())
        }
        "GET /repos/owner/repo/pulls/7" => {
            ok(json!({ "number": 7, "user": { "login": author } }).to_string())
        }
        r if r.starts_with("GET /repos/owner/repo/pulls/7/reviews?") => ok(Value::from_iter(
            reviews.iter().map(|(id, author, state, flag)| {
                json!({
                    "id": id, "user": author.map(|login| json!({ "login": login })),
                    "state": state, "dismissed": *flag == Some("dismissed"),
                    "stale": *flag == Some("stale"),
                })
            }),
        )
        .to_string()),
        "POST /repos/owner/repo/pulls/7/reviews" => ok(r#"{"id":9,"state":"APPROVED"}"#),
        "PUT /repos/owner/repo/pulls/7/reviews/4/dismissals" => ok("{}"),
        "DELETE /repos/owner/repo/pulls/7/reviews/4" => ("204 No Content", String::new()),
        // Review 5 is gone since it was listed.
        _ => not_found(),
    })
}

/// The requests that wrote something, with their body.
fn writes(forge: &StandIn) -> Vec<(String, String)> {
    let requests = forge.requests().into_iter();
    requests
        .filter(|request| request.method != "GET" && request.path != "/graphql")
        .map(|request| (format!("{} {}", request.method, request.path), request.body))
        .collect()
}

#[test]
fn only_a_standing_approval_by_the_account_is_its_own() {
    const OTHERS: &[Review] = &[
        (1, Some("maintainer"), "APPROVED", None),
        (2, None, "APPROVED", None),
        (3, Some("sampo"), "COMMENTED", None),
        (6, Some("sampo"), "DISMISSED", None),
        (7, Some("sampo"), "APPROVED", Some("dismissed")),
    ];
    const OWN: &[Review] = &[
        (4, Some("sampo"), "APPROVED", None),
        (5, Some("sampo"), "APPROVED", None),
        (8, Some("maintainer"), "APPROVED", None),
    ];
    for kind in [ForgeKind::GitHub, ForgeKind::Forgejo, ForgeKind::Gitea] {
        let forge = reviewed("ann", true, OTHERS);
        let client = forge.client(kind, "owner/repo");
        assert_eq!(client.own_approval(7).unwrap(), None, "{kind}");
        client.withdraw_approval(7, "Gone.").unwrap();
        assert_eq!(writes(&forge), []);

        let forge = reviewed("ann", true, OWN);
        let client = forge.client(kind, "owner/repo");
        let latest = Approval { review: Some(5) };
        assert_eq!(client.own_approval(7).unwrap(), Some(latest), "{kind}");
        client.withdraw_approval(7, "Gone.").unwrap();
        let expected = [4, 5].map(|id| {
            let review = format!("/repos/owner/repo/pulls/7/reviews/{id}");
            match kind {
                ForgeKind::GitHub => (
                    format!("PUT {review}/dismissals"),
                    r#"{"message":"Gone."}"#.to_string(),
                ),
                _ => (format!("DELETE {review}"), String::new()),
            }
        });
        assert_eq!(writes(&forge), expected);
    }
}

#[test]
fn an_outdated_approval_does_not_stand_and_can_be_withdrawn() {
    const OUTDATED: &[Review] = &[(4, Some("sampo"), "APPROVED", Some("stale"))];
    for kind in [ForgeKind::Forgejo, ForgeKind::Gitea] {
        let forge = reviewed("ann", true, OUTDATED);
        let client = forge.client(kind, "owner/repo");
        assert_eq!(client.own_approval(7).unwrap(), None, "{kind}");
        let removed = "DELETE /repos/owner/repo/pulls/7/reviews/4".to_string();
        client.withdraw_approval(7, "Gone.").unwrap();
        assert_eq!(writes(&forge), [(removed, String::new())]);
    }
}

#[test]
fn an_approval_counts_for_who_can_write_and_is_not_the_author() {
    for kind in [ForgeKind::Forgejo, ForgeKind::Gitea] {
        for (author, can_write, expected) in [
            ("ann", true, true),
            ("ann", false, false),
            ("sampo", true, false),
        ] {
            let forge = reviewed(author, can_write, &[]);
            let client = forge.client(kind, "owner/repo");
            assert_eq!(client.can_approve(7).unwrap(), expected, "{kind} {author}");
        }
        // What a request without a token gets.
        let forge = StandIn::serve(|_, _| ok("{}"));
        assert!(!forge.client(kind, "owner/repo").can_approve(7).unwrap());
    }

    let github = reviewed("ann", false, &[]);
    let client = github.client(ForgeKind::GitHub, "owner/repo");
    assert!(client.can_approve(7).unwrap());
    assert!(github.requests().is_empty());
}

#[test]
fn an_approval_names_the_commit_where_the_forge_checks_it() {
    for (kind, payload) in [
        (ForgeKind::GitHub, json!({ "event": "APPROVE" })),
        (
            ForgeKind::Forgejo,
            json!({ "event": "APPROVED", "commit_id": "c0ffee" }),
        ),
        (
            ForgeKind::Gitea,
            json!({ "event": "APPROVED", "commit_id": "c0ffee" }),
        ),
    ] {
        let forge = reviewed("ann", true, &[]);
        let client = forge.client(kind, "owner/repo");
        let approval = client.approve(7, "c0ffee").unwrap();
        assert_eq!(approval, Approval { review: Some(9) });
        let call = "POST /repos/owner/repo/pulls/7/reviews".to_string();
        assert_eq!(writes(&forge), [(call, payload.to_string())]);
        assert_eq!(forge.requests()[0].credentials, [credential(kind)]);
    }
}

#[test]
fn gitlab_says_where_the_account_stands_on_a_merge_request() {
    for (approved, can_approve) in [(false, true), (true, false), (false, false)] {
        let forge = StandIn::serve_writes(move |_, request, _| {
            match request.strip_prefix("GET /projects/owner%2Frepo/merge_requests/7/") {
                Some("approvals") => ok(json!({
                    "user_has_approved": approved, "user_can_approve": can_approve,
                    "approved": true, "approved_by": [],
                })
                .to_string()),
                Some(_) => not_found(),
                None => ("201 Created", "{}".into()),
            }
        });
        let client = forge.client(ForgeKind::GitLab, "owner/repo");
        let own = approved.then_some(Approval { review: None });
        assert_eq!(client.own_approval(7).unwrap(), own);
        assert_eq!(client.can_approve(7).unwrap(), can_approve);

        client.withdraw_approval(7, "Gone.").unwrap();
        client.approve(7, "c0ffee").unwrap();
        let at = "POST /projects/owner%2Frepo/merge_requests/7";
        let mut expected = vec![(format!("{at}/approve"), r#"{"sha":"c0ffee"}"#.to_string())];
        if approved {
            expected.insert(0, (format!("{at}/unapprove"), String::new()));
        }
        assert_eq!(writes(&forge), expected);
    }
}

#[test]
fn a_client_told_its_account_does_not_ask_for_it() {
    let marked = format!("{MARKER}\nold");
    let forge = commented(ForgeKind::GitHub, &[(5, Some("app[bot]"), &marked)], false);
    let client = forge
        .client(ForgeKind::GitHub, "owner/repo")
        .acting_as("app[bot]");
    let outcome = client.upsert_comment(7, MARKER, "new").unwrap();
    assert_eq!(outcome, CommentOutcome::Updated);
}

#[test]
fn the_token_of_a_check_never_leaves_the_instance() {
    let elsewhere = StandIn::serve(|_, _| ok("[]"));
    for kind in KINDS {
        let url = elsewhere.url.clone();
        let forge = StandIn::serve_writes(move |_, _, _| ("302 Found", format!("{url}/x")));
        let client = forge.client(kind, "owner/repo");
        assert!(client.change_request(7).is_err());
        assert!(client.added_files(7, "").is_err());
        assert!(client.file_at("a.md", "c0ffee", 7).is_err());
        assert!(client.upsert_comment(7, MARKER, "new").is_err());
        assert!(client.own_approval(7).is_err());
        assert!(client.approve(7, "c0ffee").is_err());
        assert!(client.withdraw_approval(7, "Gone.").is_err());
    }
    assert!(elsewhere.requests().is_empty());
}

/// Files whose content is their name.
struct Files {
    _dir: tempfile::TempDir,
    assets: Vec<ReleaseAsset>,
}

fn files(names: &[&str]) -> Files {
    let dir = tempfile::tempdir().unwrap();
    let assets = names
        .iter()
        .map(|name| {
            let path = dir.path().join(name);
            std::fs::write(&path, name).unwrap();
            ReleaseAsset {
                name: name.to_string(),
                path,
            }
        })
        .collect();
    Files { _dir: dir, assets }
}

const TAG: &str = "npm-@scope/demo-v1.2.3";

fn ensure_release(client: &ForgeClient, assets: &[ReleaseAsset]) -> ReleaseOutcome {
    client.ensure_release(&release_request(assets)).unwrap()
}

fn release_request(assets: &[ReleaseAsset]) -> ReleaseRequest<'_> {
    ReleaseRequest {
        tag: TAG,
        version: "1.2.3",
        body: "notes",
        prerelease: true,
        assets,
    }
}

/// The release `5` of [`TAG`], as `kind` answers. Forgejo and Gitea give their assets no `state`.
fn release_answer(kind: ForgeKind, url: &str, draft: bool, assets: &[(&str, &str)]) -> String {
    let assets: Vec<Value> = assets
        .iter()
        .enumerate()
        .map(|(id, (name, state))| match kind {
            ForgeKind::GitHub => json!({"id": id, "name": name, "state": state}),
            _ => json!({"id": id, "name": name, "size": 8, "uuid": "u"}),
        })
        .collect();
    let upload_url = match kind {
        ForgeKind::GitHub => format!("{url}/uploads/5/assets{{?name,label}}"),
        _ => format!("{url}/repos/owner/repo/releases/5/assets"),
    };
    json!({
        "id": 5, "tag_name": TAG, "html_url": "https://example.com/r",
        "upload_url": upload_url, "draft": draft, "assets": assets,
    })
    .to_string()
}

const BY_TAG: &str = "GET /repos/owner/repo/releases/tags/npm-@scope%2Fdemo-v1.2.3";
const LATEST: &str = "GET /repos/owner/repo/releases?per_page=100";
const CREATE: &str = "POST /repos/owner/repo/releases";
const PUBLISH: &str = "PATCH /repos/owner/repo/releases/5";

fn upload(kind: ForgeKind, name: &str) -> String {
    match kind {
        ForgeKind::GitHub => format!("POST /uploads/5/assets?name={name}"),
        _ => format!("POST /repos/owner/repo/releases/5/assets?name={name}"),
    }
}

/// How `kind` is asked for a release: GitHub alone never returns a draft by tag.
fn lookup(kind: ForgeKind) -> Vec<String> {
    match kind {
        ForgeKind::GitHub => vec![BY_TAG.into(), LATEST.into()],
        _ => vec![BY_TAG.into()],
    }
}

/// A forge that has the release of [`TAG`] as a draft or published, or none when `existing` is
/// `None`. It refuses to take the asset `refused`.
fn release_forge(kind: ForgeKind, existing: Option<(bool, &'static [(&str, &str)])>) -> StandIn {
    StandIn::serve_writes(move |url, request, body| {
        let release = existing.map(|(draft, assets)| release_answer(kind, url, draft, assets));
        let draft = existing.is_some_and(|(draft, _)| draft);
        match request {
            BY_TAG => match release {
                Some(release) if !(kind == ForgeKind::GitHub && draft) => ok(release),
                _ => not_found(),
            },
            LATEST => ok(format!(
                "[{}]",
                release.filter(|_| draft).unwrap_or_default()
            )),
            CREATE if existing.is_none() => {
                let draft = body.contains(r#""draft":true"#);
                ("201 Created", release_answer(kind, url, draft, &[]))
            }
            PUBLISH => ok(release_answer(kind, url, false, &[])),
            r if r.starts_with("DELETE /repos/owner/repo/releases/assets/") => {
                ("204 No Content", String::new())
            }
            r if r.ends_with("?name=refused") => (
                "500 Internal Server Error",
                r#"{"message":"no space"}"#.into(),
            ),
            r if r.starts_with("POST ") && r.ends_with(&format!("?name={body}")) => {
                ("201 Created", "{}".into())
            }
            _ => not_found(),
        }
    })
}

#[test]
fn a_new_release_stays_a_draft_until_its_assets_are_up() {
    for kind in REST {
        let forge = release_forge(kind, None);
        let files = files(&["a.tar.gz", "b.tar.gz"]);
        let outcome = ensure_release(&forge.client(kind, "owner/repo"), &files.assets);

        assert_eq!(outcome.state, ReleaseState::Published);
        assert_eq!(outcome.added, ["a.tar.gz", "b.tar.gz"]);
        assert!(outcome.failed.is_empty());
        let mut expected = lookup(kind);
        expected.extend([
            CREATE.into(),
            upload(kind, "a.tar.gz"),
            upload(kind, "b.tar.gz"),
            PUBLISH.into(),
        ]);
        assert_eq!(forge.calls(), expected, "{kind}");
        let requests = forge.requests();
        let created = requests.iter().find(|r| r.method == "POST").unwrap();
        assert_eq!(
            created.json(),
            json!({"tag_name": TAG, "name": TAG, "body": "notes", "draft": true, "prerelease": true})
        );
        assert_eq!(requests.last().unwrap().json(), json!({"draft": false}));
        assert!(requests.iter().all(|r| r.credentials == [credential(kind)]));
    }
}

#[test]
fn a_new_release_without_assets_is_published_at_once() {
    for kind in REST {
        let forge = release_forge(kind, None);
        let outcome = ensure_release(&forge.client(kind, "owner/repo"), &[]);
        assert_eq!(outcome.state, ReleaseState::Published);
        let mut expected = lookup(kind);
        expected.push(CREATE.into());
        assert_eq!(forge.calls(), expected, "{kind}");
        assert_eq!(forge.requests().last().unwrap().json()["draft"], false);
    }
}

#[test]
fn an_existing_release_is_a_successful_rerun() {
    for kind in REST {
        let forge = release_forge(kind, Some((false, &[("a.tar.gz", "uploaded")])));
        let client = forge.client(kind, "owner/repo");
        let files = files(&["a.tar.gz"]);
        for assets in [&files.assets[..], &[]] {
            let outcome = ensure_release(&client, assets);
            assert_eq!(outcome.state, ReleaseState::AlreadyPublished);
            assert!(outcome.added.is_empty() && outcome.failed.is_empty());
        }
        assert_eq!(forge.calls(), [BY_TAG, BY_TAG], "{kind}");
    }
}

#[test]
fn a_draft_is_published_even_without_assets_to_add() {
    for kind in REST {
        let forge = release_forge(kind, Some((true, &[("a.tar.gz", "uploaded")])));
        let outcome = ensure_release(&forge.client(kind, "owner/repo"), &[]);
        assert_eq!(outcome.state, ReleaseState::Published);
        let mut expected = lookup(kind);
        expected.push(PUBLISH.into());
        assert_eq!(forge.calls(), expected, "{kind}");
    }
}

#[test]
fn a_rerun_uploads_only_what_is_missing() {
    for kind in REST {
        for draft in [true, false] {
            let forge = release_forge(kind, Some((draft, &[("a.tar.gz", "uploaded")])));
            let files = files(&["a.tar.gz", "b.tar.gz"]);
            let outcome = ensure_release(&forge.client(kind, "owner/repo"), &files.assets);

            assert_eq!(outcome.added, ["b.tar.gz"]);
            let mut expected = if draft {
                lookup(kind)
            } else {
                vec![BY_TAG.into()]
            };
            expected.push(upload(kind, "b.tar.gz"));
            if draft {
                assert_eq!(outcome.state, ReleaseState::Published);
                expected.push(PUBLISH.into());
            } else {
                assert_eq!(outcome.state, ReleaseState::AlreadyPublished);
            }
            assert_eq!(forge.calls(), expected, "{kind}");
        }
    }
}

#[test]
fn a_half_uploaded_asset_is_replaced() {
    let kind = ForgeKind::GitHub;
    let forge = release_forge(
        kind,
        Some((true, &[("a.tar.gz", "uploaded"), ("b.tar.gz", "starter")])),
    );
    let files = files(&["a.tar.gz", "b.tar.gz"]);
    let outcome = ensure_release(&forge.client(kind, "owner/repo"), &files.assets);
    assert_eq!(outcome.added, ["b.tar.gz"]);
    assert_eq!(
        forge.calls()[2..],
        [
            "DELETE /repos/owner/repo/releases/assets/1".to_string(),
            upload(kind, "b.tar.gz"),
            PUBLISH.into(),
        ]
    );
}

#[test]
fn a_failed_asset_keeps_a_draft_and_stops_no_other() {
    for kind in REST {
        for draft in [true, false] {
            let forge = release_forge(kind, Some((draft, &[])));
            let mut files = files(&["refused", "b.tar.gz", "gone"]);
            files.assets[2].path.push("missing");
            let outcome = ensure_release(&forge.client(kind, "owner/repo"), &files.assets);

            assert_eq!(
                outcome.state,
                if draft {
                    ReleaseState::Unpublished
                } else {
                    ReleaseState::AlreadyPublished
                }
            );
            assert_eq!(outcome.added, ["b.tar.gz"]);
            let [(refused, refusal), (gone, _)] = &outcome.failed[..] else {
                panic!("{outcome:?}");
            };
            assert_eq!((refused.as_str(), gone.as_str()), ("refused", "gone"));
            assert!(refusal.to_string().contains("no space"), "{refusal}");
            assert!(!forge.calls().contains(&PUBLISH.to_string()));
        }
    }
}

#[test]
fn an_immutable_release_takes_no_more_assets() {
    let forge = StandIn::serve_writes(|_, _, _| {
        ok(r#"{"id":5,"tag_name":"v1","upload_url":"","draft":false,"immutable":true,"assets":[]}"#)
    });
    let files = files(&["a.tar.gz"]);
    let error = forge
        .client(ForgeKind::GitHub, "owner/repo")
        .ensure_release(&release_request(&files.assets))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("published and immutable") && error.contains("'a.tar.gz'"),
        "{error}"
    );
    assert_eq!(forge.calls(), [BY_TAG]);
}

#[test]
fn a_refused_release_is_reported_as_it_is() {
    for (kind, wording) in [
        (ForgeKind::GitHub, "already_exists"),
        (ForgeKind::Forgejo, "Release has no Tag"),
        (ForgeKind::Gitea, "Release is has no Tag"),
    ] {
        let forge = StandIn::serve_writes(move |_, request, _| match request {
            CREATE if kind == ForgeKind::GitHub => (
                "422 Unprocessable Entity",
                format!(r#"{{"errors":[{{"code":"{wording}"}}]}}"#),
            ),
            CREATE => ("409 Conflict", format!(r#"{{"message":"{wording}"}}"#)),
            LATEST => ok("[]"),
            _ => not_found(),
        });
        let error = forge
            .client(kind, "owner/repo")
            .ensure_release(&release_request(&[]))
            .unwrap_err()
            .to_string();
        assert!(error.contains(wording), "{error}");
        assert_eq!(write_calls(&forge), [CREATE]);
    }
}

#[test]
fn a_release_published_since_the_lookup_is_completed() {
    for kind in REST {
        for draft in [false, true] {
            let forge = StandIn::serve_writes({
                let exists = Mutex::new(false);
                move |url, request, _| {
                    let release = release_answer(kind, url, draft, &[("a.tar.gz", "uploaded")]);
                    // GitHub alone never returns a draft by tag.
                    let listed = draft && kind == ForgeKind::GitHub;
                    let mut exists = exists.lock().unwrap();
                    match request {
                        BY_TAG if *exists && !listed => ok(release),
                        LATEST if *exists && listed => ok(format!("[{release}]")),
                        LATEST => ok("[]"),
                        CREATE => {
                            *exists = true;
                            match kind {
                                ForgeKind::GitHub => (
                                    "422 Unprocessable Entity",
                                    r#"{"errors":[{"code":"already_exists"}]}"#.into(),
                                ),
                                ForgeKind::Gitea => (
                                    "409 Conflict",
                                    r#"{"message":"Release is has no Tag"}"#.into(),
                                ),
                                _ => ("409 Conflict", r#"{"message":"Release has no Tag"}"#.into()),
                            }
                        }
                        r if r == upload(kind, "b.tar.gz") => ("201 Created", "{}".into()),
                        _ => not_found(),
                    }
                }
            });
            let files = files(&["a.tar.gz", "b.tar.gz"]);
            let client = forge.client(kind, "owner/repo");
            let outcome = client.ensure_release(&release_request(&files.assets));

            if draft {
                // The run that created it is still filling it.
                let error = outcome.unwrap_err().to_string();
                assert!(error.contains("failed to create the release"), "{error}");
                assert_eq!(write_calls(&forge), [CREATE], "{kind}");
                continue;
            }
            let outcome = outcome.unwrap();
            assert_eq!(outcome.state, ReleaseState::AlreadyPublished);
            assert_eq!(outcome.added, ["b.tar.gz"]);
            assert!(outcome.failed.is_empty());
            let mut expected = lookup(kind);
            expected.extend([CREATE.into(), BY_TAG.into(), upload(kind, "b.tar.gz")]);
            assert_eq!(forge.calls(), expected, "{kind}");
        }
    }
}

#[test]
fn github_takes_uploads_on_another_domain_with_the_token() {
    // `uploads.github.com`, named by the API.
    let uploads = StandIn::serve_writes(|_, _, _| ("201 Created", "{}".into()));
    let address = uploads.url.clone();
    let forge = StandIn::serve_writes(move |_, request, _| match request {
        BY_TAG => ok(release_answer(ForgeKind::GitHub, &address, false, &[])),
        _ => not_found(),
    });
    let files = files(&["a.tar.gz"]);
    let outcome = ensure_release(
        &forge.client(ForgeKind::GitHub, "owner/repo"),
        &files.assets,
    );
    assert_eq!(outcome.added, ["a.tar.gz"]);
    let [upload] = &uploads.requests()[..] else {
        panic!("{:?}", uploads.calls());
    };
    assert_eq!(upload.body, "a.tar.gz");
    assert_eq!(upload.credentials, [credential(ForgeKind::GitHub)]);
}

const GITLAB_RELEASE: &str = "GET /projects/group%2Fproject/releases/npm-@scope%2Fdemo-v1.2.3";
const GITLAB_CREATE: &str = "POST /projects/group%2Fproject/releases";

/// [`TAG`] in the characters of the generic registry, with the start of its digest.
fn stored_package() -> String {
    format!("npm--scope-demo-v1.2.3-{}", &sha256(TAG)[..8])
}

fn gitlab_file(method: &str, name: &str) -> String {
    let package = stored_package();
    format!("{method} /projects/group%2Fproject/packages/generic/{package}/1.2.3/{name}")
}

#[test]
fn gitlab_stores_the_assets_then_creates_the_release_with_its_links() {
    let forge = StandIn::serve_writes(|_, request, body| match request {
        // `a` was stored by an earlier run that failed before the release existed.
        r if r == gitlab_file("HEAD", "a.tar.gz") => ok(""),
        r if r.starts_with("HEAD ") => ("404 Not Found", String::new()),
        r if r == gitlab_file("PUT", "b.tar.gz") && body == "b.tar.gz" => {
            ("201 Created", r#"{"message":"201 Created"}"#.into())
        }
        GITLAB_CREATE => ("201 Created", "{}".into()),
        _ => not_found(),
    });
    // Releases and packages are within the reach of a job token.
    let token = Token::GitLabJob("secret".into());
    let client = forge.client_with(ForgeKind::GitLab, "group/project", Some(token));
    let files = files(&["a.tar.gz", "b.tar.gz"]);
    let outcome = ensure_release(&client, &files.assets);

    assert_eq!(outcome.state, ReleaseState::Published);
    assert_eq!(outcome.added, ["a.tar.gz", "b.tar.gz"]);
    assert_eq!(
        forge.calls(),
        [
            GITLAB_RELEASE.to_string(),
            gitlab_file("HEAD", "a.tar.gz"),
            gitlab_file("HEAD", "b.tar.gz"),
            gitlab_file("PUT", "b.tar.gz"),
            GITLAB_CREATE.into(),
        ]
    );
    let link = |name: &str| {
        json!({
            "name": name,
            "url": gitlab_file(&forge.url, name).replace(' ', ""),
            "direct_asset_path": format!("/{name}"),
            "link_type": "package",
        })
    };
    let requests = forge.requests();
    assert_eq!(
        requests.last().unwrap().json(),
        json!({
            "tag_name": TAG,
            "name": TAG,
            "description": "notes",
            "assets": {"links": [link("a.tar.gz"), link("b.tar.gz")]},
        })
    );
    assert!(
        requests
            .iter()
            .all(|request| request.credentials == ["job-token: secret"])
    );
}

#[test]
fn a_gitlab_release_is_read_back_with_the_digests_of_its_files() {
    let links = Arc::new(Mutex::new(Value::Null));
    let created = Arc::clone(&links);
    let digest = sha256("a.tar.gz");
    let listed = digest.clone();
    let forge = StandIn::serve_writes(move |_, request, body| match request {
        GITLAB_CREATE => {
            let release: Value = serde_json::from_str(body).unwrap();
            *created.lock().unwrap() = release["assets"].clone();
            ("201 Created", "{}".into())
        }
        GITLAB_RELEASE => match &*created.lock().unwrap() {
            Value::Null => not_found(),
            assets => ok(json!({ "assets": assets }).to_string()),
        },
        r if r.starts_with("HEAD ") => ("404 Not Found", String::new()),
        r if r.starts_with("PUT ") => ("201 Created", "{}".into()),
        r if r.contains("/packages?") && r.contains(&stored_package()) => {
            ok(json!([{"id": 2, "name": stored_package(), "version": "1.2.3"}]).to_string())
        }
        r if r.contains("/packages/2/package_files?") => ok(format!(
            r#"[{{"file_name":"a.tar.gz","file_sha256":"{listed}"}}]"#
        )),
        _ => not_found(),
    });
    let client = forge.client(ForgeKind::GitLab, "group/project");
    let files = files(&["a.tar.gz"]);
    let first = ensure_release(&client, &files.assets);
    assert_eq!(first.state, ReleaseState::Published);
    let release = client.release(TAG).unwrap().unwrap();
    assert_eq!(release.assets[0].name, "a.tar.gz");
    assert_eq!(release.assets[0].sha256, Some(digest));

    let rerun = ensure_release(&client, &files.assets);
    assert_eq!(rerun.state, ReleaseState::AlreadyPublished);
    assert!(rerun.added.is_empty());
}

#[test]
fn gitlab_gives_a_link_no_path_that_it_would_refuse() {
    let forge = StandIn::serve_writes(|_, request, _| match request {
        GITLAB_RELEASE => not_found(),
        r if r.starts_with("HEAD ") => ok(""),
        _ => ("201 Created", "{}".into()),
    });
    let names = [
        "cli-1.0.0+build.1.tar.gz",
        "a~b.zip",
        "a@b.zip",
        "ab",
        "cli-",
        "cli.zip",
    ];
    let files = files(&names);
    let client = forge.client(ForgeKind::GitLab, "group/project");
    assert_eq!(ensure_release(&client, &files.assets).added, names);
    let release = forge.requests().pop().unwrap().json();
    let links = release["assets"]["links"].as_array().unwrap();
    let paths: Vec<_> = links
        .iter()
        .filter_map(|link| link["direct_asset_path"].as_str())
        .collect();
    assert_eq!(links.len(), names.len());
    assert_eq!(paths, ["/cli.zip"]);
}

#[test]
fn gitlab_never_shares_a_file_between_two_releases() {
    let forge = StandIn::serve_writes(|_, request, _| match request {
        r if r.starts_with("GET ") => not_found(),
        r if r.starts_with("HEAD ") => ("404 Not Found", String::new()),
        _ => ("201 Created", "{}".into()),
    });
    let client = forge.client(ForgeKind::GitLab, "group/project");
    let files = files(&["cli.tar.gz"]);
    let tags = [
        "cargo-cli-v1.0.0",
        "npm-cli-v1.0.0",
        "@scope/cli-v1.0.0",
        "scope-cli-v1.0.0",
    ];
    for tag in tags {
        let request = ReleaseRequest {
            tag,
            version: "1.0.0",
            ..release_request(&files.assets)
        };
        assert!(client.ensure_release(&request).unwrap().failed.is_empty());
    }
    let mut stored = forge.calls();
    stored.retain(|call| call.starts_with("PUT "));
    assert!(stored[0].contains("/generic/cargo-cli-v1.0.0/1.0.0/cli.tar.gz"));
    stored.sort();
    stored.dedup();
    assert_eq!(stored.len(), tags.len(), "{stored:?}");
}

#[test]
fn gitlab_links_only_what_a_release_lacks() {
    let forge = StandIn::serve_writes(|_, request, _| match request {
        GITLAB_RELEASE => {
            ok(r#"{"assets":{"links":[{"name":"a.tar.gz","url":"https://example.com/a"}]}}"#)
        }
        r if r.starts_with("HEAD ") => ("404 Not Found", String::new()),
        r if r == gitlab_file("PUT", "refused") => ("403 Forbidden", "{}".into()),
        r if r.starts_with("PUT ") || r.ends_with("/assets/links") => ("201 Created", "{}".into()),
        _ => not_found(),
    });
    let files = files(&["a.tar.gz", "refused", "b.tar.gz"]);
    let client = forge.client(ForgeKind::GitLab, "group/project");
    let outcome = ensure_release(&client, &files.assets);
    assert_eq!(outcome.state, ReleaseState::AlreadyPublished);
    assert_eq!(outcome.added, ["b.tar.gz"]);
    assert_eq!(outcome.failed[0].0, "refused");
    let requests = forge.requests();
    assert_eq!(requests.len(), 6, "{:?}", forge.calls());
    assert!(
        requests[5]
            .path
            .ends_with("/releases/npm-@scope%2Fdemo-v1.2.3/assets/links")
    );
    assert_eq!(requests[5].json()["name"], "b.tar.gz");
}

#[test]
fn a_gitlab_release_is_not_created_without_all_its_assets() {
    let forge = StandIn::serve_writes(|_, request, _| match request {
        r if r.starts_with("HEAD ") => ("404 Not Found", String::new()),
        r if r == gitlab_file("PUT", "refused") => ("403 Forbidden", "{}".into()),
        r if r.starts_with("PUT ") => ("201 Created", "{}".into()),
        _ => not_found(),
    });
    let files = files(&["refused", "b.tar.gz"]);
    let client = forge.client(ForgeKind::GitLab, "group/project");
    let outcome = ensure_release(&client, &files.assets);
    assert_eq!(outcome.state, ReleaseState::Unpublished);
    assert_eq!(outcome.failed[0].0, "refused");
    assert!(!forge.calls().contains(&GITLAB_CREATE.to_string()));
}

#[test]
fn gitlab_tokens_stay_on_the_instance_when_a_file_is_in_object_storage() {
    let storage = StandIn::serve_writes(|_, _, _| ok(""));
    for token in [
        Token::Access("secret".into()),
        Token::GitLabJob("secret".into()),
    ] {
        let bucket = format!("{}/bucket/a.tar.gz?signature=s", storage.url);
        let forge = StandIn::serve_writes(move |_, request, _| match request {
            r if r.starts_with("HEAD ") => ("302 Found", bucket.clone()),
            GITLAB_CREATE => ("201 Created", "{}".into()),
            _ => not_found(),
        });
        let client = forge.client_with(ForgeKind::GitLab, "group/project", Some(token));
        let files = files(&["a.tar.gz"]);
        // The redirect says the file is stored: it is linked, and not uploaded again.
        let outcome = ensure_release(&client, &files.assets);
        assert_eq!(outcome.state, ReleaseState::Published);
        assert_eq!(forge.calls().len(), 3, "{:?}", forge.calls());
    }
    assert!(storage.requests().is_empty());
}

/// A GitHub instance whose REST API is under `rest`, with GraphQL at `graphql`.
fn discussions(
    graphql: &'static str,
    rest: &str,
    categories: &'static str,
) -> (StandIn, ForgeClient) {
    let forge = StandIn::serve_writes(move |_, request, body| {
        if request != format!("POST {graphql}") {
            return not_found();
        }
        if body.contains("mutation") {
            return ok(
                r#"{"data":{"createDiscussion":{"discussion":{"url":"https://example.com/d"}}}}"#,
            );
        }
        ok(format!(
            r#"{{"data":{{"repository":{{"id":"R","discussionCategories":{{"nodes":[{categories}]}}}}}}}}"#
        ))
    });
    let client = ForgeClient::new(
        Forge {
            kind: ForgeKind::GitHub,
            web_url: forge.url.clone(),
            api_url: format!("{}{rest}", forge.url),
            repository: "owner/repo".into(),
        },
        Some(Token::Access("secret".into())),
    );
    (forge, client)
}

#[test]
fn a_discussion_is_opened_on_the_instance_and_links_there() {
    // GitHub.com, then an Enterprise Server.
    for (graphql, rest) in [("/graphql", ""), ("/api/graphql", "/api/v3")] {
        let (forge, client) = discussions(
            graphql,
            rest,
            r#"{"id":"G","slug":"general"},{"id":"A","slug":"announcements"},{"id":"N","slug":"news"}"#,
        );
        for (wanted, category) in [(Some("news"), "N"), (Some("missing"), "A"), (None, "A")] {
            client
                .announce_release("demo-v1.0.0", "notes", wanted)
                .unwrap();
            let requests = forge.requests();
            let [.., looked, opened] = &requests[..] else {
                panic!("{requests:?}");
            };
            assert_eq!(
                looked.json()["variables"],
                json!({"owner": "owner", "name": "repo"})
            );
            assert_eq!(
                opened.json()["variables"],
                json!({
                    "repositoryId": "R",
                    "categoryId": category,
                    "title": "Release demo-v1.0.0",
                    "body": format!("notes\n\n—\nSee release page: {}/owner/repo/releases/tag/demo-v1.0.0", forge.url),
                })
            );
            assert_eq!(opened.credentials, [credential(ForgeKind::GitHub)]);
        }
    }
}

#[test]
fn a_discussion_that_cannot_open_says_why() {
    let (_, client) = discussions("/graphql", "", "");
    let error = client.announce_release("v1", "notes", None).unwrap_err();
    assert!(
        error.to_string().contains("no discussion category"),
        "{error}"
    );

    for (answer, reason) in [
        (not_found(), "disabled in the repository's settings"),
        (("403 Forbidden", "{}".into()), "discussions: write"),
        (
            ok(
                r#"{"data":{"repository":null},"errors":[{"message":"Could not resolve to a Repository"}]}"#,
            ),
            "Could not resolve to a Repository",
        ),
    ] {
        let forge = StandIn::serve_writes(move |_, _, _| answer.clone());
        let client = forge.client(ForgeKind::GitHub, "owner/repo");
        let error = client.announce_release("v1", "notes", None).unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
    }
}

#[test]
fn force_branch_updates_a_branch_that_exists() {
    let forge = StandIn::serve_writes(|_, _, _| ok("{}"));
    let client = forge.client(ForgeKind::GitHub, "owner/repo");
    client.force_branch("release/main", "abc").unwrap();
    assert_eq!(
        forge.calls(),
        [
            "GET /repos/owner/repo/git/ref/heads/release/main",
            "PATCH /repos/owner/repo/git/refs/heads/release/main",
        ]
    );
    assert_eq!(
        forge.requests()[1].json(),
        json!({"sha": "abc", "force": true})
    );
}

#[test]
fn force_branch_creates_a_branch_that_is_missing() {
    let forge = StandIn::serve_writes(|_, request, _| match request {
        "POST /repos/owner/repo/git/refs" => ("201 Created", "{}".into()),
        _ => not_found(),
    });
    let client = forge.client(ForgeKind::GitHub, "owner/repo");
    client.force_branch("release/main", "abc").unwrap();
    assert_eq!(
        forge.calls(),
        [
            "GET /repos/owner/repo/git/ref/heads/release/main",
            "POST /repos/owner/repo/git/refs",
        ]
    );
    assert_eq!(
        forge.requests()[1].json(),
        json!({"ref": "refs/heads/release/main", "sha": "abc"})
    );
}

#[test]
fn a_refused_branch_update_is_reported_as_it_is() {
    let forge = StandIn::serve_writes(|_, request, _| {
        if request.starts_with("GET ") {
            return ok("{}");
        }
        (
            "422 Unprocessable Entity",
            r#"{"message":"Cannot force-push to this branch"}"#.into(),
        )
    });
    let client = forge.client(ForgeKind::GitHub, "owner/repo");
    let error = client.force_branch("release/main", "abc").unwrap_err();
    assert!(error.to_string().contains("Cannot force-push"), "{error}");
    assert_eq!(forge.requests().len(), 2);
}

#[test]
fn a_failed_branch_lookup_writes_nothing() {
    let forge = StandIn::serve_writes(|_, _, _| {
        (
            "403 Forbidden",
            r#"{"message":"Resource not accessible"}"#.into(),
        )
    });
    let client = forge.client(ForgeKind::GitHub, "owner/repo");
    let error = client.force_branch("release/main", "abc").unwrap_err();
    assert!(error.to_string().contains("Resource not accessible"));
    assert_eq!(forge.requests().len(), 1);
}

#[test]
fn create_commit_stops_when_github_builds_another_tree() {
    let forge = StandIn::serve_writes(|_, _, _| ("201 Created", r#"{"sha":"remote"}"#.into()));
    let error = forge
        .client(ForgeKind::GitHub, "owner/repo")
        .create_commit("message", "parent", "base", "local", &[])
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("remote") && error.contains("local"),
        "{error}"
    );
    assert_eq!(forge.calls(), ["POST /repos/owner/repo/git/trees"]);
}

#[test]
fn create_commit_commits_the_tree_it_checked() {
    let forge = StandIn::serve_writes(|_, request, _| {
        let sha = request.rsplit('/').next().unwrap();
        ("201 Created", format!(r#"{{"sha":"{sha}"}}"#))
    });
    let client = forge.client(ForgeKind::GitHub, "owner/repo");
    let blob = client.create_blob(&[0xff, 0xfe, 0]).unwrap();
    let entry = |path: &str, source| TreeEntry {
        path: path.into(),
        mode: "100644".into(),
        kind: "blob",
        source,
    };
    let content = "# Changelog\n".to_string();
    let entries = [
        entry("CHANGELOG.md", TreeSource::Content { content }),
        entry("logo.png", TreeSource::Sha { sha: Some(blob) }),
        entry(".sampo/changesets/done.md", TreeSource::Sha { sha: None }),
    ];
    let commit = client
        .create_commit("message", "parent", "base", "trees", &entries)
        .unwrap();
    assert_eq!(commit, "commits");
    let sent: Vec<Value> = forge.requests().iter().map(Request::json).collect();
    assert_eq!(
        sent,
        [
            json!({"content": "//4A", "encoding": "base64"}),
            // Text goes inline, and a deleted path has a null sha.
            json!({
                "base_tree": "base",
                "tree": [
                    {"path": "CHANGELOG.md", "mode": "100644", "type": "blob", "content": "# Changelog\n"},
                    {"path": "logo.png", "mode": "100644", "type": "blob", "sha": "blobs"},
                    {"path": ".sampo/changesets/done.md", "mode": "100644", "type": "blob", "sha": null},
                ],
            }),
            json!({"message": "message", "tree": "trees", "parents": ["parent"]}),
        ]
    );
}

#[test]
fn what_only_github_has_is_refused_elsewhere_before_any_request() {
    for kind in [ForgeKind::GitLab, ForgeKind::Forgejo, ForgeKind::Gitea] {
        let forge = StandIn::serve_writes(|_, _, _| ok("{}"));
        let client = forge.client(kind, "owner/repo");
        for error in [
            client.announce_release("v1", "notes", None).unwrap_err(),
            client.create_blob(b"").unwrap_err(),
            client.create_commit("m", "p", "b", "l", &[]).unwrap_err(),
            client.force_branch("main", "abc").unwrap_err(),
        ] {
            assert!(error.to_string().contains("only GitHub"), "{error}");
        }
        assert!(forge.requests().is_empty());
    }
}

/// Reads a real instance. `SAMPO_LIVE_FORGE` is `kind|web-url|repository|token|sha|login|tag`:
/// `login` is the account expected behind the commit `sha`, and `tag` has a published release
/// with at least one asset. An empty token reads anonymously, and an empty login expects none.
///
/// `|head|base|new-tag` after them also writes, so only on a throwaway repository: `head` is a
/// pushed branch ahead of `base`, with no open change request, and `new-tag` a pushed tag without
/// a release.
///
/// `SAMPO_LIVE_CHANGE_REQUEST` is the number of an open change request that adds a changeset, a
/// fork's at best, on which the test comments.
#[test]
#[ignore = "needs a real instance"]
fn live_instance_answers_every_call() {
    let spec = std::env::var("SAMPO_LIVE_FORGE").expect("SAMPO_LIVE_FORGE");
    let parts: Vec<&str> = spec.split('|').collect();
    let [
        kind,
        web_url,
        repository,
        token,
        sha,
        login,
        tag,
        ref writes @ ..,
    ] = parts[..]
    else {
        panic!(
            "SAMPO_LIVE_FORGE is kind|web-url|repository|token|sha|login|tag[|head|base|new-tag]"
        );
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

    if let Ok(number) = std::env::var("SAMPO_LIVE_CHANGE_REQUEST") {
        live_check(&client, number.parse().expect("a number"));
    }
    match *writes {
        [] => {}
        [head, base, new_tag] => live_writes(&client, head, base, new_tag),
        _ => panic!("the writes take head|base|new-tag"),
    }
}

fn live_check(client: &ForgeClient, number: u64) {
    let details = client.change_request(number).unwrap();
    println!("{details:?}");
    let changesets = client.added_files(number, ".sampo/changesets/").unwrap();
    assert!(!changesets.is_empty());
    for path in &changesets {
        println!(
            "{path}\n{}",
            match client.file_at(path, &details.head_commit, 10_000).unwrap() {
                FileText::Text(text) => text,
                other => panic!("{other:?}"),
            }
        );
    }

    let comment = |text| client.upsert_comment(number, "<!-- sampo-live-test -->", text);
    comment("First text.\n").unwrap();
    assert_eq!(comment("Second text.\n").unwrap(), CommentOutcome::Updated);
    assert_eq!(
        comment("Second text.\n").unwrap(),
        CommentOutcome::Unchanged
    );
}

fn live_writes(client: &ForgeClient, head: &str, base: &str, tag: &str) {
    let opened = client.ensure_change_request(head, base, "Release", "first");
    let updated = client.ensure_change_request(head, base, "Release", "second");
    let (opened, updated) = (opened.unwrap(), updated.unwrap());
    assert!(opened.created && !updated.created);
    assert_eq!(opened.url, updated.url);

    let files = files(&["demo-a.tar.gz", "demo-b.tar.gz"]);
    let ensure = |assets| {
        let request = ReleaseRequest {
            tag,
            version: "1.0.0",
            body: "notes",
            prerelease: false,
            assets,
        };
        let outcome = client.ensure_release(&request).unwrap();
        assert!(outcome.failed.is_empty(), "{outcome:?}");
        (outcome.state, outcome.added)
    };
    let (a, b) = ("demo-a.tar.gz".to_string(), "demo-b.tar.gz".to_string());
    assert_eq!(
        ensure(&files.assets[..1]),
        (ReleaseState::Published, vec![a.clone()])
    );
    let completed = (ReleaseState::AlreadyPublished, vec![b.clone()]);
    assert_eq!(ensure(&files.assets), completed);
    assert_eq!(
        ensure(&files.assets),
        (ReleaseState::AlreadyPublished, Vec::new())
    );

    let release = client.release(tag).unwrap().expect("a published release");
    let mut names: Vec<_> = release.assets.iter().map(|asset| &asset.name).collect();
    names.sort();
    assert_eq!(names, [&a, &b]);
    let dir = tempfile::tempdir().unwrap();
    for asset in &release.assets {
        let saved = client.download(asset, dir.path()).unwrap();
        assert_eq!(saved.sha256, sha256(&asset.name));
    }
    println!("{}\n{}", updated.url, client.forge().release_url(tag));
}
