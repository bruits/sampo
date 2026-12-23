use clap::builder::NonEmptyStringValueParser;
use clap::error::ErrorKind;
use clap::{Arg, Args, Command, CommandFactory, Parser, Subcommand};
use sampo_core::{Bump, PublishExtraArgs};
use std::ffi::{OsStr, OsString};
use std::iter;
use std::path::PathBuf;

/// Sampo CLI – automate changelogs, versioning, and publishing
#[derive(Debug, Parser)]
#[command(name = "sampo", version, about, long_about = None)]
pub struct Cli {
    /// Command to run
    #[command(subcommand)]
    pub command: Commands,
}

impl Cli {
    /// Use instead of `parse` and `try_parse_from`, where `--cargo-args` also takes Sampo's own
    /// options, `--dry-run` included.
    pub fn from_argv<T: Into<OsString>>(
        argv: impl IntoIterator<Item = T>,
    ) -> Result<Self, clap::Error> {
        Self::try_parse_from(attach_forwarded_args(argv.into_iter().map(Into::into))?)
    }
}

/// Clap lets an option that accepts hyphens take the command's own options, unless its value is
/// attached.
fn attach_forwarded_args(
    argv: impl Iterator<Item = OsString>,
) -> Result<Vec<OsString>, clap::Error> {
    let mut root = Cli::command();
    root.build();
    let mut command = &root;
    let mut argv = argv.peekable();
    let mut attached = Vec::new();

    while let Some(token) = argv.next() {
        if token == "--" {
            attached.push(token);
            attached.extend(argv);
            break;
        }
        let forwards = own_option(command, &token).is_some_and(Arg::is_allow_hyphen_values_set)
            && !token.as_encoded_bytes().contains(&b'=');
        if !forwards {
            command = command.find_subcommand(&token).unwrap_or(command);
            attached.push(token);
            continue;
        }

        let values: Vec<OsString> = iter::from_fn(|| {
            argv.next_if(|next| next != "--" && own_option(command, next).is_none())
        })
        .collect();
        match argv.peek() {
            Some(next) if values.is_empty() => {
                return Err(missing_value(command, &token, next));
            }
            // Clap reports the missing value.
            None if values.is_empty() => attached.push(token),
            _ => attached.extend(values.into_iter().map(|value| {
                let mut option = token.clone();
                option.push("=");
                option.push(value);
                option
            })),
        }
    }

    Ok(attached)
}

fn own_option<'a>(command: &'a Command, token: &OsStr) -> Option<&'a Arg> {
    let token = token.to_str()?;
    let name = token.split_once('=').map_or(token, |(name, _)| name);
    command.get_arguments().find(|arg| {
        arg.get_long()
            .is_some_and(|long| name.strip_prefix("--") == Some(long))
            || arg
                .get_short()
                .is_some_and(|short| token == format!("-{short}"))
    })
}

fn missing_value(command: &Command, option: &OsStr, next: &OsStr) -> clap::Error {
    let (option, next) = (option.display(), next.display());
    command.clone().error(
        ErrorKind::InvalidValue,
        format!(
            "`{option}` needs a value before `{next}`. To forward an option that Sampo also has, \
             attach it with `=`, as in `{option}=--dry-run`"
        ),
    )
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Initialize Sampo in the current repository
    Init,

    /// Create a new changeset
    Add(AddArgs),

    /// Publish packages to registries (creates tags on success)
    Publish(PublishArgs),

    /// Consume changesets, bump versions, and update changelogs to prepare for release.
    Release(ReleaseArgs),

    /// Send the binaries of released packages to the channels the configuration names
    Distribute(DistributeArgs),

    /// Run a release pipeline on any CI: release PR, publish, tags, and releases
    Ci(Box<CiArgs>),

    /// Manage pre-release versions for workspace packages
    Pre(PreArgs),

    /// Update Sampo CLI to the latest version
    #[cfg(feature = "self-update")]
    Update(UpdateArgs),
}

#[derive(Debug, Args)]
pub struct AddArgs {
    /// Optional package names to scope the changeset
    #[arg(short, long, num_args = 1.., value_name = "PACKAGE")]
    pub package: Vec<String>,

    /// Bump level to apply to all selected packages (patch, minor, major)
    #[arg(short, long, value_name = "LEVEL")]
    pub bump: Option<Bump>,

    /// Tag to categorize the changeset (must match a configured changesets.tags value)
    #[arg(short, long, value_name = "TAG")]
    pub tag: Option<String>,

    /// Optional summary message for the changeset
    #[arg(short, long)]
    pub message: Option<String>,
}

#[derive(Debug, Args, Default)]
#[command(after_long_help = "\
Examples:\n  sampo publish --dry-run -- --access restricted\n  sampo publish --cargo-args=--allow-dirty -- --tag beta\n\nBehavior:\n  - Skips packages whose current version already exists on their registry, or is tagged when Sampo cannot query that registry.\n  - Creates git tags after publishing (<name>-v<version>, or v<version> with git.short_tags).\n  - Also tags packages that are not publishable, unless git.tag_unpublished leaves them out.\n\nAll arguments after `--` are forwarded to ALL underlying publish commands (separator required).\nUse --cargo-args, --npm-args, --hex-args, --pypi-args, --packagist-args, --maven-args, or --rubygems-args to forward\narguments to a specific ecosystem only, up to the next option of Sampo or `--`. To forward an option that Sampo\nalso has, attach it with `=`, and quote several arguments: --cargo-args=\"--dry-run --locked\" simulates the Cargo\npackages and publishes the others.")]
pub struct PublishArgs {
    /// Dry-run: simulate publish without pushing artifacts
    #[arg(long)]
    pub dry_run: bool,

    #[command(flatten)]
    pub forwarded: ForwardedArgs,
}

#[derive(Debug, Args, Default)]
pub struct ForwardedArgs {
    /// Extra arguments forwarded only to Cargo (e.g. --cargo-args=--allow-dirty)
    #[arg(long, num_args = 1.., value_delimiter = ' ', allow_hyphen_values = true)]
    pub cargo_args: Option<Vec<String>>,

    /// Extra arguments forwarded only to npm/pnpm/yarn/bun (e.g. --npm-args="--access restricted")
    #[arg(long, num_args = 1.., value_delimiter = ' ', allow_hyphen_values = true)]
    pub npm_args: Option<Vec<String>>,

    /// Extra arguments forwarded only to Hex/Mix
    #[arg(long, num_args = 1.., value_delimiter = ' ', allow_hyphen_values = true)]
    pub hex_args: Option<Vec<String>>,

    /// Extra arguments forwarded only to PyPI
    #[arg(long, num_args = 1.., value_delimiter = ' ', allow_hyphen_values = true)]
    pub pypi_args: Option<Vec<String>>,

    /// Extra arguments forwarded only to Packagist/Composer
    #[arg(long, num_args = 1.., value_delimiter = ' ', allow_hyphen_values = true)]
    pub packagist_args: Option<Vec<String>>,

    /// Extra arguments forwarded only to Maven (e.g. --maven-args=-DskipTests)
    #[arg(long, num_args = 1.., value_delimiter = ' ', allow_hyphen_values = true)]
    pub maven_args: Option<Vec<String>>,

    /// Extra arguments forwarded only to `gem push` (e.g. --rubygems-args="--otp 123456")
    #[arg(long, num_args = 1.., value_delimiter = ' ', allow_hyphen_values = true)]
    pub rubygems_args: Option<Vec<String>>,

    /// Extra flags passed through to ALL underlying publish commands (must follow `--`)
    #[arg(last = true, value_name = "PUBLISH_ARG")]
    pub publish_args: Vec<String>,
}

impl ForwardedArgs {
    pub fn to_extra_args(&self) -> PublishExtraArgs {
        PublishExtraArgs {
            universal: self.publish_args.clone(),
            cargo: self.cargo_args.clone().unwrap_or_default(),
            npm: self.npm_args.clone().unwrap_or_default(),
            hex: self.hex_args.clone().unwrap_or_default(),
            pypi: self.pypi_args.clone().unwrap_or_default(),
            packagist: self.packagist_args.clone().unwrap_or_default(),
            maven: self.maven_args.clone().unwrap_or_default(),
            rubygems: self.rubygems_args.clone().unwrap_or_default(),
        }
    }
}

#[derive(Debug, Args, Default)]
pub struct ReleaseArgs {
    /// Dry-run: compute and show changes without modifying files
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Args, Default)]
#[command(after_long_help = "\
Examples:\n  sampo distribute --dry-run\n  sampo distribute --tag my-app-v1.2.0\n\nBehavior:\n  - Reads the published release of each version tag at HEAD, on GitHub, GitLab, Forgejo, or Gitea: asset names, URLs, and checksums. Downloads an asset to compute its checksum when the forge gives none.\n  - Sends each release to the [distribute] channels of its package, and leaves alone a channel that already holds it. A bucket receives every asset again.\n  - Tries every channel, then fails if one did not go through. Run it again to retry.\n\nHOMEBREW_TAP_TOKEN authenticates the push to a tap over HTTPS, AUR_SSH_PRIVATE_KEY the push to the AUR, the AWS CLI's own credentials the upload to a bucket, and GITHUB_TOKEN, GITLAB_TOKEN, FORGEJO_TOKEN, or GITEA_TOKEN the release lookup.")]
pub struct DistributeArgs {
    /// Dry-run: show what each channel would receive without pushing anything
    #[arg(long)]
    pub dry_run: bool,

    /// Distribute the release of this tag instead of the tags at HEAD (repeatable)
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
}

#[derive(Debug, Args)]
#[command(after_long_help = "\
Examples:\n  sampo ci auto --create-release\n  sampo ci check --require\n\nOn a CI other than GitHub Actions, Forgejo Actions, Gitea Actions, and GitLab CI, Sampo takes the forge from [forge] in .sampo/config.toml, or from the origin remote.\n\nGITHUB_TOKEN, GITLAB_TOKEN, FORGEJO_TOKEN, or GITEA_TOKEN authenticates to the forge. Sampo reads the branch from SAMPO_RELEASE_BRANCH, GITHUB_REF_NAME, CI_COMMIT_BRANCH, then git.\n\nThe exit code is 0 when there is nothing to do. `sampo ci check` fails when a changeset is malformed, or with --require when there is none.")]
pub struct CiArgs {
    #[command(subcommand)]
    pub command: CiCommands,
}

#[derive(Debug, Subcommand)]
pub enum CiCommands {
    /// Open or update the release PR while changesets are pending, publish otherwise
    Auto(CiAutoArgs),

    /// Consume changesets, bump versions, and update changelogs, without a commit
    Release(CiRunArgs),

    /// Publish packages, push their tags, and create releases with --create-release
    Publish(CiPublishCommandArgs),

    /// Send the binaries of the releases at HEAD to the channels the configuration names
    Distribute(CiDistributeArgs),

    /// Check that a pull request or merge request adds a changeset, and comment on it
    Check(CiCheckArgs),
}

#[derive(Debug, Args)]
pub struct CiDistributeArgs {
    /// Dry-run: show what each channel would receive without pushing anything
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Args)]
pub struct CiCheckArgs {
    /// Dry-run: show what the changesets would release without commenting
    #[arg(long)]
    pub dry_run: bool,

    /// Number of the pull request or merge request to read with the forge's token [default: the one of the pipeline]
    #[arg(long, value_name = "NUMBER", visible_alias = "mr")]
    pub pr: Option<u64>,

    /// Fail when no changeset is added, except for a release PR
    #[arg(long)]
    pub require: bool,
}

#[derive(Debug, Args)]
pub struct CiRunArgs {
    /// Dry-run: show what would happen without changing, pushing, or publishing anything
    #[arg(long)]
    pub dry_run: bool,

    /// Append `released` and `published` to this file, as key=value lines [default: $GITHUB_OUTPUT, if set]
    #[arg(long, value_name = "FILE")]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct CiAutoArgs {
    #[command(flatten)]
    pub run: CiRunArgs,

    #[command(flatten)]
    pub pull_request: CiPullRequestArgs,

    #[command(flatten)]
    pub publish: CiPublishArgs,
}

#[derive(Debug, Args)]
pub struct CiPublishCommandArgs {
    #[command(flatten)]
    pub run: CiRunArgs,

    #[command(flatten)]
    pub publish: CiPublishArgs,
}

#[derive(Debug, Clone, Args)]
pub struct CiPullRequestArgs {
    /// Branch the release PR merges into [default: the current branch]
    #[arg(long, value_name = "BRANCH", value_parser = NonEmptyStringValueParser::new())]
    pub base_branch: Option<String>,

    /// Branch of the release PR [default: release/<current branch>, or pre-release/<current branch>]
    #[arg(long, value_name = "BRANCH", value_parser = NonEmptyStringValueParser::new())]
    pub pr_branch: Option<String>,

    /// Title of the release PR [default: Release (<current branch>), or Pre-release (<current branch>)]
    #[arg(long, value_name = "TITLE", value_parser = NonEmptyStringValueParser::new())]
    pub pr_title: Option<String>,

    /// Branch of the PR that makes pre-releases stable [default: stabilize/<current branch>]
    #[arg(long, value_name = "BRANCH", value_parser = NonEmptyStringValueParser::new())]
    pub stabilize_pr_branch: Option<String>,

    /// Title of the PR that makes pre-releases stable [default: Release stable (<current branch>)]
    #[arg(long, value_name = "TITLE", value_parser = NonEmptyStringValueParser::new())]
    pub stabilize_pr_title: Option<String>,

    /// Commit to PRs through GitHub's API, which signs the commits (GitHub only)
    #[arg(long)]
    pub commit_via_api: bool,
}

#[derive(Debug, Args)]
pub struct CiPublishArgs {
    /// Create a release on the forge for each new tag, or only for these packages (comma-separated)
    #[arg(long, value_name = "PACKAGES", num_args = 0..=1, default_missing_value = "true")]
    pub create_release: Option<String>,

    /// Files to attach to the releases, as paths or globs (`dist/*.zip => app.zip` renames a file)
    #[arg(long, value_name = "PATHS", num_args = 1.., requires = "create_release")]
    pub release_assets: Vec<String>,

    /// Open a discussion for each new release, or only for these packages (GitHub only)
    #[arg(long, value_name = "PACKAGES", num_args = 0..=1, default_missing_value = "true", requires = "create_release")]
    pub open_discussion: Option<String>,

    /// Slug of the category of the discussions [default: announcements]
    #[arg(long, value_name = "SLUG", requires = "open_discussion", value_parser = NonEmptyStringValueParser::new())]
    pub discussion_category: Option<String>,

    #[command(flatten)]
    pub forwarded: ForwardedArgs,
}

#[derive(Debug, Args, Default)]
pub struct PreArgs {
    #[command(subcommand)]
    pub command: Option<PreCommands>,
}

#[derive(Debug, Subcommand)]
pub enum PreCommands {
    /// Enter pre-release mode for selected packages
    Enter(PreEnterArgs),

    /// Exit pre-release mode for selected packages
    Exit(PreExitArgs),
}

#[derive(Debug, Args)]
pub struct PreEnterArgs {
    /// Pre-release label to apply (alpha, beta, rc, etc.)
    pub label: Option<String>,

    /// Packages to update (prompted interactively if omitted)
    #[arg(short, long, num_args = 1.., value_name = "PACKAGE")]
    pub package: Vec<String>,
}

#[derive(Debug, Args, Default)]
pub struct PreExitArgs {
    /// Packages to update (prompted interactively if omitted)
    #[arg(short, long, num_args = 1.., value_name = "PACKAGE")]
    pub package: Vec<String>,
}

#[cfg(feature = "self-update")]
#[derive(Debug, Args, Default)]
pub struct UpdateArgs {
    /// Skip confirmation prompt
    #[arg(long)]
    pub yes: bool,

    /// Include pre-release versions (alpha, beta, rc, etc.)
    #[arg(long)]
    pub pre: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn publish_args(args: &[&str]) -> PublishArgs {
        let cli = Cli::from_argv(["sampo", "publish"].iter().chain(args)).unwrap();
        match cli.command {
            Commands::Publish(args) => args,
            _ => panic!("wrong variant"),
        }
    }

    fn ci_command(args: &[&str]) -> CiCommands {
        let cli = Cli::from_argv(["sampo", "ci"].iter().chain(args)).unwrap();
        match cli.command {
            Commands::Ci(args) => args.command,
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn parses_init() {
        let cli = Cli::try_parse_from(["sampo", "init"]).unwrap();
        match cli.command {
            Commands::Init => {}
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn parses_add_with_packages_and_message() {
        let cli = Cli::try_parse_from([
            "sampo",
            "add",
            "-p",
            "pkg-a",
            "--package",
            "pkg-b",
            "-m",
            "feat: message",
        ])
        .unwrap();
        match cli.command {
            Commands::Add(args) => {
                assert_eq!(args.package, vec!["pkg-a", "pkg-b"]);
                assert_eq!(args.message.as_deref(), Some("feat: message"));
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn parses_add_with_bump_short_flag() {
        let cli =
            Cli::try_parse_from(["sampo", "add", "-p", "pkg", "-b", "patch", "-m", "fix"]).unwrap();
        match cli.command {
            Commands::Add(args) => {
                assert_eq!(args.package, vec!["pkg"]);
                assert_eq!(args.bump, Some(sampo_core::Bump::Patch));
                assert_eq!(args.message.as_deref(), Some("fix"));
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn parses_add_with_bump_long_flag() {
        let cli = Cli::try_parse_from(["sampo", "add", "--bump", "minor"]).unwrap();
        match cli.command {
            Commands::Add(args) => {
                assert_eq!(args.bump, Some(sampo_core::Bump::Minor));
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn parses_add_without_bump() {
        let cli = Cli::try_parse_from(["sampo", "add"]).unwrap();
        match cli.command {
            Commands::Add(args) => {
                assert!(args.bump.is_none());
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn rejects_add_with_invalid_bump() {
        let res = Cli::try_parse_from(["sampo", "add", "--bump", "huge"]);
        assert!(
            res.is_err(),
            "invalid bump value should be rejected by clap"
        );
    }

    #[test]
    fn parses_add_with_tag_short_flag() {
        let cli = Cli::try_parse_from(["sampo", "add", "-t", "Added"]).unwrap();
        match cli.command {
            Commands::Add(args) => {
                assert_eq!(args.tag.as_deref(), Some("Added"));
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn parses_add_with_tag_long_flag() {
        let cli = Cli::try_parse_from(["sampo", "add", "--tag", "Fixed"]).unwrap();
        match cli.command {
            Commands::Add(args) => {
                assert_eq!(args.tag.as_deref(), Some("Fixed"));
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn parses_add_without_tag() {
        let cli = Cli::try_parse_from(["sampo", "add"]).unwrap();
        match cli.command {
            Commands::Add(args) => {
                assert!(args.tag.is_none());
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn parses_distribute_with_tags() {
        let cli = Cli::try_parse_from([
            "sampo",
            "distribute",
            "--dry-run",
            "--tag",
            "a-v1.0.0",
            "--tag",
            "b-v2.0.0",
        ])
        .unwrap();
        match cli.command {
            Commands::Distribute(args) => {
                assert!(args.dry_run);
                assert_eq!(args.tags, ["a-v1.0.0", "b-v2.0.0"]);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn parses_publish_dry_run() {
        let cli = Cli::try_parse_from(["sampo", "publish", "--dry-run"]).unwrap();
        match cli.command {
            Commands::Publish(args) => assert!(args.dry_run),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn parses_publish_passthrough_flags() {
        let cli = Cli::try_parse_from([
            "sampo",
            "publish",
            "--dry-run",
            "--",
            "--allow-dirty",
            "--no-verify",
        ])
        .unwrap();
        match cli.command {
            Commands::Publish(args) => {
                assert!(args.dry_run);
                assert_eq!(
                    args.forwarded.publish_args,
                    vec!["--allow-dirty", "--no-verify"]
                );
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn publish_rejects_passthrough_without_separator() {
        let res = Cli::try_parse_from(["sampo", "publish", "--dry-run", "--allow-dirty"]);
        assert!(res.is_err(), "should require `--` before cargo flags");
    }

    #[test]
    fn parses_release_dry_run() {
        let cli = Cli::try_parse_from(["sampo", "release", "--dry-run"]).unwrap();
        match cli.command {
            Commands::Release(args) => assert!(args.dry_run),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn parses_pre_enter_with_label_and_packages() {
        let cli = Cli::try_parse_from(["sampo", "pre", "enter", "alpha", "-p", "foo"]).unwrap();
        match cli.command {
            Commands::Pre(pre) => match pre.command {
                Some(PreCommands::Enter(args)) => {
                    assert_eq!(args.label.as_deref(), Some("alpha"));
                    assert_eq!(args.package, vec!["foo"]);
                }
                _ => panic!("wrong variant"),
            },
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn parses_pre_exit_with_packages() {
        let cli = Cli::try_parse_from(["sampo", "pre", "exit", "--package", "foo"]).unwrap();
        match cli.command {
            Commands::Pre(pre) => match pre.command {
                Some(PreCommands::Exit(args)) => {
                    assert_eq!(args.package, vec!["foo"]);
                }
                _ => panic!("wrong variant"),
            },
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn parses_pre_without_subcommand() {
        let cli = Cli::try_parse_from(["sampo", "pre"]).unwrap();
        match cli.command {
            Commands::Pre(args) => assert!(args.command.is_none()),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn parses_publish_cargo_args_with_hyphen_values() {
        let args = publish_args(&["--cargo-args", "--allow-dirty", "--jobs", "2"]);
        assert_eq!(
            args.forwarded.cargo_args.unwrap(),
            ["--allow-dirty", "--jobs", "2"]
        );
    }

    #[test]
    fn forwarded_values_end_at_the_next_option_of_sampo() {
        let args = publish_args(&[
            "--cargo-args",
            "--allow-dirty",
            "--npm-args",
            "--access restricted",
            "--tag",
            "next",
            "--pypi-args=--skip-existing",
            "--dry-run",
        ]);
        assert!(args.dry_run);
        assert_eq!(args.forwarded.cargo_args.unwrap(), ["--allow-dirty"]);
        assert_eq!(
            args.forwarded.npm_args.unwrap(),
            ["--access", "restricted", "--tag", "next"]
        );
        assert_eq!(args.forwarded.pypi_args.unwrap(), ["--skip-existing"]);

        for help in ["-h", "--help"] {
            let error =
                Cli::from_argv(["sampo", "publish", "--cargo-args", "--locked", help]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::DisplayHelp);
        }
    }

    #[test]
    fn forwarded_values_end_at_the_separator() {
        let args = publish_args(&["--cargo-args", "--allow-dirty", "--", "--tag", "--dry-run"]);
        assert!(!args.dry_run);
        assert_eq!(args.forwarded.cargo_args.unwrap(), ["--allow-dirty"]);
        assert_eq!(args.forwarded.publish_args, ["--tag", "--dry-run"]);
    }

    #[test]
    fn an_attached_value_is_forwarded_even_when_sampo_has_the_option() {
        let args = publish_args(&["--cargo-args=--dry-run", "--npm-args=--tag next"]);
        assert!(!args.dry_run);
        assert_eq!(args.forwarded.cargo_args.unwrap(), ["--dry-run"]);
        assert_eq!(args.forwarded.npm_args.unwrap(), ["--tag", "next"]);
    }

    #[test]
    fn an_ecosystem_option_without_a_value_is_refused() {
        let error = Cli::from_argv(["sampo", "publish", "--cargo-args", "--dry-run"]).unwrap_err();
        assert!(
            error.to_string().contains("as in `--cargo-args=--dry-run`"),
            "{error}"
        );

        assert!(Cli::from_argv(["sampo", "publish", "--cargo-args"]).is_err());
        assert!(Cli::from_argv(["sampo", "publish", "--cargo-args", "--", "--tag"]).is_err());
    }

    #[test]
    fn forwarded_values_end_at_the_options_of_sampo_ci() {
        let CiCommands::Publish(args) = ci_command(&[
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

        let CiCommands::Auto(args) = ci_command(&[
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
    fn parses_publish_ecosystem_args_with_universal() {
        let cli = Cli::try_parse_from([
            "sampo",
            "publish",
            "--cargo-args=--allow-dirty",
            "--npm-args=--access",
            "--",
            "--tag",
            "beta",
        ])
        .unwrap();
        match cli.command {
            Commands::Publish(args) => {
                assert_eq!(
                    args.forwarded.cargo_args,
                    Some(vec!["--allow-dirty".to_string()])
                );
                assert_eq!(args.forwarded.npm_args, Some(vec!["--access".to_string()]));
                assert_eq!(args.forwarded.publish_args, vec!["--tag", "beta"]);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn parses_publish_all_ecosystem_args() {
        let cli = Cli::try_parse_from([
            "sampo",
            "publish",
            "--cargo-args=--allow-dirty",
            "--npm-args=--access",
            "--hex-args=--replace",
            "--pypi-args=--skip-existing",
            "--packagist-args=--no-interaction",
            "--maven-args=-DskipTests",
            "--rubygems-args=--key=ci",
        ])
        .unwrap();
        match cli.command {
            Commands::Publish(args) => {
                assert_eq!(
                    args.forwarded.cargo_args,
                    Some(vec!["--allow-dirty".to_string()])
                );
                assert_eq!(args.forwarded.npm_args, Some(vec!["--access".to_string()]));
                assert_eq!(args.forwarded.hex_args, Some(vec!["--replace".to_string()]));
                assert_eq!(
                    args.forwarded.pypi_args,
                    Some(vec!["--skip-existing".to_string()])
                );
                assert_eq!(
                    args.forwarded.packagist_args,
                    Some(vec!["--no-interaction".to_string()])
                );
                assert_eq!(
                    args.forwarded.maven_args,
                    Some(vec!["-DskipTests".to_string()])
                );
                assert_eq!(
                    args.forwarded.rubygems_args,
                    Some(vec!["--key=ci".to_string()])
                );
            }
            _ => panic!("wrong variant"),
        }
    }

    #[cfg(feature = "self-update")]
    mod update {
        use super::*;

        #[test]
        fn parses_update() {
            let cli = Cli::try_parse_from(["sampo", "update"]).unwrap();
            match cli.command {
                Commands::Update(args) => assert!(!args.yes),
                _ => panic!("wrong variant"),
            }
        }

        #[test]
        fn parses_update_with_yes() {
            let cli = Cli::try_parse_from(["sampo", "update", "--yes"]).unwrap();
            match cli.command {
                Commands::Update(args) => {
                    assert!(args.yes);
                    assert!(!args.pre);
                }
                _ => panic!("wrong variant"),
            }
        }

        #[test]
        fn parses_update_with_pre() {
            let cli = Cli::try_parse_from(["sampo", "update", "--pre"]).unwrap();
            match cli.command {
                Commands::Update(args) => {
                    assert!(!args.yes);
                    assert!(args.pre);
                }
                _ => panic!("wrong variant"),
            }
        }

        #[test]
        fn parses_update_with_yes_and_pre() {
            let cli = Cli::try_parse_from(["sampo", "update", "--yes", "--pre"]).unwrap();
            match cli.command {
                Commands::Update(args) => {
                    assert!(args.yes);
                    assert!(args.pre);
                }
                _ => panic!("wrong variant"),
            }
        }
    }
}
