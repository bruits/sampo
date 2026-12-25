use crate::cli::{CiCommands, CiPublishArgs, CiPullRequestArgs};
use sampo_core::ci::{self, AssetSpec, Command, Options, PackageFilter};
use sampo_core::errors::Result;
use sampo_core::find_sampo_root;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub fn run(command: &CiCommands) -> Result<()> {
    let root = find_sampo_root(&std::env::current_dir()?)?;
    let (options, output) = options(command);
    let output = output_file(output, std::env::var_os("GITHUB_OUTPUT"));
    ci::run(&root, &options).finish(output.as_deref())
}

fn options(command: &CiCommands) -> (Options, Option<&Path>) {
    let (command, run, pull_request, publish) = match command {
        CiCommands::Auto(args) => (
            Command::Auto,
            &args.run,
            Some(&args.pull_request),
            Some(&args.publish),
        ),
        CiCommands::Release(args) => (Command::Release, args, None, None),
        CiCommands::Publish(args) => (Command::Publish, &args.run, None, Some(&args.publish)),
        CiCommands::Distribute(args) => {
            let options = Options {
                command: Command::Distribute,
                dry_run: args.dry_run,
                ..Options::default()
            };
            return (options, None);
        }
        CiCommands::Check(args) => {
            let options = Options {
                command: Command::Check,
                dry_run: args.dry_run,
                pull_request: args.pr,
                require_changeset: args.require,
                ..Options::default()
            };
            return (options, None);
        }
    };

    let mut options = Options {
        command,
        dry_run: run.dry_run,
        ..Options::default()
    };
    if let Some(args) = pull_request {
        let CiPullRequestArgs {
            base_branch,
            pr_branch,
            pr_title,
            stabilize_pr_branch,
            stabilize_pr_title,
            commit_via_api,
        } = args.clone();
        options = Options {
            base_branch,
            pr_branch,
            pr_title,
            stabilize_pr_branch,
            stabilize_pr_title,
            commit_via_api,
            ..options
        };
    }
    if let Some(args) = publish {
        options = with_publish_args(options, args);
    }
    (options, run.output.as_deref())
}

fn with_publish_args(options: Options, args: &CiPublishArgs) -> Options {
    let packages = |list: &Option<String>| {
        list.as_deref()
            .map_or(PackageFilter::None, PackageFilter::parse)
    };
    Options {
        create_release: packages(&args.create_release),
        release_assets: args
            .release_assets
            .iter()
            .flat_map(|list| AssetSpec::parse_list(list))
            .collect(),
        open_discussion: packages(&args.open_discussion),
        discussion_category: args.discussion_category.clone(),
        publish_args: args.forwarded.to_extra_args(),
        ..options
    }
}

fn output_file(output: Option<&Path>, github_output: Option<OsString>) -> Option<PathBuf> {
    output.map(Path::to_path_buf).or_else(|| {
        github_output
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, Commands};

    fn parse(args: &[&str]) -> CiCommands {
        let cli = Cli::from_argv(["sampo", "ci"].iter().chain(args)).unwrap();
        match cli.command {
            Commands::Ci(args) => args.command,
            _ => panic!("wrong variant"),
        }
    }

    fn parsed_options(args: &[&str]) -> Options {
        options(&parse(args)).0
    }

    #[test]
    fn commands_do_nothing_optional_by_default() {
        for (name, command) in [
            ("auto", Command::Auto),
            ("release", Command::Release),
            ("publish", Command::Publish),
            ("distribute", Command::Distribute),
            ("check", Command::Check),
        ] {
            let options = parsed_options(&[name]);
            assert_eq!(options.command, command);
            assert!(!options.dry_run && !options.commit_via_api);
            assert_eq!(options.create_release, PackageFilter::None);
            assert_eq!(options.open_discussion, PackageFilter::None);
            assert_eq!(options.pr_branch, None);
            assert!(options.pull_request.is_none() && !options.require_changeset);
            assert!(options.release_assets.is_empty());
            assert!(parsed_options(&[name, "--dry-run"]).dry_run);
        }
    }

    #[test]
    fn create_release_takes_every_package_or_a_list() {
        for command in ["auto", "publish"] {
            let filter = |args: &[&str]| parsed_options(&[&[command], args].concat());
            assert_eq!(
                filter(&["--create-release", "--dry-run"]).create_release,
                PackageFilter::All
            );
            assert_eq!(
                filter(&["--create-release", "core,cli"]).create_release,
                PackageFilter::Packages(vec!["core".into(), "cli".into()])
            );
        }
    }

    #[test]
    fn auto_takes_every_option() {
        let options = parsed_options(&[
            "auto",
            "--base-branch",
            "trunk",
            "--pr-branch",
            "next",
            "--pr-title",
            "Next",
            "--stabilize-pr-branch",
            "stable",
            "--stabilize-pr-title",
            "Stable",
            "--commit-via-api",
            "--create-release",
            "--open-discussion",
            "cli",
            "--discussion-category",
            "news",
            "--release-assets",
            "dist/*.zip => app.zip",
            "notes.txt",
            "--cargo-args=--allow-dirty",
            "--npm-args=--access restricted",
            "--",
            "--verbose",
        ]);
        assert_eq!(options.base_branch.as_deref(), Some("trunk"));
        assert_eq!(options.pr_branch.as_deref(), Some("next"));
        assert_eq!(options.pr_title.as_deref(), Some("Next"));
        assert_eq!(options.stabilize_pr_branch.as_deref(), Some("stable"));
        assert_eq!(options.stabilize_pr_title.as_deref(), Some("Stable"));
        assert!(options.commit_via_api);
        assert_eq!(
            options.open_discussion,
            PackageFilter::Packages(vec!["cli".into()])
        );
        assert_eq!(options.discussion_category.as_deref(), Some("news"));
        assert_eq!(
            options.release_assets,
            AssetSpec::parse_list("dist/*.zip => app.zip,notes.txt")
        );
        assert_eq!(options.publish_args.cargo, ["--allow-dirty"]);
        assert_eq!(options.publish_args.npm, ["--access", "restricted"]);
        assert_eq!(options.publish_args.universal, ["--verbose"]);
    }

    #[test]
    fn check_takes_a_pull_or_merge_request() {
        for flag in ["--pr", "--mr"] {
            let options = parsed_options(&["check", flag, "12", "--require"]);
            assert_eq!(options.pull_request, Some(12));
            assert!(options.require_changeset);
        }
    }

    #[test]
    fn a_flag_that_would_do_nothing_is_refused() {
        for args in [
            &["publish", "--release-assets", "a.zip"][..],
            &["publish", "--open-discussion"],
            &["publish", "--create-release", "--discussion-category", "x"],
            &["publish", "--pr-branch", "next"],
            &["release", "--create-release"],
            &["distribute", "--output", "out.env"],
            &["check", "--output", "out.env"],
            &["check", "--pr", "main"],
            &["auto", "--pr-branch", ""],
            &[],
        ] {
            let args = ["sampo", "ci"].iter().chain(args);
            assert!(Cli::from_argv(args.clone()).is_err(), "{args:?}");
        }
    }

    #[test]
    fn forwarded_values_end_at_the_options_of_sampo_ci() {
        let CiCommands::Publish(args) = parse(&[
            "publish",
            "--cargo-args",
            "--allow-dirty",
            "--create-release",
            "--npm-args",
            "--tag",
            "next",
            "--dry-run",
        ]) else {
            panic!("wrong variant");
        };
        assert!(args.run.dry_run);
        assert_eq!(args.publish.create_release.as_deref(), Some("true"));
        assert_eq!(
            args.publish.forwarded.cargo_args.unwrap(),
            ["--allow-dirty"]
        );
        assert_eq!(args.publish.forwarded.npm_args.unwrap(), ["--tag", "next"]);

        let CiCommands::Auto(args) = parse(&[
            "auto",
            "--cargo-args=--dry-run",
            "--pr-title",
            "Release",
            "--",
            "--dry-run",
        ]) else {
            panic!("wrong variant");
        };
        assert!(!args.run.dry_run);
        assert_eq!(args.pull_request.pr_title.as_deref(), Some("Release"));
        assert_eq!(args.publish.forwarded.cargo_args.unwrap(), ["--dry-run"]);
        assert_eq!(args.publish.forwarded.publish_args, ["--dry-run"]);

        let error =
            Cli::from_argv(["sampo", "ci", "auto", "--cargo-args", "--dry-run"]).unwrap_err();
        assert!(
            error.to_string().contains("as in `--cargo-args=--dry-run`"),
            "{error}"
        );
    }

    #[test]
    fn outputs_go_to_the_flag_then_to_the_file_of_the_runner() {
        let output = |args: &[&str], github_output: Option<&str>| {
            let command = parse(args);
            output_file(options(&command).1, github_output.map(OsString::from))
        };
        let explicit = ["release", "--output", "out.env"];
        assert_eq!(output(&explicit, Some("gh")), Some("out.env".into()));
        assert_eq!(output(&["release"], Some("gh")), Some("gh".into()));
        assert_eq!(output(&["release"], Some("")), None);
        assert_eq!(output(&["release"], None), None);
    }
}
