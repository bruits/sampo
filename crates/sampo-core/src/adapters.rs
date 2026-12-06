/// Ecosystem-specific adapters (Cargo, npm, etc.) for all package operations.
pub mod cargo;
pub mod hex;
pub mod maven;
pub mod npm;
pub mod packagist;
pub mod pypi;
mod registry;
pub mod rubygems;
pub(crate) mod scan;

use crate::errors::{Result, SampoError, WorkspaceError};
use crate::types::{ConstraintCheckResult, PackageInfo, PackageKind, Workspace};
use serde_json::value::RawValue;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitStatus};

/// Whether the publish spawned a command at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishOutcome {
    Ran,
    DryRunSkipped,
    /// The registry holds the package until a maintainer approves it.
    Staged,
}

/// Package ecosystem adapter (Cargo, npm, etc.).
#[derive(Debug, Clone, Copy)]
pub enum PackageAdapter {
    Cargo,
    Npm,
    Hex,
    PyPI,
    Packagist,
    Maven,
    RubyGems,
}

impl PackageAdapter {
    /// All registered adapters, checked in order during workspace discovery.
    /// TODO: it's fine for now, but eventually we could using strum or enum-iterators here.
    pub fn all() -> &'static [PackageAdapter] {
        &[
            PackageAdapter::Cargo,
            PackageAdapter::Npm,
            PackageAdapter::Hex,
            PackageAdapter::PyPI,
            PackageAdapter::Packagist,
            PackageAdapter::Maven,
            PackageAdapter::RubyGems,
        ]
    }

    /// Check if this adapter can handle the given directory.
    pub fn can_discover(&self, root: &Path) -> bool {
        match self {
            Self::Cargo => cargo::CargoAdapter.can_discover(root),
            Self::Npm => npm::NpmAdapter.can_discover(root),
            Self::Hex => hex::HexAdapter.can_discover(root),
            Self::PyPI => pypi::PyPIAdapter.can_discover(root),
            Self::Packagist => packagist::PackagistAdapter.can_discover(root),
            Self::Maven => maven::MavenAdapter.can_discover(root),
            Self::RubyGems => self.can_discover_scanned(&scan::LazyScan::new(root)),
        }
    }

    /// [`Self::can_discover`] sharing one discovery pass's scan.
    pub(crate) fn can_discover_scanned(&self, scan: &scan::LazyScan) -> bool {
        match self {
            Self::Hex => hex::HexAdapter.can_discover_scanned(scan),
            Self::PyPI => pypi::PyPIAdapter.can_discover_scanned(scan),
            Self::RubyGems => rubygems::RubyGemsAdapter.can_discover_scanned(scan),
            Self::Cargo | Self::Npm | Self::Packagist | Self::Maven => {
                self.can_discover(scan.root())
            }
        }
    }

    /// Discover all packages in the workspace.
    pub fn discover(&self, root: &Path) -> std::result::Result<Vec<PackageInfo>, WorkspaceError> {
        match self {
            Self::Cargo => cargo::CargoAdapter.discover(root),
            Self::Npm => npm::NpmAdapter.discover(root),
            Self::Hex => hex::HexAdapter.discover(root),
            Self::PyPI => pypi::PyPIAdapter.discover(root),
            Self::Packagist => packagist::PackagistAdapter.discover(root),
            Self::Maven => maven::MavenAdapter.discover(root),
            Self::RubyGems => self.discover_scanned(&scan::LazyScan::new(root)),
        }
    }

    /// [`Self::discover`] sharing one discovery pass's scan.
    pub(crate) fn discover_scanned(
        &self,
        scan: &scan::LazyScan,
    ) -> std::result::Result<Vec<PackageInfo>, WorkspaceError> {
        match self {
            Self::Hex => hex::HexAdapter.discover_scanned(scan),
            Self::PyPI => pypi::PyPIAdapter.discover_scanned(scan),
            Self::RubyGems => rubygems::RubyGemsAdapter.discover_scanned(scan),
            Self::Cargo | Self::Npm | Self::Packagist | Self::Maven => self.discover(scan.root()),
        }
    }

    /// Get the path to the manifest file for a package directory.
    pub fn manifest_path(&self, package_dir: &Path) -> std::path::PathBuf {
        match self {
            Self::Cargo => cargo::CargoAdapter.manifest_path(package_dir),
            Self::Npm => npm::NpmAdapter.manifest_path(package_dir),
            Self::Hex => hex::HexAdapter.manifest_path(package_dir),
            Self::PyPI => pypi::PyPIAdapter.manifest_path(package_dir),
            Self::Packagist => packagist::PackagistAdapter.manifest_path(package_dir),
            Self::Maven => maven::MavenAdapter.manifest_path(package_dir),
            Self::RubyGems => rubygems::RubyGemsAdapter.manifest_path(package_dir),
        }
    }

    /// Check if a package is publishable to its primary registry.
    pub fn is_publishable(&self, manifest_path: &Path) -> Result<bool> {
        match self {
            Self::Cargo => cargo::CargoAdapter.is_publishable(manifest_path),
            Self::Npm => npm::NpmAdapter.is_publishable(manifest_path),
            Self::Hex => hex::HexAdapter.is_publishable(manifest_path),
            Self::PyPI => pypi::PyPIAdapter.is_publishable(manifest_path),
            Self::Packagist => packagist::PackagistAdapter.is_publishable(manifest_path),
            Self::Maven => maven::MavenAdapter.is_publishable(manifest_path),
            Self::RubyGems => rubygems::RubyGemsAdapter.is_publishable(manifest_path),
        }
    }

    /// Whether `version_exists` can query the registry this manifest publishes to. When it
    /// cannot, it answers `false`, and `sampo publish` relies on the release tag instead.
    pub fn queries_registry(&self, manifest_path: &Path) -> bool {
        match self {
            Self::Cargo | Self::Npm | Self::Hex => true,
            Self::PyPI => pypi::PyPIAdapter.queries_registry(manifest_path),
            Self::Packagist => packagist::PackagistAdapter.queries_registry(manifest_path),
            Self::Maven => maven::MavenAdapter.queries_registry(manifest_path),
            Self::RubyGems => rubygems::RubyGemsAdapter.queries_registry(manifest_path),
        }
    }

    /// Check if a specific version already exists on the registry.
    pub fn version_exists(
        &self,
        package_name: &str,
        version: &str,
        manifest_path: Option<&Path>,
    ) -> Result<bool> {
        match self {
            Self::Cargo => cargo::CargoAdapter.version_exists(package_name, version, manifest_path),
            Self::Npm => npm::NpmAdapter.version_exists(package_name, version, manifest_path),
            Self::Hex => hex::HexAdapter.version_exists(package_name, version, manifest_path),
            Self::PyPI => pypi::PyPIAdapter.version_exists(package_name, version, manifest_path),
            Self::Packagist => {
                packagist::PackagistAdapter.version_exists(package_name, version, manifest_path)
            }
            Self::Maven => maven::MavenAdapter.version_exists(package_name, version, manifest_path),
            Self::RubyGems => {
                rubygems::RubyGemsAdapter.version_exists(package_name, version, manifest_path)
            }
        }
    }

    /// Execute the publish command for a package.
    pub fn publish(
        &self,
        manifest_path: &Path,
        dry_run: bool,
        extra_args: &[String],
    ) -> Result<PublishOutcome> {
        match self {
            Self::Cargo => cargo::CargoAdapter
                .publish(manifest_path, dry_run, extra_args)
                .map(|()| PublishOutcome::Ran),
            Self::Npm => npm::NpmAdapter.publish(manifest_path, dry_run, false, extra_args),
            Self::Hex => hex::HexAdapter
                .publish(manifest_path, dry_run, extra_args)
                .map(|()| PublishOutcome::Ran),
            Self::PyPI => pypi::PyPIAdapter
                .publish(manifest_path, dry_run, extra_args)
                .map(|()| PublishOutcome::Ran),
            Self::Packagist => packagist::PackagistAdapter
                .publish(manifest_path, dry_run, extra_args)
                .map(|()| PublishOutcome::Ran),
            Self::Maven => maven::MavenAdapter
                .publish(manifest_path, dry_run, extra_args)
                .map(|()| PublishOutcome::Ran),
            Self::RubyGems => rubygems::RubyGemsAdapter
                .publish(manifest_path, dry_run, extra_args)
                .map(|()| PublishOutcome::Ran),
        }
    }

    /// Execute dry-run publish validation for the provided packages.
    /// Adapters can choose the most appropriate strategy (workspace-level or per-package).
    /// Returns the packages it could not validate, as kind-qualified
    /// [`PackageInfo::display_name`] values.
    pub fn publish_dry_run(
        &self,
        workspace_root: &Path,
        packages: &[(&PackageInfo, &Path)],
        extra_args: &[String],
    ) -> Result<Vec<String>> {
        match self {
            Self::Cargo => cargo::publish_dry_run(workspace_root, packages, extra_args),
            Self::Npm => npm::publish_dry_run(packages, false, extra_args),
            Self::Hex => dry_run_each(packages, |manifest| {
                hex::HexAdapter.publish(manifest, true, extra_args)
            }),
            Self::PyPI => dry_run_each(packages, |manifest| {
                pypi::PyPIAdapter.publish(manifest, true, extra_args)
            }),
            Self::Packagist => dry_run_each(packages, |manifest| {
                packagist::PackagistAdapter.publish(manifest, true, extra_args)
            }),
            Self::Maven => dry_run_each(packages, |manifest| {
                maven::MavenAdapter.publish(manifest, true, extra_args)
            }),
            Self::RubyGems => dry_run_each(packages, |manifest| {
                rubygems::RubyGemsAdapter.publish(manifest, true, extra_args)
            }),
        }
    }

    /// Like [`Self::publish`], but the registry holds the package until a maintainer approves
    /// it. Only npm stages.
    pub fn stage(
        &self,
        manifest_path: &Path,
        dry_run: bool,
        extra_args: &[String],
    ) -> Result<PublishOutcome> {
        match self {
            Self::Npm => npm::NpmAdapter.publish(manifest_path, dry_run, true, extra_args),
            _ => Err(self.cannot_stage()),
        }
    }

    /// Like [`Self::publish_dry_run`], for [`Self::stage`].
    pub fn stage_dry_run(
        &self,
        packages: &[(&PackageInfo, &Path)],
        extra_args: &[String],
    ) -> Result<Vec<String>> {
        match self {
            Self::Npm => npm::publish_dry_run(packages, true, extra_args),
            _ => Err(self.cannot_stage()),
        }
    }

    fn cannot_stage(&self) -> crate::errors::SampoError {
        crate::errors::SampoError::Publish(format!("{self:?} packages cannot be staged"))
    }

    /// Check that lockfile regeneration can run, before the release writes anything.
    ///
    /// Regeneration only runs once manifests, changelogs and changesets are rewritten, and
    /// nothing rolls those back. Best-effort: [`crate::process::is_on_path`] cannot answer
    /// on Windows.
    pub fn preflight_lockfile_regen(&self, workspace_root: &Path) -> Result<()> {
        match self {
            Self::Cargo => require_on_path("cargo"),
            Self::Npm => npm::NpmAdapter.preflight_lockfile_regen(workspace_root),
            Self::Hex => hex::HexAdapter.preflight_lockfile_regen(workspace_root),
            Self::PyPI => require_on_path("uv"),
            Self::Packagist => require_on_path("composer"),
            // Maven has no lockfile.
            Self::Maven => Ok(()),
            Self::RubyGems => require_on_path("bundle"),
        }
    }

    /// Regenerate the workspace lockfile after version updates.
    pub fn regenerate_lockfile(&self, workspace_root: &Path) -> Result<()> {
        match self {
            Self::Cargo => cargo::CargoAdapter.regenerate_lockfile(workspace_root),
            Self::Npm => npm::NpmAdapter.regenerate_lockfile(workspace_root),
            Self::Hex => hex::HexAdapter.regenerate_lockfile(workspace_root),
            Self::PyPI => pypi::PyPIAdapter.regenerate_lockfile(workspace_root),
            Self::Packagist => packagist::PackagistAdapter.regenerate_lockfile(workspace_root),
            Self::Maven => maven::MavenAdapter.regenerate_lockfile(workspace_root),
            Self::RubyGems => rubygems::RubyGemsAdapter.regenerate_lockfile(workspace_root),
        }
    }

    /// Update the manifest and dependency versions for a package.
    pub fn update_manifest_versions(
        &self,
        manifest_path: &Path,
        input: &str,
        new_pkg_version: Option<&str>,
        new_version_by_name: &BTreeMap<String, String>,
    ) -> Result<(String, Vec<(String, String)>)> {
        match self {
            Self::Cargo => cargo::update_manifest_versions(
                manifest_path,
                input,
                new_pkg_version,
                new_version_by_name,
            ),
            Self::Npm => npm::update_manifest_versions(
                manifest_path,
                input,
                new_pkg_version,
                new_version_by_name,
            ),
            Self::Hex => hex::update_manifest_versions(
                manifest_path,
                input,
                new_pkg_version,
                new_version_by_name,
            ),
            Self::PyPI => pypi::update_manifest_versions(
                manifest_path,
                input,
                new_pkg_version,
                new_version_by_name,
            ),
            Self::Packagist => packagist::update_manifest_versions(
                manifest_path,
                input,
                new_pkg_version,
                new_version_by_name,
            ),
            Self::Maven => maven::update_manifest_versions(
                manifest_path,
                input,
                new_pkg_version,
                new_version_by_name,
            ),
            Self::RubyGems => rubygems::update_manifest_versions(
                manifest_path,
                input,
                new_pkg_version,
                new_version_by_name,
            ),
        }
    }

    /// Group the planned versions by ecosystem and key them by package name, so a package
    /// never takes the version of a same-named package of another ecosystem.
    pub(crate) fn versions_by_kind(
        workspace: &Workspace,
        new_version_by_id: &BTreeMap<String, String>,
    ) -> BTreeMap<PackageKind, BTreeMap<String, String>> {
        let mut versions = BTreeMap::<_, BTreeMap<_, _>>::new();
        for pkg in &workspace.members {
            if let Some(version) = new_version_by_id.get(pkg.canonical_identifier()) {
                versions
                    .entry(pkg.kind)
                    .or_default()
                    .insert(pkg.name.clone(), version.clone());
            }
        }
        versions
    }

    /// Finalize manifests that carry inherited versions after all member manifests have
    /// been updated. `new_version_by_id` is keyed by canonical package identifier.
    ///
    /// Cargo detects which members inherit their version, validates they resolve to the
    /// same version, and updates the workspace root manifest accordingly. Maven keeps the
    /// `<parent><version>` of members left out of the plan current, so a release never
    /// leaves a reactor Maven cannot resolve. RubyGems writes the version constants gemspecs
    /// reference, by identifier, so a same-named package of another ecosystem is left alone.
    pub fn finalize_workspace_roots(
        workspace: &Workspace,
        new_version_by_id: &BTreeMap<String, String>,
    ) -> Result<()> {
        let versions = Self::versions_by_kind(workspace, new_version_by_id);
        if let Some(cargo_versions) = versions.get(&PackageKind::Cargo) {
            cargo::finalize_workspace_root(&workspace.root, &workspace.members, cargo_versions)?;
        }
        if let Some(maven_versions) = versions.get(&PackageKind::Maven) {
            maven::finalize_inherited_references(&workspace.members, maven_versions)?;
        }
        if versions.contains_key(&PackageKind::RubyGems) {
            rubygems::finalize_version_files(&workspace.members, new_version_by_id)?;
        }
        Ok(())
    }

    /// Version-coupling groups an ecosystem derives from its own structure. Maven modules
    /// that inherit their version from a parent POM must release together.
    pub fn implicit_fixed_groups(workspace: &Workspace) -> Vec<Vec<String>> {
        let maven_members: Vec<&PackageInfo> = workspace
            .members
            .iter()
            .filter(|pkg| pkg.kind == PackageKind::Maven)
            .collect();

        if maven_members.is_empty() {
            Vec::new()
        } else {
            maven::implicit_fixed_groups(&maven_members)
        }
    }

    /// Validate the release plan before any manifest is written, so a plan no adapter can
    /// satisfy fails while the workspace is still untouched.
    pub fn validate_release_plan(
        workspace: &Workspace,
        new_version_by_id: &BTreeMap<String, String>,
    ) -> Result<()> {
        let has_cargo = workspace
            .members
            .iter()
            .any(|pkg| pkg.kind == PackageKind::Cargo);

        if has_cargo {
            cargo::validate_release_plan(&workspace.members, new_version_by_id)?;
        }

        let has_maven = workspace
            .members
            .iter()
            .any(|pkg| pkg.kind == PackageKind::Maven);

        if has_maven {
            maven::validate_release_plan(&workspace.members, new_version_by_id)?;
        }

        let has_pypi = workspace
            .members
            .iter()
            .any(|pkg| pkg.kind == PackageKind::PyPI);

        if has_pypi {
            pypi::validate_release_plan(&workspace.members, new_version_by_id)?;
        }

        Ok(())
    }

    /// Adapter helper for matching from a PackageKind.
    pub fn from_kind(kind: PackageKind) -> Self {
        match kind {
            PackageKind::Cargo => Self::Cargo,
            PackageKind::Npm => Self::Npm,
            PackageKind::Hex => Self::Hex,
            PackageKind::PyPI => Self::PyPI,
            PackageKind::Packagist => Self::Packagist,
            PackageKind::Maven => Self::Maven,
            PackageKind::RubyGems => Self::RubyGems,
        }
    }

    /// Check if a dependency version constraint is satisfied by a new version.
    pub fn check_dependency_constraint(
        &self,
        manifest_path: &Path,
        dep_name: &str,
        current_constraint: &str,
        new_version: &str,
    ) -> Result<ConstraintCheckResult> {
        match self {
            Self::Cargo => {
                cargo::check_dependency_constraint(dep_name, current_constraint, new_version)
            }
            Self::Npm => npm::check_dependency_constraint(
                manifest_path,
                dep_name,
                current_constraint,
                new_version,
            ),
            Self::Hex => hex::check_dependency_constraint(
                manifest_path,
                dep_name,
                current_constraint,
                new_version,
            ),
            Self::PyPI => pypi::check_dependency_constraint(
                manifest_path,
                dep_name,
                current_constraint,
                new_version,
            ),
            Self::Packagist => packagist::check_dependency_constraint(
                manifest_path,
                dep_name,
                current_constraint,
                new_version,
            ),
            Self::Maven => maven::check_dependency_constraint(
                manifest_path,
                dep_name,
                current_constraint,
                new_version,
            ),
            Self::RubyGems => rubygems::check_dependency_constraint(
                manifest_path,
                dep_name,
                current_constraint,
                new_version,
            ),
        }
    }
}

pub(crate) fn require_on_path(program: &str) -> Result<()> {
    if crate::process::is_on_path(program) {
        Ok(())
    } else {
        Err(SampoError::Release(format!(
            "{program} not found in PATH; install it to regenerate the lockfile, \
             or delete the lockfile to opt out of regeneration"
        )))
    }
}

/// Returns whether `flag` is present in `args`.
///
/// Long `--flag` options also match their `--flag=value` form; short flags must
/// match exactly, since `-y=x` is not valid short syntax.
pub(crate) fn has_flag(args: &[String], flag: &str) -> bool {
    let value_prefix = flag.starts_with("--").then(|| format!("{flag}="));
    args.iter()
        .any(|arg| arg == flag || value_prefix.as_deref().is_some_and(|p| arg.starts_with(p)))
}

/// Whether a publish is a dry run, by Sampo's flag or a forwarded `--dry-run`. A forwarded
/// `--dry-run=false` never talks a requested dry run into a real publish.
pub(crate) fn wants_dry_run(dry_run: bool, extra_args: &[String]) -> bool {
    dry_run
        || extra_args
            .iter()
            .any(|arg| match arg.strip_prefix("--dry-run") {
                Some("") => true,
                Some(rest) => {
                    matches!(rest.strip_prefix('='), Some(value) if !matches!(value, "false" | "0"))
                }
                None => false,
            })
}

/// Resolves `.` and `..` components without touching the filesystem, so two spellings of
/// one directory compare equal.
pub(crate) fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                // Pop only normal components, so a path cannot climb above its root.
                if !matches!(
                    out.components().next_back(),
                    Some(Component::RootDir | Component::Prefix(_))
                ) {
                    out.pop();
                }
            }
            Component::Normal(_) | Component::RootDir | Component::Prefix(_) => out.push(component),
        }
    }
    out
}

/// Computes the byte span of a `RawValue` within the JSON source it was parsed from.
pub(crate) fn raw_span(raw: &RawValue, source: &str) -> Result<(usize, usize)> {
    let slice = raw.get();
    let start = slice
        .as_ptr()
        .addr()
        .checked_sub(source.as_ptr().addr())
        .ok_or_else(|| {
            SampoError::Release(
                "internal error: RawValue is not derived from the provided JSON source".into(),
            )
        })?;
    let end = start + slice.len();
    if end > source.len() {
        return Err(SampoError::Release(
            "internal error: RawValue span exceeds JSON source bounds".into(),
        ));
    }
    Ok((start, end))
}

/// Heuristic: a constraint contains a pre-release tag when a digit is followed by `-`
/// then an alphanumeric character (e.g. `1.0.0-beta`), excluding hyphen-range separators
/// which always have surrounding spaces.
pub(crate) fn constraint_contains_prerelease(constraint: &str) -> bool {
    let bytes = constraint.as_bytes();
    for i in 1..bytes.len().saturating_sub(1) {
        if bytes[i] == b'-' && bytes[i - 1].is_ascii_digit() && bytes[i + 1].is_ascii_alphanumeric()
        {
            return true;
        }
    }
    false
}

/// Maps a command that could not start to `on_missing` when its program is not installed.
pub(crate) fn spawn_error(
    err: std::io::Error,
    on_missing: impl FnOnce() -> SampoError,
) -> SampoError {
    if err.kind() == std::io::ErrorKind::NotFound {
        on_missing()
    } else {
        SampoError::Io(err)
    }
}

pub(crate) fn run_logged(
    cmd: &mut Command,
    on_missing: impl FnOnce() -> SampoError,
) -> Result<ExitStatus> {
    println!("Running: {}", format_command_display(cmd));
    cmd.status().map_err(|err| spawn_error(err, on_missing))
}

pub(crate) fn dry_run_error(package: &PackageInfo, err: SampoError) -> SampoError {
    match err {
        SampoError::Publish(message) => SampoError::Publish(format!(
            "Dry-run publish failed for {}: {}",
            package.display_name(true),
            message
        )),
        other => other,
    }
}

/// Each package gets its own dry run, so the list of packages it could not validate is empty.
fn dry_run_each(
    packages: &[(&PackageInfo, &Path)],
    publish: impl Fn(&Path) -> Result<()>,
) -> Result<Vec<String>> {
    for (package, manifest) in packages {
        publish(manifest).map_err(|err| dry_run_error(package, err))?;
    }
    Ok(Vec::new())
}

/// Formats a command as a `program arg1 arg2` string for logging.
pub(crate) fn format_command_display(cmd: &Command) -> String {
    let mut text = cmd.get_program().to_string_lossy().into_owned();
    for arg in cmd.get_args() {
        text.push(' ');
        text.push_str(&arg.to_string_lossy());
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{format_command_display, has_flag, normalize_path, wants_dry_run};
    use std::path::{Path, PathBuf};
    use std::process::Command;

    #[test]
    fn normalize_path_collapses_segments() {
        let input = Path::new("/a/b/../c/./d");
        let expected = PathBuf::from("/a/c/d");
        assert_eq!(normalize_path(input), expected);
    }

    #[test]
    fn normalize_path_prevents_escaping_root() {
        let input = Path::new("/a/../..");
        let expected = PathBuf::from("/");
        assert_eq!(normalize_path(input), expected);

        let input = Path::new("a/../..");
        let expected = PathBuf::from("");
        assert_eq!(normalize_path(input), expected);
    }

    #[test]
    fn has_flag_matches_long_flags_with_optional_value() {
        assert!(has_flag(&["--yes".to_string()], "--yes"));
        assert!(has_flag(&["--registry=custom".to_string()], "--registry"));
        assert!(!has_flag(&["--registry".to_string()], "--tag"));
    }

    #[test]
    fn has_flag_requires_exact_match_for_short_flags() {
        assert!(has_flag(&["-y".to_string()], "-y"));
        assert!(!has_flag(&["-y=x".to_string()], "-y"));
    }

    #[test]
    fn format_command_display_joins_program_and_args_with_spaces() {
        let mut cmd = Command::new("cargo");
        cmd.arg("publish").arg("--dry-run");
        assert_eq!(format_command_display(&cmd), "cargo publish --dry-run");
    }

    #[test]
    fn wants_dry_run_covers_the_ecosystem_passthrough() {
        let negated = ["--dry-run=false".to_string()];
        assert!(wants_dry_run(true, &[]));
        assert!(wants_dry_run(false, &["--dry-run".to_string()]));
        assert!(wants_dry_run(false, &["--dry-run=true".to_string()]));
        assert!(!wants_dry_run(false, &[]));
        assert!(!wants_dry_run(false, &["--access".to_string()]));
        assert!(!wants_dry_run(false, &["--dry-runner".to_string()]));

        assert!(!wants_dry_run(false, &negated));
        assert!(!wants_dry_run(false, &["--dry-run=0".to_string()]));
        assert!(wants_dry_run(true, &negated));
    }
}
