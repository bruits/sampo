//! What a pipeline runs to release a repository, on any CI and forge: it opens or updates
//! the release PR, publishes once that is merged, pushes the tags, and creates their releases. It
//! also checks that the other PRs add their changesets.
//!
//! `sampo ci` and the GitHub Action are its two front ends.

mod assets;
mod check;
mod git;
mod options;
mod pr_body;
mod publish;
mod release_pr;
mod tags;

use crate::errors::{Result, SampoError};
use crate::{Config, ForgeKind, check_distribute_config, current_branch};
use git::Checkout;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

pub use assets::AssetSpec;
pub use options::{Command, Options, PackageFilter, Signature};

/// What a run did, for the steps of the pipeline that follow it.
#[derive(Debug)]
#[must_use = "a run that failed is reported here"]
pub struct Report {
    pub command: Command,
    /// Whether a release PR was prepared, or `release` ran.
    pub released: bool,
    /// Whether a tag, a forge release, or an asset landed, which can be before a failure.
    pub published: bool,
    pub result: Result<()>,
}

impl Report {
    /// Appends `released` and `published` to the file at `output` as `key=value` lines, and
    /// returns the result of the run. One that failed only says `published`, once something was.
    /// `distribute` and `check` do neither, so they leave alone what an earlier run wrote there.
    pub fn finish(self, output: Option<&Path>) -> Result<()> {
        if matches!(self.command, Command::Distribute | Command::Check) {
            return self.result;
        }
        let lines = match (&self.result, self.published) {
            (Ok(()), published) => format!("released={}\npublished={published}\n", self.released),
            (Err(_), true) => "published=true\n".to_string(),
            (Err(_), false) => return self.result,
        };
        let written = output.map_or(Ok(()), |path| {
            let mut file = OpenOptions::new().create(true).append(true).open(path)?;
            file.write_all(lines.as_bytes())
        });
        match (self.result, written) {
            (Err(error), Err(output_error)) => {
                eprintln!("Warning: failed to write the published output: {output_error}");
                Err(error)
            }
            (Err(error), Ok(())) => Err(error),
            (Ok(()), written) => Ok(written?),
        }
    }
}

/// Runs `options.command` in the repository checked out at `workspace`.
pub fn run(workspace: &Path, options: &Options) -> Report {
    let mut published = false;
    let released = run_command(workspace, options, &mut published);
    Report {
        command: options.command,
        released: *released.as_ref().unwrap_or(&false),
        published,
        result: released.map(drop),
    }
}

/// Returns the released status, and records in `published` whether anything was published, as it
/// lands.
fn run_command(workspace: &Path, options: &Options, published: &mut bool) -> Result<bool> {
    let config = Config::load(workspace)?;
    let checkout = Checkout::new(workspace, &config, options.job_forge_only);

    // A PR is never on a release branch, and nothing here releases it.
    if options.command == Command::Check {
        check::check(checkout, options, &config)?;
        return Ok(false);
    }

    // Only reads releases that exist already, so it runs from any checkout, a tag's included.
    if options.command == Command::Distribute {
        if !options.dry_run {
            checkout.set_identity(options.signature)?;
        }
        checkout.distribute(options, &[])?;
        return Ok(false);
    }

    let branch = current_branch()?;
    if !config.is_release_branch(&branch) {
        return Err(SampoError::Release(format!(
            "Branch '{}' is not listed in git.release_branches (allowed: {:?})",
            branch,
            config.release_branches().into_iter().collect::<Vec<_>>()
        )));
    }

    if !options.accept_any_checkout {
        checkout.check_history()?;
    }

    // A wrong `[distribute]` entry fails here, while nothing is published yet.
    if config.distributes() && options.command != Command::Release {
        check_distribute_config(workspace)?;
    }

    match options.command {
        Command::Auto => {
            if options.commit_via_api {
                check_commit_via_api(&checkout)?;
            }
            auto(&checkout, options, &config, &branch, published)
        }
        Command::Release => {
            crate::release::release_on(Some(&branch), workspace, options.dry_run)?;
            Ok(true)
        }
        Command::Publish => {
            publish::publish_and_distribute(&checkout, options, &config, &branch, published)?;
            Ok(false)
        }
        Command::Distribute | Command::Check => {
            unreachable!("handled before the release branch check")
        }
    }
}

/// Prepares the release PR when changesets are pending, unless the run is a dry one, which stops
/// at the plan. Otherwise the last release PR may just have been merged, so it publishes.
/// Publishing skips what is already out, so a plain commit without changesets does nothing.
fn auto(
    checkout: &Checkout,
    options: &Options,
    config: &Config,
    branch: &str,
    published: &mut bool,
) -> Result<bool> {
    let mut released = false;
    let plan = release_pr::capture_release_plan(checkout.root, branch)?;
    if plan.has_changes && options.dry_run {
        println!(
            "Dry-run: detected {} pending release package(s); not preparing release PR.",
            plan.releases.len()
        );
        return Ok(false);
    }
    if plan.has_changes {
        println!(
            "Detected {} pending release package(s); preparing release PR.",
            plan.releases.len()
        );
        let requires_stabilize = release_pr::plan_includes_prerelease(&plan.releases);
        let client = checkout.client()?;
        released =
            release_pr::prepare_release_pr(checkout, options, config, branch, &client, &plan)?;
        if requires_stabilize && released {
            release_pr::prepare_stabilize_pr(checkout, options, config, branch, &client)?;
        } else if requires_stabilize {
            println!("Skipped stabilize PR because release PR preparation did not complete.");
        }
        return Ok(released);
    }

    // Prerelease packages with preserved changesets need a stabilize PR even
    // when there are no pending changesets in the regular changesets directory.
    let prerelease_packages = release_pr::collect_prerelease_packages(checkout.root)?;
    if !prerelease_packages.is_empty() && options.dry_run {
        println!(
            "Dry-run: no pending changesets but prerelease packages exist on branch '{}'; not preparing stabilize PR.",
            branch
        );
    } else if !prerelease_packages.is_empty() {
        println!(
            "No pending changesets but prerelease packages exist on branch '{}'; checking for stabilize PR.",
            branch
        );
        let client = checkout.client()?;
        released = release_pr::prepare_stabilize_pr(checkout, options, config, branch, &client)?;
    }
    println!(
        "No pending changesets found on branch '{}'. Checking for merged releases to publish.",
        branch
    );
    publish::publish_and_distribute(checkout, options, config, branch, published)?;
    Ok(released)
}

/// Refuse a commit through the API where the forge has no equivalent, before anything is written
fn check_commit_via_api(checkout: &Checkout) -> Result<()> {
    match &checkout.forge {
        Some(forge) if forge.kind != ForgeKind::GitHub => Err(SampoError::Forge(format!(
            "commit-via-api only works on GitHub, which signs the commits it creates through its API. {} has no equivalent, so leave it out to push the commits with git.",
            forge.kind
        ))),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure() -> Result<()> {
        Err(SampoError::Publish("refused".into()))
    }

    #[test]
    fn a_report_appends_what_the_run_did_and_returns_its_result() {
        let dir = tempfile::tempdir().unwrap();
        let publish = Command::Publish;
        for (command, published, result, expected) in [
            (
                publish,
                false,
                Ok(()),
                "earlier=1\nreleased=true\npublished=false\n",
            ),
            (publish, true, failure(), "earlier=1\npublished=true\n"),
            (publish, false, failure(), "earlier=1\n"),
            (Command::Distribute, false, Ok(()), "earlier=1\n"),
            (Command::Check, false, Ok(()), "earlier=1\n"),
        ] {
            let output = dir.path().join("output");
            std::fs::write(&output, "earlier=1\n").unwrap();
            let failed = result.is_err();
            let report = Report {
                command,
                released: true,
                published,
                result,
            };
            assert_eq!(report.finish(Some(&output)).is_err(), failed);
            assert_eq!(std::fs::read_to_string(&output).unwrap(), expected);
        }
    }

    #[test]
    fn an_output_that_cannot_be_written_never_hides_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let finish = |result| {
            let report = Report {
                command: Command::Publish,
                released: false,
                published: true,
                result,
            };
            report.finish(Some(dir.path())).unwrap_err()
        };
        assert!(matches!(finish(failure()), SampoError::Publish(_)));
        assert!(matches!(finish(Ok(())), SampoError::Io(_)));
    }
}
