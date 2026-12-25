use super::assets::AssetSpec;
use super::tags::parse_tag_with_config;
use crate::{Config, PublishExtraArgs};

/// What [`run`](super::run) does, and how.
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub command: Command,
    /// Show what would happen without changing files, pushing, or publishing.
    pub dry_run: bool,
    /// Who the release PR says it comes from.
    pub signature: Signature,
    /// Never write to the forge the configuration names. Without this, a run does in a CI that
    /// Sampo does not recognise, which does not say what forge its job is on.
    pub job_forge_only: bool,
    /// Take the checkout as it comes, which the GitHub Action has always done and only it should:
    /// - a shallow clone is accepted, though a release computed from one may be wrong. A check
    ///   that reads git still refuses it,
    /// - release and stabilize PRs also commit the files that were untracked before the run.
    pub accept_any_checkout: bool,
    /// The branch release PRs merge into, or the current one.
    pub base_branch: Option<String>,
    /// The branch of the release PR, or `release/<branch>`.
    pub pr_branch: Option<String>,
    /// The title of the release PR, or `Release (<branch>)`.
    pub pr_title: Option<String>,
    /// The branch of the stabilize PR, or `stabilize/<branch>`.
    pub stabilize_pr_branch: Option<String>,
    /// The title of the stabilize PR, or `Release stable (<branch>)`.
    pub stabilize_pr_title: Option<String>,
    /// Commit release and stabilize PRs through GitHub's API, which signs them as the token's
    /// identity. An error on any other forge.
    pub commit_via_api: bool,
    /// The packages whose tags get a release on the forge.
    pub create_release: PackageFilter,
    /// The files attached to those releases.
    pub release_assets: Vec<AssetSpec>,
    /// The packages whose new releases open a GitHub Discussion. Ignored on any other forge.
    pub open_discussion: PackageFilter,
    /// The slug of the category of those discussions, or `announcements`.
    pub discussion_category: Option<String>,
    pub publish_args: PublishExtraArgs,
    /// The number of the PR to check, or the one of the pipeline.
    pub pull_request: Option<u64>,
    /// Fail the check of a PR that adds no changeset.
    pub require_changeset: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Command {
    /// Prepare the release PR while changesets are pending, publish otherwise.
    #[default]
    Auto,
    /// Consume the changesets in the checkout, without a commit.
    Release,
    /// Publish, push the tags, create the forge releases, and distribute them.
    Publish,
    /// Distribute the releases of the tags at HEAD.
    Distribute,
    /// Look for changesets in a PR, and leave a comment on it.
    Check,
}

/// The front end a release PR names as its author, by which
/// [`is_release_request`](crate::check::is_release_request) knows one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Signature {
    #[default]
    Cli,
    GitHubAction,
}

impl Signature {
    /// A Markdown link to the documentation of the front end.
    pub(crate) fn link(self) -> &'static str {
        match self {
            Self::Cli => {
                "[Sampo](https://github.com/bruits/sampo/blob/main/crates/sampo/README.md#any-ci)"
            }
            Self::GitHubAction => {
                "[Sampo GitHub Action](https://github.com/bruits/sampo/blob/main/crates/sampo-github-action/README.md)"
            }
        }
    }
}

/// The packages an option applies to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PackageFilter {
    All,
    #[default]
    None,
    Packages(Vec<String>),
}

impl PackageFilter {
    /// Accepts:
    /// - "true" or "1" -> All
    /// - "false", "0" or empty -> None
    /// - "pkg1,pkg2,pkg3" -> Packages(["pkg1", "pkg2", "pkg3"])
    pub fn parse(input: &str) -> Self {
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

    pub(super) fn is_enabled(&self) -> bool {
        !matches!(self, PackageFilter::None)
    }

    pub(super) fn matches(&self, package_name: &str) -> bool {
        match self {
            PackageFilter::All => true,
            PackageFilter::None => false,
            PackageFilter::Packages(packages) => packages.iter().any(|p| p == package_name),
        }
    }

    pub(super) fn matches_tag(&self, tag: &str, config: Option<&Config>) -> bool {
        match self {
            PackageFilter::All => true,
            _ => parse_tag_with_config(tag, config).is_some_and(|(name, _)| self.matches(&name)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
