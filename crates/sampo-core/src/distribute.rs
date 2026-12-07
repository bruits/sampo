//! Ships the binaries of released packages to the channels `[distribute]` names, from the
//! published GitHub release of each version tag. Its assets carry their URL and sha256, so
//! nothing is built or downloaded.

mod git_repo;
mod github;
mod homebrew;
mod platform;

use crate::config::HomebrewTap;
use crate::errors::{Result, SampoError};
use crate::release::resolve_config_package;
use crate::types::{PackageInfo, Workspace};
use crate::{Config, discover_workspace};
use git_repo::Checkout;
use github::{GitHub, Release};
use homebrew::{Download, Formula};
use semver::Version;
use std::path::Path;

const HOMEBREW_TAP_TOKEN: &str = "HOMEBREW_TAP_TOKEN";

#[derive(Debug, Default)]
pub struct DistributeOutput {
    /// The tags whose release reached a channel, or would in a dry run.
    pub tags: Vec<String>,
    pub dry_run: bool,
}

struct HomebrewTarget<'a> {
    package: &'a PackageInfo,
    tap: &'a HomebrewTap,
    formula: String,
    binaries: Vec<String>,
}

fn resolve_targets<'a>(
    config: &'a Config,
    workspace: &'a Workspace,
) -> Result<Vec<HomebrewTarget<'a>>> {
    config
        .distribute_homebrew
        .iter()
        .enumerate()
        .map(|(index, tap)| {
            let context = format!("distribute.homebrew entry {}", index + 1);
            let package = match (&tap.package, workspace.members.as_slice()) {
                (Some(reference), _) => resolve_config_package(workspace, reference, &context)?,
                (None, [only]) => only,
                (None, _) => {
                    return Err(SampoError::Config(format!(
                        "{context}: package is required in a workspace of several packages"
                    )));
                }
            };

            let formula = tap.name.clone().unwrap_or_else(|| package.name.clone());
            if !homebrew::is_formula_name(&formula) {
                return Err(SampoError::Config(format!(
                    "{context}: '{formula}' is not a valid formula name: set name to lowercase letters and digits, in words joined by '-' or '_'"
                )));
            }
            let binaries = if tap.binaries.is_empty() {
                vec![package.name.clone()]
            } else {
                tap.binaries.clone()
            };
            if let Some(binary) = binaries.iter().find(|name| !homebrew::is_binary_name(name)) {
                return Err(SampoError::Config(format!(
                    "{context}: '{binary}' is not a valid binary name: set binaries to the file names of the executables, made of letters, digits, '.', '_', '+' and '-'"
                )));
            }

            Ok(HomebrewTarget {
                package,
                tap,
                formula,
                binaries,
            })
        })
        .collect()
}

/// Lets a wrong `[distribute]` entry fail a run before it publishes anything.
pub fn check_distribute_config(root: &Path) -> Result<()> {
    let workspace = discover_workspace(root)?;
    let config = Config::load(&workspace.root)?;
    resolve_targets(&config, &workspace).map(|_| ())
}

/// Feeds each channel with the releases of `tags`, or of the tags at HEAD when `tags` is empty.
///
/// Every channel is tried, and the failures are returned together at the end.
pub fn run_distribute(root: &Path, dry_run: bool, tags: &[String]) -> Result<DistributeOutput> {
    let workspace = discover_workspace(root)?;
    let config = Config::load(&workspace.root)?;
    let targets = resolve_targets(&config, &workspace)?;
    let mut output = DistributeOutput {
        tags: Vec::new(),
        dry_run,
    };
    if targets.is_empty() {
        println!("No release to distribute: .sampo/config.toml has no [distribute] channel.");
        return Ok(output);
    }

    let candidates = if tags.is_empty() {
        crate::git::tags_at_head(&workspace.root)?
    } else {
        tags.to_vec()
    };
    let releases: Vec<(&String, String, Vec<&HomebrewTarget>)> = candidates
        .iter()
        .filter_map(|tag| {
            let (name, version) = config.parse_tag(tag)?;
            let matching: Vec<&HomebrewTarget> = targets
                .iter()
                .filter(|target| {
                    target.package.name == name
                        && config.build_tag_name(target.package.kind, &name, &version) == *tag
                })
                .collect();
            (!matching.is_empty()).then_some((tag, version, matching))
        })
        .collect();
    if releases.is_empty() {
        if candidates.is_empty() {
            println!(
                "No release to distribute: HEAD carries no tag. If this commit was released, fetch its tags with fetch-depth: 0 or fetch-tags: true on actions/checkout."
            );
        } else {
            println!(
                "No release to distribute: no [distribute] channel is for the package of {}.",
                candidates.join(", ")
            );
        }
        return Ok(output);
    }

    let github = GitHub::new(&workspace.root, &config)?;
    let identity = git_repo::identity(&workspace.root);
    let mut failures = Vec::new();
    for (tag, version, targets) in releases {
        println!("Distributing {tag}");

        if Version::parse(&version).is_ok_and(|version| !version.pre.is_empty()) {
            for target in targets {
                println!(
                    "  - Homebrew tap {}: skipped, as a formula holds one version and {version} is a pre-release",
                    target.tap.tap
                );
            }
            continue;
        }

        let release = github.release(tag);
        let mut reached_a_channel = false;
        for target in targets {
            let channel = format!("Homebrew tap {}", target.tap.tap);
            let outcome = match &release {
                Ok(Some(release)) => {
                    feed_tap(target, tag, &version, release, &github, &identity, dry_run)
                        .map_err(|error| error.to_string())
                }
                Ok(None) if dry_run => Ok((
                    true,
                    format!(
                        "would receive Formula/{}.rb once the GitHub release is published",
                        target.formula
                    ),
                )),
                Ok(None) => Err(format!(
                    "no published GitHub release for this tag. Publish it with its archives attached, as the Action does with create-github-release and release-assets, then distribute again.{}",
                    if github.has_token() {
                        ""
                    } else {
                        " If the repository is private, its releases need GITHUB_TOKEN or GH_TOKEN to be read, and Homebrew cannot download their archives."
                    }
                )),
                Err(error) => Err(error.to_string()),
            };
            match outcome {
                Ok((changed, outcome)) => {
                    reached_a_channel |= changed;
                    println!("  - {channel}: {outcome}");
                }
                Err(error) => {
                    println!("  - {channel}: failed");
                    failures.push(format!("{tag} to {channel}: {error}"));
                }
            }
        }
        if reached_a_channel {
            output.tags.push(tag.clone());
        }
    }

    if !failures.is_empty() {
        return Err(SampoError::Distribute(format!(
            "some releases did not reach their channel:\n  - {}",
            failures.join("\n  - ")
        )));
    }
    Ok(output)
}

/// Returns whether the tap changed, or would in a dry run, and what happened in words.
fn feed_tap(
    target: &HomebrewTarget,
    tag: &str,
    version: &str,
    release: &Release,
    github: &GitHub,
    identity: &[String],
    dry_run: bool,
) -> Result<(bool, String)> {
    let formula = render_formula(target, tag, version, release, github)?;
    let path = format!("Formula/{}.rb", target.formula);
    if dry_run {
        return Ok((
            true,
            format!("would push {path} unless the tap already holds it\n\n{formula}"),
        ));
    }

    let checkout = Checkout::clone(&tap_url(&target.tap.tap), HOMEBREW_TAP_TOKEN)?;
    // An older release, distributed late, must not take the tap backwards.
    let current = checkout.read(&path);
    if let Some(current) = current.as_deref().and_then(homebrew::declared_version)
        && let (Ok(current), Ok(new)) = (Version::parse(current), Version::parse(version))
        && current > new
    {
        return Ok((
            false,
            format!("left alone, as it already holds the newer {current}"),
        ));
    }

    let message = format!("{} {version}", target.formula);
    Ok(
        if checkout.push(&[(&path, &formula)], &message, identity)? {
            (true, format!("pushed {path}"))
        } else {
            (false, "already up to date".to_string())
        },
    )
}

fn render_formula(
    target: &HomebrewTarget,
    tag: &str,
    version: &str,
    release: &Release,
    github: &GitHub,
) -> Result<String> {
    let archives = platform::archives_by_platform(&release.assets, &target.package.name)?;
    if archives.is_empty() {
        return Err(SampoError::Distribute(format!(
            "the release {tag} holds no macOS or Linux archive. Sampo reads the platform from the asset name, as in {}-x86_64-apple-darwin.tar.gz",
            target.package.name
        )));
    }
    let downloads = archives
        .into_iter()
        .map(|(platform, asset)| {
            Ok(Download {
                platform,
                url: &asset.url,
                sha256: asset.sha256()?,
            })
        })
        .collect::<Result<Vec<Download>>>()?;

    let tap = target.tap;
    let (description, homepage, license) = match (&tap.description, &tap.homepage, &tap.license) {
        (Some(description), Some(homepage), Some(license)) => (
            Some(description.clone()),
            homepage.clone(),
            Some(license.clone()),
        ),
        _ => {
            let repository = github.repository()?;
            let license = tap
                .license
                .clone()
                .or_else(|| repository.license().map(str::to_string));
            let filled = |value: Option<String>| value.filter(|text| !text.trim().is_empty());
            (
                tap.description
                    .clone()
                    .or_else(|| filled(repository.description)),
                tap.homepage
                    .clone()
                    .or_else(|| filled(repository.homepage))
                    .unwrap_or(repository.html_url),
                license,
            )
        }
    };

    Ok(Formula {
        name: &target.formula,
        description: description.as_deref(),
        homepage: &homepage,
        version,
        license: license.as_deref(),
        downloads: &downloads,
        binaries: &target.binaries,
    }
    .render())
}

/// Expands `owner/repo` on the GitHub instance of the workflow. Anything else is a git URL already.
fn tap_url(tap: &str) -> String {
    let is_part = |part: &str| {
        !part.is_empty()
            && !part.starts_with('.')
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    };
    match tap.split_once('/') {
        Some((owner, repo)) if is_part(owner) && is_part(repo) => {
            let server = std::env::var("GITHUB_SERVER_URL")
                .ok()
                .filter(|url| !url.is_empty())
                .unwrap_or_else(|| "https://github.com".to_string());
            format!("{}/{owner}/{repo}.git", server.trim_end_matches('/'))
        }
        _ => tap.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_only_an_owner_and_repository_pair() {
        assert_eq!(
            tap_url("bruits/homebrew-tap"),
            "https://github.com/bruits/homebrew-tap.git"
        );
        for url in [
            "https://gitlab.com/bruits/homebrew-tap.git",
            "git@github.com:bruits/homebrew-tap.git",
            "file:///srv/taps/bruits.git",
            "/srv/tap",
            "./tap",
            "../taps/bruits",
        ] {
            assert_eq!(tap_url(url), url);
        }
    }
}
