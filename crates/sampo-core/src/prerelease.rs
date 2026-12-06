use crate::adapters::PackageAdapter;
use crate::config::Config;
use crate::discover_workspace;
use crate::errors::{Result, SampoError};
use crate::mirror::{mirrored_groups, validate_mirrors};
use crate::release::{
    merge_overlapping_groups, parse_version_string, preflight_lockfile_tools, regenerate_lockfile,
    restore_prerelease_changesets,
};
use crate::types::{
    PackageInfo, PackageSpecifier, SpecResolution, Workspace, format_ambiguity_options,
};
use semver::{BuildMetadata, Prerelease};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Represents a version change applied to a package manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionChange {
    pub name: String,
    pub old_version: String,
    pub new_version: String,
}

/// Enter pre-release mode for the selected packages with the provided label.
pub fn enter_prerelease(
    root: &Path,
    packages: &[String],
    label: &str,
) -> Result<Vec<VersionChange>> {
    let workspace = discover_workspace(root)?;
    let (changes, new_version_by_id) = plan_entry(&workspace, packages, label)?;
    if new_version_by_id.is_empty() {
        return Ok(Vec::new());
    }

    apply_version_updates(&workspace, &new_version_by_id)?;
    Ok(changes)
}

/// Report whether entering `label` would be accepted, without writing anything.
///
/// The verdict survives a label switch's rollback, since entering strips any existing
/// pre-release before applying the label. It is only as fresh as `workspace`:
/// re-discover after writing manifests.
pub fn validate_prerelease_entry(
    workspace: &Workspace,
    packages: &[String],
    label: &str,
) -> Result<()> {
    let (_, new_version_by_id) = plan_entry(workspace, packages, label)?;
    if new_version_by_id.is_empty() {
        return Ok(());
    }

    validate_version_updates(workspace, &new_version_by_id)
}

/// The version changes entering `label` would make, shared so entry and validation agree.
fn plan_entry(
    workspace: &Workspace,
    packages: &[String],
    label: &str,
) -> Result<(Vec<VersionChange>, BTreeMap<String, String>)> {
    let targets = resolve_targets(workspace, packages)?;
    let prerelease = validate_label(label)?;
    plan_enter_updates(&targets, &prerelease)
}

/// Exit pre-release mode for the selected packages, restoring stable versions.
pub fn exit_prerelease(root: &Path, packages: &[String]) -> Result<Vec<VersionChange>> {
    let workspace = discover_workspace(root)?;
    let targets = resolve_targets(&workspace, packages)?;

    let (changes, new_version_by_id) = plan_exit_updates(&targets)?;
    if new_version_by_id.is_empty() {
        return Ok(Vec::new());
    }

    apply_version_updates(&workspace, &new_version_by_id)?;
    Ok(changes)
}

/// Restore any preserved changesets from a prior pre-release phase back into the
/// workspace changeset directory.
///
/// Returns the number of files moved. When no preserved changesets are present,
/// the function behaves as a no-op.
pub fn restore_preserved_changesets(root: &Path) -> Result<usize> {
    let prerelease_dir = root.join(".sampo").join("prerelease");
    if !prerelease_dir.exists() {
        return Ok(0);
    }

    let changesets_dir = root.join(".sampo").join("changesets");
    let mut preserved = 0usize;

    for entry in fs::read_dir(&prerelease_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
            continue;
        }
        preserved += 1;
    }

    if preserved == 0 {
        return Ok(0);
    }

    restore_prerelease_changesets(&prerelease_dir, &changesets_dir)?;
    Ok(preserved)
}

fn resolve_targets<'a>(
    workspace: &'a Workspace,
    packages: &[String],
) -> Result<Vec<&'a PackageInfo>> {
    if packages.is_empty() {
        return Err(SampoError::Prerelease(
            "At least one package must be specified.".to_string(),
        ));
    }

    let config = Config::load(&workspace.root)?;
    let parents = validate_mirrors(workspace, &config)?;

    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut targets = Vec::new();

    for raw in packages {
        let spec = PackageSpecifier::parse(raw).map_err(|reason| {
            SampoError::Prerelease(format!("Invalid package reference '{}': {}", raw, reason))
        })?;

        let info = match workspace.resolve_specifier(&spec) {
            SpecResolution::Match(info) => info,
            SpecResolution::NotFound { query } => {
                return Err(SampoError::NotFound(format!(
                    "Package '{}' not found in workspace",
                    query.display()
                )));
            }
            SpecResolution::Ambiguous { query, matches } => {
                let options = format_ambiguity_options(&matches);
                return Err(SampoError::Prerelease(format!(
                    "Package '{}' is ambiguous. Disambiguate using one of: {}.",
                    query.base_name(),
                    options
                )));
            }
        };

        let identifier = info.canonical_identifier().to_string();
        if let Some(parent) = parents.get(&identifier) {
            return Err(SampoError::Prerelease(format!(
                "Package '{identifier}' mirrors '{parent}'. Name '{parent}' instead."
            )));
        }
        if seen.insert(identifier) {
            targets.push(info);
        }
    }

    // A module whose version is inherited from another manifest cannot move on its own,
    // and a mirror carries its parent's version, so pull their whole group in. Merging
    // first keeps multi-level chains together.
    let mut groups = PackageAdapter::implicit_fixed_groups(workspace);
    groups.extend(mirrored_groups(workspace, &config)?);
    let coupled: BTreeSet<String> = merge_overlapping_groups(groups)
        .into_iter()
        .filter(|group| group.iter().any(|id| seen.contains(id)))
        .flatten()
        .collect();

    for info in &workspace.members {
        let identifier = info.canonical_identifier().to_string();
        if coupled.contains(&identifier) && seen.insert(identifier) {
            targets.push(info);
        }
    }

    targets.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(targets)
}

fn validate_label(label: &str) -> Result<Prerelease> {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return Err(SampoError::Prerelease(
            "Pre-release label cannot be empty.".to_string(),
        ));
    }

    let has_non_numeric = trimmed
        .split('.')
        .any(|segment| segment.chars().any(|ch| !ch.is_ascii_digit()));
    if !has_non_numeric {
        return Err(SampoError::Prerelease(
            "Pre-release label must contain at least one non-numeric identifier.".to_string(),
        ));
    }

    Prerelease::new(trimmed).map_err(|err| {
        SampoError::Prerelease(format!("Invalid pre-release label '{}': {err}", trimmed))
    })
}

fn plan_enter_updates(
    targets: &[&PackageInfo],
    prerelease: &Prerelease,
) -> Result<(Vec<VersionChange>, BTreeMap<String, String>)> {
    let mut changes = Vec::new();
    let mut new_version_by_id: BTreeMap<String, String> = BTreeMap::new();

    for info in targets {
        let version = parse_version_string(&info.version).map_err(|err| {
            SampoError::Prerelease(format!(
                "Invalid semantic version for package '{}': {}",
                info.name, err
            ))
        })?;

        let mut base = version.clone();
        base.pre = Prerelease::EMPTY;
        base.build = BuildMetadata::EMPTY;

        let mut updated = base.clone();
        updated.pre = prerelease.clone();
        let new_version = updated.to_string();

        if new_version == info.version {
            continue;
        }

        new_version_by_id.insert(info.canonical_identifier().to_string(), new_version.clone());
        changes.push(VersionChange {
            name: info.name.clone(),
            old_version: info.version.clone(),
            new_version,
        });
    }

    Ok((changes, new_version_by_id))
}

fn plan_exit_updates(
    targets: &[&PackageInfo],
) -> Result<(Vec<VersionChange>, BTreeMap<String, String>)> {
    let mut changes = Vec::new();
    let mut new_version_by_id: BTreeMap<String, String> = BTreeMap::new();

    for info in targets {
        let version = parse_version_string(&info.version).map_err(|err| {
            SampoError::Prerelease(format!(
                "Invalid semantic version for package '{}': {}",
                info.name, err
            ))
        })?;

        if version.pre.is_empty() {
            continue;
        }

        let mut stable = version.clone();
        stable.pre = Prerelease::EMPTY;
        stable.build = BuildMetadata::EMPTY;
        let new_version = stable.to_string();

        if new_version == info.version {
            continue;
        }

        new_version_by_id.insert(info.canonical_identifier().to_string(), new_version.clone());
        changes.push(VersionChange {
            name: info.name.clone(),
            old_version: info.version.clone(),
            new_version,
        });
    }

    Ok((changes, new_version_by_id))
}

/// `sampo pre` owns the whole run, so adapter failures surface under its own variant.
fn to_prerelease(err: SampoError) -> SampoError {
    match err {
        SampoError::Release(msg) => SampoError::Prerelease(msg),
        other => other,
    }
}

/// Reject an unsatisfiable plan before writing anything: manifests are written one at a
/// time, so failing mid-loop leaves earlier ones pinning a version never published.
fn validate_version_updates(
    workspace: &Workspace,
    new_version_by_id: &BTreeMap<String, String>,
) -> Result<()> {
    PackageAdapter::validate_release_plan(workspace, new_version_by_id).map_err(to_prerelease)
}

fn apply_version_updates(
    workspace: &Workspace,
    new_version_by_id: &BTreeMap<String, String>,
) -> Result<()> {
    validate_version_updates(workspace, new_version_by_id)?;

    let versions_by_kind = PackageAdapter::versions_by_kind(workspace, new_version_by_id);
    let updated_kinds = versions_by_kind.keys().copied().collect();
    preflight_lockfile_tools(workspace, &updated_kinds).map_err(to_prerelease)?;

    for info in &workspace.members {
        let Some(versions) = versions_by_kind.get(&info.kind) else {
            continue;
        };
        let adapter = PackageAdapter::from_kind(info.kind);
        let manifest_path = adapter.manifest_path(&info.path);
        let original = fs::read_to_string(&manifest_path)?;
        let new_pkg_version = versions.get(&info.name).map(String::as_str);

        let (updated, _deps) = adapter
            .update_manifest_versions(&manifest_path, &original, new_pkg_version, versions)
            .map_err(to_prerelease)?;

        if updated != original {
            fs::write(&manifest_path, updated)?;
        }
    }

    PackageAdapter::finalize_workspace_roots(workspace, new_version_by_id)
        .map_err(to_prerelease)?;

    regenerate_lockfile(workspace, &updated_kinds).map_err(to_prerelease)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn init_workspace() -> tempfile::TempDir {
        let temp = tempdir().unwrap();
        let root = temp.path();

        // Create .sampo/ directory (required for discover_workspace)
        fs::create_dir_all(root.join(".sampo")).unwrap();

        fs::create_dir_all(root.join("crates/foo")).unwrap();
        fs::create_dir_all(root.join("crates/bar")).unwrap();

        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers=[\"crates/*\"]\n",
        )
        .unwrap();

        write_manifest(&root.join("crates/foo"), "foo", "0.1.0");
        write_manifest(&root.join("crates/bar"), "bar", "0.1.0");

        temp
    }

    fn write_manifest(path: &Path, name: &str, version: &str) {
        fs::create_dir_all(path.join("src")).unwrap();
        fs::write(
            path.join("Cargo.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\n"),
        )
        .unwrap();
        fs::write(path.join("src/lib.rs"), "pub fn __sampo_test_marker() {}\n").unwrap();
    }

    fn append_dependency(path: &Path, dep: &str, dep_version: &str) {
        let manifest_path = path.join("Cargo.toml");
        let current = fs::read_to_string(&manifest_path).unwrap();
        fs::write(
            &manifest_path,
            format!(
                "{}\n[dependencies]\n{dep} = {{ path = \"../{dep}\", version = \"{dep_version}\" }}\n",
                current.trim_end()
            ),
        )
        .unwrap();
    }

    #[test]
    fn enter_sets_prerelease_label_and_updates_dependents() {
        let temp = init_workspace();
        let root = temp.path();

        write_manifest(&root.join("crates/foo"), "foo", "1.2.3");
        write_manifest(&root.join("crates/bar"), "bar", "0.1.0");
        append_dependency(&root.join("crates/bar"), "foo", "1.2.3");

        let updates = enter_prerelease(root, &[String::from("foo")], "alpha").unwrap();
        assert_eq!(
            updates,
            vec![VersionChange {
                name: "foo".to_string(),
                old_version: "1.2.3".to_string(),
                new_version: "1.2.3-alpha".to_string(),
            }]
        );

        let foo_manifest = fs::read_to_string(root.join("crates/foo/Cargo.toml")).unwrap();
        assert!(
            foo_manifest.contains("version = \"1.2.3-alpha\"")
                || foo_manifest.contains("version=\"1.2.3-alpha\"")
        );

        let bar_manifest = fs::read_to_string(root.join("crates/bar/Cargo.toml")).unwrap();
        assert!(
            bar_manifest.contains("version = \"1.2.3-alpha\"")
                || bar_manifest.contains("version=\"1.2.3-alpha\"")
        );
    }

    #[test]
    fn enter_switches_between_labels() {
        let temp = init_workspace();
        let root = temp.path();

        write_manifest(&root.join("crates/foo"), "foo", "1.0.0-beta.3");

        let updates = enter_prerelease(root, &[String::from("foo")], "alpha").unwrap();
        assert_eq!(
            updates,
            vec![VersionChange {
                name: "foo".to_string(),
                old_version: "1.0.0-beta.3".to_string(),
                new_version: "1.0.0-alpha".to_string(),
            }]
        );

        let foo_manifest = fs::read_to_string(root.join("crates/foo/Cargo.toml")).unwrap();
        assert!(foo_manifest.contains("1.0.0-alpha"));
    }

    #[test]
    fn enter_rejects_numeric_only_label() {
        let temp = init_workspace();
        let root = temp.path();

        write_manifest(&root.join("crates/foo"), "foo", "0.1.0");

        let err = enter_prerelease(root, &[String::from("foo")], "123").unwrap_err();
        match err {
            SampoError::Prerelease(msg) => {
                assert!(msg.contains("non-numeric"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn validating_an_entry_answers_without_writing() {
        let temp = init_workspace();
        let root = temp.path();
        let before = fs::read_to_string(root.join("crates/foo/Cargo.toml")).unwrap();

        let workspace = discover_workspace(root).unwrap();
        let err = validate_prerelease_entry(&workspace, &[String::from("foo")], "123").unwrap_err();
        match err {
            SampoError::Prerelease(msg) => {
                assert!(msg.contains("non-numeric"));
            }
            other => panic!("unexpected error: {other:?}"),
        }

        validate_prerelease_entry(&workspace, &[String::from("foo")], "alpha")
            .expect("a valid entry must be accepted");

        assert_eq!(
            fs::read_to_string(root.join("crates/foo/Cargo.toml")).unwrap(),
            before,
            "validation must never write a manifest"
        );
    }

    #[test]
    fn exit_clears_prerelease_and_updates_dependents() {
        let temp = init_workspace();
        let root = temp.path();

        write_manifest(&root.join("crates/foo"), "foo", "2.3.4-alpha.5");
        write_manifest(&root.join("crates/bar"), "bar", "0.2.0");
        append_dependency(&root.join("crates/bar"), "foo", "2.3.4-alpha.5");

        let updates = exit_prerelease(root, &[String::from("foo")]).unwrap();
        assert_eq!(
            updates,
            vec![VersionChange {
                name: "foo".to_string(),
                old_version: "2.3.4-alpha.5".to_string(),
                new_version: "2.3.4".to_string(),
            }]
        );

        let foo_manifest = fs::read_to_string(root.join("crates/foo/Cargo.toml")).unwrap();
        assert!(
            foo_manifest.contains("version = \"2.3.4\"")
                || foo_manifest.contains("version=\"2.3.4\"")
        );

        let bar_manifest = fs::read_to_string(root.join("crates/bar/Cargo.toml")).unwrap();
        assert!(
            bar_manifest.contains("version = \"2.3.4\"")
                || bar_manifest.contains("version=\"2.3.4\"")
        );
    }

    #[test]
    fn enter_and_exit_carry_exact_pins_along() {
        let temp = init_workspace();
        let root = temp.path();

        write_manifest(&root.join("crates/foo"), "foo", "1.2.3");
        write_manifest(&root.join("crates/bar"), "bar", "0.1.0");
        append_dependency(&root.join("crates/bar"), "foo", "=1.2.3");

        enter_prerelease(root, &[String::from("foo")], "alpha").unwrap();
        let bar_manifest = fs::read_to_string(root.join("crates/bar/Cargo.toml")).unwrap();
        assert!(
            bar_manifest.contains("version = \"=1.2.3-alpha\""),
            "{bar_manifest}"
        );

        exit_prerelease(root, &[String::from("foo")]).unwrap();
        let bar_manifest = fs::read_to_string(root.join("crates/bar/Cargo.toml")).unwrap();
        assert!(
            bar_manifest.contains("version = \"=1.2.3\""),
            "{bar_manifest}"
        );
    }

    #[test]
    fn enter_and_exit_leave_a_same_name_package_of_another_ecosystem_alone() {
        // Each package's own version and the pin its dependent holds, as JSON pointers.
        let cases = [
            (
                "cargo/foo",
                ("crates/foo/Cargo.toml", "/package/version"),
                ("crates/bar/Cargo.toml", "/dependencies/foo/version"),
                ("1.0.0", "=1.0.0"),
                ["packages/foo/package.json", "packages/baz/package.json"],
            ),
            (
                "npm/foo",
                ("packages/foo/package.json", "/version"),
                ("packages/baz/package.json", "/dependencies/foo"),
                ("2.0.0", "2.0.0"),
                ["crates/foo/Cargo.toml", "crates/bar/Cargo.toml"],
            ),
        ];
        for (package, own, dependent, (version, pin), other) in cases {
            let temp = init_workspace();
            let root = temp.path();
            write_manifest(&root.join("crates/foo"), "foo", "1.0.0");
            append_dependency(&root.join("crates/bar"), "foo", "=1.0.0");
            fs::write(
                root.join("package.json"),
                r#"{"name":"root","private":true,"workspaces":["packages/*"]}"#,
            )
            .unwrap();
            for (name, manifest) in [
                ("foo", r#"{"name":"foo","version":"2.0.0"}"#),
                (
                    "baz",
                    r#"{"name":"baz","version":"0.1.0","dependencies":{"foo":"2.0.0"}}"#,
                ),
            ] {
                fs::create_dir_all(root.join("packages").join(name)).unwrap();
                fs::write(
                    root.join("packages").join(name).join("package.json"),
                    manifest,
                )
                .unwrap();
            }
            let read = |path: &str| fs::read_to_string(root.join(path)).unwrap();
            let field = |(path, pointer): (&str, &str)| {
                let manifest: serde_json::Value = if path.ends_with(".toml") {
                    serde_json::to_value(toml::from_str::<toml::Value>(&read(path)).unwrap())
                        .unwrap()
                } else {
                    serde_json::from_str(&read(path)).unwrap()
                };
                manifest
                    .pointer(pointer)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_string()
            };
            let other_before = other.map(read);
            let package = [package.to_string()];

            enter_prerelease(root, &package, "alpha").unwrap();
            assert_eq!(field(own), format!("{version}-alpha"), "{package:?}");
            assert_eq!(field(dependent), format!("{pin}-alpha"), "{package:?}");
            assert_eq!(other.map(read), other_before, "entering {package:?}");

            exit_prerelease(root, &package).unwrap();
            assert_eq!(field(own), version, "{package:?}");
            assert_eq!(field(dependent), pin, "{package:?}");
            assert_eq!(other.map(read), other_before, "exiting {package:?}");
        }
    }

    #[test]
    fn enter_and_exit_read_scoped_npm_names_without_the_ecosystem_prefix() {
        let temp = tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join(".sampo")).unwrap();
        fs::write(
            root.join("package.json"),
            r#"{"name":"@acme/a","version":"1.0.0"}"#,
        )
        .unwrap();
        let packages = [String::from("@acme/a")];

        let entered = enter_prerelease(root, &packages, "alpha").unwrap();
        assert_eq!(entered[0].new_version, "1.0.0-alpha");

        let exited = exit_prerelease(root, &packages).unwrap();
        assert_eq!(exited[0].new_version, "1.0.0");
    }

    #[test]
    fn restore_preserved_changesets_moves_files() {
        let temp = init_workspace();
        let root = temp.path();

        let prerelease_dir = root.join(".sampo/prerelease");
        fs::create_dir_all(&prerelease_dir).unwrap();
        fs::write(prerelease_dir.join("change.md"), "---\nfoo: minor\n---\n").unwrap();

        let restored = restore_preserved_changesets(root).unwrap();
        assert_eq!(restored, 1);

        let changesets_dir = root.join(".sampo/changesets");
        let restored_entries = fs::read_dir(&changesets_dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(restored_entries.len(), 1);
        assert!(
            restored_entries[0]
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("change")
        );

        let remaining = fs::read_dir(&prerelease_dir).unwrap().collect::<Vec<_>>();
        assert!(remaining.is_empty());
    }

    #[test]
    fn enter_preserves_workspace_version_inheritance_and_updates_root() {
        let temp = tempdir().unwrap();
        let root = temp.path();

        fs::create_dir_all(root.join(".sampo")).unwrap();
        fs::create_dir_all(root.join("crates/foo/src")).unwrap();
        fs::create_dir_all(root.join("crates/bar/src")).unwrap();

        fs::write(
            root.join("Cargo.toml"),
            r#"[workspace]
members = ["crates/*"]

[workspace.package]
version = "1.0.0"

[workspace.dependencies]
foo = { version = "1.0.0", path = "crates/foo" }
bar = { version = "1.0.0", path = "crates/bar" }
"#,
        )
        .unwrap();

        fs::write(
            root.join("crates/foo/Cargo.toml"),
            "[package]\nname = \"foo\"\nversion.workspace = true\n",
        )
        .unwrap();
        fs::write(root.join("crates/foo/src/lib.rs"), "").unwrap();

        fs::write(
            root.join("crates/bar/Cargo.toml"),
            "[package]\nname = \"bar\"\nversion.workspace = true\n\n[dependencies]\nfoo = { workspace = true }\n",
        )
        .unwrap();
        fs::write(root.join("crates/bar/src/lib.rs"), "").unwrap();

        let updates = enter_prerelease(root, &[String::from("foo")], "alpha").unwrap();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].new_version, "1.0.0-alpha");

        let foo_manifest = fs::read_to_string(root.join("crates/foo/Cargo.toml")).unwrap();
        let foo_doc = foo_manifest
            .parse::<toml_edit::DocumentMut>()
            .expect("foo Cargo.toml should be valid TOML");
        assert!(
            foo_doc["package"]["version"]["workspace"]
                .as_bool()
                .unwrap_or(false),
            "foo's version.workspace inheritance was clobbered: {foo_manifest}"
        );

        let root_manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
        assert!(
            root_manifest.contains("version = \"1.0.0-alpha\""),
            "root workspace version was not updated: {root_manifest}"
        );

        let doc = root_manifest
            .parse::<toml_edit::DocumentMut>()
            .expect("root Cargo.toml should be valid TOML");
        let ws_dep_foo_version = doc["workspace"]["dependencies"]["foo"]["version"]
            .as_str()
            .expect("workspace.dependencies.foo.version should exist");
        assert_eq!(
            ws_dep_foo_version, "1.0.0-alpha",
            "root workspace deps not updated: {root_manifest}"
        );
    }

    #[test]
    fn enter_and_exit_rewrite_a_gem_version_constant() {
        let temp = tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join(".sampo")).unwrap();
        fs::create_dir_all(root.join("lib/core")).unwrap();
        fs::write(
            root.join("core.gemspec"),
            "require_relative \"lib/core/version\"\nGem::Specification.new do |spec|\n  \
             spec.name = \"core\"\n  spec.version = Core::VERSION\nend\n",
        )
        .unwrap();
        let version_rb = root.join("lib/core/version.rb");
        fs::write(&version_rb, "module Core\n  VERSION = \"1.0.0\"\nend\n").unwrap();

        enter_prerelease(root, &["rubygems/core".to_string()], "alpha").unwrap();
        assert_eq!(
            fs::read_to_string(&version_rb).unwrap(),
            "module Core\n  VERSION = \"1.0.0.alpha\"\nend\n"
        );

        exit_prerelease(root, &["rubygems/core".to_string()]).unwrap();
        assert_eq!(
            fs::read_to_string(&version_rb).unwrap(),
            "module Core\n  VERSION = \"1.0.0\"\nend\n"
        );
    }

    /// A reactor rooted at `parent`, with `core` inheriting its version and `api`
    /// carrying its own while pinning `core`. `api` sorts first, so it is what a
    /// mid-loop failure would corrupt.
    fn init_maven_reactor() -> tempfile::TempDir {
        let temp = tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join(".sampo")).unwrap();

        fs::write(
            root.join("pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>parent</artifactId>\n  <version>1.0.0</version>\n  <packaging>pom</packaging>\n  <modules>\n    <module>api</module>\n    <module>core</module>\n  </modules>\n</project>\n",
        )
        .unwrap();

        fs::create_dir_all(root.join("core")).unwrap();
        fs::write(
            root.join("core/pom.xml"),
            "<project>\n  <parent>\n    <groupId>com.example</groupId>\n    <artifactId>parent</artifactId>\n    <version>1.0.0</version>\n  </parent>\n  <artifactId>core</artifactId>\n</project>\n",
        )
        .unwrap();

        fs::create_dir_all(root.join("api")).unwrap();
        fs::write(
            root.join("api/pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>api</artifactId>\n  <version>1.0.0</version>\n  <dependencies>\n    <dependency>\n      <groupId>com.example</groupId>\n      <artifactId>core</artifactId>\n      <version>1.0.0</version>\n    </dependency>\n  </dependencies>\n</project>\n",
        )
        .unwrap();

        temp
    }

    #[test]
    fn enter_pulls_maven_parent_in_with_its_inheriting_module() {
        let temp = init_maven_reactor();
        let root = temp.path();

        let changes =
            enter_prerelease(root, &["maven/com.example/core".to_string()], "alpha").unwrap();

        // The module has no <version> of its own to carry the label, so naming it alone
        // has to move the parent too.
        let moved: Vec<&str> = changes.iter().map(|c| c.name.as_str()).collect();
        assert!(
            moved.contains(&"com.example/parent"),
            "parent not pulled in: {moved:?}"
        );
        assert!(
            fs::read_to_string(root.join("pom.xml"))
                .unwrap()
                .contains("<version>1.0.0-alpha</version>")
        );
        assert!(
            fs::read_to_string(root.join("core/pom.xml"))
                .unwrap()
                .contains("<version>1.0.0-alpha</version>")
        );
    }

    #[test]
    fn exit_pulls_maven_parent_in_with_its_inheriting_module() {
        let temp = init_maven_reactor();
        let root = temp.path();

        enter_prerelease(root, &["maven/com.example/core".to_string()], "alpha").unwrap();
        exit_prerelease(root, &["maven/com.example/core".to_string()]).unwrap();

        // Exiting skips packages already stable, so without the parent in the batch
        // there is no way back out of pre-release.
        assert!(
            fs::read_to_string(root.join("pom.xml"))
                .unwrap()
                .contains("<version>1.0.0</version>")
        );
        let core = fs::read_to_string(root.join("core/pom.xml")).unwrap();
        assert!(
            !core.contains("alpha"),
            "module left in pre-release: {core}"
        );
    }

    #[test]
    fn enter_leaves_every_manifest_untouched_when_coupling_cannot_hold() {
        let temp = init_maven_reactor();
        let root = temp.path();
        // An external parent can never join the batch, so the plan is unsatisfiable.
        fs::write(
            root.join("core/pom.xml"),
            "<project>\n  <parent>\n    <groupId>org.springframework.boot</groupId>\n    <artifactId>spring-boot-starter-parent</artifactId>\n    <version>3.0.0</version>\n  </parent>\n  <groupId>com.example</groupId>\n  <artifactId>core</artifactId>\n</project>\n",
        )
        .unwrap();

        let before: Vec<String> = ["pom.xml", "api/pom.xml", "core/pom.xml"]
            .iter()
            .map(|p| fs::read_to_string(root.join(p)).unwrap())
            .collect();

        let err = enter_prerelease(root, &["maven/com.example/core".to_string()], "alpha")
            .expect_err("unsatisfiable coupling must fail");
        assert!(
            matches!(err, SampoError::Prerelease(_)),
            "`sampo pre` should report its own error variant, got: {err:?}"
        );

        // Nothing may be left half-written — `api` in particular must not be pinning a
        // version that will never exist.
        for (path, original) in ["pom.xml", "api/pom.xml", "core/pom.xml"]
            .iter()
            .zip(before)
        {
            assert_eq!(
                fs::read_to_string(root.join(path)).unwrap(),
                original,
                "{path} was modified by a failed run"
            );
        }
    }

    #[test]
    fn enter_rejects_snapshot_labels_on_maven_packages() {
        // The label a Maven user reaches for first, and the one that would make the
        // module vanish from discovery with no way back out of pre-release.
        for label in ["SNAPSHOT", "snapshot", "rc-SNAPSHOT"] {
            let temp = init_maven_reactor();
            let root = temp.path();

            let before: Vec<String> = ["pom.xml", "api/pom.xml", "core/pom.xml"]
                .iter()
                .map(|p| fs::read_to_string(root.join(p)).unwrap())
                .collect();

            let err = enter_prerelease(root, &["maven/com.example/core".to_string()], label)
                .expect_err("a snapshot label must be refused");
            match err {
                SampoError::Prerelease(message) => {
                    assert!(
                        message.contains("static release versions"),
                        "expected a snapshot rejection for {label}, got: {message}"
                    );
                }
                other => panic!("expected Prerelease error for {label}, got {other:?}"),
            }

            for (path, original) in ["pom.xml", "api/pom.xml", "core/pom.xml"]
                .iter()
                .zip(before)
            {
                assert_eq!(
                    fs::read_to_string(root.join(path)).unwrap(),
                    original,
                    "{path} was modified by a run refused for label {label}"
                );
            }
        }
    }

    #[test]
    fn validating_an_entry_writes_nothing_and_holds_from_a_prerelease_state() {
        let temp = init_maven_reactor();
        let root = temp.path();
        let core = ["maven/com.example/core".to_string()];

        let before: Vec<String> = ["pom.xml", "api/pom.xml", "core/pom.xml"]
            .iter()
            .map(|p| fs::read_to_string(root.join(p)).unwrap())
            .collect();

        let workspace = discover_workspace(root).unwrap();
        validate_prerelease_entry(&workspace, &core, "rc").expect("an ordinary label is accepted");
        validate_prerelease_entry(&workspace, &core, "SNAPSHOT")
            .expect_err("a snapshot label is refused");

        for (path, original) in ["pom.xml", "api/pom.xml", "core/pom.xml"]
            .iter()
            .zip(before)
        {
            assert_eq!(
                fs::read_to_string(root.join(path)).unwrap(),
                original,
                "{path} was modified by a validation-only call"
            );
        }

        // A label switch asks the question while still in pre-release.
        enter_prerelease(root, &core, "rc").expect("entering rc succeeds");
        let workspace = discover_workspace(root).unwrap();
        validate_prerelease_entry(&workspace, &core, "SNAPSHOT")
            .expect_err("a snapshot label is still refused from a pre-release state");
        assert!(
            fs::read_to_string(root.join("pom.xml"))
                .unwrap()
                .contains("<version>1.0.0-rc</version>"),
            "the workspace must stay on its current label"
        );
    }
}
