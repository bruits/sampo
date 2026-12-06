use crate::adapters::registry::Registry;
use crate::adapters::run_logged;
use crate::adapters::scan::LazyScan;
use crate::errors::{Result, SampoError, WorkspaceError};
use crate::process::command;
use crate::types::{ConstraintCheckResult, PackageInfo};
use reqwest::StatusCode;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

mod gemspec;

const RUBYGEMS_API_BASE: &str = "https://rubygems.org/api/v2/rubygems";

// rubygems.org allows 10 API requests per second per IP; stay well under it.
static REGISTRY: Registry = Registry::new("RubyGems", Duration::from_millis(200));

/// Stateless adapter for Ruby gems, published to rubygems.org with Bundler lockfiles.
pub(super) struct RubyGemsAdapter;

impl RubyGemsAdapter {
    pub(super) fn can_discover_scanned(&self, scan: &LazyScan) -> bool {
        gemspec::can_discover_scanned(scan)
    }

    pub(super) fn discover_scanned(
        &self,
        scan: &LazyScan,
    ) -> std::result::Result<Vec<PackageInfo>, WorkspaceError> {
        gemspec::discover_scanned(scan)
    }

    pub(super) fn manifest_path(&self, package_dir: &Path) -> PathBuf {
        gemspec::manifest_path(package_dir)
    }

    pub(super) fn is_publishable(&self, manifest_path: &Path) -> Result<bool> {
        gemspec::is_publishable(manifest_path)
    }

    pub(super) fn queries_registry(&self, manifest_path: &Path) -> bool {
        gemspec::private_push_host(manifest_path).is_none()
    }

    pub(super) fn version_exists(
        &self,
        package_name: &str,
        version: &str,
        manifest_path: Option<&Path>,
    ) -> Result<bool> {
        let name = package_name.trim();
        if name.is_empty() {
            return Err(SampoError::Publish(
                "Package name cannot be empty when checking the RubyGems registry".into(),
            ));
        }

        // `allowed_push_host` sends `gem push` to a private gem server, where rubygems.org
        // knows nothing of the gem; querying there risks a false positive from a same-named
        // public gem.
        let published = match manifest_path {
            Some(path) if !self.queries_registry(path) => return Ok(false),
            Some(path) => gemspec::published_version(path, version),
            None => gemspec::semver_to_gem(version),
        };

        let client = REGISTRY.client()?;

        let url = format!("{RUBYGEMS_API_BASE}/{name}/versions/{published}.json");
        REGISTRY.throttle();

        let response = client.get(&url).send().map_err(|e| {
            SampoError::Publish(format!(
                "failed to query the RubyGems registry for '{}': {}",
                name, e
            ))
        })?;

        let status_code = response.status();
        match status_code {
            StatusCode::OK => Ok(true),
            StatusCode::NOT_FOUND => Ok(false),
            _ => Err(REGISTRY.status_error(response, name, &published)),
        }
    }

    /// A dry run stops after `gem build`. `rake release` is avoided: it tags and pushes git
    /// itself, which Sampo already does.
    pub(super) fn publish(
        &self,
        manifest_path: &Path,
        dry_run: bool,
        extra_args: &[String],
    ) -> Result<()> {
        let gem_dir = manifest_path.parent().ok_or_else(|| {
            SampoError::Publish(format!(
                "Gemspec {} does not have a parent directory",
                manifest_path.display()
            ))
        })?;
        let file_name = manifest_path.file_name().ok_or_else(|| {
            SampoError::Publish(format!(
                "Gemspec {} has no file name",
                manifest_path.display()
            ))
        })?;

        // The built file is named with RubyGems' own version spelling, so name it ourselves.
        let out_dir = tempfile::tempdir()?;
        let gem_file = out_dir.path().join("package.gem");

        let mut build = command("gem");
        build
            .current_dir(gem_dir)
            .arg("build")
            .arg(file_name)
            .arg("--output")
            .arg(&gem_file);
        run_gem(&mut build, manifest_path)?;

        if dry_run {
            return Ok(());
        }

        let mut push = command("gem");
        push.current_dir(gem_dir)
            .arg("push")
            .arg(&gem_file)
            .args(extra_args);
        run_gem(&mut push, manifest_path)
    }

    pub(super) fn regenerate_lockfile(&self, workspace_root: &Path) -> Result<()> {
        // Plain `bundle lock` keeps every third-party pin it can and, since Bundler
        // 2.4.21, ignores frozen and deployment mode; `--local` would fail on a lock that
        // lacks a pin for a registry gem that is not installed.
        for dir in gemspec::gemfile_lock_dirs(workspace_root) {
            println!("Regenerating Gemfile.lock in {}…", dir.display());
            let mut cmd = command("bundle");
            cmd.arg("lock").current_dir(&dir);

            let status = run_logged(&mut cmd, || {
                SampoError::Release(
                    "bundle not found in PATH; install Bundler to regenerate Gemfile.lock"
                        .to_string(),
                )
            })?;

            if !status.success() {
                return Err(SampoError::Release(format!(
                    "bundle lock failed in {} with status {}",
                    dir.display(),
                    status
                )));
            }

            println!("Gemfile.lock updated.");
        }

        Ok(())
    }
}

fn run_gem(cmd: &mut std::process::Command, manifest_path: &Path) -> Result<()> {
    let status = run_logged(cmd, || {
        SampoError::Publish(
            "gem not found in PATH; ensure Ruby and RubyGems are installed to publish gems"
                .to_string(),
        )
    })?;

    if !status.success() {
        let subcommand = cmd
            .get_args()
            .next()
            .map(|arg| arg.to_string_lossy().into_owned())
            .unwrap_or_default();
        return Err(SampoError::Publish(format!(
            "gem {} failed for {} with status {}",
            subcommand,
            manifest_path.display(),
            status
        )));
    }

    Ok(())
}

/// Write version constants once every gemspec is rewritten. See
/// [`crate::adapters::PackageAdapter::finalize_workspace_roots`].
pub(super) fn finalize_version_files(
    members: &[PackageInfo],
    new_version_by_id: &BTreeMap<String, String>,
) -> Result<()> {
    gemspec::finalize_version_files(members, new_version_by_id)
}

pub(super) fn check_dependency_constraint(
    manifest_path: &Path,
    dep_name: &str,
    _current_constraint: &str,
    new_version: &str,
) -> Result<ConstraintCheckResult> {
    gemspec::check_dependency_constraint(manifest_path, dep_name, new_version)
}

/// Update a gemspec's literal version and its requirements on sibling gems.
pub fn update_manifest_versions(
    manifest_path: &Path,
    input: &str,
    new_pkg_version: Option<&str>,
    new_version_by_name: &BTreeMap<String, String>,
) -> Result<(String, Vec<(String, String)>)> {
    gemspec::update_manifest_versions(manifest_path, input, new_pkg_version, new_version_by_name)
}

#[cfg(test)]
mod rubygems_tests;
