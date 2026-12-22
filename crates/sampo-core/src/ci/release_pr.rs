use super::git::{self, Checkout, FileChange, Worktree};
use super::options::Options;
use super::pr_body::build_release_pr_body;
use crate::errors::Result;
use crate::release::{release_on, stabilize_on};
use crate::{Config, ForgeClient, ReleaseOutput, TreeEntry, TreeSource, discover_workspace};
use semver::Version;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug)]
pub(super) struct ReleasePlan {
    pub has_changes: bool,
    /// key: canonical identifier, value: (display name, old version, new version)
    pub releases: BTreeMap<String, (String, String, String)>,
}

impl From<ReleaseOutput> for ReleasePlan {
    fn from(output: ReleaseOutput) -> Self {
        Self {
            has_changes: !output.released_packages.is_empty(),
            releases: output
                .released_packages
                .into_iter()
                .map(|pkg| (pkg.identifier, (pkg.name, pkg.old_version, pkg.new_version)))
                .collect(),
        }
    }
}

/// What a release on `branch` would do
pub(super) fn capture_release_plan(workspace: &Path, branch: &str) -> Result<ReleasePlan> {
    release_on(Some(branch), workspace, true).map(ReleasePlan::from)
}

/// What stabilizing the pre-releases on `branch` would do
pub(super) fn capture_stabilize_plan(workspace: &Path, branch: &str) -> Result<ReleasePlan> {
    stabilize_on(Some(branch), workspace, true).map(ReleasePlan::from)
}

/// Open the pull request of a release branch, or update the open one
fn ensure_release_pr(
    client: &ForgeClient,
    pr_branch: &str,
    base_branch: &str,
    title: &str,
    body: &str,
) -> Result<()> {
    println!("Creating/updating PR: {} <- {}", base_branch, pr_branch);
    let request = client.ensure_change_request(pr_branch, base_branch, title, body)?;
    let done = if request.created {
        "created"
    } else {
        "updated"
    };
    println!("PR {} successfully: {}", done, request.url);
    Ok(())
}

pub(super) fn prepare_release_pr(
    checkout: &Checkout,
    options: &Options,
    config: &Config,
    branch: &str,
    client: &ForgeClient,
    plan: &ReleasePlan,
) -> Result<bool> {
    let workspace = checkout.root;
    let releases = &plan.releases;

    // Configuration
    let base_branch = options
        .base_branch
        .clone()
        .unwrap_or_else(|| branch.to_string());
    let is_prerelease = plan_includes_prerelease(releases);
    let pr_branch = options
        .pr_branch
        .clone()
        .unwrap_or_else(|| default_pr_branch(branch, is_prerelease));
    let pr_title = options
        .pr_title
        .clone()
        .unwrap_or_else(|| default_pr_title(branch, is_prerelease));

    // Build PR body BEFORE running release (release will consume changesets)
    let pr_body = {
        // Load configuration for dependency explanations
        let body = build_release_pr_body(workspace, releases, config, false, options.signature)?;
        if body.trim().is_empty() {
            println!("No applicable package changes for PR body. Skipping PR creation.");
            return Ok(false);
        }
        body
    };

    client.check_change_request_token()?;
    checkout.set_identity(options.signature)?;
    checkout.fetch()?;

    let start_point = format!("origin/{base_branch}");
    let takes_untracked = options.accept_any_checkout;
    checkout.on_branch(&pr_branch, &start_point, takes_untracked, |worktree| {
        // Apply release (no tags)
        release_on(Some(branch), workspace, false)?;

        // Check for changes and commit
        if !worktree.has_changes()? {
            println!("No file changes after release. Skipping commit/PR.");
            return Ok(false);
        }

        commit_and_push(
            checkout,
            worktree,
            options,
            client,
            &pr_branch,
            "chore(release): bump versions and changelogs",
        )?;

        // Create PR
        ensure_release_pr(client, &pr_branch, &base_branch, &pr_title, &pr_body)?;

        println!(
            "Prepared release PR with {} pending package(s).",
            releases.len()
        );

        Ok(true)
    })
}

pub(super) fn prepare_stabilize_pr(
    checkout: &Checkout,
    options: &Options,
    config: &Config,
    branch: &str,
    client: &ForgeClient,
) -> Result<bool> {
    let workspace = checkout.root;
    let prerelease_packages = collect_prerelease_packages(workspace)?;
    if prerelease_packages.is_empty() {
        println!("Workspace packages are already stable. Skipping stabilize PR.");
        return Ok(false);
    }

    let base_branch = options
        .base_branch
        .clone()
        .unwrap_or_else(|| branch.to_string());
    let pr_branch = options
        .stabilize_pr_branch
        .clone()
        .unwrap_or_else(|| default_stabilize_pr_branch(branch));
    let pr_title = options
        .stabilize_pr_title
        .clone()
        .unwrap_or_else(|| default_stabilize_pr_title(branch));

    checkout.set_identity(options.signature)?;
    checkout.fetch()?;
    let start_point = format!("origin/{base_branch}");
    let takes_untracked = options.accept_any_checkout;
    checkout.on_branch(&pr_branch, &start_point, takes_untracked, |worktree| {
        let plan = capture_stabilize_plan(workspace, branch)?;
        if !plan.has_changes {
            println!("No stable release changes detected. Skipping stabilize PR.");
            git::git(&["reset", "--hard", &start_point], Some(workspace))?;
            return Ok(false);
        }

        let pr_body = {
            let body =
                build_release_pr_body(workspace, &plan.releases, config, true, options.signature)?;
            if body.trim().is_empty() {
                println!(
                    "No applicable package changes for stabilize PR body. Skipping PR creation.",
                );
                git::git(&["reset", "--hard", &start_point], Some(workspace))?;
                return Ok(false);
            }
            body
        };

        client.check_change_request_token()?;
        stabilize_on(Some(branch), workspace, false)?;

        if !worktree.has_changes()? {
            println!("No file changes after stabilize release. Skipping commit/PR.");
            git::git(&["reset", "--hard", &start_point], Some(workspace))?;
            return Ok(false);
        }

        commit_and_push(
            checkout,
            worktree,
            options,
            client,
            &pr_branch,
            "chore(release): stabilize versions and changelogs",
        )?;

        ensure_release_pr(client, &pr_branch, &base_branch, &pr_title, &pr_body)?;

        println!(
            "Prepared stabilize PR with {} pending package(s).",
            plan.releases.len()
        );

        Ok(true)
    })
}

/// Commit the workspace changes and move `pr_branch` to that commit, overwriting the branch.
/// With `commit_via_api`, GitHub recreates the commit through its API, so it is signed as the token's
/// identity, and the local commit only keeps the workspace in the same state as a pushed one.
fn commit_and_push(
    checkout: &Checkout,
    worktree: &Worktree,
    options: &Options,
    client: &ForgeClient,
    pr_branch: &str,
    message: &str,
) -> Result<()> {
    let workspace = checkout.root;
    worktree.commit(message)?;

    if options.commit_via_api {
        recreate_head_via_api(workspace, client, pr_branch, message)
    } else {
        checkout.push(&format!("HEAD:{pr_branch}"), true)
    }
}

/// Recreate the local `HEAD` commit through the GitHub API on top of the same parent, and move
/// `pr_branch` to it
fn recreate_head_via_api(
    workspace: &Path,
    client: &ForgeClient,
    pr_branch: &str,
    message: &str,
) -> Result<()> {
    let parent = git::rev_parse("HEAD~1", workspace)?;
    let base_tree = git::rev_parse("HEAD~1^{tree}", workspace)?;
    let local_tree = git::rev_parse("HEAD^{tree}", workspace)?;
    let entries = git::head_changes(workspace)?
        .into_iter()
        .map(|change| tree_entry(workspace, client, change))
        .collect::<Result<Vec<_>>>()?;
    let commit = client.create_commit(message, &parent, &base_tree, &local_tree, &entries)?;
    client.force_branch(pr_branch, &commit)?;
    println!(
        "Committed {} through the GitHub API on {}",
        commit, pr_branch
    );
    Ok(())
}

/// Decide what a changed path puts in the tree. `read_blob` returns the content of a blob by ID,
/// and `upload_blob` stores content as a blob and returns its ID. Each runs only when the path
/// needs it.
///
/// Text goes inline, so that a release stays within GitHub's limit on content-creating requests
/// whatever the number of files it changes. Only content that is not UTF-8 is uploaded.
fn tree_source(
    change: &FileChange,
    read_blob: impl FnOnce(&str) -> Result<Vec<u8>>,
    upload_blob: impl FnOnce(&[u8]) -> Result<String>,
) -> Result<TreeSource> {
    match &change.object {
        Some(object) if !change.is_submodule() => match String::from_utf8(read_blob(object)?) {
            Ok(content) => Ok(TreeSource::Content { content }),
            Err(binary) => Ok(TreeSource::Sha {
                sha: Some(upload_blob(binary.as_bytes())?),
            }),
        },
        object => Ok(TreeSource::Sha {
            sha: object.clone(),
        }),
    }
}

fn tree_entry(workspace: &Path, client: &ForgeClient, change: FileChange) -> Result<TreeEntry> {
    let source = tree_source(
        &change,
        |object| git::output(&["cat-file", "blob", object], workspace),
        |content| client.create_blob(content),
    )?;
    Ok(TreeEntry {
        kind: change.tree_type(),
        path: change.path,
        mode: change.mode,
        source,
    })
}

fn sanitized_branch_name(branch: &str) -> String {
    branch.replace('/', "-")
}

pub(super) fn plan_includes_prerelease(
    releases: &BTreeMap<String, (String, String, String)>,
) -> bool {
    releases.values().any(|(_, _, new_version)| {
        Version::parse(new_version)
            .map(|version| !version.pre.is_empty())
            .unwrap_or(false)
    })
}

pub(super) fn collect_prerelease_packages(workspace: &Path) -> Result<Vec<String>> {
    let ws = discover_workspace(workspace)?;

    let mut names: Vec<String> = ws
        .members
        .iter()
        .filter(|info| info.version.contains('-'))
        .map(|info| info.identifier.clone())
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

fn default_pr_branch(branch: &str, is_prerelease: bool) -> String {
    let suffix = sanitized_branch_name(branch);
    if is_prerelease {
        format!("pre-release/{}", suffix)
    } else {
        format!("release/{}", suffix)
    }
}

fn default_pr_title(branch: &str, is_prerelease: bool) -> String {
    if is_prerelease {
        format!("Pre-release ({})", branch)
    } else {
        format!("Release ({})", branch)
    }
}

fn default_stabilize_pr_branch(branch: &str) -> String {
    format!("stabilize/{}", sanitized_branch_name(branch))
}

fn default_stabilize_pr_title(branch: &str) -> String {
    format!("Release stable ({})", branch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_branch_slugifies_path_segments() {
        assert_eq!(default_pr_branch("main", false), "release/main");
        assert_eq!(default_pr_branch("3.x", false), "release/3.x");
        assert_eq!(
            default_pr_branch("feature/foo", false),
            "release/feature-foo"
        );
    }

    #[test]
    fn default_title_includes_branch_name() {
        assert_eq!(default_pr_title("main", false), "Release (main)");
        assert_eq!(default_pr_title("3.x", false), "Release (3.x)");
    }

    #[test]
    fn stabilize_branch_uses_dedicated_prefix() {
        assert_eq!(default_stabilize_pr_branch("main"), "stabilize/main");
        assert_eq!(
            default_stabilize_pr_branch("feature/foo"),
            "stabilize/feature-foo"
        );
    }

    #[test]
    fn stabilize_title_includes_branch_name() {
        assert_eq!(default_stabilize_pr_title("main"), "Release stable (main)");
        assert_eq!(
            default_stabilize_pr_title("release-branch"),
            "Release stable (release-branch)"
        );
    }

    #[test]
    fn collect_prerelease_packages_detects_members() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();

        // Create .sampo/ directory (required for discover_workspace)
        fs::create_dir_all(root.join(".sampo")).unwrap();

        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers=[\"crates/foo\", \"crates/bar\"]\n",
        )
        .unwrap();

        let foo_dir = root.join("crates/foo");
        let bar_dir = root.join("crates/bar");
        fs::create_dir_all(&foo_dir).unwrap();
        fs::create_dir_all(&bar_dir).unwrap();

        fs::write(
            foo_dir.join("Cargo.toml"),
            "[package]\nname=\"foo\"\nversion=\"0.2.0-beta.3\"\n",
        )
        .unwrap();

        fs::write(
            bar_dir.join("Cargo.toml"),
            "[package]\nname=\"bar\"\nversion=\"1.4.0\"\n",
        )
        .unwrap();

        let packages = collect_prerelease_packages(root).unwrap();
        assert_eq!(packages, vec!["cargo/foo".to_string()]);
    }

    #[test]
    fn collect_prerelease_packages_disambiguates_same_name() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();

        fs::create_dir_all(root.join(".sampo")).unwrap();

        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers=[\"crates/foo\"]\n",
        )
        .unwrap();

        let foo_dir = root.join("crates/foo");
        fs::create_dir_all(&foo_dir).unwrap();

        fs::write(
            foo_dir.join("Cargo.toml"),
            "[package]\nname=\"foo\"\nversion=\"0.2.0-beta.3\"\n",
        )
        .unwrap();

        fs::write(
            root.join("package.json"),
            r#"{"name":"foo","version":"1.0.0-rc.1","workspaces":["packages/*"]}"#,
        )
        .unwrap();

        let packages = collect_prerelease_packages(root).unwrap();

        assert!(packages.contains(&"cargo/foo".to_string()));
        assert!(packages.contains(&"npm/foo".to_string()));
        assert_eq!(packages.len(), 2);
    }

    #[test]
    fn pre_release_branch_has_dedicated_prefix_and_title() {
        assert_eq!(default_pr_branch("next", true), "pre-release/next");
        assert_eq!(default_pr_title("next", true), "Pre-release (next)");
    }

    fn change(mode: &str, object: Option<&str>) -> FileChange {
        FileChange {
            path: "path".to_string(),
            mode: mode.to_string(),
            object: object.map(str::to_string),
        }
    }

    fn upload(content: &[u8]) -> Result<String> {
        assert_eq!(content, [0xff, 0xfe, 0]);
        Ok("uploaded".to_string())
    }

    #[test]
    fn text_goes_inline_without_an_upload() {
        let source = tree_source(
            &change("100644", Some("abc")),
            |object| {
                assert_eq!(object, "abc");
                Ok(b"# Changelog\n".to_vec())
            },
            |_| panic!("text is not uploaded"),
        )
        .unwrap();
        assert_eq!(
            source,
            TreeSource::Content {
                content: "# Changelog\n".to_string()
            }
        );
    }

    #[test]
    fn content_that_is_not_utf8_is_uploaded_as_a_blob() {
        let source = tree_source(
            &change("100755", Some("abc")),
            |_| Ok(vec![0xff, 0xfe, 0]),
            upload,
        )
        .unwrap();
        assert_eq!(
            source,
            TreeSource::Sha {
                sha: Some("uploaded".to_string())
            }
        );
    }

    #[test]
    fn a_submodule_keeps_its_commit_without_reading_a_blob() {
        let source = tree_source(
            &change("160000", Some("abc")),
            |_| panic!("a submodule has no blob to read"),
            upload,
        )
        .unwrap();
        assert_eq!(
            source,
            TreeSource::Sha {
                sha: Some("abc".to_string())
            }
        );
    }

    #[test]
    fn a_deletion_has_no_sha_and_reads_no_blob() {
        let source = tree_source(
            &change("100644", None),
            |_| panic!("a deleted path has no blob to read"),
            upload,
        )
        .unwrap();
        assert_eq!(source, TreeSource::Sha { sha: None });
    }
}
