use crate::adapters::registry::Registry;
use crate::adapters::scan::LazyScan;
use crate::errors::{Result, SampoError, WorkspaceError};
use crate::types::PackageInfo;
use reqwest::StatusCode;
use serde_json::Value as JsonValue;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

mod pip;

const PYPI_API_BASE: &str = "https://pypi.org/pypi";

// PyPI doesn't have strict rate limits for JSON API, but we add a small delay for courtesy
static REGISTRY: Registry = Registry::new("PyPI", Duration::from_millis(200));

pub(super) fn validate_release_plan(
    members: &[PackageInfo],
    new_version_by_id: &BTreeMap<String, String>,
) -> Result<()> {
    pip::validate_release_plan(members, new_version_by_id)
}

/// Stateless adapter for PyPI/pip workspaces.
pub(super) struct PyPIAdapter;

impl PyPIAdapter {
    pub(super) fn can_discover(&self, root: &Path) -> bool {
        pip::can_discover(root)
    }

    pub(super) fn can_discover_scanned(&self, scan: &LazyScan) -> bool {
        pip::can_discover_scanned(scan)
    }

    pub(super) fn discover(
        &self,
        root: &Path,
    ) -> std::result::Result<Vec<PackageInfo>, WorkspaceError> {
        pip::discover(root)
    }

    pub(super) fn discover_scanned(
        &self,
        scan: &LazyScan,
    ) -> std::result::Result<Vec<PackageInfo>, WorkspaceError> {
        pip::discover_scanned(scan)
    }

    pub(super) fn manifest_path(&self, package_dir: &Path) -> PathBuf {
        pip::manifest_path(package_dir)
    }

    pub(super) fn is_publishable(&self, manifest_path: &Path) -> Result<bool> {
        pip::is_publishable(manifest_path)
    }

    pub(super) fn queries_registry(&self, manifest_path: &Path) -> bool {
        !pip::has_private_publish_index(manifest_path)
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
                "Package name cannot be empty when checking PyPI registry".into(),
            ));
        }

        // A package routed to a private uv index isn't on public PyPI; querying
        // there risks a false positive from a same-named public package.
        if let Some(path) = manifest_path
            && !self.queries_registry(path)
        {
            return Ok(false);
        }

        let client = REGISTRY.client()?;

        // PyPI uses normalized package names (lowercase, hyphens instead of underscores)
        let normalized_name = normalize_package_name(name);
        let url = format!("{}/{}/json", PYPI_API_BASE, normalized_name);
        REGISTRY.throttle();

        let response = client.get(&url).send().map_err(|e| {
            SampoError::Publish(format!(
                "failed to query PyPI registry for '{}': {}",
                name, e
            ))
        })?;

        let status_code = response.status();
        match status_code {
            StatusCode::OK => {
                let body = response.text().map_err(|e| {
                    SampoError::Publish(format!("failed to read PyPI response: {}", e))
                })?;
                let json: JsonValue = serde_json::from_str(&body)
                    .map_err(|e| SampoError::Publish(format!("invalid JSON from PyPI: {}", e)))?;

                // Check if the specific version exists in the releases
                let releases = json
                    .get("releases")
                    .and_then(JsonValue::as_object)
                    .ok_or_else(|| {
                        SampoError::Publish(format!(
                            "PyPI response for '{}' is missing a 'releases' object",
                            name
                        ))
                    })?;

                Ok(releases.contains_key(version))
            }
            StatusCode::NOT_FOUND => Ok(false),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(SampoError::Publish(format!(
                "PyPI registry returned {} for '{}@{}'; authentication may be required",
                status_code, name, version
            ))),
            _ => Err(REGISTRY.status_error(response, name, version)),
        }
    }

    pub(super) fn publish(
        &self,
        manifest_path: &Path,
        dry_run: bool,
        extra_args: &[String],
    ) -> Result<()> {
        pip::publish(manifest_path, dry_run, extra_args)
    }

    pub(super) fn regenerate_lockfile(&self, workspace_root: &Path) -> Result<()> {
        pip::regenerate_lockfile(workspace_root)
    }
}

pub(super) fn check_dependency_constraint(
    manifest_path: &Path,
    dep_name: &str,
    _current_constraint: &str,
    new_version: &str,
) -> Result<crate::types::ConstraintCheckResult> {
    use crate::types::ConstraintCheckResult;

    let text = fs::read_to_string(manifest_path)
        .map_err(|e| SampoError::Io(crate::errors::io_error_with_path(e, manifest_path)))?;

    let constraint = match pip::find_dependency_constraint(&text, dep_name)? {
        Some(c) => c,
        None => {
            return Ok(ConstraintCheckResult::Skipped {
                reason: format!("dependency '{}' not found in manifest", dep_name),
            });
        }
    };

    pip::check_pep440_constraint(&constraint, new_version)
}

/// Normalize a Python package name according to PEP 503.
/// Converts to lowercase and replaces underscores/dots with hyphens.
fn normalize_package_name(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .map(|c| if c == '_' || c == '.' { '-' } else { c })
        .collect()
}

/// Update a pyproject.toml manifest with a new package version and refreshed dependency requirements.
pub fn update_manifest_versions(
    manifest_path: &Path,
    input: &str,
    new_pkg_version: Option<&str>,
    new_version_by_name: &BTreeMap<String, String>,
) -> Result<(String, Vec<(String, String)>)> {
    pip::update_manifest_versions(manifest_path, input, new_pkg_version, new_version_by_name)
}

#[cfg(test)]
mod pypi_tests;
