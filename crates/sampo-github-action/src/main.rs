mod error;
mod git;
mod sampo;

use crate::error::{ActionError, Result};
use crate::sampo::ReleasePlan;
use glob::glob;
use sampo_core::errors::SampoError;
use sampo_core::types::PackageKind;
use sampo_core::workspace::discover_workspace;
use sampo_core::{
    Config as SampoConfig, Forge, ForgeClient, ForgeKind, PublishExtraArgs, ReleaseAsset,
    ReleaseRequest, ReleaseState, TreeEntry, TreeSource, current_branch,
    header_matches_release_version, mirror_parents,
};
use semver::Version;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

// Error type and Result are provided by sampo-core::errors

#[derive(Debug, Clone)]
struct GitHubReleaseOptions {
    /// Packages whose new tags get a GitHub release during publish
    create_github_release: PackageFilter,
    /// Filter for which packages should have GitHub Discussions opened
    open_discussion: PackageFilter,
    /// Preferred Discussions category slug (e.g., "announcements")
    discussion_category: Option<String>,
    /// Release asset patterns provided by the workflow (already-built artifacts)
    asset_specs: Vec<AssetSpec>,
}

impl GitHubReleaseOptions {
    fn from_config(config: &Config) -> Self {
        Self {
            create_github_release: config.create_github_release.clone(),
            open_discussion: config.open_discussion.clone(),
            discussion_category: config.discussion_category.clone(),
            asset_specs: parse_asset_specs(config.release_assets.as_deref()),
        }
    }
}

#[derive(Debug, Clone)]
struct AssetSpec {
    pattern: String,
    rename: Option<String>,
}

#[derive(Debug, Clone, Copy)]
enum Mode {
    Auto,
    Release,
    Publish,
    Distribute,
}

impl Mode {
    fn parse(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "auto" | "automatic" => Mode::Auto,
            "release" => Mode::Release,
            "publish" => Mode::Publish,
            "distribute" => Mode::Distribute,
            _ => Mode::Auto,
        }
    }
}

/// Packages selected by an input that takes `true`, `false`, or a package list, such as
/// `create-github-release` and `open-discussion`.
#[derive(Debug, Clone)]
enum PackageFilter {
    All,
    None,
    Packages(Vec<String>),
}

impl PackageFilter {
    /// Accepts:
    /// - "true" or "1" -> All
    /// - "false", "0" or empty -> None
    /// - "pkg1,pkg2,pkg3" -> Packages(["pkg1", "pkg2", "pkg3"])
    fn parse(input: &str) -> Self {
        let trimmed = input.trim();
        if trimmed.is_empty() || trimmed == "0" || trimmed.eq_ignore_ascii_case("false") {
            PackageFilter::None
        } else if trimmed == "1" || trimmed.eq_ignore_ascii_case("true") {
            PackageFilter::All
        } else {
            let packages: Vec<String> = trimmed
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if packages.is_empty() {
                PackageFilter::None
            } else {
                PackageFilter::Packages(packages)
            }
        }
    }

    fn is_enabled(&self) -> bool {
        !matches!(self, PackageFilter::None)
    }

    fn matches(&self, package_name: &str) -> bool {
        match self {
            PackageFilter::All => true,
            PackageFilter::None => false,
            PackageFilter::Packages(packages) => packages.iter().any(|p| p == package_name),
        }
    }

    fn matches_tag(&self, tag: &str, config: Option<&SampoConfig>) -> bool {
        match self {
            PackageFilter::All => true,
            _ => parse_tag_with_config(tag, config).is_some_and(|(name, _)| self.matches(&name)),
        }
    }
}

/// Sampo GitHub Action configuration
///
/// This configuration reads inputs from GitHub Actions environment variables.
/// GitHub Actions inputs are exposed as INPUT_* environment variables.
#[derive(Debug)]
struct Config {
    /// Which operation to run (release, publish, or both)
    mode: Mode,

    /// Simulate actions without changing files or publishing artifacts
    dry_run: bool,

    /// Path to the repository root (defaults to GITHUB_WORKSPACE)
    working_directory: Option<PathBuf>,

    /// Optional crates.io token (exported to child processes)
    cargo_token: Option<String>,

    /// Extra args passed through to `sampo publish` (after `--`)
    /// Accepts a single string that will be split on whitespace.
    args: Option<String>,

    /// Extra arguments forwarded only to `cargo publish`
    cargo_args: Option<String>,

    /// Extra arguments forwarded only to npm/pnpm/yarn/bun publish
    npm_args: Option<String>,

    /// Extra arguments forwarded only to `mix hex.publish`
    hex_args: Option<String>,

    /// Extra arguments forwarded only to PyPI/twine upload
    pypi_args: Option<String>,

    /// Extra arguments forwarded only to Packagist/Composer
    packagist_args: Option<String>,

    /// Extra arguments forwarded only to Maven
    maven_args: Option<String>,

    /// Extra arguments forwarded only to RubyGems
    rubygems_args: Option<String>,

    /// Base branch for the Release PR (default: current ref name or 'main')
    base_branch: Option<String>,

    /// Branch name to use for the Release PR (default: 'release/sampo')
    pr_branch: Option<String>,

    /// Title to use for the Release PR (default: 'Release')
    pr_title: Option<String>,

    /// Branch name to use for the Stabilize PR (default: 'stabilize/<branch>')
    stabilize_pr_branch: Option<String>,

    /// Title to use for the Stabilize PR (default: 'Release stable (<branch>)')
    stabilize_pr_title: Option<String>,

    /// Packages whose new tags get a GitHub release during publish
    create_github_release: PackageFilter,

    /// Filter for which packages should have GitHub Discussions opened
    open_discussion: PackageFilter,

    /// Preferred Discussions category slug (e.g., "announcements")
    discussion_category: Option<String>,

    /// Paths or glob patterns to upload as release assets (comma or newline separated)
    release_assets: Option<String>,

    /// Commit release and stabilize PRs through the GitHub API, which signs them as the token's identity
    commit_via_api: bool,
}

impl Config {
    /// Load configuration from GitHub Actions environment variables
    fn from_environment() -> Self {
        let mode = std::env::var("INPUT_COMMAND")
            .ok()
            .filter(|v| !v.is_empty())
            .map(|v| Mode::parse(&v))
            .unwrap_or(Mode::Auto);

        let dry_run = env_flag("INPUT_DRY_RUN");

        let working_directory = std::env::var("INPUT_WORKING_DIRECTORY")
            .ok()
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);

        let cargo_token = std::env::var("INPUT_CARGO_TOKEN")
            .ok()
            .filter(|v| !v.is_empty());

        let args = std::env::var("INPUT_ARGS").ok().filter(|v| !v.is_empty());

        let cargo_args = std::env::var("INPUT_CARGO_ARGS")
            .ok()
            .filter(|v| !v.is_empty());

        let npm_args = std::env::var("INPUT_NPM_ARGS")
            .ok()
            .filter(|v| !v.is_empty());

        let hex_args = std::env::var("INPUT_HEX_ARGS")
            .ok()
            .filter(|v| !v.is_empty());

        let pypi_args = std::env::var("INPUT_PYPI_ARGS")
            .ok()
            .filter(|v| !v.is_empty());

        let packagist_args = std::env::var("INPUT_PACKAGIST_ARGS")
            .ok()
            .filter(|v| !v.is_empty());

        let maven_args = std::env::var("INPUT_MAVEN_ARGS")
            .ok()
            .filter(|v| !v.is_empty());

        let rubygems_args = std::env::var("INPUT_RUBYGEMS_ARGS")
            .ok()
            .filter(|v| !v.is_empty());

        let base_branch = std::env::var("INPUT_BASE_BRANCH")
            .ok()
            .filter(|v| !v.is_empty());

        let pr_branch = std::env::var("INPUT_PR_BRANCH")
            .ok()
            .filter(|v| !v.is_empty());

        let pr_title = std::env::var("INPUT_PR_TITLE")
            .ok()
            .filter(|v| !v.is_empty());

        let stabilize_pr_branch = std::env::var("INPUT_STABILIZE_PR_BRANCH")
            .ok()
            .filter(|v| !v.is_empty());

        let stabilize_pr_title = std::env::var("INPUT_STABILIZE_PR_TITLE")
            .ok()
            .filter(|v| !v.is_empty());

        let create_github_release = std::env::var("INPUT_CREATE_GITHUB_RELEASE")
            .map(|v| PackageFilter::parse(&v))
            .unwrap_or(PackageFilter::None);

        let open_discussion = std::env::var("INPUT_OPEN_DISCUSSION")
            .map(|v| PackageFilter::parse(&v))
            .unwrap_or(PackageFilter::None);

        let discussion_category = std::env::var("INPUT_DISCUSSION_CATEGORY")
            .ok()
            .filter(|v| !v.is_empty());

        let release_assets = std::env::var("INPUT_RELEASE_ASSETS")
            .ok()
            .filter(|v| !v.is_empty());

        let commit_via_api = env_flag("INPUT_COMMIT_VIA_API");

        Self {
            mode,
            dry_run,
            working_directory,
            cargo_token,
            args,
            cargo_args,
            npm_args,
            hex_args,
            pypi_args,
            packagist_args,
            maven_args,
            rubygems_args,
            base_branch,
            pr_branch,
            pr_title,
            stabilize_pr_branch,
            stabilize_pr_title,
            create_github_release,
            open_discussion,
            discussion_category,
            release_assets,
            commit_via_api,
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {}", e);
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let config = Config::from_environment();

    let workspace = determine_workspace(&config)?;

    let repo_config = SampoConfig::load(&workspace).unwrap_or_default();

    // Only reads releases that exist already, so it runs from any checkout, a tag's included.
    if matches!(config.mode, Mode::Distribute) {
        git::setup_bot_user(&workspace)?;
        return sampo::run_distribute(&workspace, config.dry_run, &[]);
    }

    let branch = current_branch()?;
    if !repo_config.is_release_branch(&branch) {
        return Err(SampoError::Release(format!(
            "Branch '{}' is not listed in git.release_branches (allowed: {:?})",
            branch,
            repo_config
                .release_branches()
                .into_iter()
                .collect::<Vec<_>>()
        ))
        .into());
    }

    unsafe {
        std::env::set_var("SAMPO_RELEASE_BRANCH", &branch);
    }

    // Execute the requested operations
    let mut published = false;
    let result = execute_operations(&config, &workspace, &repo_config, &branch, &mut published);

    // Emit outputs for the workflow, and `published` on a failure too once something landed
    let released = match result {
        Ok(released) => released,
        Err(e) => {
            if published && let Err(output_error) = emit_github_output("published", true) {
                eprintln!(
                    "Warning: failed to write the published output: {}",
                    output_error
                );
            }
            return Err(e);
        }
    };
    emit_github_output("released", released)?;
    emit_github_output("published", published)?;

    Ok(())
}

/// Determine the workspace root directory
fn determine_workspace(config: &Config) -> Result<PathBuf> {
    config
        .working_directory
        .clone()
        .or_else(|| std::env::var("GITHUB_WORKSPACE").ok().map(PathBuf::from))
        .ok_or(ActionError::NoWorkingDirectory)
}

/// Execute the requested operations, return the released status, and record in `published`
/// whether anything was published, as it lands
///
/// In `auto` mode we always run a dry `sampo release` first (`capture_release_plan`).
/// If there are pending changesets we prepare/update the release PR (which runs a
/// real `sampo release`), unless the action itself is a dry run, which stops at the
/// plan. Otherwise we fall back to `post_merge_publish`, which reuses the same publish
/// pipeline as the explicit `publish` mode. That pipeline
/// only publishes crates that still need it (via `sampo_core::run_publish`) and
/// reports `published = true` only when a tag, release, or asset landed, so a
/// plain commit without changesets will exit cleanly without pushing anything.
fn execute_operations(
    config: &Config,
    workspace: &Path,
    repo_config: &SampoConfig,
    branch: &str,
    published: &mut bool,
) -> Result<bool> {
    let mut released = false;

    // A wrong `[distribute]` entry fails here, while nothing is published yet.
    let distributes = repo_config.distributes();
    if distributes && matches!(config.mode, Mode::Auto | Mode::Publish) {
        sampo::check_distribute_config(workspace)?;
    }

    match config.mode {
        Mode::Auto => {
            if config.commit_via_api {
                check_commit_via_api(workspace)?;
            }
            let plan = sampo::capture_release_plan(workspace)?;
            if plan.has_changes && config.dry_run {
                println!(
                    "Dry-run: detected {} pending release package(s); not preparing release PR.",
                    plan.releases.len()
                );
            } else if plan.has_changes {
                println!(
                    "Detected {} pending release package(s); preparing release PR.",
                    plan.releases.len()
                );
                let plan_requires_stabilize = plan_includes_prerelease(&plan.releases);
                let client = create_forge_client(workspace)?;
                let release_prepared = prepare_release_pr(
                    workspace,
                    config,
                    repo_config,
                    branch,
                    &client,
                    Some(plan),
                )?;
                let stabilize_prepared = if release_prepared && plan_requires_stabilize {
                    prepare_stabilize_pr(workspace, config, repo_config, branch, &client)?
                } else {
                    if plan_requires_stabilize && !release_prepared {
                        println!(
                            "Skipped stabilize PR because release PR preparation did not complete."
                        );
                    }
                    false
                };
                released = release_prepared || stabilize_prepared;
            } else {
                // Prerelease packages with preserved changesets need a stabilize PR even
                // when there are no pending changesets in the regular changesets directory.
                let prerelease_packages = collect_prerelease_packages(workspace)?;
                if !prerelease_packages.is_empty() && config.dry_run {
                    println!(
                        "Dry-run: no pending changesets but prerelease packages exist on branch '{}'; not preparing stabilize PR.",
                        branch
                    );
                } else if !prerelease_packages.is_empty() {
                    println!(
                        "No pending changesets but prerelease packages exist on branch '{}'; checking for stabilize PR.",
                        branch
                    );
                    let client = create_forge_client(workspace)?;
                    released =
                        prepare_stabilize_pr(workspace, config, repo_config, branch, &client)?;
                }
                println!(
                    "No pending changesets found on branch '{}'. Checking for merged releases to publish.",
                    branch
                );
                let github_options = GitHubReleaseOptions::from_config(config);
                let client = if github_options.create_github_release.is_enabled() {
                    Some(create_forge_client(workspace)?)
                } else {
                    None
                };
                let extra_args = build_publish_extra_args(config);
                let new_tags = post_merge_publish(
                    workspace,
                    config.dry_run,
                    &extra_args,
                    config.cargo_token.as_deref(),
                    &github_options,
                    client.as_ref(),
                    published,
                )?;
                if distributes {
                    distribute_releases(workspace, config.dry_run, &new_tags, &github_options)?;
                }
            }
        }
        Mode::Release => {
            sampo::run_release(workspace, config.dry_run, config.cargo_token.as_deref())?;
            released = true;
        }
        Mode::Publish => {
            let github_options = GitHubReleaseOptions::from_config(config);
            let client = if github_options.create_github_release.is_enabled() {
                Some(create_forge_client(workspace)?)
            } else {
                None
            };
            let extra_args = build_publish_extra_args(config);
            let new_tags = post_merge_publish(
                workspace,
                config.dry_run,
                &extra_args,
                config.cargo_token.as_deref(),
                &github_options,
                client.as_ref(),
                published,
            )?;
            if distributes {
                distribute_releases(workspace, config.dry_run, &new_tags, &github_options)?;
            }
        }
        // Handled before the release branch check.
        Mode::Distribute => {}
    }

    Ok(released)
}

/// Emit a GitHub Actions output
fn emit_github_output(key: &str, value: bool) -> Result<()> {
    let value_str = if value { "true" } else { "false" };

    if let Some(path) = std::env::var_os("GITHUB_OUTPUT") {
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        writeln!(file, "{}={}", key, value_str)?;
    }

    Ok(())
}

/// The forge this job writes to. The configuration never names it, even where Sampo does not
/// recognise the runner.
fn job_forge(workspace: &Path) -> Option<Forge> {
    Forge::of_ci_run(workspace, &SampoConfig::default())
}

/// Create the client of the job's forge if credentials are available
fn create_forge_client(workspace: &Path) -> Result<ForgeClient> {
    let forge = job_forge(workspace).ok_or(ActionError::CredentialsNotAvailable)?;
    let token = forge.token().ok_or(ActionError::CredentialsNotAvailable)?;
    Ok(ForgeClient::new(forge, Some(token)))
}

/// Refuse `commit-via-api` where the forge has no equivalent, before anything is written
fn check_commit_via_api(workspace: &Path) -> Result<()> {
    match job_forge(workspace) {
        Some(forge) if forge.kind != ForgeKind::GitHub => {
            Err(ActionError::CommitViaApiUnavailable { forge: forge.kind })
        }
        _ => Ok(()),
    }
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

fn prepare_release_pr(
    workspace: &Path,
    config: &Config,
    repo_config: &SampoConfig,
    branch: &str,
    client: &ForgeClient,
    provided_plan: Option<ReleasePlan>,
) -> Result<bool> {
    let plan = match provided_plan {
        Some(plan) => plan,
        None => sampo::capture_release_plan(workspace)?,
    };

    if !plan.has_changes {
        println!("No changesets detected. Skipping PR preparation.");
        return Ok(false);
    }

    let releases = &plan.releases;

    // Configuration
    let base_branch = config
        .base_branch
        .clone()
        .unwrap_or_else(|| branch.to_string());
    let is_prerelease = plan_includes_prerelease(releases);
    let pr_branch = config
        .pr_branch
        .clone()
        .unwrap_or_else(|| default_pr_branch(branch, is_prerelease));
    let pr_title = config
        .pr_title
        .clone()
        .unwrap_or_else(|| default_pr_title(branch, is_prerelease));

    // Build PR body BEFORE running release (release will consume changesets)
    let pr_body = {
        // Load configuration for dependency explanations
        let body = sampo::build_release_pr_body(workspace, releases, repo_config, false)?;
        if body.trim().is_empty() {
            println!("No applicable package changes for PR body. Skipping PR creation.");
            return Ok(false);
        }
        body
    };

    // Setup git
    git::setup_bot_user(workspace)?;
    git::git(&["fetch", "origin", "--prune"], Some(workspace))?;

    // Create release branch
    git::git(
        &[
            "checkout",
            "-B",
            &pr_branch,
            &format!("origin/{}", base_branch),
        ],
        Some(workspace),
    )?;

    // Apply release (no tags)
    sampo::run_release(workspace, false, config.cargo_token.as_deref())?;

    // Check for changes and commit
    if !git::has_changes(workspace)? {
        println!("No file changes after release. Skipping commit/PR.");
        git::git(&["checkout", branch], Some(workspace))?;
        return Ok(false);
    }

    commit_and_push(
        workspace,
        config,
        client,
        &pr_branch,
        "chore(release): bump versions and changelogs",
    )?;

    // Create PR
    ensure_release_pr(client, &pr_branch, &base_branch, &pr_title, &pr_body)?;

    // Switch back to the release branch's base to keep the workspace ready for subsequent steps
    git::git(&["checkout", branch], Some(workspace))?;

    println!(
        "Prepared release PR with {} pending package(s).",
        releases.len()
    );

    Ok(true)
}

fn prepare_stabilize_pr(
    workspace: &Path,
    config: &Config,
    repo_config: &SampoConfig,
    branch: &str,
    client: &ForgeClient,
) -> Result<bool> {
    let prerelease_packages = collect_prerelease_packages(workspace)?;
    if prerelease_packages.is_empty() {
        println!("Workspace packages are already stable. Skipping stabilize PR.");
        return Ok(false);
    }

    let base_branch = config
        .base_branch
        .clone()
        .unwrap_or_else(|| branch.to_string());
    let pr_branch = config
        .stabilize_pr_branch
        .clone()
        .unwrap_or_else(|| default_stabilize_pr_branch(branch));
    let pr_title = config
        .stabilize_pr_title
        .clone()
        .unwrap_or_else(|| default_stabilize_pr_title(branch));

    git::setup_bot_user(workspace)?;
    git::git(&["fetch", "origin", "--prune"], Some(workspace))?;
    git::git(
        &[
            "checkout",
            "-B",
            &pr_branch,
            &format!("origin/{}", base_branch),
        ],
        Some(workspace),
    )?;

    let plan = sampo::capture_stabilize_plan(workspace)?;
    if !plan.has_changes {
        println!("No stable release changes detected. Skipping stabilize PR.");
        git::git(
            &["reset", "--hard", &format!("origin/{}", base_branch)],
            Some(workspace),
        )?;
        git::git(&["checkout", branch], Some(workspace))?;
        return Ok(false);
    }

    let pr_body = {
        let body = sampo::build_release_pr_body(workspace, &plan.releases, repo_config, true)?;
        if body.trim().is_empty() {
            println!("No applicable package changes for stabilize PR body. Skipping PR creation.",);
            git::git(
                &["reset", "--hard", &format!("origin/{}", base_branch)],
                Some(workspace),
            )?;
            git::git(&["checkout", branch], Some(workspace))?;
            return Ok(false);
        }
        body
    };

    sampo::run_stabilize_release(workspace, false, config.cargo_token.as_deref())?;

    if !git::has_changes(workspace)? {
        println!("No file changes after stabilize release. Skipping commit/PR.");
        git::git(
            &["reset", "--hard", &format!("origin/{}", base_branch)],
            Some(workspace),
        )?;
        git::git(&["checkout", branch], Some(workspace))?;
        return Ok(false);
    }

    commit_and_push(
        workspace,
        config,
        client,
        &pr_branch,
        "chore(release): stabilize versions and changelogs",
    )?;

    ensure_release_pr(client, &pr_branch, &base_branch, &pr_title, &pr_body)?;
    git::git(&["checkout", branch], Some(workspace))?;

    println!(
        "Prepared stabilize PR with {} pending package(s).",
        plan.releases.len()
    );

    Ok(true)
}

/// Commit the workspace changes and move `pr_branch` to that commit, overwriting the branch.
/// With `commit-via-api`, GitHub recreates the commit through its API, so it is signed as the token's
/// identity, and the local commit only keeps the workspace in the same state as a pushed one.
fn commit_and_push(
    workspace: &Path,
    config: &Config,
    client: &ForgeClient,
    pr_branch: &str,
    message: &str,
) -> Result<()> {
    git::git(&["add", "-A"], Some(workspace))?;
    git::git(&["commit", "-m", message], Some(workspace))?;

    if config.commit_via_api {
        recreate_head_via_api(workspace, client, pr_branch, message)
    } else {
        git::git(
            &["push", "origin", &format!("HEAD:{}", pr_branch), "--force"],
            Some(workspace),
        )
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
    change: &git::FileChange,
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

fn tree_entry(
    workspace: &Path,
    client: &ForgeClient,
    change: git::FileChange,
) -> Result<TreeEntry> {
    let source = tree_source(
        &change,
        |object| git::output(&["cat-file", "blob", object], workspace),
        |content| Ok(client.create_blob(content)?),
    )?;
    Ok(TreeEntry {
        kind: change.tree_type(),
        path: change.path,
        mode: change.mode,
        source,
    })
}

/// Whether a boolean action input is `true` or `1`
fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| {
        let value = value.trim();
        value.eq_ignore_ascii_case("true") || value == "1"
    })
}

fn sanitized_branch_name(branch: &str) -> String {
    branch.replace('/', "-")
}

fn plan_includes_prerelease(releases: &BTreeMap<String, (String, String, String)>) -> bool {
    releases.values().any(|(_, _, new_version)| {
        Version::parse(new_version)
            .map(|version| !version.pre.is_empty())
            .unwrap_or(false)
    })
}

fn collect_prerelease_packages(workspace: &Path) -> Result<Vec<String>> {
    let ws = discover_workspace(workspace).map_err(|e| ActionError::SampoCommandFailed {
        operation: "workspace-discovery".to_string(),
        message: e.to_string(),
    })?;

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

fn parse_args_string(s: Option<&str>) -> Vec<String> {
    s.map(|a| a.split_whitespace().map(String::from).collect())
        .unwrap_or_default()
}

fn build_publish_extra_args(config: &Config) -> PublishExtraArgs {
    PublishExtraArgs {
        universal: parse_args_string(config.args.as_deref()),
        cargo: parse_args_string(config.cargo_args.as_deref()),
        npm: parse_args_string(config.npm_args.as_deref()),
        hex: parse_args_string(config.hex_args.as_deref()),
        pypi: parse_args_string(config.pypi_args.as_deref()),
        packagist: parse_args_string(config.packagist_args.as_deref()),
        maven: parse_args_string(config.maven_args.as_deref()),
        rubygems: parse_args_string(config.rubygems_args.as_deref()),
    }
}

/// Run `sampo publish` and handle the post-merge duties (tag push, GitHub releases), and
/// return the tags it created, or would create in a dry run.
/// Sets `published` only when a tag, release, or asset landed, so the workflow can tell if a
/// real publish happened, and fails at the end when one did not land. Combined with
/// `sampo_core::run_publish` (which skips crates already published or marked
/// `publish = false`), this prevents accidental publishes on commits sans changesets.
fn post_merge_publish(
    workspace: &Path,
    dry_run: bool,
    extra_args: &PublishExtraArgs,
    cargo_token: Option<&str>,
    github_options: &GitHubReleaseOptions,
    client: Option<&ForgeClient>,
    published: &mut bool,
) -> Result<Vec<String>> {
    // Setup git identity for tag creation
    git::setup_bot_user(workspace)?;

    // Publish and get information about tags created/would-be-created
    let (new_tags, publish_error) =
        match sampo::run_publish(workspace, dry_run, extra_args, cargo_token) {
            Ok(output) => (output.tags, None),
            Err(ActionError::PartialPublish { tags, source }) => (tags, Some(source)),
            Err(e) => return Err(e),
        };
    let failures = push_tags_and_create_releases(
        workspace,
        dry_run,
        &new_tags,
        github_options,
        client,
        published,
    );

    if let Some(source) = publish_error {
        for failure in &failures {
            eprintln!("Warning: {}", failure);
        }
        return Err(ActionError::PartialPublish {
            tags: new_tags,
            source,
        });
    }
    if !failures.is_empty() {
        return Err(ActionError::ReleaseIncomplete { failures });
    }
    if !*published && !dry_run {
        println!("No new tags were created during publish.");
    }

    Ok(new_tags)
}

/// Distribution reads the GitHub release of a tag, so it follows `create-github-release`:
/// without it, a later `distribute` run does the work. Tags found at HEAD are included, so that
/// a rerun retries a failed channel.
fn distribute_releases(
    workspace: &Path,
    dry_run: bool,
    new_tags: &[String],
    github_options: &GitHubReleaseOptions,
) -> Result<()> {
    let mut tags = if dry_run {
        new_tags.to_vec()
    } else {
        sampo_core::git::tags_at_head(workspace)?
    };
    // A commit that released nothing has nothing to distribute either.
    if tags.is_empty() {
        return Ok(());
    }
    if !github_options.create_github_release.is_enabled() {
        println!(
            "Skipping distribution: it reads the GitHub releases, which this run does not create (create-github-release is off). Run the action with `command: distribute` once they exist."
        );
        return Ok(());
    }

    let config = SampoConfig::load(workspace).ok();
    tags.retain(|tag| {
        github_options
            .create_github_release
            .matches_tag(tag, config.as_ref())
    });
    if tags.is_empty() {
        return Ok(());
    }
    sampo::run_distribute(workspace, dry_run, &tags)
}

/// Completes the releases of the version tags already at HEAD too, which a rerun after a failure
/// finds there. Keeps going past failures and returns them.
fn push_tags_and_create_releases(
    workspace: &Path,
    dry_run: bool,
    new_tags: &[String],
    github_options: &GitHubReleaseOptions,
    client: Option<&ForgeClient>,
    published: &mut bool,
) -> Vec<String> {
    let mut failures = Vec::new();
    let config = SampoConfig::load(workspace).ok();
    let owners = config
        .as_ref()
        .map(|cfg| tag_owners(workspace, cfg))
        .unwrap_or_default();
    let gets_release = |tag: &String| {
        github_options
            .create_github_release
            .matches_tag(tag, config.as_ref())
            && !config
                .as_ref()
                .is_some_and(|cfg| is_mirror_tag(tag, cfg, &owners))
    };

    if dry_run {
        if !new_tags.is_empty() {
            println!(
                "Would push {} new tags (skipped in dry-run mode)",
                new_tags.len()
            );
            for tag in new_tags {
                println!("  - {}", tag);
            }
            let release_tags: Vec<&String> =
                new_tags.iter().filter(|tag| gets_release(tag)).collect();
            if let Some(client) = client.filter(|_| !release_tags.is_empty()) {
                println!(
                    "Would create {} {} releases (skipped in dry-run mode)",
                    release_tags.len(),
                    client.forge().kind
                );
                for tag in release_tags {
                    println!("  - {}", tag);
                }
            }
        }
        return failures;
    }

    let mut release_tags = Vec::new();
    if !new_tags.is_empty() {
        println!("Pushing {} new tags", new_tags.len());
    }
    for tag in new_tags {
        match git::git(&["push", "origin", tag], Some(workspace)) {
            Ok(()) => release_tags.push(tag.clone()),
            Err(e) => failures.push(format!("{}: {}", tag, e)),
        }
    }
    *published |= !release_tags.is_empty();

    let Some(client) = client.filter(|_| github_options.create_github_release.is_enabled()) else {
        return failures;
    };

    let forge = client.forge().kind;
    if forge != ForgeKind::GitHub && github_options.open_discussion.is_enabled() {
        eprintln!(
            "Warning: open-discussion is ignored, because {} has no discussions.",
            forge
        );
    }

    match sampo_core::git::tags_at_head(workspace) {
        Ok(tags) => {
            let earlier_tags = tags.into_iter().filter(|tag| {
                !new_tags.contains(tag) && parse_tag_with_config(tag, config.as_ref()).is_some()
            });
            release_tags.splice(0..0, earlier_tags);
        }
        Err(e) => failures.push(format!("tags at HEAD: {}", e)),
    }
    release_tags.retain(gets_release);

    for tag in &release_tags {
        println!("Creating {} release for {}", forge, tag);
        if let Err(e) = create_release_for_tag(client, tag, workspace, github_options, published) {
            failures.push(format!("{} release for {}: {}", forge, tag, e));
        }
    }

    failures
}

fn create_release_for_tag(
    client: &ForgeClient,
    tag: &str,
    workspace: &Path,
    github_options: &GitHubReleaseOptions,
    published: &mut bool,
) -> Result<()> {
    let config = SampoConfig::load(workspace).ok();

    let body = match build_release_body_from_changelog(workspace, tag) {
        Some(body) => body,
        None => format!("Automated release for tag {}", tag),
    };

    let assets = resolve_release_assets(workspace, tag, &github_options.asset_specs)?;
    if assets.is_empty() && !github_options.asset_specs.is_empty() {
        eprintln!(
            "Warning: No release assets matched the configured patterns for {}.",
            tag
        );
    }

    let parsed_tag = parse_tag_with_config(tag, config.as_ref());
    let (package, version) = parsed_tag
        .as_ref()
        .map_or((tag, tag), |(package, version)| (package, version));
    let outcome = client.ensure_release(&ReleaseRequest {
        tag,
        version,
        body: &body,
        prerelease: tag_is_prerelease_with_config(tag, config.as_ref()),
        assets: &assets,
    })?;

    let published_now = outcome.state == ReleaseState::Published;
    let completed = outcome.state == ReleaseState::AlreadyPublished && !outcome.added.is_empty();
    *published |= published_now || completed;

    for asset in &assets {
        if outcome.added.contains(&asset.name) {
            println!(
                "Uploaded release asset '{}' from {}",
                asset.name,
                asset.path.display()
            );
        } else if !outcome.failed.iter().any(|(name, _)| *name == asset.name) {
            println!("Release asset '{}' is already uploaded", asset.name);
        }
    }
    let forge = client.forge();
    match outcome.state {
        ReleaseState::Published => println!(
            "Published {} release for {}: {}",
            forge.kind,
            tag,
            forge.release_url(tag)
        ),
        ReleaseState::AlreadyPublished => println!(
            "Found existing {} release for {}: {}",
            forge.kind,
            tag,
            forge.release_url(tag)
        ),
        ReleaseState::Unpublished => {}
    }
    if !outcome.failed.is_empty() {
        let failed: Vec<String> = outcome
            .failed
            .iter()
            .map(|(name, error)| format!("'{}' ({})", name, error))
            .collect();
        return Err(ActionError::SampoCommandFailed {
            operation: "release-asset-upload".to_string(),
            message: format!("failed to upload {}", failed.join(", ")),
        });
    }

    // Optionally open a Discussion for this release (based on filter)
    if published_now
        && forge.kind == ForgeKind::GitHub
        && parsed_tag.is_some()
        && github_options.open_discussion.matches(package)
    {
        match client.announce_release(tag, &body, github_options.discussion_category.as_deref()) {
            Ok(()) => println!("Opened GitHub Discussion for {}", tag),
            Err(e) => eprintln!("Warning: Failed to create discussion for {}: {}", tag, e),
        }
    }

    Ok(())
}

/// Build a release body by extracting the matching section from the crate's CHANGELOG.md
fn build_release_body_from_changelog(workspace: &Path, tag: &str) -> Option<String> {
    let config = SampoConfig::load(workspace).ok();
    let (crate_name, version) = parse_tag_with_config(tag, config.as_ref())?;

    // Find crate directory by name using the workspace API
    let ws = discover_workspace(workspace).ok()?;
    let crate_dir = ws
        .members
        .iter()
        .find(|c| c.name == crate_name)
        .map(|c| c.path.clone())
        // Fallback to a conventional path if discovery failed to find it
        .unwrap_or_else(|| workspace.join("crates").join(&crate_name));

    let changelog = crate_dir.join("CHANGELOG.md");
    extract_changelog_section(&changelog, &version)
}

fn tag_owners(workspace: &Path, config: &SampoConfig) -> Vec<(PackageKind, String, bool)> {
    let Ok(ws) = discover_workspace(workspace) else {
        return Vec::new();
    };
    let Ok(parents) = mirror_parents(&ws, config) else {
        return Vec::new();
    };
    ws.members
        .iter()
        .map(|info| {
            let is_mirror = parents.contains_key(info.canonical_identifier());
            (info.kind, info.name.clone(), is_mirror)
        })
        .collect()
}

/// A tag template without the ecosystem can give a mirror its parent's tag, so a tag
/// counts as a mirror's only when every package building it is a mirror.
fn is_mirror_tag(tag: &str, config: &SampoConfig, owners: &[(PackageKind, String, bool)]) -> bool {
    config.parse_tag(tag).is_some_and(|(_, version)| {
        let mut builders = owners
            .iter()
            .filter(|(kind, name, _)| config.build_tag_name(*kind, name, &version) == tag)
            .peekable();
        builders.peek().is_some() && builders.all(|(_, _, is_mirror)| *is_mirror)
    })
}

/// Parse a tag through the configured templates (or the default templates
/// when no config is available).
fn parse_tag_with_config(tag: &str, config: Option<&SampoConfig>) -> Option<(String, String)> {
    match config {
        Some(cfg) => cfg.parse_tag(tag),
        None => SampoConfig::default().parse_tag(tag),
    }
}

fn tag_is_prerelease_with_config(tag: &str, config: Option<&SampoConfig>) -> bool {
    parse_tag_with_config(tag, config)
        .and_then(|(_name, version)| Version::parse(&version).ok())
        .map(|parsed| !parsed.pre.is_empty())
        .unwrap_or_else(|| {
            // Fallback: try to parse version directly from short tag format
            if tag.starts_with('v') {
                Version::parse(tag.trim_start_matches('v'))
                    .map(|v| !v.pre.is_empty())
                    .unwrap_or(false)
            } else {
                false
            }
        })
}

/// Extract the section that follows the `##` heading for `version` until the next `##` or EOF.
///
/// The leading heading itself is stripped because the GitHub release title already
/// conveys the version. A collapsed range heading (`1.0.0 ... 1.2.0`) matches every version
/// it spans. Returns `None` when no section matches, so another release's notes are not reused.
fn extract_changelog_section(path: &Path, version: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut collecting = false;
    let mut collected = Vec::new();

    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(heading) = trimmed.strip_prefix("## ") {
            if collecting {
                break;
            }
            collecting = header_matches_release_version(heading.trim(), version);
            continue;
        }

        if collecting {
            collected.push(line);
        }
    }

    let body = collected.join("\n").trim().to_string();
    if body.is_empty() { None } else { Some(body) }
}

fn parse_asset_specs(input: Option<&str>) -> Vec<AssetSpec> {
    input
        .map(|raw| {
            raw.lines()
                .flat_map(|line| line.split(','))
                .filter_map(|entry| {
                    let trimmed = entry.trim();
                    if trimmed.is_empty() {
                        return None;
                    }
                    let mut parts = trimmed.splitn(2, "=>");
                    let pattern = parts.next().unwrap().trim();
                    if pattern.is_empty() {
                        return None;
                    }
                    let rename = parts
                        .next()
                        .map(|r| r.trim().to_string())
                        .filter(|r| !r.is_empty());
                    Some(AssetSpec {
                        pattern: pattern.to_string(),
                        rename,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn resolve_release_assets(
    workspace: &Path,
    tag: &str,
    specs: &[AssetSpec],
) -> Result<Vec<ReleaseAsset>> {
    if specs.is_empty() {
        return Ok(Vec::new());
    }

    let config = SampoConfig::load(workspace).ok();
    let parsed_tag = parse_tag_with_config(tag, config.as_ref());
    let crate_name = parsed_tag.as_ref().map(|(name, _)| name.as_str());
    let version = parsed_tag.as_ref().map(|(_, ver)| ver.as_str());

    let mut resolved = Vec::new();
    let mut used_names = BTreeSet::new();

    for spec in specs {
        let rendered_pattern = render_asset_template(&spec.pattern, tag, crate_name, version);
        let rename_template = spec
            .rename
            .as_deref()
            .map(|value| render_asset_template(value, tag, crate_name, version));

        let pattern_path = {
            let base = Path::new(&rendered_pattern);
            if base.is_absolute() {
                base.to_path_buf()
            } else {
                workspace.join(base)
            }
        };
        let pattern_string = pattern_path.to_string_lossy().into_owned();

        let entries = glob(&pattern_string).map_err(|e| ActionError::SampoCommandFailed {
            operation: "release-asset-discovery".to_string(),
            message: format!(
                "Invalid release asset pattern '{}': {}",
                rendered_pattern, e
            ),
        })?;

        let mut matched = false;
        for entry in entries {
            match entry {
                Ok(path) => {
                    if path.is_dir() {
                        println!(
                            "Skipping directory match for pattern '{}': {}",
                            spec.pattern,
                            path.display()
                        );
                        continue;
                    }

                    matched = true;
                    let asset_name = rename_template
                        .as_deref()
                        .map(|name| name.to_string())
                        .unwrap_or_else(|| {
                            path.file_name()
                                .and_then(|name| name.to_str())
                                .unwrap_or(tag)
                                .to_string()
                        });

                    if asset_name.trim().is_empty() {
                        println!(
                            "Skipping asset with empty name for pattern '{}' (path: {})",
                            spec.pattern,
                            path.display()
                        );
                        continue;
                    }

                    if !used_names.insert(asset_name.clone()) {
                        println!(
                            "Skipping asset '{}' because another file already uses that name",
                            asset_name
                        );
                        continue;
                    }

                    resolved.push(ReleaseAsset {
                        name: asset_name,
                        path,
                    });
                }
                Err(err) => {
                    println!(
                        "Warning: Failed to read a path for pattern '{}': {}",
                        rendered_pattern, err
                    );
                }
            }
        }

        if !matched {
            println!(
                "No files matched release asset pattern '{}' (rendered: '{}')",
                spec.pattern, rendered_pattern
            );
        }
    }

    Ok(resolved)
}

fn render_asset_template(
    template: &str,
    tag: &str,
    crate_name: Option<&str>,
    version: Option<&str>,
) -> String {
    let mut rendered = template.replace("{{tag}}", tag);
    if let Some(name) = crate_name {
        rendered = rendered.replace("{{crate}}", name);
    } else {
        rendered = rendered.replace("{{crate}}", "");
    }
    if let Some(ver) = version {
        rendered = rendered.replace("{{version}}", ver);
    } else {
        rendered = rendered.replace("{{version}}", "");
    }
    rendered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_tags_are_told_apart_from_their_parent_tags() {
        let config = SampoConfig::default();
        let owners = [
            (PackageKind::Cargo, "cli".to_string(), false),
            (PackageKind::Npm, "@acme/cli-linux".to_string(), true),
            (PackageKind::Npm, "cli".to_string(), true),
        ];

        let mirror_tag = config.build_tag_name(PackageKind::Npm, "@acme/cli-linux", "1.2.0");
        let parent_tag = config.build_tag_name(PackageKind::Cargo, "cli", "1.2.0");
        assert!(is_mirror_tag(&mirror_tag, &config, &owners));
        assert!(!is_mirror_tag(&parent_tag, &config, &owners));
    }

    fn tag_is_prerelease(tag: &str) -> bool {
        tag_is_prerelease_with_config(tag, None)
    }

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

    #[test]
    fn tag_pre_release_detection() {
        assert!(tag_is_prerelease("sampo-v1.2.0-alpha.1"));
        assert!(!tag_is_prerelease("sampo-v1.2.0"));
        assert!(!tag_is_prerelease("invalid"));
    }

    #[test]
    fn test_mode_parsing() {
        assert!(matches!(Mode::parse("auto"), Mode::Auto));
        assert!(matches!(Mode::parse("release"), Mode::Release));
        assert!(matches!(Mode::parse("publish"), Mode::Publish));
        assert!(matches!(Mode::parse("unknown"), Mode::Auto));
    }

    #[test]
    fn test_determine_workspace_with_config_override() {
        let config = Config {
            working_directory: Some(PathBuf::from("/test/path")),
            mode: Mode::Auto,
            dry_run: false,
            cargo_token: None,
            args: None,
            cargo_args: None,
            npm_args: None,
            hex_args: None,
            pypi_args: None,
            packagist_args: None,
            maven_args: None,
            rubygems_args: None,
            base_branch: None,
            pr_branch: None,
            pr_title: None,
            stabilize_pr_branch: None,
            stabilize_pr_title: None,
            create_github_release: PackageFilter::None,
            open_discussion: PackageFilter::None,
            discussion_category: None,
            release_assets: None,
            commit_via_api: false,
        };
        let result = determine_workspace(&config).unwrap();
        assert_eq!(result, PathBuf::from("/test/path"));
    }

    #[test]
    fn test_create_forge_client() {
        let workspace = tempfile::tempdir().unwrap();
        // Test without environment variables
        unsafe {
            std::env::remove_var("GITHUB_REPOSITORY");
            std::env::remove_var("GITHUB_TOKEN");
        }
        assert!(create_forge_client(workspace.path()).is_err());

        // Test with empty values
        unsafe {
            std::env::set_var("GITHUB_REPOSITORY", "");
            std::env::set_var("GITHUB_TOKEN", "token");
        }
        assert!(create_forge_client(workspace.path()).is_err());

        // Test with valid values
        unsafe {
            std::env::set_var("GITHUB_REPOSITORY", "owner/repo");
            std::env::set_var("GITHUB_TOKEN", "valid_token");
        }
        let client = create_forge_client(workspace.path()).unwrap();
        assert_eq!(client.forge().kind, ForgeKind::GitHub);
        assert_eq!(client.forge().repository, "owner/repo");

        // Clean up
        unsafe {
            std::env::remove_var("GITHUB_REPOSITORY");
            std::env::remove_var("GITHUB_TOKEN");
        }
    }

    #[test]
    fn env_flag_reads_true_and_one_whatever_the_spacing_and_case() {
        for (value, expected) in [
            ("true", true),
            (" True ", true),
            ("1", true),
            (" 1 ", true),
            ("false", false),
            ("", false),
            ("yes", false),
        ] {
            unsafe { std::env::set_var("SAMPO_TEST_ENV_FLAG", value) };
            assert_eq!(env_flag("SAMPO_TEST_ENV_FLAG"), expected, "{value:?}");
        }
        unsafe { std::env::remove_var("SAMPO_TEST_ENV_FLAG") };
        assert!(!env_flag("SAMPO_TEST_ENV_FLAG"));
    }

    fn change(mode: &str, object: Option<&str>) -> git::FileChange {
        git::FileChange {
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

    #[test]
    fn test_emit_github_output() {
        // This test would need mocking for real testing
        assert!(emit_github_output("test", true).is_ok());
    }

    #[test]
    fn parse_asset_specs_supports_patterns_and_rename() {
        let specs = parse_asset_specs(Some("dist/*.zip => package.zip,extra.bin"));
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].pattern, "dist/*.zip");
        assert_eq!(specs[0].rename.as_deref(), Some("package.zip"));
        assert_eq!(specs[1].pattern, "extra.bin");
        assert!(specs[1].rename.is_none());
    }

    #[test]
    fn render_asset_template_substitutes_known_placeholders() {
        let rendered = render_asset_template(
            "artifacts/{{crate}}-{{version}}/{{tag}}.tar.gz",
            "my-crate-v1.0.0",
            Some("my-crate"),
            Some("1.0.0"),
        );
        assert_eq!(rendered, "artifacts/my-crate-1.0.0/my-crate-v1.0.0.tar.gz");
    }

    #[test]
    fn resolve_release_assets_matches_files() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path();
        let dist_dir = workspace.join("dist");
        fs::create_dir_all(&dist_dir).unwrap();
        let artifact_path = dist_dir.join("my-crate-v1.0.0-x86_64.tar.gz");
        fs::write(&artifact_path, b"dummy").unwrap();

        let specs = vec![AssetSpec {
            pattern: "dist/{{crate}}-v{{version}}-*.tar.gz".to_string(),
            rename: Some("{{crate}}-{{version}}.tar.gz".to_string()),
        }];

        let assets = resolve_release_assets(workspace, "my-crate-v1.0.0", &specs)
            .expect("asset resolution should succeed");
        assert_eq!(assets.len(), 1);
        assert_eq!(assets[0].name, "my-crate-1.0.0.tar.gz");
        assert_eq!(assets[0].path, artifact_path);
    }

    #[test]
    fn parse_tag_with_default_template() {
        assert_eq!(
            parse_tag_with_config("my-crate-v1.2.3", None),
            Some(("my-crate".to_string(), "1.2.3".to_string()))
        );
        assert_eq!(
            parse_tag_with_config("sampo-v0.9.0", None),
            Some(("sampo".to_string(), "0.9.0".to_string()))
        );
        assert_eq!(
            parse_tag_with_config("sampo-github-action-v0.8.2", None),
            Some(("sampo-github-action".to_string(), "0.8.2".to_string()))
        );
        assert_eq!(parse_tag_with_config("nope", None), None);
        // Short tags require explicit `git.short_tags` config; under the
        // default template a bare `v…` doesn't match the `{package_name}` slot.
        assert_eq!(parse_tag_with_config("v1.2.3", None), None);
    }

    #[test]
    fn parse_tag_with_config_handles_short_format() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[git]\nshort_tags = \"my-package\"\n",
        )
        .unwrap();

        let config = SampoConfig::load(temp.path()).unwrap();

        assert_eq!(
            parse_tag_with_config("v1.2.3", Some(&config)),
            Some(("my-package".to_string(), "1.2.3".to_string()))
        );

        assert_eq!(
            parse_tag_with_config("v1.2.3-alpha.1", Some(&config)),
            Some(("my-package".to_string(), "1.2.3-alpha.1".to_string()))
        );

        assert_eq!(
            parse_tag_with_config("other-package-v2.0.0", Some(&config)),
            Some(("other-package".to_string(), "2.0.0".to_string()))
        );

        assert_eq!(parse_tag_with_config("v1.2", Some(&config)), None);
        assert_eq!(parse_tag_with_config("vfoo", Some(&config)), None);
    }

    #[test]
    fn parse_tag_honours_custom_tag_format() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[git]\ntag_format = \"{ecosystem}-{package_name}-v{version}\"\n",
        )
        .unwrap();

        let config = SampoConfig::load(temp.path()).unwrap();
        assert_eq!(
            parse_tag_with_config("cargo-my-crate-v1.2.3", Some(&config)),
            Some(("my-crate".to_string(), "1.2.3".to_string()))
        );
        // Default-shape tags no longer match once the user opts into the
        // disambiguating template.
        assert_eq!(
            parse_tag_with_config("my-crate-v1.2.3", Some(&config)),
            None
        );
    }

    #[test]
    fn tag_is_prerelease_with_config_detects_short_format_prereleases() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[git]\nshort_tags = \"my-package\"\n",
        )
        .unwrap();

        let config = SampoConfig::load(temp.path()).unwrap();

        assert!(tag_is_prerelease_with_config(
            "v1.0.0-alpha.1",
            Some(&config)
        ));
        assert!(tag_is_prerelease_with_config("v2.0.0-beta", Some(&config)));
        assert!(tag_is_prerelease_with_config("v1.0.0-rc.1", Some(&config)));

        assert!(!tag_is_prerelease_with_config("v1.0.0", Some(&config)));
        assert!(!tag_is_prerelease_with_config("v2.3.4", Some(&config)));

        assert!(tag_is_prerelease_with_config(
            "other-v1.0.0-alpha.1",
            Some(&config)
        ));
        assert!(!tag_is_prerelease_with_config(
            "other-v1.0.0",
            Some(&config)
        ));
    }

    #[test]
    fn resolve_release_assets_with_short_tags() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path();

        fs::create_dir_all(workspace.join(".sampo")).unwrap();
        fs::write(
            workspace.join(".sampo/config.toml"),
            "[git]\nshort_tags = \"my-package\"\n",
        )
        .unwrap();

        let dist_dir = workspace.join("dist");
        fs::create_dir_all(&dist_dir).unwrap();
        let artifact_path = dist_dir.join("my-package-1.0.0-x86_64.tar.gz");
        fs::write(&artifact_path, b"dummy").unwrap();

        let specs = vec![AssetSpec {
            pattern: "dist/{{crate}}-{{version}}-*.tar.gz".to_string(),
            rename: Some("{{crate}}-{{version}}-release.tar.gz".to_string()),
        }];

        // Short tag format: v1.0.0 -> crate=my-package, version=1.0.0
        let assets = resolve_release_assets(workspace, "v1.0.0", &specs)
            .expect("asset resolution should succeed with short tags");

        assert_eq!(assets.len(), 1);
        assert_eq!(assets[0].name, "my-package-1.0.0-release.tar.gz");
        assert_eq!(assets[0].path, artifact_path);
    }

    #[test]
    fn resolve_release_assets_short_tags_with_prerelease() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path();

        fs::create_dir_all(workspace.join(".sampo")).unwrap();
        fs::write(
            workspace.join(".sampo/config.toml"),
            "[git]\nshort_tags = \"my-package\"\n",
        )
        .unwrap();

        let dist_dir = workspace.join("dist");
        fs::create_dir_all(&dist_dir).unwrap();
        let artifact_path = dist_dir.join("my-package-1.0.0-alpha.1-linux.tar.gz");
        fs::write(&artifact_path, b"dummy").unwrap();

        let specs = vec![AssetSpec {
            pattern: "dist/{{crate}}-{{version}}-linux.tar.gz".to_string(),
            rename: None,
        }];

        let assets = resolve_release_assets(workspace, "v1.0.0-alpha.1", &specs)
            .expect("asset resolution should succeed with short tag prerelease");

        assert_eq!(assets.len(), 1);
        // When no rename, the name is the original filename
        assert_eq!(assets[0].name, "my-package-1.0.0-alpha.1-linux.tar.gz");
    }

    #[test]
    fn test_asset_filtering_per_crate() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path();
        let dist_dir = workspace.join("dist");
        fs::create_dir_all(&dist_dir).unwrap();

        // Create binaries for both sampo and sampo-github-action
        fs::write(
            dist_dir.join("sampo-x86_64-unknown-linux-gnu.tar.gz"),
            b"sampo-linux",
        )
        .unwrap();
        fs::write(
            dist_dir.join("sampo-x86_64-apple-darwin.tar.gz"),
            b"sampo-macos",
        )
        .unwrap();
        fs::write(
            dist_dir.join("sampo-github-action-x86_64-unknown-linux-gnu.tar.gz"),
            b"action-linux",
        )
        .unwrap();
        fs::write(
            dist_dir.join("sampo-github-action-x86_64-apple-darwin.tar.gz"),
            b"action-macos",
        )
        .unwrap();

        // Asset specs using {{crate}} template
        let specs = vec![
            AssetSpec {
                pattern: "dist/{{crate}}-x86_64-unknown-linux-gnu.tar.gz".to_string(),
                rename: Some("{{crate}}-{{version}}-x86_64-unknown-linux-gnu.tar.gz".to_string()),
            },
            AssetSpec {
                pattern: "dist/{{crate}}-x86_64-apple-darwin.tar.gz".to_string(),
                rename: Some("{{crate}}-{{version}}-x86_64-apple-darwin.tar.gz".to_string()),
            },
        ];

        // Test with sampo tag - should only match sampo binaries
        let sampo_assets = resolve_release_assets(workspace, "sampo-v0.9.0", &specs)
            .expect("sampo asset resolution should succeed");
        assert_eq!(
            sampo_assets.len(),
            2,
            "Should find exactly 2 sampo binaries"
        );
        assert!(
            sampo_assets
                .iter()
                .all(|a| a.name.starts_with("sampo-0.9.0-"))
        );
        assert!(sampo_assets.iter().any(|a| a.name.contains("linux")));
        assert!(sampo_assets.iter().any(|a| a.name.contains("darwin")));

        // Test with sampo-github-action tag - should only match action binaries
        let action_assets = resolve_release_assets(workspace, "sampo-github-action-v0.8.2", &specs)
            .expect("action asset resolution should succeed");
        assert_eq!(
            action_assets.len(),
            2,
            "Should find exactly 2 action binaries"
        );
        assert!(
            action_assets
                .iter()
                .all(|a| a.name.starts_with("sampo-github-action-0.8.2-"))
        );
        assert!(action_assets.iter().any(|a| a.name.contains("linux")));
        assert!(action_assets.iter().any(|a| a.name.contains("darwin")));
    }

    #[test]
    fn test_extract_changelog_section_with_timestamp() {
        use std::fs;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("CHANGELOG.md");
        let content = "# my-crate\n\n## 1.2.3 — 2024-06-17\n\n### Patch changes\n\n- Fix: foo\n\n## 1.2.2\n\n- Older";
        fs::write(&file, content).unwrap();

        let got = extract_changelog_section(&file, "1.2.3").unwrap();
        assert!(got.starts_with("### Patch changes"));
        assert!(!got.contains("## 1.2.3"));
        assert!(got.contains("Fix: foo"));
        assert!(!got.contains("1.2.2"));
    }

    #[test]
    fn test_extract_changelog_section_without_timestamp() {
        use std::fs;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("CHANGELOG.md");
        let content =
            "# my-crate\n\n## 2.0.0\n\n- New feature\n\n## 1.9.0 — 2023-12-01\n\n- Previous";
        fs::write(&file, content).unwrap();

        let got = extract_changelog_section(&file, "2.0.0").unwrap();
        assert!(got.starts_with("- New feature"));
        assert!(!got.contains("## 2.0.0"));
        assert!(!got.contains("1.9.0"));
    }

    #[test]
    fn test_extract_changelog_section_without_section_for_version() {
        use std::fs;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("CHANGELOG.md");
        fs::write(
            &file,
            "# my-crate\n\n## 1.0.0-rc.1 — 2023-12-02\n\n- Candidate\n\n## 0.9.0 — 2023-12-01\n\n- Previous",
        )
        .unwrap();

        assert_eq!(extract_changelog_section(&file, "1.0.0"), None);
    }

    #[test]
    fn test_extract_changelog_section_for_version_inside_collapsed_range() {
        use std::fs;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("CHANGELOG.md");
        let content = "# my-crate\n\n## 1.3.0 — 2024-06-20\n\n### Minor changes\n\n- New feature\n\n## 1.0.1 ... 1.2.0 — 2024-06-19\n\nVersion bump only, to follow other packages.\n\n## 1.0.0\n\n- Initial";
        fs::write(&file, content).unwrap();

        assert_eq!(
            extract_changelog_section(&file, "1.1.0").as_deref(),
            Some("Version bump only, to follow other packages.")
        );
        assert_eq!(
            extract_changelog_section(&file, "1.3.0").as_deref(),
            Some("### Minor changes\n\n- New feature")
        );
    }

    #[test]
    fn test_package_filter_parsing() {
        // "false", "0" or empty -> None
        assert!(matches!(PackageFilter::parse("0"), PackageFilter::None));
        assert!(matches!(PackageFilter::parse(" , "), PackageFilter::None));
        assert!(matches!(PackageFilter::parse("false"), PackageFilter::None));
        assert!(matches!(PackageFilter::parse("FALSE"), PackageFilter::None));
        assert!(matches!(PackageFilter::parse(""), PackageFilter::None));
        assert!(matches!(PackageFilter::parse("  "), PackageFilter::None));

        // "true" or "1" -> All
        assert!(matches!(PackageFilter::parse(" 1 "), PackageFilter::All));
        assert!(matches!(PackageFilter::parse("true"), PackageFilter::All));
        assert!(matches!(PackageFilter::parse("TRUE"), PackageFilter::All));
        assert!(matches!(PackageFilter::parse("True"), PackageFilter::All));

        // Package list
        match PackageFilter::parse("sampo,sampo-github-action") {
            PackageFilter::Packages(pkgs) => {
                assert_eq!(pkgs, vec!["sampo", "sampo-github-action"]);
            }
            _ => panic!("Expected Packages variant"),
        }

        // Package list with whitespace
        match PackageFilter::parse("  pkg-a , pkg-b  , pkg-c  ") {
            PackageFilter::Packages(pkgs) => {
                assert_eq!(pkgs, vec!["pkg-a", "pkg-b", "pkg-c"]);
            }
            _ => panic!("Expected Packages variant"),
        }

        // Single package
        match PackageFilter::parse("my-crate") {
            PackageFilter::Packages(pkgs) => {
                assert_eq!(pkgs, vec!["my-crate"]);
            }
            _ => panic!("Expected Packages variant"),
        }
    }

    #[test]
    fn test_package_filter_matches() {
        let all = PackageFilter::All;
        assert!(all.matches("sampo"));
        assert!(all.matches("any-package"));

        let none = PackageFilter::None;
        assert!(!none.matches("sampo"));
        assert!(!none.matches("any-package"));

        let packages =
            PackageFilter::Packages(vec!["sampo".to_string(), "sampo-github-action".to_string()]);
        assert!(packages.matches("sampo"));
        assert!(packages.matches("sampo-github-action"));
        assert!(!packages.matches("sampo-core"));
        assert!(!packages.matches("sampo-github-bot"));

        assert!(packages.matches_tag("sampo-v0.4.0", None));
        assert!(!packages.matches_tag("sampo-core-v0.4.0", None));
        assert!(!packages.matches_tag("not a tag", None));
        assert!(all.matches_tag("not a tag", None));
        assert!(!none.matches_tag("sampo-v0.4.0", None));
    }
}
