use crate::errors::SampoError;
use crate::forge::{
    ForgeKind, check_instance, check_is_not_repository, is_repository_path, origin_url,
};
use crate::tag_template::TagTemplate;
use crate::types::PackageKind;
use std::collections::BTreeSet;
use std::path::Path;

/// Stays narrow by default; cross-ecosystem same-name conflicts are caught at
/// publish time and surface a hint suggesting `{ecosystem}` in the template.
pub const DEFAULT_TAG_FORMAT: &str = "{package_name}-v{version}";

/// Used by packages selected via `git.short_tags` (Packagist requires `vX.Y.Z`).
pub const DEFAULT_SHORT_TAGS_FORMAT: &str = "v{version}";

/// How changelogs render the entries Sampo writes for packages bumped by other packages
/// ("Updated dependencies: ...", fixed group policy, structural coupling).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutomaticEntries {
    /// Each release lists its automatic entries.
    #[default]
    List,
    /// Releases keep only their changeset entries, and consecutive releases with nothing
    /// else share one section noting the version bump.
    Collapse,
}

/// Which packages a release bumps because they depend on a package it releases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BumpDependents {
    /// Every dependent gets at least a patch bump.
    #[default]
    Always,
    /// Only dependents whose requirement no longer covers the new version, or that Sampo
    /// cannot check, get a bump.
    OutOfRange,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageSelection {
    All,
    Never,
    /// Only those matching one of these patterns, matched like `packages.ignore`.
    Matching(Vec<String>),
}

impl PackageSelection {
    fn parse(value: Option<&toml::Value>, key: &str, default: Self) -> Result<Self, SampoError> {
        let error = || {
            SampoError::Config(format!(
                "{key} must be true, false, or an array of package patterns"
            ))
        };
        Ok(match value {
            None => default,
            Some(toml::Value::Boolean(true)) => Self::All,
            Some(toml::Value::Boolean(false)) => Self::Never,
            Some(toml::Value::Array(items)) => Self::Matching(
                items
                    .iter()
                    .map(|item| item.as_str().map(|s| s.to_string()).ok_or_else(error))
                    .collect::<Result<Vec<String>, SampoError>>()?,
            ),
            Some(_) => return Err(error()),
        })
    }
}

/// A table of the file, whose errors name its place there.
struct ConfigTable<'a> {
    table: &'a toml::value::Table,
    context: String,
}

impl ConfigTable<'_> {
    fn expect_keys(&self, keys: &[&str]) -> Result<(), SampoError> {
        match self.table.keys().find(|key| !keys.contains(&key.as_str())) {
            None => Ok(()),
            Some(unknown) => Err(SampoError::Config(format!(
                "{}: unknown key '{unknown}' (expected one of: {})",
                self.context,
                keys.join(", ")
            ))),
        }
    }

    fn string(&self, key: &str) -> Result<Option<String>, SampoError> {
        match self.table.get(key) {
            None => Ok(None),
            Some(value) => match value.as_str().map(str::trim) {
                Some(text) if !text.is_empty() => Ok(Some(text.to_string())),
                _ => Err(SampoError::Config(format!(
                    "{}: {key} must be a non-empty string",
                    self.context
                ))),
            },
        }
    }

    fn required(&self, key: &str) -> Result<String, SampoError> {
        self.string(key)?
            .ok_or_else(|| SampoError::Config(format!("{}: {key} is required", self.context)))
    }

    fn strings(&self, key: &str) -> Result<Vec<String>, SampoError> {
        match self.table.get(key) {
            None => Ok(Vec::new()),
            Some(value) => value
                .as_array()
                .filter(|items| !items.is_empty())
                .and_then(|items| {
                    items
                        .iter()
                        .map(|item| item.as_str().map(str::to_string))
                        .collect::<Option<Vec<String>>>()
                })
                .ok_or_else(|| {
                    SampoError::Config(format!(
                        "{}: {key} must be a non-empty array of strings",
                        self.context
                    ))
                }),
        }
    }
}

trait DistributeChannel: Sized {
    const NAME: &'static str;
    const KEYS: &'static [&'static str];

    fn parse(entry: &ConfigTable) -> Result<Self, SampoError>;

    fn entries(distribute: &toml::value::Table) -> Result<Vec<Self>, SampoError> {
        let name = Self::NAME;
        let entries = match distribute.get(name) {
            None => return Ok(Vec::new()),
            Some(toml::Value::Array(entries)) => entries,
            Some(_) => {
                return Err(SampoError::Config(format!(
                    "distribute.{name} must be an array of tables: write [[distribute.{name}]], not [distribute.{name}]"
                )));
            }
        };
        entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let context = format!("distribute.{name} entry {}", index + 1);
                let table = entry.as_table().ok_or_else(|| {
                    SampoError::Config(format!(
                        "{context} must be a table, as [[distribute.{name}]]"
                    ))
                })?;
                let entry = ConfigTable { table, context };
                entry.expect_keys(Self::KEYS)?;
                Self::parse(&entry)
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomebrewTap {
    /// May be left out in a workspace of one package.
    pub package: Option<String>,
    /// `owner/repo` on the forge of the repository, or any git URL.
    pub tap: String,
    /// Formula name, the package name by default.
    pub name: Option<String>,
    pub description: Option<String>,
    pub homepage: Option<String>,
    pub license: Option<String>,
    /// Executables the archives hold, the package name by default.
    pub binaries: Vec<String>,
}

impl DistributeChannel for HomebrewTap {
    const NAME: &'static str = "homebrew";
    const KEYS: &'static [&'static str] = &[
        "package",
        "tap",
        "name",
        "description",
        "homepage",
        "license",
        "binaries",
    ];

    fn parse(entry: &ConfigTable) -> Result<Self, SampoError> {
        Ok(Self {
            package: entry.string("package")?,
            tap: entry.required("tap")?,
            name: entry.string("name")?,
            description: entry.string("description")?,
            homepage: entry.string("homepage")?,
            license: entry.string("license")?,
            binaries: entry.strings("binaries")?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AurPackage {
    /// May be left out in a workspace of one package.
    pub package: Option<String>,
    /// AUR package name, `<package>-bin` by default.
    pub name: Option<String>,
    /// Git URL of the package repository, the AUR's by default.
    pub repository: Option<String>,
    pub description: Option<String>,
    pub homepage: Option<String>,
    pub license: Option<String>,
    /// Executables the archives hold, the package name by default.
    pub binaries: Vec<String>,
}

impl DistributeChannel for AurPackage {
    const NAME: &'static str = "aur";
    const KEYS: &'static [&'static str] = &[
        "package",
        "name",
        "repository",
        "description",
        "homepage",
        "license",
        "binaries",
    ];

    fn parse(entry: &ConfigTable) -> Result<Self, SampoError> {
        Ok(Self {
            package: entry.string("package")?,
            name: entry.string("name")?,
            repository: entry.string("repository")?,
            description: entry.string("description")?,
            homepage: entry.string("homepage")?,
            license: entry.string("license")?,
            binaries: entry.strings("binaries")?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S3Bucket {
    /// May be left out in a workspace of one package.
    pub package: Option<String>,
    pub bucket: String,
    /// Key prefix the release tags go under, none by default.
    pub prefix: Option<String>,
    /// URL of an S3-compatible store, the AWS CLI's own by default.
    pub endpoint: Option<String>,
}

impl DistributeChannel for S3Bucket {
    const NAME: &'static str = "s3";
    const KEYS: &'static [&'static str] = &["package", "bucket", "prefix", "endpoint"];

    fn parse(entry: &ConfigTable) -> Result<Self, SampoError> {
        Ok(Self {
            package: entry.string("package")?,
            bucket: entry.required("bucket")?,
            prefix: entry.string("prefix")?,
            endpoint: entry.string("endpoint")?,
        })
    }
}

type DistributeChannels = (Vec<HomebrewTap>, Vec<AurPackage>, Vec<S3Bucket>);

fn parse_distribute(value: Option<&toml::Value>) -> Result<DistributeChannels, SampoError> {
    let Some(value) = value else {
        return Ok(DistributeChannels::default());
    };
    let table = value
        .as_table()
        .ok_or_else(|| SampoError::Config("distribute must be a table".into()))?;
    let channels = [HomebrewTap::NAME, AurPackage::NAME, S3Bucket::NAME];
    if let Some(unknown) = table.keys().find(|key| !channels.contains(&key.as_str())) {
        return Err(SampoError::Config(format!(
            "distribute.{unknown} is not a distribution channel (expected one of: {})",
            channels.join(", ")
        )));
    }

    Ok((
        HomebrewTap::entries(table)?,
        AurPackage::entries(table)?,
        S3Bucket::entries(table)?,
    ))
}

/// The `[forge]` section, for what neither the CI nor the `origin` remote says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForgeConfig {
    /// Always set when `url` is.
    pub kind: Option<ForgeKind>,
    /// Web address of the instance, without a trailing slash.
    pub url: Option<String>,
    /// `owner/repo`, or a GitLab path such as `group/subgroup/project`.
    pub repository: Option<String>,
}

impl ForgeConfig {
    fn parse(value: Option<&toml::Value>) -> Result<Self, SampoError> {
        let Some(value) = value else {
            return Ok(Self::default());
        };
        let invalid = |reason: String| SampoError::Config(format!("forge: {reason}"));
        let section = ConfigTable {
            table: value
                .as_table()
                .ok_or_else(|| SampoError::Config("forge must be a table".into()))?,
            context: "forge".into(),
        };
        section.expect_keys(&["kind", "url", "repository"])?;

        let kind = section
            .string("kind")?
            .map(|kind| kind.parse::<ForgeKind>().map_err(invalid))
            .transpose()?;

        let url = section
            .string("url")?
            .map(|url| {
                check_instance(&url, kind).map_err(|reason| invalid(format!("url: {reason}")))
            })
            .transpose()?;
        let (kind, url) = match url {
            Some((kind, url)) => (Some(kind), Some(url)),
            None => (kind, None),
        };

        let repository = section.string("repository")?;
        if let Some(repository) = &repository
            && !is_repository_path(repository)
        {
            return Err(invalid(format!(
                "repository '{repository}' is not a path on the forge, such as owner/repo"
            )));
        }

        Ok(Self {
            kind,
            url,
            repository,
        })
    }
}

/// Configuration for Sampo
#[derive(Debug, Clone)]
pub struct Config {
    #[allow(dead_code)]
    pub version: u64,
    /// `[github] repository`, deprecated: `forge` names every forge.
    pub github_repository: Option<String>,
    /// Empty when `github_repository` is set.
    pub forge: ForgeConfig,
    pub changelog_show_commit_hash: bool,
    pub changelog_show_acknowledgments: bool,
    pub changelog_exclude_acknowledgments: Vec<String>,
    pub changelog_show_release_date: bool,
    pub changelog_automatic_entries: AutomaticEntries,
    pub changelog_release_date_format: String,
    pub changelog_release_date_timezone: Option<String>,
    /// Custom tags for changelog categorization (e.g., "Added", "Fixed", "Changed").
    /// When set, enables Keep a Changelog style sections instead of bump-level sections.
    pub changesets_tags: Vec<String>,
    pub fixed_dependencies: Vec<Vec<String>>,
    pub linked_dependencies: Vec<Vec<String>>,
    /// Parent first, then the packages that carry its version.
    pub mirrored_dependencies: Vec<Vec<String>>,
    pub bump_dependents: BumpDependents,
    pub ignore_unpublished: bool,
    pub ignore: Vec<String>,
    pub git_default_branch: Option<String>,
    pub git_release_branches: Vec<String>,
    /// Package using short tag format for Packagist compatibility.
    pub git_short_tags: Option<String>,
    pub git_tag_format: TagTemplate,
    pub git_short_tags_format: TagTemplate,
    /// Which packages that are not publishable `sampo publish` tags. Publishable packages are
    /// always tagged.
    pub git_tag_unpublished: PackageSelection,
    /// Which npm packages `sampo publish` stages for approval.
    pub npm_stage: PackageSelection,
    pub distribute_homebrew: Vec<HomebrewTap>,
    pub distribute_aur: Vec<AurPackage>,
    pub distribute_s3: Vec<S3Bucket>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            github_repository: None,
            forge: ForgeConfig::default(),
            changelog_show_commit_hash: true,
            changelog_show_acknowledgments: true,
            changelog_exclude_acknowledgments: Vec::new(),
            changelog_show_release_date: true,
            changelog_automatic_entries: AutomaticEntries::default(),
            changelog_release_date_format: "%Y-%m-%d".to_string(),
            changelog_release_date_timezone: None,
            changesets_tags: Vec::new(),
            fixed_dependencies: Vec::new(),
            linked_dependencies: Vec::new(),
            mirrored_dependencies: Vec::new(),
            bump_dependents: BumpDependents::default(),
            ignore_unpublished: false,
            ignore: Vec::new(),
            git_default_branch: None,
            git_release_branches: Vec::new(),
            git_short_tags: None,
            git_tag_format: TagTemplate::from_static(DEFAULT_TAG_FORMAT),
            git_short_tags_format: TagTemplate::from_static(DEFAULT_SHORT_TAGS_FORMAT),
            git_tag_unpublished: PackageSelection::All,
            npm_stage: PackageSelection::Never,
            distribute_homebrew: Vec::new(),
            distribute_aur: Vec::new(),
            distribute_s3: Vec::new(),
        }
    }
}

impl Config {
    pub fn distributes(&self) -> bool {
        !(self.distribute_homebrew.is_empty()
            && self.distribute_aur.is_empty()
            && self.distribute_s3.is_empty())
    }

    /// Load configuration from .sampo/config.toml
    pub fn load(root: &Path) -> Result<Self, SampoError> {
        let base = root.join(".sampo");
        let path = base.join("config.toml");
        if !path.exists() {
            return Ok(Self::default());
        }

        let text = std::fs::read_to_string(&path)
            .map_err(|e| SampoError::Config(format!("failed to read {}: {e}", path.display())))?;
        let value: toml::Value = toml::from_str(&text)
            .map_err(|e| SampoError::Config(format!("invalid config.toml: {e}")))?;

        let version = value
            .get("version")
            .and_then(toml::Value::as_integer)
            .unwrap_or(1);

        let version = u64::try_from(version).unwrap_or(1);

        let github_repository = value
            .get("github")
            .and_then(|v| v.as_table())
            .and_then(|t| t.get("repository"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let forge = ForgeConfig::parse(value.get("forge"))?;
        if github_repository.is_some() && forge != ForgeConfig::default() {
            return Err(SampoError::Config(
                "[github] repository and [forge] are both set: remove the [github] section".into(),
            ));
        }
        if forge.url.is_some() {
            check_is_not_repository(&forge, origin_url(root).as_deref())
                .map_err(|reason| SampoError::Config(format!("forge: url: {reason}")))?;
        }

        let changelog_table = value.get("changelog").and_then(|v| v.as_table());

        let changelog_show_commit_hash = changelog_table
            .and_then(|t| t.get("show_commit_hash"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        let changelog_show_acknowledgments = changelog_table
            .and_then(|t| t.get("show_acknowledgments"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        let changelog_exclude_acknowledgments = changelog_table
            .and_then(|t| t.get("exclude_acknowledgments"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .map(|s| s.to_string())
                    .collect::<Vec<String>>()
            })
            .unwrap_or_default();

        let changelog_show_release_date = changelog_table
            .and_then(|t| t.get("show_release_date"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        let changelog_automatic_entries =
            match changelog_table.and_then(|t| t.get("automatic_entries")) {
                Some(value) => match value.as_str() {
                    Some("list") => AutomaticEntries::List,
                    Some("collapse") => AutomaticEntries::Collapse,
                    _ => {
                        return Err(SampoError::Config(
                            "changelog.automatic_entries must be \"list\" or \"collapse\"".into(),
                        ));
                    }
                },
                None => AutomaticEntries::default(),
            };

        let changelog_release_date_format = changelog_table
            .and_then(|t| t.get("release_date_format"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "%Y-%m-%d".to_string());

        let changelog_release_date_timezone = changelog_table
            .and_then(|t| t.get("release_date_timezone"))
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());

        let changesets_table = value.get("changesets").and_then(|v| v.as_table());

        let changesets_tags = changesets_table
            .and_then(|t| t.get("tags"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<String>>()
            })
            .unwrap_or_default();

        let packages_table = value.get("packages").and_then(|v| v.as_table());

        let fixed_dependencies = parse_groups(packages_table, "fixed")?;

        let bump_dependents = match packages_table.and_then(|t| t.get("bump_dependents")) {
            Some(value) => match value.as_str() {
                Some("always") => BumpDependents::Always,
                Some("out-of-range") => BumpDependents::OutOfRange,
                _ => {
                    return Err(SampoError::Config(
                        "packages.bump_dependents must be \"always\" or \"out-of-range\"".into(),
                    ));
                }
            },
            None => BumpDependents::default(),
        };

        let ignore_unpublished = packages_table
            .and_then(|t| t.get("ignore_unpublished"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let ignore = packages_table
            .and_then(|t| t.get("ignore"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .map(|s| s.to_string())
                    .collect::<Vec<String>>()
            })
            .unwrap_or_default();

        let linked_dependencies = parse_groups(packages_table, "linked")?;
        let mirrored_dependencies = parse_groups(packages_table, "mirrored")?;

        let git_table = value.get("git").and_then(|v| v.as_table());

        let git_default_branch = git_table
            .and_then(|t| t.get("default_branch"))
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());

        let git_release_branches = git_table
            .and_then(|t| t.get("release_branches"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .collect::<Vec<String>>()
            })
            .unwrap_or_default();

        let git_short_tags = git_table
            .and_then(|t| t.get("short_tags"))
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());

        let git_tag_format = match git_table.and_then(|t| t.get("tag_format")) {
            Some(value) => {
                let raw = value
                    .as_str()
                    .ok_or_else(|| SampoError::Config("git.tag_format must be a string".into()))?;
                TagTemplate::parse(raw)?
            }
            None => TagTemplate::from_static(DEFAULT_TAG_FORMAT),
        };

        let git_short_tags_format = match git_table.and_then(|t| t.get("short_tags_format")) {
            Some(value) => {
                let raw = value.as_str().ok_or_else(|| {
                    SampoError::Config("git.short_tags_format must be a string".into())
                })?;
                TagTemplate::parse(raw)?
            }
            None => TagTemplate::from_static(DEFAULT_SHORT_TAGS_FORMAT),
        };

        let git_tag_unpublished = PackageSelection::parse(
            git_table.and_then(|t| t.get("tag_unpublished")),
            "git.tag_unpublished",
            PackageSelection::All,
        )?;

        let npm_stage = PackageSelection::parse(
            packages_table.and_then(|t| t.get("npm_stage")),
            "packages.npm_stage",
            PackageSelection::Never,
        )?;

        let (distribute_homebrew, distribute_aur, distribute_s3) =
            parse_distribute(value.get("distribute"))?;

        Ok(Self {
            version,
            github_repository,
            forge,
            changelog_show_commit_hash,
            changelog_show_acknowledgments,
            changelog_exclude_acknowledgments,
            changelog_show_release_date,
            changelog_automatic_entries,
            changelog_release_date_format,
            changelog_release_date_timezone,
            changesets_tags,
            fixed_dependencies,
            linked_dependencies,
            mirrored_dependencies,
            bump_dependents,
            ignore_unpublished,
            ignore,
            git_default_branch,
            git_release_branches,
            git_short_tags,
            git_tag_format,
            git_short_tags_format,
            git_tag_unpublished,
            npm_stage,
            distribute_homebrew,
            distribute_aur,
            distribute_s3,
        })
    }

    pub fn default_branch(&self) -> &str {
        self.git_default_branch.as_deref().unwrap_or("main")
    }

    pub fn release_branches(&self) -> BTreeSet<String> {
        let mut branches: BTreeSet<String> = BTreeSet::new();
        branches.insert(self.default_branch().to_string());
        for name in &self.git_release_branches {
            if !name.is_empty() {
                branches.insert(name.clone());
            }
        }
        branches
    }

    pub fn is_release_branch(&self, branch: &str) -> bool {
        self.release_branches().contains(branch)
    }

    /// Returns true if the given package should use the short tag format.
    pub fn uses_short_tags(&self, package_name: &str) -> bool {
        self.git_short_tags
            .as_ref()
            .is_some_and(|name| name == package_name)
    }

    /// Returns the template that applies to the given package.
    pub fn tag_template_for(&self, package_name: &str) -> &TagTemplate {
        if self.uses_short_tags(package_name) {
            &self.git_short_tags_format
        } else {
            &self.git_tag_format
        }
    }

    /// Builds a git tag name for the given package and version.
    pub fn build_tag_name(&self, kind: PackageKind, package_name: &str, version: &str) -> String {
        self.tag_template_for(package_name)
            .render(kind, package_name, version)
    }

    /// Parses a tag and returns `(package_name, version)`.
    ///
    /// Tries the short-tag template first (it typically lacks `{package_name}`
    /// and only matches the one configured package), then the regular template.
    pub fn parse_tag(&self, tag: &str) -> Option<(String, String)> {
        if let Some(short_pkg) = self.git_short_tags.as_deref()
            && let Some(captured) = self.git_short_tags_format.match_tag(tag)
            && let Some(version) = captured.version
        {
            let name = captured
                .package_name
                .unwrap_or_else(|| short_pkg.to_string());
            return Some((name, version));
        }

        if let Some(captured) = self.git_tag_format.match_tag(tag)
            && let (Some(name), Some(version)) = (captured.package_name, captured.version)
        {
            return Some((name, version));
        }

        None
    }
}

/// Parses `packages.<key>`, a list of package groups where a package sits in at most one.
fn parse_groups(packages: Option<&toml::Table>, key: &str) -> Result<Vec<Vec<String>>, SampoError> {
    const HINT: &str = "Use [[\"a\", \"b\"]] instead of [\"a\", \"b\"]";

    let Some(outer) = packages.and_then(|t| t.get(key)).and_then(|v| v.as_array()) else {
        return Ok(Vec::new());
    };

    if let Some(non_array) = outer.iter().find(|item| !item.is_array()) {
        let message = if outer.iter().any(|item| item.is_array()) {
            format!(
                "packages.{key} must be an array of arrays, found mixed format with: {non_array}. {HINT}"
            )
        } else {
            format!("packages.{key} must be an array of arrays. {HINT}")
        };
        return Err(SampoError::Config(message));
    }

    Ok(outer
        .iter()
        .filter_map(|inner| inner.as_array())
        .map(|inner| {
            inner
                .iter()
                .filter_map(|v| v.as_str())
                .map(|s| s.to_string())
                .collect()
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn defaults_when_missing() {
        let temp = tempfile::tempdir().unwrap();
        let config = Config::load(temp.path()).unwrap();
        assert_eq!(config.version, 1);
        assert!(config.github_repository.is_none());
        assert_eq!(config.forge, ForgeConfig::default());
        assert!(config.changelog_show_commit_hash);
        assert!(config.changelog_show_acknowledgments);
        assert!(config.changelog_exclude_acknowledgments.is_empty());
        assert!(config.changelog_show_release_date);
        assert_eq!(config.changelog_automatic_entries, AutomaticEntries::List);
        assert_eq!(config.changelog_release_date_format, "%Y-%m-%d");
        assert!(config.changelog_release_date_timezone.is_none());
        assert!(config.changesets_tags.is_empty());
        assert_eq!(config.default_branch(), "main");
        assert!(config.is_release_branch("main"));
        assert_eq!(config.git_release_branches, Vec::<String>::new());
        assert!(config.git_short_tags.is_none());
        assert_eq!(config.git_tag_unpublished, PackageSelection::All);
    }

    #[test]
    fn reads_changelog_options() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[changelog]\nshow_commit_hash = false\nshow_acknowledgments = false\nexclude_acknowledgments = [\"@octocat\", \"Jane Doe\"]\nshow_release_date = false\nautomatic_entries = \"collapse\"\nrelease_date_format = \"%d/%m/%Y\"\nrelease_date_timezone = \"+02:30\"\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert!(!config.changelog_show_commit_hash);
        assert!(!config.changelog_show_acknowledgments);
        assert_eq!(
            config.changelog_exclude_acknowledgments,
            vec!["@octocat", "Jane Doe"]
        );
        assert!(!config.changelog_show_release_date);
        assert_eq!(
            config.changelog_automatic_entries,
            AutomaticEntries::Collapse
        );
        assert_eq!(config.changelog_release_date_format, "%d/%m/%Y");
        assert_eq!(
            config.changelog_release_date_timezone.as_deref(),
            Some("+02:30")
        );
    }

    #[test]
    fn rejects_unknown_automatic_entries_value() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[changelog]\nautomatic_entries = \"hide\"\n",
        )
        .unwrap();

        let err = Config::load(temp.path()).unwrap_err();
        assert!(
            err.to_string()
                .contains("changelog.automatic_entries must be \"list\" or \"collapse\""),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn reads_changesets_tags() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[changesets]\ntags = [\"Added\", \"Changed\", \"Fixed\", \"Deprecated\", \"Removed\", \"Security\"]\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert_eq!(
            config.changesets_tags,
            vec![
                "Added",
                "Changed",
                "Fixed",
                "Deprecated",
                "Removed",
                "Security"
            ]
        );
    }

    #[test]
    fn reads_github_repository() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[github]\nrepository = \"owner/repo\"\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert_eq!(config.github_repository.as_deref(), Some("owner/repo"));
    }

    fn load_forge_config(text: &str) -> Result<Config, SampoError> {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(temp.path().join(".sampo/config.toml"), text).unwrap();
        Config::load(temp.path())
    }

    #[test]
    fn reads_the_forge_section() {
        let read = |kind, url: Option<&str>, repository: Option<&str>| ForgeConfig {
            kind,
            url: url.map(str::to_string),
            repository: repository.map(str::to_string),
        };
        for (text, expected) in [
            ("[forge]\n", ForgeConfig::default()),
            (
                "[forge]\nkind = \"gitlab\"\nrepository = \"group/subgroup/project\"\n",
                read(
                    Some(ForgeKind::GitLab),
                    None,
                    Some("group/subgroup/project"),
                ),
            ),
            (
                "[forge]\nkind = \"forgejo\"\nurl = \"HTTPS://Git.Example.com:443/\"\n",
                read(
                    Some(ForgeKind::Forgejo),
                    Some("https://git.example.com"),
                    None,
                ),
            ),
            (
                "[forge]\nkind = \"gitlab\"\nurl = \"https://example.com/gitlab/\"\n",
                read(
                    Some(ForgeKind::GitLab),
                    Some("https://example.com/gitlab"),
                    None,
                ),
            ),
            (
                "[forge]\nkind = \"gitea\"\nurl = \"http://localhost:3000\"\n",
                read(Some(ForgeKind::Gitea), Some("http://localhost:3000"), None),
            ),
            (
                "[forge]\nurl = \"https://codeberg.org\"\n",
                read(Some(ForgeKind::Forgejo), Some("https://codeberg.org"), None),
            ),
            // `sampo init` left an empty `[github]` behind until 0.29.
            (
                "[github]\n[forge]\nkind = \"gitea\"\n",
                read(Some(ForgeKind::Gitea), None, None),
            ),
        ] {
            assert_eq!(load_forge_config(text).unwrap().forge, expected, "{text}");
        }
    }

    #[test]
    fn rejects_an_invalid_forge_section() {
        for (text, reason) in [
            ("forge = \"gitlab\"\n", "forge must be a table"),
            (
                "[forge]\nkind = \"bitbucket\"\n",
                "github, gitlab, forgejo, gitea",
            ),
            ("[forge]\nkind = 1\n", "kind must be a non-empty string"),
            ("[forge]\nrepo = \"o/r\"\n", "unknown key 'repo'"),
            (
                "[forge]\nurl = \"https://git.example.com\"\n",
                "needs a kind",
            ),
            (
                "[forge]\nkind = \"gitea\"\nurl = \"https://codeberg.org\"\n",
                "runs Forgejo, not Gitea",
            ),
            (
                "[forge]\nurl = \"http://github.com\"\n",
                "must be https://github.com",
            ),
            (
                "[forge]\nurl = \"https://gitlab.com/group/project\"\n",
                "must be https://gitlab.com",
            ),
            (
                "[forge]\nkind = \"gitea\"\nurl = \"https://example.com/git/api/v1/\"\n",
                "url: 'https://example.com/git/api/v1' is the address of the API",
            ),
            (
                "[forge]\nrepository = \"https://codeberg.org/owner/repo\"\n",
                "not a path on the forge",
            ),
            (
                "[forge]\nrepository = \"repo\"\n",
                "not a path on the forge",
            ),
            (
                "[forge]\nkind = \"github\"\n[github]\nrepository = \"o/r\"\n",
                "remove the [github] section",
            ),
        ] {
            let error = load_forge_config(text).unwrap_err().to_string();
            assert!(error.contains(reason), "{text} gave: {error}");
        }
        for url in [
            "git.example.com",
            "ssh://git@git.example.com",
            "https://user:secret@git.example.com",
            "https://git.example.com/?tab=1",
        ] {
            let error =
                load_forge_config(&format!("[forge]\nkind = \"forgejo\"\nurl = \"{url}\"\n"))
                    .unwrap_err()
                    .to_string();
            assert!(
                error.contains("is not the web address"),
                "{url} gave: {error}"
            );
        }
    }

    #[test]
    fn rejects_the_page_of_the_repository_as_the_forge_url() {
        let error = load_forge_config(
            "[forge]\nkind = \"gitea\"\nurl = \"https://example.com/git/o/r\"\nrepository = \"o/r\"\n",
        );
        assert_eq!(
            error.unwrap_err().to_string(),
            "Configuration error: forge: url: 'https://example.com/git/o/r' is the address of the repository. Give the one of the instance: https://example.com/git"
        );

        let temp = tempfile::tempdir().unwrap();
        for args in [
            &["init", "--quiet"][..],
            &[
                "remote",
                "add",
                "origin",
                "https://bot:hunter2@example.com/o/r.git",
            ],
        ] {
            let mut git = std::process::Command::new("git");
            assert!(
                git.current_dir(temp.path())
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        let load = |url: &str| {
            let text = format!("[forge]\nkind = \"gitea\"\nurl = \"{url}\"\n");
            fs::write(temp.path().join(".sampo/config.toml"), text).unwrap();
            Config::load(temp.path())
        };
        let error = load("https://example.com/o/r").unwrap_err().to_string();
        assert!(
            error.ends_with("Give the one of the instance: https://example.com"),
            "{error}"
        );
        assert!(!error.contains("hunter2"), "{error}");
        assert!(load("https://example.com").is_ok());
    }

    #[test]
    fn reads_both_changelog_and_github() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[changelog]\nshow_commit_hash = false\n[github]\nrepository = \"owner/repo\"\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert!(!config.changelog_show_commit_hash);
        assert!(config.changelog_show_release_date);
        assert_eq!(config.changelog_release_date_format, "%Y-%m-%d");
        assert!(config.changelog_release_date_timezone.is_none());
        assert_eq!(config.github_repository.as_deref(), Some("owner/repo"));
    }

    #[test]
    fn reads_git_section() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[git]\ndefault_branch = \"release\"\nrelease_branches = [\"release\", \"3.x\"]\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert_eq!(config.default_branch(), "release");
        assert!(config.is_release_branch("release"));
        assert!(config.is_release_branch("3.x"));
        assert!(!config.is_release_branch("main"));
    }

    fn load_git_config(git_section: &str) -> Result<Config, SampoError> {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            format!("[git]\n{git_section}\n"),
        )
        .unwrap();
        Config::load(temp.path())
    }

    #[test]
    fn reads_tag_unpublished() {
        assert_eq!(
            load_git_config("tag_unpublished = true")
                .unwrap()
                .git_tag_unpublished,
            PackageSelection::All
        );
        assert_eq!(
            load_git_config("tag_unpublished = false")
                .unwrap()
                .git_tag_unpublished,
            PackageSelection::Never
        );
        assert_eq!(
            load_git_config("tag_unpublished = [\"cargo/app\", \"tools/*\"]")
                .unwrap()
                .git_tag_unpublished,
            PackageSelection::Matching(vec!["cargo/app".to_string(), "tools/*".to_string()])
        );
    }

    #[test]
    fn rejects_invalid_tag_unpublished() {
        for value in ["\"cargo/app\"", "1", "[\"cargo/app\", 1]"] {
            let err = load_git_config(&format!("tag_unpublished = {value}")).unwrap_err();
            assert!(
                matches!(err, SampoError::Config(_)),
                "{value}: unexpected error: {err}"
            );
            assert!(
                err.to_string()
                    .contains("git.tag_unpublished must be true, false, or an array"),
                "{value}: unexpected error: {err}"
            );
        }
    }

    #[test]
    fn reads_fixed_dependencies() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[packages]\nfixed = [[\"pkg-a\", \"pkg-b\"]]\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert_eq!(
            config.fixed_dependencies,
            vec![vec!["pkg-a".to_string(), "pkg-b".to_string()]]
        );
    }

    #[test]
    fn reads_mirrored_dependencies() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[packages]\nmirrored = [[\"cargo/cli\", \"npm/cli-linux\"]]\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert_eq!(
            config.mirrored_dependencies,
            vec![vec!["cargo/cli".to_string(), "npm/cli-linux".to_string()]]
        );
    }

    #[test]
    fn reads_ignore_unpublished_and_ignore_list() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[packages]\nignore_unpublished = true\nignore = [\"internal-*\", \"examples/*\"]\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert!(config.ignore_unpublished);
        assert_eq!(config.ignore, vec!["internal-*", "examples/*"]);
    }

    #[test]
    fn defaults_ignore_options() {
        let temp = tempfile::tempdir().unwrap();
        let config = Config::load(temp.path()).unwrap();
        assert!(!config.ignore_unpublished);
        assert!(config.ignore.is_empty());
    }

    #[test]
    fn reads_bump_dependents() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(
            Config::load(temp.path()).unwrap().bump_dependents,
            BumpDependents::Always
        );

        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[packages]\nbump_dependents = \"out-of-range\"\n",
        )
        .unwrap();
        assert_eq!(
            Config::load(temp.path()).unwrap().bump_dependents,
            BumpDependents::OutOfRange
        );
    }

    #[test]
    fn rejects_unknown_bump_dependents_value() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[packages]\nbump_dependents = \"never\"\n",
        )
        .unwrap();

        let err = Config::load(temp.path()).unwrap_err();
        assert!(
            err.to_string()
                .contains("packages.bump_dependents must be \"always\" or \"out-of-range\""),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn reads_npm_stage() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(
            Config::load(temp.path()).unwrap().npm_stage,
            PackageSelection::Never
        );

        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        for (value, expected) in [
            ("true", PackageSelection::All),
            (
                "[\"npm/web\"]",
                PackageSelection::Matching(vec!["npm/web".to_string()]),
            ),
        ] {
            fs::write(
                temp.path().join(".sampo/config.toml"),
                format!("[packages]\nnpm_stage = {value}\n"),
            )
            .unwrap();
            assert_eq!(Config::load(temp.path()).unwrap().npm_stage, expected);
        }
    }

    #[test]
    fn rejects_an_invalid_npm_stage() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[packages]\nnpm_stage = \"true\"\n",
        )
        .unwrap();

        let err = Config::load(temp.path()).unwrap_err();
        assert!(
            err.to_string()
                .contains("packages.npm_stage must be true, false, or an array"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn reads_fixed_dependencies_groups() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[packages]\nfixed = [[\"pkg-a\", \"pkg-b\"], [\"pkg-c\", \"pkg-d\", \"pkg-e\"]]\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert_eq!(
            config.fixed_dependencies,
            vec![
                vec!["pkg-a".to_string(), "pkg-b".to_string()],
                vec![
                    "pkg-c".to_string(),
                    "pkg-d".to_string(),
                    "pkg-e".to_string()
                ]
            ]
        );
    }

    #[test]
    fn defaults_empty_fixed_dependencies() {
        let temp = tempfile::tempdir().unwrap();
        let config = Config::load(temp.path()).unwrap();
        assert!(config.fixed_dependencies.is_empty());
    }

    #[test]
    fn rejects_flat_array_format() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[packages]\nfixed = [\"pkg-a\", \"pkg-b\"]\n",
        )
        .unwrap();

        let result = Config::load(temp.path());
        assert!(result.is_err());
        let error_msg = format!("{}", result.unwrap_err());
        assert!(error_msg.contains("must be an array of arrays"));
        assert!(error_msg.contains("Use [[\"a\", \"b\"]] instead of [\"a\", \"b\"]"));
    }

    #[test]
    fn reads_linked_dependencies() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[packages]\nlinked = [[\"pkg-a\", \"pkg-b\"]]\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert_eq!(
            config.linked_dependencies,
            vec![vec!["pkg-a".to_string(), "pkg-b".to_string()]]
        );
    }

    #[test]
    fn reads_linked_dependencies_groups() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[packages]\nlinked = [[\"pkg-a\", \"pkg-b\"], [\"pkg-c\", \"pkg-d\", \"pkg-e\"]]\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert_eq!(
            config.linked_dependencies,
            vec![
                vec!["pkg-a".to_string(), "pkg-b".to_string()],
                vec![
                    "pkg-c".to_string(),
                    "pkg-d".to_string(),
                    "pkg-e".to_string()
                ]
            ]
        );
    }

    #[test]
    fn defaults_empty_linked_dependencies() {
        let temp = tempfile::tempdir().unwrap();
        let config = Config::load(temp.path()).unwrap();
        assert!(config.linked_dependencies.is_empty());
    }

    #[test]
    fn allows_overlapping_groups() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[packages]\nfixed = [[\"pkg-a\", \"pkg-b\"], [\"pkg-b\", \"pkg-c\"]]\nlinked = [[\"pkg-b\", \"pkg-d\"], [\"pkg-d\", \"pkg-e\"]]\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert_eq!(config.fixed_dependencies.len(), 2);
        assert_eq!(config.linked_dependencies.len(), 2);
    }

    #[test]
    fn allows_separate_fixed_and_linked_groups() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[packages]\nfixed = [[\"pkg-a\", \"pkg-b\"]]\nlinked = [[\"pkg-c\", \"pkg-d\"]]\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert_eq!(
            config.fixed_dependencies,
            vec![vec!["pkg-a".to_string(), "pkg-b".to_string()]]
        );
        assert_eq!(
            config.linked_dependencies,
            vec![vec!["pkg-c".to_string(), "pkg-d".to_string()]]
        );
    }

    #[test]
    fn reads_short_tags() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[git]\nshort_tags = \"my-package\"\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert_eq!(config.git_short_tags.as_deref(), Some("my-package"));
    }

    #[test]
    fn defaults_short_tags_to_none() {
        let temp = tempfile::tempdir().unwrap();
        let config = Config::load(temp.path()).unwrap();
        assert!(config.git_short_tags.is_none());
    }

    #[test]
    fn uses_short_tags_returns_true_for_matching_package() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[git]\nshort_tags = \"my-package\"\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert!(config.uses_short_tags("my-package"));
        assert!(!config.uses_short_tags("other-package"));
    }

    #[test]
    fn build_tag_name_uses_short_format_for_configured_package() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[git]\nshort_tags = \"my-package\"\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert_eq!(
            config.build_tag_name(PackageKind::Packagist, "my-package", "1.2.3"),
            "v1.2.3"
        );
        assert_eq!(
            config.build_tag_name(PackageKind::Cargo, "other-package", "1.2.3"),
            "other-package-v1.2.3"
        );
    }

    #[test]
    fn build_tag_name_default_omits_ecosystem() {
        let temp = tempfile::tempdir().unwrap();
        let config = Config::load(temp.path()).unwrap();
        assert_eq!(
            config.build_tag_name(PackageKind::Cargo, "sampo-core", "0.1.0"),
            "sampo-core-v0.1.0"
        );
        assert_eq!(
            config.build_tag_name(PackageKind::Npm, "sampo-core", "0.1.0"),
            "sampo-core-v0.1.0"
        );
    }

    #[test]
    fn build_tag_name_honours_custom_format() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[git]\ntag_format = \"{ecosystem}-{package_name}-v{version}\"\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert_eq!(
            config.build_tag_name(PackageKind::Cargo, "my-crate", "1.2.3"),
            "cargo-my-crate-v1.2.3"
        );
    }

    #[test]
    fn rejects_invalid_tag_format() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[git]\ntag_format = \"{kind}-v{version}\"\n",
        )
        .unwrap();

        let err = Config::load(temp.path()).unwrap_err();
        assert!(format!("{err}").contains("unknown placeholder"));
    }

    #[test]
    fn parse_tag_handles_short_format() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[git]\nshort_tags = \"my-package\"\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert_eq!(
            config.parse_tag("v1.2.3"),
            Some(("my-package".to_string(), "1.2.3".to_string()))
        );
        assert_eq!(
            config.parse_tag("v1.2.3-alpha.1"),
            Some(("my-package".to_string(), "1.2.3-alpha.1".to_string()))
        );
        assert_eq!(
            config.parse_tag("other-package-v1.2.3"),
            Some(("other-package".to_string(), "1.2.3".to_string()))
        );
    }

    #[test]
    fn parse_tag_short_format_with_v_in_prerelease() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[git]\nshort_tags = \"my-package\"\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();

        // Prerelease containing -v (the bug case)
        assert_eq!(
            config.parse_tag("v1.2.3-v1"),
            Some(("my-package".to_string(), "1.2.3-v1".to_string()))
        );
        assert_eq!(
            config.parse_tag("v1.0.0-preview1"),
            Some(("my-package".to_string(), "1.0.0-preview1".to_string()))
        );
        assert_eq!(
            config.parse_tag("v2.0.0-v2-beta"),
            Some(("my-package".to_string(), "2.0.0-v2-beta".to_string()))
        );
        assert_eq!(
            config.parse_tag("v1.2.3+build.123"),
            Some(("my-package".to_string(), "1.2.3+build.123".to_string()))
        );
        assert_eq!(
            config.parse_tag("v1.2.3-alpha.1+build.456"),
            Some((
                "my-package".to_string(),
                "1.2.3-alpha.1+build.456".to_string()
            ))
        );
    }

    #[test]
    fn parse_tag_rejects_invalid_short_tags() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[git]\nshort_tags = \"my-package\"\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();

        assert_eq!(config.parse_tag("v1.2"), None);
        assert_eq!(config.parse_tag("vfoo"), None);
        assert_eq!(config.parse_tag("v01.2.3"), None);
        assert_eq!(config.parse_tag("v"), None);
    }

    #[test]
    fn parse_tag_with_default_format() {
        let temp = tempfile::tempdir().unwrap();
        let config = Config::load(temp.path()).unwrap();

        assert_eq!(
            config.parse_tag("my-package-v1.2.3"),
            Some(("my-package".to_string(), "1.2.3".to_string()))
        );
        assert_eq!(
            config.parse_tag("my-package-v1.2.3-alpha.1"),
            Some(("my-package".to_string(), "1.2.3-alpha.1".to_string()))
        );
        // -v in prerelease still parses correctly thanks to semver validation.
        assert_eq!(
            config.parse_tag("my-package-v1.2.3-v1"),
            Some(("my-package".to_string(), "1.2.3-v1".to_string()))
        );
        // Tags without `{package_name}` are rejected by the default template.
        assert_eq!(config.parse_tag("v1.2.3"), None);
        assert_eq!(config.parse_tag("my-package-vfoo"), None);
        assert_eq!(config.parse_tag("my-package-v1.2"), None);
    }

    #[test]
    fn build_tag_name_combines_tag_format_and_short_tags_format() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[git]\n\
             tag_format = \"{package_name}-v{version}\"\n\
             short_tags = \"my-php-pkg\"\n\
             short_tags_format = \"release-{version}\"\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert_eq!(
            config.build_tag_name(PackageKind::Cargo, "core", "1.0.0"),
            "core-v1.0.0"
        );
        assert_eq!(
            config.build_tag_name(PackageKind::Packagist, "my-php-pkg", "1.0.0"),
            "release-1.0.0"
        );
        assert_eq!(
            config.parse_tag("core-v1.0.0"),
            Some(("core".to_string(), "1.0.0".to_string()))
        );
        assert_eq!(
            config.parse_tag("release-1.0.0"),
            Some(("my-php-pkg".to_string(), "1.0.0".to_string()))
        );
    }

    #[test]
    fn parse_tag_with_ecosystem_format_via_config() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[git]\ntag_format = \"{ecosystem}-{package_name}-v{version}\"\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert_eq!(
            config.parse_tag("cargo-my-package-v1.2.3"),
            Some(("my-package".to_string(), "1.2.3".to_string()))
        );
        // Legacy-shape tags are rejected once the user opts into the disambiguating template.
        assert_eq!(config.parse_tag("my-package-v1.2.3"), None);
    }

    fn load_config(text: &str) -> Result<Config, SampoError> {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(temp.path().join(".sampo/config.toml"), text).unwrap();
        Config::load(temp.path())
    }

    #[test]
    fn reads_homebrew_taps() {
        let config = load_config(
            "[[distribute.homebrew]]
tap = \"bruits/homebrew-tap\"

\
             [[distribute.homebrew]]
package = \"cargo/sampo\"
tap = \"https://example.com/tap.git\"
\
             name = \"sampo-cli\"
description = \"Automate releases\"
homepage = \"https://example.com\"
\
             license = \"MIT\"
binaries = [\"sampo\", \"cargo-sampo\"]
",
        )
        .unwrap();

        assert_eq!(
            config.distribute_homebrew,
            [
                HomebrewTap {
                    package: None,
                    tap: "bruits/homebrew-tap".to_string(),
                    name: None,
                    description: None,
                    homepage: None,
                    license: None,
                    binaries: Vec::new(),
                },
                HomebrewTap {
                    package: Some("cargo/sampo".to_string()),
                    tap: "https://example.com/tap.git".to_string(),
                    name: Some("sampo-cli".to_string()),
                    description: Some("Automate releases".to_string()),
                    homepage: Some("https://example.com".to_string()),
                    license: Some("MIT".to_string()),
                    binaries: vec!["sampo".to_string(), "cargo-sampo".to_string()],
                },
            ]
        );
        assert!(
            load_config(
                "[git]
"
            )
            .unwrap()
            .distribute_homebrew
            .is_empty()
        );
    }

    #[test]
    fn reads_aur_packages_and_s3_buckets() {
        let config = load_config(
            "[[distribute.aur]]

[[distribute.aur]]
package = \"cargo/sampo\"
name = \"sampo-cli-bin\"
repository = \"ssh://git@example.com/sampo.git\"
description = \"Automate releases\"
homepage = \"https://example.com\"
license = \"MIT\"
binaries = [\"sampo\"]

[[distribute.s3]]
bucket = \"releases\"

[[distribute.s3]]
package = \"cargo/sampo\"
bucket = \"releases\"
prefix = \"sampo\"
endpoint = \"https://example.com\"
",
        )
        .unwrap();

        assert_eq!(
            config.distribute_aur,
            [
                AurPackage {
                    package: None,
                    name: None,
                    repository: None,
                    description: None,
                    homepage: None,
                    license: None,
                    binaries: Vec::new(),
                },
                AurPackage {
                    package: Some("cargo/sampo".to_string()),
                    name: Some("sampo-cli-bin".to_string()),
                    repository: Some("ssh://git@example.com/sampo.git".to_string()),
                    description: Some("Automate releases".to_string()),
                    homepage: Some("https://example.com".to_string()),
                    license: Some("MIT".to_string()),
                    binaries: vec!["sampo".to_string()],
                },
            ]
        );
        assert_eq!(
            config.distribute_s3,
            [
                S3Bucket {
                    package: None,
                    bucket: "releases".to_string(),
                    prefix: None,
                    endpoint: None,
                },
                S3Bucket {
                    package: Some("cargo/sampo".to_string()),
                    bucket: "releases".to_string(),
                    prefix: Some("sampo".to_string()),
                    endpoint: Some("https://example.com".to_string()),
                },
            ]
        );
        assert!(config.distribute_homebrew.is_empty());
    }

    #[test]
    fn rejects_distribute_entries_that_would_be_silently_ignored() {
        let cases = [
            (
                "[distribute.aur]
name = \"a-bin\"
",
                "distribute.aur must be an array of tables: write [[distribute.aur]]",
            ),
            (
                "[[distribute.aur]]
tap = \"a/b\"
",
                "distribute.aur entry 1: unknown key 'tap'",
            ),
            (
                "[[distribute.s3]]
prefix = \"a\"
",
                "distribute.s3 entry 1: bucket is required",
            ),
            (
                "[distribute.homebrew]
tap = \"a/b\"
",
                "distribute.homebrew must be an array of tables: write [[distribute.homebrew]]",
            ),
            (
                "[[distribute.hombrew]]
tap = \"a/b\"
",
                "distribute.hombrew is not a distribution channel (expected one of: homebrew, aur, s3)",
            ),
            (
                "[[distribute.homebrew]]
package = \"a\"
",
                "distribute.homebrew entry 1: tap is required",
            ),
            (
                "[[distribute.homebrew]]
tap = \"a/b\"

[[distribute.homebrew]]
tap = \"a/b\"
binary = \"a\"
",
                "distribute.homebrew entry 2: unknown key 'binary'",
            ),
            (
                "[[distribute.homebrew]]
tap = \"a/b\"
name = 1
",
                "distribute.homebrew entry 1: name must be a non-empty string",
            ),
            (
                "[[distribute.homebrew]]
tap = \"a/b\"
binaries = \"a\"
",
                "distribute.homebrew entry 1: binaries must be a non-empty array of strings",
            ),
        ];
        for (text, expected) in cases {
            let error = load_config(text).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
    }
}
