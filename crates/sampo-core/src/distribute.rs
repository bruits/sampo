//! Ships the binaries of released packages to the channels `[distribute]` names, from the
//! published release of each version tag on the repository's forge. Its assets carry their URL,
//! and their sha256 where the forge computes one, so nothing is built, and only a bucket or a
//! missing sha256 has them downloaded.

mod aur;
mod downloads;
mod git_repo;
mod homebrew;
mod platform;
mod s3;

use crate::adapters::spawn_error;
use crate::errors::{Result, SampoError};
use crate::forge::{ForgeClient, ForgeKind, Release};
use crate::release::resolve_config_package;
use crate::types::{PackageInfo, Workspace};
use crate::{Config, discover_workspace};
use downloads::Downloads;
use semver::Version;
use std::path::Path;
use std::process::{Command, Output};

#[derive(Debug, Default)]
pub struct DistributeOutput {
    /// The tags whose release reached a channel, or would in a dry run.
    pub tags: Vec<String>,
    pub dry_run: bool,
}

struct Delivery<'a> {
    tag: &'a str,
    version: &'a str,
    release: &'a Release,
    client: &'a ForgeClient,
    downloads: &'a Downloads<'a>,
    /// Where a tap written as `owner/repo` is.
    taps_url: &'a str,
    identity: &'a [String],
    dry_run: bool,
}

trait Channel {
    fn package(&self) -> &PackageInfo;

    fn label(&self) -> String;

    /// The file that holds one version, for a channel that cannot offer a pre-release beside
    /// the stable version.
    fn single_version(&self) -> Option<&'static str> {
        None
    }

    fn receives(&self) -> String;

    /// Returns whether the channel changed, or would in a dry run, and what happened in words.
    fn feed(&self, delivery: &Delivery) -> Result<(bool, String)>;
}

fn resolve_channels<'a>(
    config: &'a Config,
    workspace: &'a Workspace,
) -> Result<Vec<Box<dyn Channel + 'a>>> {
    let package =
        |reference: &Option<String>, context: &str| match (reference, workspace.members.as_slice())
        {
            (Some(reference), _) => resolve_config_package(workspace, reference, context),
            (None, [only]) => Ok(only),
            (None, _) => Err(SampoError::Config(format!(
                "{context}: package is required in a workspace of several packages"
            ))),
        };

    let mut channels: Vec<Box<dyn Channel + 'a>> = Vec::new();
    for (index, entry) in config.distribute_homebrew.iter().enumerate() {
        let context = format!("distribute.homebrew entry {}", index + 1);
        let package = package(&entry.package, &context)?;
        channels.push(Box::new(homebrew::Tap::new(entry, package, &context)?));
    }
    for (index, entry) in config.distribute_aur.iter().enumerate() {
        let context = format!("distribute.aur entry {}", index + 1);
        let package = package(&entry.package, &context)?;
        channels.push(Box::new(aur::Package::new(entry, package, &context)?));
    }
    for (index, entry) in config.distribute_s3.iter().enumerate() {
        let context = format!("distribute.s3 entry {}", index + 1);
        let package = package(&entry.package, &context)?;
        channels.push(Box::new(s3::Bucket::new(entry, package, &context)?));
    }
    Ok(channels)
}

/// Lets a wrong `[distribute]` entry fail a run before it publishes anything.
pub fn check_distribute_config(root: &Path) -> Result<()> {
    let workspace = discover_workspace(root)?;
    let config = Config::load(&workspace.root)?;
    resolve_channels(&config, &workspace).map(|_| ())
}

/// Feeds each channel with the releases of `tags`, or of the tags at HEAD when `tags` is empty.
///
/// Every channel is tried, and the failures are returned together at the end.
pub fn run_distribute(root: &Path, dry_run: bool, tags: &[String]) -> Result<DistributeOutput> {
    distribute_from(None, root, dry_run, tags)
}

/// [`run_distribute`], with releases read by `client`, or from the resolved forge when `None`.
pub(crate) fn distribute_from(
    client: Option<ForgeClient>,
    root: &Path,
    dry_run: bool,
    tags: &[String],
) -> Result<DistributeOutput> {
    let workspace = discover_workspace(root)?;
    let config = Config::load(&workspace.root)?;
    let channels = resolve_channels(&config, &workspace)?;
    let mut output = DistributeOutput {
        tags: Vec::new(),
        dry_run,
    };
    if channels.is_empty() {
        println!("No release to distribute: .sampo/config.toml has no [distribute] channel.");
        return Ok(output);
    }

    let candidates = if tags.is_empty() {
        crate::git::tags_at_head(&workspace.root)?
    } else {
        tags.to_vec()
    };
    let releases: Vec<(&String, String, Vec<&dyn Channel>)> = candidates
        .iter()
        .filter_map(|tag| {
            let (name, version) = config.parse_tag(tag)?;
            let matching: Vec<&dyn Channel> = channels
                .iter()
                .map(Box::as_ref)
                .filter(|channel| {
                    let package = channel.package();
                    package.name == name
                        && config.build_tag_name(package.kind, &name, &version) == *tag
                })
                .collect();
            (!matching.is_empty()).then_some((tag, version, matching))
        })
        .collect();
    if releases.is_empty() {
        if candidates.is_empty() {
            println!(
                "No release to distribute: HEAD carries no tag. If this commit was released, fetch its tags, e.g. with fetch-depth: 0 or fetch-tags: true on actions/checkout, or GIT_DEPTH: 0 in GitLab CI."
            );
        } else {
            println!(
                "No release to distribute: no [distribute] channel is for the package of {}.",
                candidates.join(", ")
            );
        }
        return Ok(output);
    }

    let configured = ForgeClient::resolve(&workspace.root, &config);
    // One entry names one tap, and its token, wherever the releases are read.
    let taps_url = configured
        .as_ref()
        .map(|configured| configured.forge().taps_url(&config.forge));
    let client = client.or(configured).ok_or_else(|| {
        SampoError::Config(
            "cannot tell which repository holds the releases: set kind under [forge] in .sampo/config.toml, and url and repository if the origin remote does not give them (an instance under a path needs url)".into(),
        )
    })?;
    let kind = client.forge().kind;
    let taps_url = taps_url.unwrap_or_else(|| client.forge().taps_url(&config.forge));
    let identity = git_repo::identity(&workspace.root);
    let mut failures = Vec::new();
    for (tag, version, channels) in releases {
        println!("Distributing {tag}");

        let pre_release = Version::parse(&version).is_ok_and(|version| !version.pre.is_empty());
        // Read once, and only when a channel takes the release.
        let mut release = None;
        let downloads = Downloads::new(&client);
        let mut reached_a_channel = false;
        for channel in channels {
            let label = channel.label();
            if pre_release && let Some(file) = channel.single_version() {
                println!(
                    "  - {label}: skipped, as {file} holds one version and {version} is a pre-release"
                );
                continue;
            }

            let outcome = match release.get_or_insert_with(|| client.release(tag)) {
                Ok(Some(release)) => channel
                    .feed(&Delivery {
                        tag,
                        version: &version,
                        release,
                        client: &client,
                        downloads: &downloads,
                        taps_url: &taps_url,
                        identity: &identity,
                        dry_run,
                    })
                    .map_err(|error| error.to_string()),
                Ok(None) if dry_run => Ok((
                    true,
                    format!(
                        "would receive {} once the {kind} release is published",
                        channel.receives()
                    ),
                )),
                Ok(None) => Err(format!(
                    "no published {kind} release for this tag. Publish it with its archives attached{}, then distribute again.{}",
                    match kind {
                        ForgeKind::GitLab => "",
                        ForgeKind::GitHub | ForgeKind::Forgejo | ForgeKind::Gitea =>
                            ", as the Action does with create-github-release and release-assets",
                    },
                    match client.forge().token_variable() {
                        _ if client.has_token() => String::new(),
                        Some(variable) => format!(
                            " If the repository is private, set {variable} to a token that can read its releases."
                        ),
                        None => format!(
                            " If the repository is private, distribute it outside this {kind} job, whose token variables are only for its own instance."
                        ),
                    }
                )),
                Err(error) => Err(error.to_string()),
            };
            let (changed, text) = match outcome {
                Ok((changed, outcome)) => (Some(changed), outcome),
                Err(error) => (None, error),
            };
            // It can quote what the forge says of the release.
            let text = client.redacted(&text);
            if let Some(changed) = changed {
                reached_a_channel |= changed;
                println!("  - {label}: {text}");
            } else {
                println!("  - {label}: failed");
                failures.push(format!("{tag} to {label}: {text}"));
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

fn entry_binaries(
    binaries: &[String],
    package: &PackageInfo,
    context: &str,
) -> Result<Vec<String>> {
    let binaries = if binaries.is_empty() {
        vec![package.name.clone()]
    } else {
        binaries.to_vec()
    };
    if let Some(binary) = binaries.iter().find(|name| !is_binary_name(name)) {
        return Err(SampoError::Config(format!(
            "{context}: '{binary}' is not a valid binary name: set binaries to the file names of the executables, made of letters, digits, '.', '_', '+' and '-'"
        )));
    }
    Ok(binaries)
}

fn is_binary_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._+-".contains(&byte))
}

struct Metadata {
    description: Option<String>,
    homepage: String,
    license: Option<String>,
}

fn metadata(
    description: &Option<String>,
    homepage: &Option<String>,
    license: &Option<String>,
    client: &ForgeClient,
) -> Result<Metadata> {
    if let (Some(description), Some(homepage), Some(license)) = (description, homepage, license) {
        return Ok(Metadata {
            description: Some(description.clone()),
            homepage: homepage.clone(),
            license: Some(license.clone()),
        });
    }

    let repository = client.repository()?;
    let filled = |value: &Option<String>| value.clone().filter(|text| !text.trim().is_empty());
    Ok(Metadata {
        description: description
            .clone()
            .or_else(|| filled(&repository.description)),
        homepage: homepage
            .clone()
            .or_else(|| filled(&repository.homepage))
            .unwrap_or_else(|| repository.web_url.clone()),
        license: license.clone().or_else(|| repository.license.clone()),
    })
}

fn run(command: &mut Command, action: &str) -> Result<Output> {
    let output = command.output().map_err(|error| {
        spawn_error(error, || {
            SampoError::Distribute(format!(
                "{} not found in PATH; install it to distribute releases",
                command.get_program().to_string_lossy()
            ))
        })
    })?;
    if !output.status.success() {
        return Err(SampoError::Distribute(format!(
            "{action} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_plain_file_names_as_binaries() {
        for name in ["sampo", "cargo-sampo", "g++", "tool.sh", "7z"] {
            assert!(is_binary_name(name), "{name}");
        }
        for name in ["", "-rf", ".hidden", "bin/tool", "a b", "a\"b", "$(id)"] {
            assert!(!is_binary_name(name), "{name}");
        }
    }
}
