mod error;

use crate::error::{ActionError, Result};
use sampo_core::PublishExtraArgs;
use sampo_core::ci::{self, AssetSpec, Command, Options, PackageFilter, Signature};
use std::path::PathBuf;
use std::process::ExitCode;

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
    let workspace = determine_workspace(input("INPUT_WORKING_DIRECTORY"))?;
    if let Some(token) = input("INPUT_CARGO_TOKEN") {
        // Cargo reads it from the environment of its child processes.
        unsafe { std::env::set_var("CARGO_REGISTRY_TOKEN", token) };
    }

    let output = std::env::var_os("GITHUB_OUTPUT").map(PathBuf::from);
    ci::run(&workspace, &options_from_inputs()).finish(output.as_deref())?;
    Ok(())
}

/// The inputs of the action, which GitHub Actions exposes as `INPUT_*` environment variables
fn options_from_inputs() -> Options {
    Options {
        command: input("INPUT_COMMAND").map_or(Command::Auto, |name| parse_command(&name)),
        dry_run: env_flag("INPUT_DRY_RUN"),
        signature: Signature::GitHubAction,
        job_forge_only: true,
        accept_any_checkout: true,
        base_branch: input("INPUT_BASE_BRANCH"),
        pr_branch: input("INPUT_PR_BRANCH"),
        pr_title: input("INPUT_PR_TITLE"),
        stabilize_pr_branch: input("INPUT_STABILIZE_PR_BRANCH"),
        stabilize_pr_title: input("INPUT_STABILIZE_PR_TITLE"),
        commit_via_api: env_flag("INPUT_COMMIT_VIA_API"),
        create_release: package_filter("INPUT_CREATE_GITHUB_RELEASE"),
        release_assets: input("INPUT_RELEASE_ASSETS")
            .map(|assets| AssetSpec::parse_list(&assets))
            .unwrap_or_default(),
        open_discussion: package_filter("INPUT_OPEN_DISCUSSION"),
        discussion_category: input("INPUT_DISCUSSION_CATEGORY"),
        publish_args: PublishExtraArgs {
            universal: words("INPUT_ARGS"),
            cargo: words("INPUT_CARGO_ARGS"),
            npm: words("INPUT_NPM_ARGS"),
            hex: words("INPUT_HEX_ARGS"),
            pypi: words("INPUT_PYPI_ARGS"),
            packagist: words("INPUT_PACKAGIST_ARGS"),
            maven: words("INPUT_MAVEN_ARGS"),
            rubygems: words("INPUT_RUBYGEMS_ARGS"),
        },
        // The runner names the PR.
        pull_request: None,
        require_changeset: env_flag("INPUT_REQUIRE_CHANGESET"),
    }
}

/// The value of an input, when it has one
fn input(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Whether a boolean action input is `true` or `1`
fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| {
        let value = value.trim();
        value.eq_ignore_ascii_case("true") || value == "1"
    })
}

/// An input that takes `true`, `false`, or a package list
fn package_filter(name: &str) -> PackageFilter {
    input(name).map_or(PackageFilter::None, |value| PackageFilter::parse(&value))
}

fn words(name: &str) -> Vec<String> {
    input(name)
        .map(|value| value.split_whitespace().map(String::from).collect())
        .unwrap_or_default()
}

/// Reads the `command` input, where anything unknown means `auto`
fn parse_command(name: &str) -> Command {
    match name.to_ascii_lowercase().as_str() {
        "release" => Command::Release,
        "publish" => Command::Publish,
        "distribute" => Command::Distribute,
        "check" => Command::Check,
        _ => Command::Auto,
    }
}

/// Determine the workspace root directory
fn determine_workspace(working_directory: Option<String>) -> Result<PathBuf> {
    working_directory
        .or_else(|| std::env::var("GITHUB_WORKSPACE").ok())
        .map(PathBuf::from)
        .ok_or(ActionError::NoWorkingDirectory)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_command_parsing() {
        assert_eq!(parse_command("auto"), Command::Auto);
        assert_eq!(parse_command("release"), Command::Release);
        assert_eq!(parse_command("publish"), Command::Publish);
        assert_eq!(parse_command("check"), Command::Check);
        assert_eq!(parse_command("unknown"), Command::Auto);
    }

    #[test]
    fn test_determine_workspace_with_config_override() {
        let result = determine_workspace(Some("/test/path".to_string())).unwrap();
        assert_eq!(result, PathBuf::from("/test/path"));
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
}
