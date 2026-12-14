use super::*;
use crate::types::PackageKind;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

fn write_file(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

#[test]
fn discover_single_pypi_package() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "example-pkg"
version = "0.1.0"
dependencies = []
"#,
    );

    let packages = discover(root).unwrap();
    assert_eq!(packages.len(), 1);
    let pkg = &packages[0];
    assert_eq!(pkg.name, "example-pkg");
    assert_eq!(pkg.version, "0.1.0");
    assert_eq!(pkg.kind, PackageKind::PyPI);
    assert!(pkg.internal_deps.is_empty());
}

#[test]
fn discover_skips_dynamic_version_package() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "workspace-root"
version = "1.0.0"

[tool.uv.workspace]
members = ["packages/*"]
"#,
    );
    write_file(
        &root.join("packages/dynamic-pkg/pyproject.toml"),
        r#"
[project]
name = "dynamic-pkg"
dynamic = ["version"]
dependencies = []
"#,
    );
    write_file(
        &root.join("packages/static-pkg/pyproject.toml"),
        r#"
[project]
name = "static-pkg"
version = "0.1.0"
dependencies = []
"#,
    );

    let packages = discover(root).unwrap();
    let names: Vec<_> = packages.iter().map(|p| p.name.as_str()).collect();
    assert!(
        !names.contains(&"dynamic-pkg"),
        "dynamic-version package should be skipped: {names:?}"
    );
    assert!(names.contains(&"workspace-root"));
    assert!(names.contains(&"static-pkg"));
}

#[test]
fn discover_keeps_versionless_package() {
    // A package missing its version must not abort discovery of the workspace.
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "workspace-root"
version = "1.0.0"

[tool.uv.workspace]
members = ["packages/*"]
"#,
    );
    write_file(
        &root.join("packages/versionless-pkg/pyproject.toml"),
        r#"
[project]
name = "versionless-pkg"
dependencies = []
"#,
    );

    let packages = discover(root).expect("versionless package must not abort discovery");
    let versionless = packages
        .iter()
        .find(|p| p.name == "versionless-pkg")
        .expect("versionless package should still be discovered");
    assert_eq!(versionless.version, "", "version should be kept empty");
    assert!(
        packages.iter().any(|p| p.name == "workspace-root"),
        "sibling versioned package must remain discoverable"
    );
}

#[test]
fn discover_scans_subdirectories_without_root_manifest() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_file(
        &root.join("package1/pyproject.toml"),
        "[project]\nname = \"package1\"\nversion = \"0.1.0\"\ndependencies = [\"package2\"]\n",
    );
    write_file(
        &root.join("group1/package2/pyproject.toml"),
        "[project]\nname = \"package2\"\nversion = \"0.2.0\"\n",
    );

    assert!(can_discover(root));
    let packages = discover(root).unwrap();
    let names: Vec<_> = packages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["package2", "package1"]);
    let package1 = packages.iter().find(|p| p.name == "package1").unwrap();
    assert!(
        package1.internal_deps.contains("pypi/package2"),
        "internal dependencies must link across scanned directories"
    );
}

#[test]
fn discover_scan_respects_depth_limit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_file(
        &root.join("a/b/c/d/pyproject.toml"),
        "[project]\nname = \"at-limit\"\nversion = \"0.1.0\"\n",
    );
    write_file(
        &root.join("a/b/c/d/e/pyproject.toml"),
        "[project]\nname = \"beyond-limit\"\nversion = \"0.1.0\"\n",
    );

    let packages = discover(root).unwrap();
    let names: Vec<_> = packages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["at-limit"]);
}

#[test]
fn discover_scan_skips_virtualenvs_caches_and_fixtures() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_file(
        &root.join("pkg/pyproject.toml"),
        "[project]\nname = \"pkg\"\nversion = \"0.1.0\"\n",
    );
    for dir in [
        ".venv/vendored",
        "venv/vendored",
        "env/vendored",
        "build/staged",
        "dist/staged",
        "site-packages/installed",
        "__pycache__/cached",
        "tests/fixture-project",
        "test/fixture-project",
        "node_modules/js-thing",
    ] {
        write_file(
            &root.join(dir).join("pyproject.toml"),
            "[project]\nname = \"vendored\"\nversion = \"9.9.9\"\n",
        );
    }

    let packages = discover(root).unwrap();
    let names: Vec<_> = packages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["pkg"]);
}

#[test]
fn discover_scan_skips_manifests_nested_under_excluded_dirs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_file(
        &root.join("pkg/pyproject.toml"),
        "[project]\nname = \"pkg\"\nversion = \"0.1.0\"\n",
    );
    write_file(
        &root.join("venv/sub/vendored/pyproject.toml"),
        "[project]\nname = \"vendored\"\nversion = \"9.9.9\"\n",
    );

    let packages = discover(root).unwrap();
    let names: Vec<_> = packages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["pkg"]);
}

#[test]
fn discover_uv_workspace_members_deeper_than_scan_depth() {
    // Declared members resolve through glob/path expansion, never through the
    // depth-bounded scan.
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "root"
version = "1.0.0"

[tool.uv.workspace]
members = ["a/b/c/d/e/pkg-deep"]
"#,
    );
    write_file(
        &root.join("a/b/c/d/e/pkg-deep/pyproject.toml"),
        "[project]\nname = \"pkg-deep\"\nversion = \"0.1.0\"\n",
    );

    let packages = discover(root).unwrap();
    let names: Vec<&str> = packages.iter().map(|p| p.name.as_str()).collect();
    assert!(names.contains(&"root"));
    assert!(names.contains(&"pkg-deep"));
}

#[test]
fn discover_scan_honours_gitignore() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_file(
        &root.join("pkg_a/pyproject.toml"),
        "[project]\nname = \"pkg-a\"\nversion = \"0.1.0\"\n",
    );
    write_file(&root.join(".gitignore"), "vendored/\n");
    write_file(
        &root.join("vendored/pyproject.toml"),
        "[project]\nname = \"vendored-pkg\"\nversion = \"9.9.9\"\n",
    );
    // The catch-all `.gitignore` is the virtual-environment shape.
    write_file(&root.join("myenv/.gitignore"), "*\n");
    write_file(
        &root.join("myenv/pyproject.toml"),
        "[project]\nname = \"env-pkg\"\nversion = \"9.9.9\"\n",
    );

    let packages = discover(root).unwrap();
    let names: Vec<_> = packages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["pkg-a"]);
}

#[test]
fn discover_scan_ignores_tool_config_only_manifests() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_file(
        &root.join("pyproject.toml"),
        "[tool.ruff]\nline-length = 100\n",
    );
    write_file(
        &root.join("pkg/pyproject.toml"),
        "[project]\nname = \"pkg\"\nversion = \"0.1.0\"\n",
    );

    let packages = discover(root).unwrap();
    let names: Vec<_> = packages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["pkg"]);
}

#[test]
fn discover_root_package_disables_scan() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_file(
        &root.join("pyproject.toml"),
        "[project]\nname = \"root-pkg\"\nversion = \"1.0.0\"\n",
    );
    write_file(
        &root.join("stray/pyproject.toml"),
        "[project]\nname = \"stray\"\nversion = \"0.1.0\"\n",
    );

    let packages = discover(root).unwrap();
    let names: Vec<_> = packages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["root-pkg"]);
}

#[test]
fn discover_uv_workspace_disables_scan() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_file(
        &root.join("pyproject.toml"),
        "[tool.uv.workspace]\nmembers = [\"pkg_a\"]\n",
    );
    write_file(
        &root.join("pkg_a/pyproject.toml"),
        "[project]\nname = \"pkg-a\"\nversion = \"0.1.0\"\n",
    );
    write_file(
        &root.join("pkg_b/pyproject.toml"),
        "[project]\nname = \"pkg-b\"\nversion = \"0.1.0\"\n",
    );

    let packages = discover(root).unwrap();
    let names: Vec<_> = packages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["pkg-a"]);
}

#[test]
fn discover_survives_invalid_member_manifests() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_file(
        &root.join("pyproject.toml"),
        "[tool.uv.workspace]\nmembers = [\"good\", \"legacy\", \"broken\", \"not_a_package\"]\n",
    );
    write_file(
        &root.join("good/pyproject.toml"),
        "[project]\nname = \"good\"\nversion = \"0.1.0\"\n",
    );
    write_file(
        &root.join("legacy/pyproject.toml"),
        "[tool.poetry]\nname = \"legacy\"\nversion = \"0.1.0\"\n",
    );
    write_file(&root.join("broken/pyproject.toml"), "not [ valid toml");
    write_file(&root.join("not_a_package/pyproject.toml"), "[tool.ruff]\n");

    let packages = discover(root).unwrap();
    let names: Vec<_> = packages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["good"]);
}

#[test]
fn discover_falls_back_to_scan_when_root_manifest_is_invalid() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_file(&root.join("pyproject.toml"), "not [ valid toml");
    write_file(
        &root.join("pkg/pyproject.toml"),
        "[project]\nname = \"pkg\"\nversion = \"0.1.0\"\n",
    );

    let packages = discover(root).unwrap();
    let names: Vec<_> = packages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["pkg"]);
}

#[test]
fn discover_scan_survives_invalid_manifests() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_file(
        &root.join("good/pyproject.toml"),
        "[project]\nname = \"good\"\nversion = \"0.1.0\"\n",
    );
    write_file(&root.join("broken/pyproject.toml"), "not [ valid toml");
    write_file(
        &root.join("nameless/pyproject.toml"),
        "[project]\nversion = \"0.1.0\"\n",
    );

    let packages = discover(root).unwrap();
    let names: Vec<_> = packages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["good"]);
}

#[test]
fn discover_uv_workspace_packages() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // Root workspace manifest
    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "workspace-root"
version = "1.0.0"
dependencies = ["pkg-a"]

[tool.uv.workspace]
members = ["packages/*"]
"#,
    );

    // Package A
    write_file(
        &root.join("packages/pkg-a/pyproject.toml"),
        r#"
[project]
name = "pkg-a"
version = "0.1.0"
dependencies = ["pkg-b>=0.2.0"]
"#,
    );

    // Package B
    write_file(
        &root.join("packages/pkg-b/pyproject.toml"),
        r#"
[project]
name = "pkg-b"
version = "0.2.0"
dependencies = []
"#,
    );

    let packages = discover(root).unwrap();
    assert_eq!(packages.len(), 3);

    let root_pkg = packages
        .iter()
        .find(|p| p.name == "workspace-root")
        .unwrap();
    assert!(root_pkg.internal_deps.contains("pypi/pkg-a"));

    let pkg_a = packages.iter().find(|p| p.name == "pkg-a").unwrap();
    assert!(pkg_a.internal_deps.contains("pypi/pkg-b"));

    let pkg_b = packages.iter().find(|p| p.name == "pkg-b").unwrap();
    assert!(pkg_b.internal_deps.is_empty());
}

#[test]
fn discover_uv_workspace_with_explicit_members() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "root"
version = "1.0.0"

[tool.uv.workspace]
members = ["libs/core", "libs/utils"]
"#,
    );

    write_file(
        &root.join("libs/core/pyproject.toml"),
        r#"
[project]
name = "core-lib"
version = "0.1.0"
"#,
    );

    write_file(
        &root.join("libs/utils/pyproject.toml"),
        r#"
[project]
name = "utils-lib"
version = "0.2.0"
"#,
    );

    let packages = discover(root).unwrap();
    assert_eq!(packages.len(), 3);

    let names: Vec<&str> = packages.iter().map(|p| p.name.as_str()).collect();
    assert!(names.contains(&"root"));
    assert!(names.contains(&"core-lib"));
    assert!(names.contains(&"utils-lib"));
}

#[test]
fn update_manifest_versions_updates_version() {
    let manifest = r#"
[project]
name = "my-pkg"
version = "0.1.0"
dependencies = []
"#;

    let versions = BTreeMap::new();
    let (updated, _applied) = update_manifest_versions(
        Path::new("pyproject.toml"),
        manifest,
        Some("0.2.0"),
        &versions,
    )
    .unwrap();

    assert!(updated.contains(r#"version = "0.2.0""#));
}

#[test]
fn uv_lock_dirs_refreshes_root_lock_for_declared_workspaces() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_file(
        &root.join("pyproject.toml"),
        "[tool.uv.workspace]\nmembers = [\"pkg\"]\n",
    );
    write_file(
        &root.join("pkg/pyproject.toml"),
        "[project]\nname = \"pkg\"\nversion = \"0.1.0\"\n",
    );
    write_file(&root.join("uv.lock"), "");
    // A stray member lock inside a declared workspace is not a uv project
    // root; uv keeps the single root lockfile.
    write_file(&root.join("pkg/uv.lock"), "");

    let dirs = uv_lock_dirs(root).unwrap();
    assert_eq!(dirs, vec![root.to_path_buf()]);
}

#[test]
fn uv_lock_dirs_refreshes_each_scanned_package_lock() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_file(
        &root.join("pkg_a/pyproject.toml"),
        "[project]\nname = \"pkg-a\"\nversion = \"0.1.0\"\n",
    );
    write_file(&root.join("pkg_a/uv.lock"), "");
    // No lockfile committed for pkg_b: nothing to refresh there.
    write_file(
        &root.join("pkg_b/pyproject.toml"),
        "[project]\nname = \"pkg-b\"\nversion = \"0.1.0\"\n",
    );

    let dirs = uv_lock_dirs(root).unwrap();
    assert_eq!(dirs, vec![normalize_path(&root.join("pkg_a"))]);
}

#[test]
fn uv_lock_dirs_skips_locks_of_rejected_manifests() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_file(&root.join("broken/pyproject.toml"), "not [ valid toml");
    write_file(&root.join("broken/uv.lock"), "");
    write_file(
        &root.join("good/pyproject.toml"),
        "[project]\nname = \"good\"\nversion = \"0.1.0\"\n",
    );
    write_file(&root.join("good/uv.lock"), "");

    let dirs = uv_lock_dirs(root).unwrap();
    assert_eq!(dirs, vec![normalize_path(&root.join("good"))]);
}

#[test]
fn update_manifest_versions_errors_when_version_field_missing() {
    let manifest = r#"
[project]
name = "my-pkg"
dependencies = []
"#;

    let versions = BTreeMap::new();
    let err = update_manifest_versions(
        Path::new("pyproject.toml"),
        manifest,
        Some("0.2.0"),
        &versions,
    )
    .unwrap_err();

    let message = err.to_string();
    assert!(
        message.contains("no `version` field"),
        "error should explain the missing field: {message}"
    );
}

#[test]
fn update_manifest_versions_rewrites_violated_dependencies() {
    let manifest = r#"
[project]
name = "my-pkg"
version = "0.1.0"
dependencies = ["other-pkg>=2.0.0", "another>=2.0"]
"#;

    let mut versions = BTreeMap::new();
    versions.insert("other-pkg".to_string(), "1.5.0".to_string());

    let (updated, applied) =
        update_manifest_versions(Path::new("pyproject.toml"), manifest, None, &versions).unwrap();

    assert!(updated.contains("other-pkg>=1.5.0"));
    assert!(applied.contains(&("other-pkg".to_string(), "1.5.0".to_string())));
}

#[test]
fn update_manifest_versions_preserves_satisfied_dependencies() {
    let manifest = r#"
[project]
name = "my-pkg"
version = "0.1.0"
dependencies = ["other-pkg>=1.0.0"]
"#;

    let mut versions = BTreeMap::new();
    versions.insert("other-pkg".to_string(), "1.5.0".to_string());

    let (updated, applied) =
        update_manifest_versions(Path::new("pyproject.toml"), manifest, None, &versions).unwrap();

    assert!(updated.contains("other-pkg>=1.0.0"));
    assert!(applied.iter().all(|(name, _)| name != "other-pkg"));
}

#[test]
fn update_manifest_versions_rewrites_violated_optional_dependencies() {
    let manifest = r#"
[project]
name = "my-pkg"
version = "0.1.0"
dependencies = []

[project.optional-dependencies]
dev = ["pytest>=7.0.0", "my-dep>=3.0.0"]
"#;

    let mut versions = BTreeMap::new();
    versions.insert("my-dep".to_string(), "2.0.0".to_string());

    let (updated, applied) =
        update_manifest_versions(Path::new("pyproject.toml"), manifest, None, &versions).unwrap();

    assert!(updated.contains("my-dep>=2.0.0"));
    assert!(applied.contains(&("my-dep".to_string(), "2.0.0".to_string())));
}

#[test]
fn is_publishable_requires_name_and_version() {
    let temp = tempfile::tempdir().unwrap();
    let manifest = temp.path().join("pyproject.toml");

    // Missing name
    write_file(
        &manifest,
        r#"
[project]
version = "0.1.0"
"#,
    );
    let err = is_publishable(&manifest).unwrap_err();
    assert!(format!("{}", err).contains("missing a project.name"));

    // Missing version
    write_file(
        &manifest,
        r#"
[project]
name = "example"
"#,
    );
    let err = is_publishable(&manifest).unwrap_err();
    assert!(format!("{}", err).contains("missing a project.version"));
}

#[test]
fn is_publishable_accepts_valid_package() {
    let temp = tempfile::tempdir().unwrap();
    let manifest = temp.path().join("pyproject.toml");

    write_file(
        &manifest,
        r#"
[project]
name = "example"
version = "0.1.0"
"#,
    );
    assert!(is_publishable(&manifest).unwrap());
}

#[test]
fn is_publishable_rejects_private_classifier() {
    let temp = tempfile::tempdir().unwrap();
    let manifest = temp.path().join("pyproject.toml");

    write_file(
        &manifest,
        r#"
[project]
name = "example"
version = "0.1.0"
classifiers = [
    "Programming Language :: Python :: 3",
    "Private :: Do Not Upload",
]
"#,
    );
    assert!(!is_publishable(&manifest).unwrap());

    write_file(
        &manifest,
        r#"
[project]
name = "example"
version = "0.1.0"
classifiers = ["Private :: Internal Tooling"]
"#,
    );
    assert!(!is_publishable(&manifest).unwrap());

    write_file(
        &manifest,
        r#"
[project]
name = "example"
version = "0.1.0"
classifiers = ["Programming Language :: Python :: 3"]
"#,
    );
    assert!(is_publishable(&manifest).unwrap());
}

#[test]
fn is_publishable_skips_private_packages_without_version() {
    let temp = tempfile::tempdir().unwrap();
    let manifest = temp.path().join("pyproject.toml");

    write_file(
        &manifest,
        r#"
[project]
name = "example"
classifiers = ["Private :: Do Not Upload"]
"#,
    );
    assert!(!is_publishable(&manifest).unwrap());
}

#[test]
fn is_publishable_skips_versionless_private_package_naming_a_publish_url() {
    let temp = tempfile::tempdir().unwrap();
    let manifest = temp.path().join("pyproject.toml");

    for publish_url in [
        "[tool.uv]\npublish-url = \"https://private.example.com/upload/\"",
        "[[tool.uv.index]]\nname = \"private\"\npublish-url = \"https://private.example.com/upload/\"",
    ] {
        for version in ["", "version = \"  \"\n"] {
            write_file(
                &manifest,
                &format!(
                    "[project]\nname = \"example\"\n{version}classifiers = [\"Private :: Do Not Upload\"]\n\n{publish_url}\n"
                ),
            );
            assert!(!is_publishable(&manifest).unwrap());
        }
    }
}

#[test]
fn is_publishable_accepts_private_classifier_with_index_publish_url() {
    let temp = tempfile::tempdir().unwrap();
    let manifest = temp.path().join("pyproject.toml");

    write_file(
        &manifest,
        r#"
[project]
name = "example"
version = "0.1.0"
classifiers = ["Private :: Do Not Upload"]

[[tool.uv.index]]
name = "private"
publish-url = "https://private.example.com/upload/"
"#,
    );
    assert!(is_publishable(&manifest).unwrap());
}

#[test]
fn is_publishable_accepts_private_classifier_with_tool_uv_publish_url() {
    let temp = tempfile::tempdir().unwrap();
    let manifest = temp.path().join("pyproject.toml");

    write_file(
        &manifest,
        r#"
[project]
name = "example"
version = "0.1.0"
classifiers = ["Private :: Do Not Upload"]

[tool.uv]
publish-url = "https://private.example.com/upload/"
"#,
    );
    assert!(is_publishable(&manifest).unwrap());
}

#[test]
fn is_publishable_rejects_private_classifier_without_publish_url() {
    let temp = tempfile::tempdir().unwrap();
    let manifest = temp.path().join("pyproject.toml");

    write_file(
        &manifest,
        r#"
[project]
name = "example"
version = "0.1.0"
classifiers = ["Private :: Do Not Upload"]

[[tool.uv.index]]
name = "private"
url = "https://private.example.com/simple/"
"#,
    );
    assert!(!is_publishable(&manifest).unwrap());

    write_file(
        &manifest,
        r#"
[project]
name = "example"
version = "0.1.0"
classifiers = ["Private :: Do Not Upload"]

[tool.uv]
publish-url = "   "
"#,
    );
    assert!(!is_publishable(&manifest).unwrap());
}

#[test]
fn regenerate_lockfile_is_a_no_op_without_lockfiles() {
    let temp = tempfile::tempdir().unwrap();
    regenerate_lockfile(temp.path()).expect("no lockfile means nothing to regenerate");
}

#[test]
fn extract_package_name_handles_simple_names() {
    assert_eq!(
        extract_package_name("requests"),
        Some("requests".to_string())
    );
    assert_eq!(
        extract_package_name("my-package"),
        Some("my-package".to_string())
    );
    assert_eq!(
        extract_package_name("some_pkg"),
        Some("some_pkg".to_string())
    );
}

#[test]
fn extract_package_name_handles_version_specifiers() {
    assert_eq!(
        extract_package_name("requests>=2.0"),
        Some("requests".to_string())
    );
    assert_eq!(
        extract_package_name("flask==2.0.0"),
        Some("flask".to_string())
    );
    assert_eq!(
        extract_package_name("django~=4.0"),
        Some("django".to_string())
    );
    assert_eq!(extract_package_name("numpy<2.0"), Some("numpy".to_string()));
    assert_eq!(
        extract_package_name("pandas>1.0,<2.0"),
        Some("pandas".to_string())
    );
}

#[test]
fn extract_package_name_handles_extras() {
    assert_eq!(
        extract_package_name("requests[security]>=2.0"),
        Some("requests".to_string())
    );
    assert_eq!(
        extract_package_name("package[extra1,extra2]"),
        Some("package".to_string())
    );
}

#[test]
fn extract_package_name_handles_environment_markers() {
    assert_eq!(
        extract_package_name("pywin32; sys_platform == 'win32'"),
        Some("pywin32".to_string())
    );
    assert_eq!(
        extract_package_name("typing-extensions>=4.0; python_version < '3.10'"),
        Some("typing-extensions".to_string())
    );
}

#[test]
fn extract_package_name_rejects_empty() {
    assert_eq!(extract_package_name(""), None);
    assert_eq!(extract_package_name("   "), None);
}

#[test]
fn try_update_dependency_spec_preserves_operator_on_violation() {
    let mut versions = BTreeMap::new();
    versions.insert("requests".to_string(), "3.0.0".to_string());

    let result = try_update_dependency_spec("requests>=4.0.0", &versions);
    assert_eq!(
        result,
        Some(("requests".to_string(), "requests>=3.0.0".to_string()))
    );

    let result = try_update_dependency_spec("requests==2.0.0", &versions);
    assert_eq!(
        result,
        Some(("requests".to_string(), "requests==3.0.0".to_string()))
    );

    let result = try_update_dependency_spec("requests~=2.0.0", &versions);
    assert_eq!(
        result,
        Some(("requests".to_string(), "requests~=3.0.0".to_string()))
    );
}

#[test]
fn try_update_dependency_spec_preserves_satisfied_range() {
    // Issue #175.
    let mut versions = BTreeMap::new();
    versions.insert("requests".to_string(), "3.0.0".to_string());

    assert_eq!(
        try_update_dependency_spec("requests>=2.0.0", &versions),
        None
    );
    assert_eq!(try_update_dependency_spec("requests>1.0", &versions), None);
    assert_eq!(try_update_dependency_spec("requests>=2", &versions), None);
    assert_eq!(
        try_update_dependency_spec("requests!=1.0.0", &versions),
        None
    );
}

#[test]
fn try_update_dependency_spec_skips_bare_dependencies() {
    let mut versions = BTreeMap::new();
    versions.insert("requests".to_string(), "3.0.0".to_string());

    // Bare dependency without version - skip (nothing to update atomically)
    let result = try_update_dependency_spec("requests", &versions);
    assert_eq!(result, None);
}

#[test]
fn try_update_dependency_spec_ignores_unknown_packages() {
    let versions = BTreeMap::new();

    let result = try_update_dependency_spec("requests>=2.0.0", &versions);
    assert_eq!(result, None);
}

#[test]
fn try_update_dependency_spec_skips_when_already_at_version() {
    let mut versions = BTreeMap::new();
    versions.insert("requests".to_string(), "2.0.0".to_string());

    // Already at target version - no change needed
    let result = try_update_dependency_spec("requests>=2.0.0", &versions);
    assert_eq!(result, None);
}

#[test]
fn try_update_dependency_spec_preserves_extras() {
    let mut versions = BTreeMap::new();
    versions.insert("requests".to_string(), "3.0.0".to_string());

    // Single extra
    let result = try_update_dependency_spec("requests[security]>=4.0.0", &versions);
    assert_eq!(
        result,
        Some((
            "requests".to_string(),
            "requests[security]>=3.0.0".to_string()
        ))
    );

    // Multiple extras
    let result = try_update_dependency_spec("requests[security,socks]>=4.0.0", &versions);
    assert_eq!(
        result,
        Some((
            "requests".to_string(),
            "requests[security,socks]>=3.0.0".to_string()
        ))
    );

    // Extra without version - skip (bare dependency)
    let result = try_update_dependency_spec("requests[security]", &versions);
    assert_eq!(result, None);

    // Satisfied range with extras
    let result = try_update_dependency_spec("requests[security]>=2.0.0", &versions);
    assert_eq!(result, None);
}

#[test]
fn try_update_dependency_spec_preserves_environment_markers() {
    let mut versions = BTreeMap::new();
    versions.insert("typing-extensions".to_string(), "5.0.0".to_string());
    versions.insert("pywin32".to_string(), "400".to_string());

    // Python version marker
    let result = try_update_dependency_spec(
        "typing-extensions>=6.0; python_version < \"3.10\"",
        &versions,
    );
    assert_eq!(
        result,
        Some((
            "typing-extensions".to_string(),
            "typing-extensions>=5.0.0 ; python_version < \"3.10\"".to_string()
        ))
    );

    // Platform marker
    let result = try_update_dependency_spec("pywin32>=500; sys_platform == 'win32'", &versions);
    assert_eq!(
        result,
        Some((
            "pywin32".to_string(),
            "pywin32>=400 ; sys_platform == 'win32'".to_string()
        ))
    );

    // Marker without version - skip (bare dependency)
    let result = try_update_dependency_spec("pywin32; sys_platform == 'win32'", &versions);
    assert_eq!(result, None);

    // Satisfied constraint with marker
    let result = try_update_dependency_spec(
        "typing-extensions>=4.0; python_version < \"3.10\"",
        &versions,
    );
    assert_eq!(result, None);
}

#[test]
fn try_update_dependency_spec_skips_multiple_constraints() {
    let mut versions = BTreeMap::new();
    versions.insert("pandas".to_string(), "2.0.0".to_string());
    versions.insert("numpy".to_string(), "2.0.0".to_string());

    // Multiple constraints should be skipped - they require manual review
    // as bumping may create invalid ranges like >=2.0.0,<2.0
    let result = try_update_dependency_spec("pandas>=1.0,<2.0", &versions);
    assert_eq!(result, None);

    let result = try_update_dependency_spec("numpy>=1.20,!=1.22.0,<2.0", &versions);
    assert_eq!(result, None);
}

#[test]
fn try_update_dependency_spec_skips_url_references() {
    let mut versions = BTreeMap::new();
    versions.insert("my-package".to_string(), "2.0.0".to_string());

    // URL reference should be skipped (not modified)
    let result = try_update_dependency_spec(
        "my-package @ https://github.com/user/repo/archive/main.zip",
        &versions,
    );
    assert_eq!(result, None);

    // File URL reference
    let result = try_update_dependency_spec("my-package @ file:///local/path", &versions);
    assert_eq!(result, None);
}

#[test]
fn try_update_dependency_spec_preserves_extras_with_markers() {
    let mut versions = BTreeMap::new();
    versions.insert("requests".to_string(), "3.0.0".to_string());

    // Extras + version + markers
    let result = try_update_dependency_spec(
        "requests[security]>=4.0; python_version >= \"3.8\"",
        &versions,
    );
    assert_eq!(
        result,
        Some((
            "requests".to_string(),
            "requests[security]>=3.0.0 ; python_version >= \"3.8\"".to_string()
        ))
    );
}

#[test]
fn try_update_dependency_spec_skips_multiple_constraints_with_markers() {
    let mut versions = BTreeMap::new();
    versions.insert("pandas".to_string(), "2.5.0".to_string());

    // Multiple constraints + markers should be skipped
    let result =
        try_update_dependency_spec("pandas>=1.0,<2.0; python_version >= \"3.9\"", &versions);
    assert_eq!(result, None);
}

#[test]
fn try_update_dependency_spec_handles_all_operators_on_violation() {
    let mut versions = BTreeMap::new();
    versions.insert("pkg".to_string(), "5.0.0".to_string());

    // >=
    assert_eq!(
        try_update_dependency_spec("pkg>=6.0", &versions),
        Some(("pkg".to_string(), "pkg>=5.0.0".to_string()))
    );

    // <=
    assert_eq!(
        try_update_dependency_spec("pkg<=1.0", &versions),
        Some(("pkg".to_string(), "pkg<=5.0.0".to_string()))
    );

    // ==
    assert_eq!(
        try_update_dependency_spec("pkg==1.0", &versions),
        Some(("pkg".to_string(), "pkg==5.0.0".to_string()))
    );

    // ~= (~=1.0 ≡ >=1.0,<2.0, so 5.0.0 violates)
    assert_eq!(
        try_update_dependency_spec("pkg~=1.0", &versions),
        Some(("pkg".to_string(), "pkg~=5.0.0".to_string()))
    );

    // >
    assert_eq!(
        try_update_dependency_spec("pkg>6.0", &versions),
        Some(("pkg".to_string(), "pkg>5.0.0".to_string()))
    );

    // <
    assert_eq!(
        try_update_dependency_spec("pkg<1.0", &versions),
        Some(("pkg".to_string(), "pkg<5.0.0".to_string()))
    );
}

#[test]
fn can_discover_checks_for_pyproject_toml() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // No pyproject.toml
    assert!(!can_discover(root));

    // With pyproject.toml
    write_file(&root.join("pyproject.toml"), "[project]\nname = \"test\"\n");
    assert!(can_discover(root));
}

#[test]
fn manifest_path_returns_pyproject_toml() {
    let path = manifest_path(Path::new("/some/package"));
    assert_eq!(path, PathBuf::from("/some/package/pyproject.toml"));
}

#[test]
fn parse_project_metadata_extracts_pep621_fields() {
    let source = r#"
[project]
name = "my-package"
version = "1.2.3"
"#;
    let meta = parse_project_metadata(source);
    assert_eq!(meta.name, Some("my-package".to_string()));
    assert_eq!(meta.version, Some("1.2.3".to_string()));
}

#[test]
fn parse_project_metadata_returns_none_for_missing_fields() {
    let source = r#"
[tool.other]
key = "value"
"#;
    let meta = parse_project_metadata(source);
    assert_eq!(meta.name, None);
    assert_eq!(meta.version, None);
}

#[test]
fn parse_uv_workspace_config_extracts_members() {
    let source = r#"
[project]
name = "root"
version = "1.0.0"

[tool.uv.workspace]
members = ["packages/*", "libs/core"]
"#;
    let config = parse_uv_workspace_config(source);
    let members = config.members.unwrap();
    assert_eq!(members.len(), 2);
    assert!(members.contains(&"packages/*".to_string()));
    assert!(members.contains(&"libs/core".to_string()));
    assert!(config.exclude.is_none());
}

#[test]
fn parse_uv_workspace_config_extracts_exclude() {
    let source = r#"
[project]
name = "root"
version = "1.0.0"

[tool.uv.workspace]
members = ["packages/*"]
exclude = ["packages/test-fixtures", "packages/examples/*"]
"#;
    let config = parse_uv_workspace_config(source);
    assert!(config.members.is_some());
    let exclude = config.exclude.unwrap();
    assert_eq!(exclude.len(), 2);
    assert!(exclude.contains(&"packages/test-fixtures".to_string()));
    assert!(exclude.contains(&"packages/examples/*".to_string()));
}

#[test]
fn parse_uv_workspace_config_returns_empty_without_workspace() {
    let source = r#"
[project]
name = "single-pkg"
version = "1.0.0"
"#;
    let config = parse_uv_workspace_config(source);
    assert!(config.members.is_none());
    assert!(config.exclude.is_none());
}

#[test]
fn collect_dependencies_finds_pep621_deps() {
    let source = r#"
[project]
name = "my-pkg"
version = "1.0.0"
dependencies = ["requests>=2.0", "flask", "django~=4.0"]

[project.optional-dependencies]
dev = ["pytest", "black"]
"#;
    let deps = collect_dependencies(source);
    assert!(deps.contains(&"requests".to_string()));
    assert!(deps.contains(&"flask".to_string()));
    assert!(deps.contains(&"django".to_string()));
    assert!(deps.contains(&"pytest".to_string()));
    assert!(deps.contains(&"black".to_string()));
}

#[test]
fn collect_dependencies_returns_empty_without_project() {
    let source = r#"
[tool.other]
key = "value"
"#;
    let deps = collect_dependencies(source);
    assert!(deps.is_empty());
}

#[test]
fn normalize_package_name_lowercases() {
    assert_eq!(normalize_package_name("Requests"), "requests");
    assert_eq!(normalize_package_name("DJANGO"), "django");
    assert_eq!(normalize_package_name("Flask"), "flask");
    assert_eq!(normalize_package_name("MyPackage"), "mypackage");
}

#[test]
fn normalize_package_name_replaces_separators_with_dash() {
    // Underscores become dashes
    assert_eq!(normalize_package_name("my_package"), "my-package");
    // Dots become dashes
    assert_eq!(normalize_package_name("my.package"), "my-package");
    // Dashes stay as dashes
    assert_eq!(normalize_package_name("my-package"), "my-package");
}

#[test]
fn normalize_package_name_collapses_separator_runs() {
    // Multiple underscores
    assert_eq!(normalize_package_name("my__package"), "my-package");
    // Multiple dashes
    assert_eq!(normalize_package_name("my--package"), "my-package");
    // Multiple dots
    assert_eq!(normalize_package_name("my..package"), "my-package");
    // Mixed separators
    assert_eq!(normalize_package_name("my_-._package"), "my-package");
    assert_eq!(normalize_package_name("my.-_package"), "my-package");
}

#[test]
fn normalize_package_name_handles_leading_trailing_separators() {
    // Leading separators are dropped
    assert_eq!(normalize_package_name("_package"), "package");
    assert_eq!(normalize_package_name("-package"), "package");
    assert_eq!(normalize_package_name(".package"), "package");
    assert_eq!(normalize_package_name("__package"), "package");

    // Trailing separators are dropped
    assert_eq!(normalize_package_name("package_"), "package");
    assert_eq!(normalize_package_name("package-"), "package");
    assert_eq!(normalize_package_name("package."), "package");
    assert_eq!(normalize_package_name("package__"), "package");
}

#[test]
fn normalize_package_name_combined_cases() {
    // PEP 503 example: all these should normalize to the same value
    assert_eq!(normalize_package_name("My_Package"), "my-package");
    assert_eq!(normalize_package_name("my-package"), "my-package");
    assert_eq!(normalize_package_name("my.package"), "my-package");
    assert_eq!(normalize_package_name("MY--PACKAGE"), "my-package");
    assert_eq!(normalize_package_name("My..Package"), "my-package");
    assert_eq!(normalize_package_name("my___package"), "my-package");

    // More complex cases
    assert_eq!(
        normalize_package_name("Typing_Extensions"),
        "typing-extensions"
    );
    assert_eq!(
        normalize_package_name("typing-extensions"),
        "typing-extensions"
    );
    assert_eq!(
        normalize_package_name("typing.extensions"),
        "typing-extensions"
    );
}

#[test]
fn normalize_package_name_handles_empty_and_simple() {
    assert_eq!(normalize_package_name(""), "");
    assert_eq!(normalize_package_name("a"), "a");
    assert_eq!(normalize_package_name("pkg"), "pkg");
}

#[test]
fn discover_matches_internal_deps_with_different_casing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // Root workspace manifest
    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "workspace-root"
version = "1.0.0"
dependencies = []

[tool.uv.workspace]
members = ["packages/*"]
"#,
    );

    // Package A with uppercase name
    write_file(
        &root.join("packages/pkg-a/pyproject.toml"),
        r#"
[project]
name = "My_Core_Package"
version = "0.1.0"
dependencies = []
"#,
    );

    // Package B depends on A with lowercase/different separators
    write_file(
        &root.join("packages/pkg-b/pyproject.toml"),
        r#"
[project]
name = "my-app"
version = "0.2.0"
dependencies = ["my-core-package>=0.1.0"]
"#,
    );

    let packages = discover(root).unwrap();
    assert_eq!(packages.len(), 3);

    let pkg_b = packages.iter().find(|p| p.name == "my-app").unwrap();
    // Should detect internal dependency despite different naming conventions
    assert!(
        pkg_b.internal_deps.contains("pypi/My_Core_Package"),
        "Expected my-app to have internal dep on My_Core_Package, got: {:?}",
        pkg_b.internal_deps
    );
}

#[test]
fn discover_matches_internal_deps_with_different_separators() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "workspace-root"
version = "1.0.0"
dependencies = []

[tool.uv.workspace]
members = ["packages/*"]
"#,
    );

    // Package with underscores
    write_file(
        &root.join("packages/core/pyproject.toml"),
        r#"
[project]
name = "my_core"
version = "1.0.0"
dependencies = []
"#,
    );

    // Package with dots in dependency
    write_file(
        &root.join("packages/app/pyproject.toml"),
        r#"
[project]
name = "my-app"
version = "1.0.0"
dependencies = ["my.core>=1.0.0"]
"#,
    );

    let packages = discover(root).unwrap();

    let app = packages.iter().find(|p| p.name == "my-app").unwrap();
    assert!(
        app.internal_deps.contains("pypi/my_core"),
        "Expected my-app to have internal dep on my_core (matching my.core), got: {:?}",
        app.internal_deps
    );
}

#[test]
fn try_update_dependency_spec_matches_with_normalized_names() {
    let mut versions = BTreeMap::new();
    // Map has uppercase/underscore name
    versions.insert("My_Package".to_string(), "3.0.0".to_string());

    // Dependency uses lowercase/dash
    let result = try_update_dependency_spec("my-package>=4.0.0", &versions);
    assert_eq!(
        result,
        Some(("My_Package".to_string(), "my-package>=3.0.0".to_string()))
    );
}

#[test]
fn try_update_dependency_spec_matches_underscore_to_dash() {
    let mut versions = BTreeMap::new();
    versions.insert("typing-extensions".to_string(), "5.0.0".to_string());

    let result = try_update_dependency_spec("typing_extensions>=6.0.0", &versions);
    assert_eq!(
        result,
        Some((
            "typing-extensions".to_string(),
            "typing_extensions>=5.0.0".to_string()
        ))
    );
}

#[test]
fn try_update_dependency_spec_matches_dot_to_dash() {
    let mut versions = BTreeMap::new();
    versions.insert("zope-interface".to_string(), "6.0.0".to_string());

    let result = try_update_dependency_spec("zope.interface>=7.0.0", &versions);
    assert_eq!(
        result,
        Some((
            "zope-interface".to_string(),
            "zope.interface>=6.0.0".to_string()
        ))
    );
}

#[test]
fn try_update_dependency_spec_case_insensitive_match() {
    let mut versions = BTreeMap::new();
    versions.insert("Flask".to_string(), "3.0.0".to_string());

    let result = try_update_dependency_spec("flask>=4.0.0", &versions);
    assert_eq!(
        result,
        Some(("Flask".to_string(), "flask>=3.0.0".to_string()))
    );

    let result = try_update_dependency_spec("FLASK>=4.0.0", &versions);
    assert_eq!(
        result,
        Some(("Flask".to_string(), "FLASK>=3.0.0".to_string()))
    );
}

#[test]
fn try_update_dependency_spec_returns_original_name_from_map() {
    let mut versions = BTreeMap::new();
    // The map has the "canonical" name as stored in package info
    versions.insert("My_Special_Package".to_string(), "2.0.0".to_string());

    let result = try_update_dependency_spec("my-special-package>=3.0.0", &versions);

    assert!(result.is_some());
    let (returned_name, _) = result.unwrap();
    assert_eq!(returned_name, "My_Special_Package");
}

#[test]
fn discover_rejects_collision_dash_underscore() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "workspace-root"
version = "1.0.0"
dependencies = []

[tool.uv.workspace]
members = ["packages/*"]
"#,
    );

    // Two packages that normalize to the same name
    write_file(
        &root.join("packages/my-package/pyproject.toml"),
        r#"
[project]
name = "my-package"
version = "1.0.0"
"#,
    );

    write_file(
        &root.join("packages/my_package/pyproject.toml"),
        r#"
[project]
name = "my_package"
version = "1.0.0"
"#,
    );

    let err = discover(root).expect_err("expected collision to fail");
    let msg = format!("{}", err);
    assert!(
        msg.contains("normalize to the same PEP 503 name"),
        "error should mention PEP 503 collision: {}",
        msg
    );
    assert!(
        msg.contains("my-package"),
        "error should mention first package name"
    );
}

#[test]
fn discover_rejects_collision_case_insensitive() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "workspace-root"
version = "1.0.0"
dependencies = []

[tool.uv.workspace]
members = ["packages/*"]
"#,
    );

    write_file(
        &root.join("packages/mypackage/pyproject.toml"),
        r#"
[project]
name = "MyPackage"
version = "1.0.0"
"#,
    );

    write_file(
        &root.join("packages/mypackage2/pyproject.toml"),
        r#"
[project]
name = "mypackage"
version = "1.0.0"
"#,
    );

    let err = discover(root).expect_err("expected collision to fail");
    let msg = format!("{}", err);
    assert!(
        msg.contains("normalize to the same PEP 503 name"),
        "error should mention PEP 503 collision: {}",
        msg
    );
}

#[test]
fn discover_rejects_collision_dot_separator() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "workspace-root"
version = "1.0.0"
dependencies = []

[tool.uv.workspace]
members = ["packages/*"]
"#,
    );

    write_file(
        &root.join("packages/pkg1/pyproject.toml"),
        r#"
[project]
name = "my.package"
version = "1.0.0"
"#,
    );

    write_file(
        &root.join("packages/pkg2/pyproject.toml"),
        r#"
[project]
name = "my-package"
version = "1.0.0"
"#,
    );

    let err = discover(root).expect_err("expected collision to fail");
    let msg = format!("{}", err);
    assert!(
        msg.contains("normalize to the same PEP 503 name"),
        "error should mention PEP 503 collision: {}",
        msg
    );
}

#[test]
fn discover_allows_distinct_normalized_names() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "workspace-root"
version = "1.0.0"
dependencies = []

[tool.uv.workspace]
members = ["packages/*"]
"#,
    );

    // These normalize to different names: "my-package" vs "mypackage"
    write_file(
        &root.join("packages/pkg1/pyproject.toml"),
        r#"
[project]
name = "my-package"
version = "1.0.0"
"#,
    );

    write_file(
        &root.join("packages/pkg2/pyproject.toml"),
        r#"
[project]
name = "mypackage"
version = "1.0.0"
"#,
    );

    let packages = discover(root).expect("distinct names should succeed");
    assert_eq!(packages.len(), 3);
}

// ============================================================================
// Glob Pattern Tests
// ============================================================================

#[test]
fn discover_uv_workspace_with_recursive_glob() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "root"
version = "1.0.0"

[tool.uv.workspace]
members = ["packages/**"]
"#,
    );

    // Nested packages at different depths
    write_file(
        &root.join("packages/pkg-a/pyproject.toml"),
        r#"
[project]
name = "pkg-a"
version = "0.1.0"
"#,
    );

    write_file(
        &root.join("packages/nested/pkg-b/pyproject.toml"),
        r#"
[project]
name = "pkg-b"
version = "0.1.0"
"#,
    );

    let packages = discover(root).unwrap();
    let names: Vec<&str> = packages.iter().map(|p| p.name.as_str()).collect();

    assert!(names.contains(&"root"));
    assert!(names.contains(&"pkg-a"));
    assert!(names.contains(&"pkg-b"));
}

#[test]
fn discover_uv_workspace_with_mid_path_glob() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // Pattern like "packages/*/src" which should match packages/foo/src, packages/bar/src
    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "root"
version = "1.0.0"

[tool.uv.workspace]
members = ["packages/*/sub"]
"#,
    );

    write_file(
        &root.join("packages/foo/sub/pyproject.toml"),
        r#"
[project]
name = "foo-sub"
version = "0.1.0"
"#,
    );

    write_file(
        &root.join("packages/bar/sub/pyproject.toml"),
        r#"
[project]
name = "bar-sub"
version = "0.1.0"
"#,
    );

    // This one should NOT match (not in sub/)
    write_file(
        &root.join("packages/baz/pyproject.toml"),
        r#"
[project]
name = "baz-root"
version = "0.1.0"
"#,
    );

    let packages = discover(root).unwrap();
    let names: Vec<&str> = packages.iter().map(|p| p.name.as_str()).collect();

    assert!(names.contains(&"root"));
    assert!(names.contains(&"foo-sub"));
    assert!(names.contains(&"bar-sub"));
    assert!(!names.contains(&"baz-root"));
}

#[test]
fn discover_uv_workspace_with_prefix_glob() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // Pattern like "apps/app-*"
    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "root"
version = "1.0.0"

[tool.uv.workspace]
members = ["apps/app-*"]
"#,
    );

    write_file(
        &root.join("apps/app-web/pyproject.toml"),
        r#"
[project]
name = "app-web"
version = "0.1.0"
"#,
    );

    write_file(
        &root.join("apps/app-mobile/pyproject.toml"),
        r#"
[project]
name = "app-mobile"
version = "0.1.0"
"#,
    );

    // This should NOT match (doesn't start with "app-")
    write_file(
        &root.join("apps/other/pyproject.toml"),
        r#"
[project]
name = "other"
version = "0.1.0"
"#,
    );

    let packages = discover(root).unwrap();
    let names: Vec<&str> = packages.iter().map(|p| p.name.as_str()).collect();

    assert!(names.contains(&"root"));
    assert!(names.contains(&"app-web"));
    assert!(names.contains(&"app-mobile"));
    assert!(!names.contains(&"other"));
}

// ============================================================================
// Exclude Pattern Tests
// ============================================================================

#[test]
fn discover_uv_workspace_with_exclude() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "root"
version = "1.0.0"

[tool.uv.workspace]
members = ["packages/*"]
exclude = ["packages/test-fixtures"]
"#,
    );

    write_file(
        &root.join("packages/pkg-a/pyproject.toml"),
        r#"
[project]
name = "pkg-a"
version = "0.1.0"
"#,
    );

    write_file(
        &root.join("packages/test-fixtures/pyproject.toml"),
        r#"
[project]
name = "test-fixtures"
version = "0.0.0"
"#,
    );

    let packages = discover(root).unwrap();
    let names: Vec<&str> = packages.iter().map(|p| p.name.as_str()).collect();

    assert!(names.contains(&"root"));
    assert!(names.contains(&"pkg-a"));
    assert!(!names.contains(&"test-fixtures"));
}

#[test]
fn discover_uv_workspace_with_glob_exclude() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "root"
version = "1.0.0"

[tool.uv.workspace]
members = ["packages/*"]
exclude = ["packages/example-*"]
"#,
    );

    write_file(
        &root.join("packages/core/pyproject.toml"),
        r#"
[project]
name = "core"
version = "0.1.0"
"#,
    );

    write_file(
        &root.join("packages/example-basic/pyproject.toml"),
        r#"
[project]
name = "example-basic"
version = "0.0.0"
"#,
    );

    write_file(
        &root.join("packages/example-advanced/pyproject.toml"),
        r#"
[project]
name = "example-advanced"
version = "0.0.0"
"#,
    );

    let packages = discover(root).unwrap();
    let names: Vec<&str> = packages.iter().map(|p| p.name.as_str()).collect();

    assert!(names.contains(&"root"));
    assert!(names.contains(&"core"));
    assert!(!names.contains(&"example-basic"));
    assert!(!names.contains(&"example-advanced"));
}

#[test]
fn discover_uv_workspace_with_multiple_exclude_patterns() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "root"
version = "1.0.0"

[tool.uv.workspace]
members = ["packages/*"]
exclude = ["packages/test-*", "packages/examples"]
"#,
    );

    write_file(
        &root.join("packages/core/pyproject.toml"),
        r#"
[project]
name = "core"
version = "0.1.0"
"#,
    );

    write_file(
        &root.join("packages/test-unit/pyproject.toml"),
        r#"
[project]
name = "test-unit"
version = "0.0.0"
"#,
    );

    write_file(
        &root.join("packages/test-integration/pyproject.toml"),
        r#"
[project]
name = "test-integration"
version = "0.0.0"
"#,
    );

    write_file(
        &root.join("packages/examples/pyproject.toml"),
        r#"
[project]
name = "examples"
version = "0.0.0"
"#,
    );

    let packages = discover(root).unwrap();
    let names: Vec<&str> = packages.iter().map(|p| p.name.as_str()).collect();

    assert!(names.contains(&"root"));
    assert!(names.contains(&"core"));
    assert!(!names.contains(&"test-unit"));
    assert!(!names.contains(&"test-integration"));
    assert!(!names.contains(&"examples"));
}

#[test]
fn discover_uv_workspace_exclude_does_not_affect_root() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // The root package should not be excluded even if the pattern matches
    write_file(
        &root.join("pyproject.toml"),
        r#"
[project]
name = "root"
version = "1.0.0"

[tool.uv.workspace]
members = ["packages/*"]
exclude = ["packages/*"]
"#,
    );

    write_file(
        &root.join("packages/pkg-a/pyproject.toml"),
        r#"
[project]
name = "pkg-a"
version = "0.1.0"
"#,
    );

    let packages = discover(root).unwrap();
    let names: Vec<&str> = packages.iter().map(|p| p.name.as_str()).collect();

    // Root should still be included
    assert!(names.contains(&"root"));
    // But packages matched by exclude should not
    assert!(!names.contains(&"pkg-a"));
}

#[test]
fn expand_uv_member_pattern_handles_plain_path() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    write_file(
        &root.join("libs/core/pyproject.toml"),
        r#"
[project]
name = "core"
version = "0.1.0"
"#,
    );

    let mut paths = BTreeSet::new();
    expand_uv_member_pattern(root, "libs/core", &mut paths).unwrap();

    assert_eq!(paths.len(), 1);
    assert!(paths.iter().next().unwrap().ends_with("libs/core"));
}

#[test]
fn expand_uv_member_pattern_ignores_nonexistent_plain_path() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    let mut paths = BTreeSet::new();
    // Unlike Cargo, uv silently ignores non-existent members
    expand_uv_member_pattern(root, "nonexistent/pkg", &mut paths).unwrap();

    assert!(paths.is_empty());
}

#[test]
fn expand_uv_member_pattern_ignores_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // Create a file that matches the pattern but is not a directory
    write_file(&root.join("packages/not-a-dir"), "just a file");

    // Also create a valid package directory
    write_file(
        &root.join("packages/valid-pkg/pyproject.toml"),
        r#"
[project]
name = "valid-pkg"
version = "0.1.0"
"#,
    );

    let mut paths = BTreeSet::new();
    expand_uv_member_pattern(root, "packages/*", &mut paths).unwrap();

    assert_eq!(paths.len(), 1);
    assert!(paths.iter().next().unwrap().ends_with("valid-pkg"));
}

#[test]
fn parse_publish_index_default_when_no_index() {
    let source = r#"
[project]
name = "pkg"
version = "1.0.0"
"#;
    assert_eq!(parse_publish_index(source), PublishIndex::Default);
}

#[test]
fn parse_publish_index_default_when_index_lacks_publish_url() {
    let source = r#"
[[tool.uv.index]]
name = "internal"
url = "https://example.com/simple/"
"#;
    assert_eq!(parse_publish_index(source), PublishIndex::Default);
}

#[test]
fn parse_publish_index_named_for_single_publish_url() {
    let source = r#"
[[tool.uv.index]]
name = "internal"
url = "https://example.com/simple/"
publish-url = "https://example.com/upload/"
"#;
    assert_eq!(
        parse_publish_index(source),
        PublishIndex::Named("internal".to_string())
    );
}

#[test]
fn parse_publish_index_named_ignores_resolution_only_siblings() {
    let source = r#"
[[tool.uv.index]]
name = "mirror"
url = "https://mirror.example.com/simple/"

[[tool.uv.index]]
name = "private"
url = "https://private.example.com/simple/"
publish-url = "https://private.example.com/upload/"
"#;
    assert_eq!(
        parse_publish_index(source),
        PublishIndex::Named("private".to_string())
    );
}

#[test]
fn parse_publish_index_ignores_blank_publish_url() {
    let source = r#"
[[tool.uv.index]]
name = "internal"
publish-url = "   "
"#;
    assert_eq!(parse_publish_index(source), PublishIndex::Default);
}

#[test]
fn parse_publish_index_ambiguous_for_multiple_publish_urls() {
    let source = r#"
[[tool.uv.index]]
name = "alpha"
publish-url = "https://alpha.example.com/upload/"

[[tool.uv.index]]
name = "beta"
publish-url = "https://beta.example.com/upload/"
"#;
    assert_eq!(
        parse_publish_index(source),
        PublishIndex::Ambiguous(vec!["alpha".to_string(), "beta".to_string()])
    );
}

#[test]
fn publish_index_arg_errors_when_ambiguous() {
    let source = r#"
[[tool.uv.index]]
name = "alpha"
publish-url = "https://alpha.example.com/upload/"

[[tool.uv.index]]
name = "beta"
publish-url = "https://beta.example.com/upload/"
"#;
    let err = publish_index_arg(source, Path::new("/tmp/pyproject.toml"))
        .expect_err("expected ambiguous indexes to error");
    let message = err.to_string();
    assert!(message.contains("multiple uv indexes"));
    assert!(message.contains("alpha, beta"));
}

#[test]
fn publish_index_arg_resolves_single_target() {
    let source = r#"
[[tool.uv.index]]
name = "private"
publish-url = "https://private.example.com/upload/"
"#;
    let resolved = publish_index_arg(source, Path::new("/tmp/pyproject.toml")).unwrap();
    assert_eq!(resolved, Some("private".to_string()));
}

#[test]
fn resolve_publish_index_yields_to_user_override() {
    let source = r#"
[[tool.uv.index]]
name = "alpha"
publish-url = "https://alpha.example.com/upload/"

[[tool.uv.index]]
name = "beta"
publish-url = "https://beta.example.com/upload/"
"#;
    let extra = vec!["--index".to_string(), "alpha".to_string()];
    let resolved = resolve_publish_index(source, Path::new("/tmp/pyproject.toml"), &extra).unwrap();
    assert_eq!(resolved, None);
}

#[test]
fn resolve_publish_index_resolves_named_without_override() {
    let source = r#"
[[tool.uv.index]]
name = "private"
publish-url = "https://private.example.com/upload/"
"#;
    let resolved = resolve_publish_index(source, Path::new("/tmp/pyproject.toml"), &[]).unwrap();
    assert_eq!(resolved, Some("private".to_string()));
}

#[test]
fn parse_publish_index_ambiguous_lists_unnamed_targets() {
    let source = r#"
[[tool.uv.index]]
name = "alpha"
publish-url = "https://alpha.example.com/upload/"

[[tool.uv.index]]
publish-url = "https://beta.example.com/upload/"
"#;
    assert_eq!(
        parse_publish_index(source),
        PublishIndex::Ambiguous(vec!["alpha".to_string(), "<unnamed>".to_string()])
    );
}

#[test]
fn parse_publish_index_handles_inline_table_form() {
    let source = r#"
[tool.uv]
index = [
    { name = "private", url = "https://private.example.com/simple/", publish-url = "https://private.example.com/upload/" },
]
"#;
    assert_eq!(
        parse_publish_index(source),
        PublishIndex::Named("private".to_string())
    );
}

#[test]
fn parse_publish_index_unnamed_when_publish_url_lacks_name() {
    let source = r#"
[[tool.uv.index]]
publish-url = "https://private.example.com/upload/"
"#;
    assert_eq!(parse_publish_index(source), PublishIndex::Unnamed);
}

#[test]
fn publish_index_arg_errors_when_unnamed() {
    let source = r#"
[[tool.uv.index]]
publish-url = "https://private.example.com/upload/"
"#;
    let err = publish_index_arg(source, Path::new("/tmp/pyproject.toml"))
        .expect_err("a publish-url without a name cannot be targeted");
    assert!(err.to_string().contains("no name"));
}

#[test]
fn extra_args_select_index_detects_user_flags() {
    assert!(extra_args_select_index(&[
        "--index".to_string(),
        "foo".to_string()
    ]));
    assert!(extra_args_select_index(&["--index=foo".to_string()]));
    assert!(extra_args_select_index(&["--publish-url".to_string()]));
    assert!(extra_args_select_index(&[
        "--check-url=https://x/simple/".to_string()
    ]));
}

#[test]
fn extra_args_select_index_false_for_unrelated_flags() {
    assert!(!extra_args_select_index(&[]));
    assert!(!extra_args_select_index(&[
        "--no-attestations".to_string(),
        "--token".to_string(),
        "secret".to_string(),
    ]));
}

#[test]
fn has_private_publish_index_true_for_publish_url_manifest() {
    let temp = tempfile::tempdir().unwrap();
    let manifest = temp.path().join("pyproject.toml");
    write_file(
        &manifest,
        r#"
[project]
name = "pkg"
version = "1.0.0"

[[tool.uv.index]]
name = "private"
publish-url = "https://private.example.com/upload/"
"#,
    );
    assert!(has_private_publish_index(&manifest));
}

#[test]
fn has_private_publish_index_true_for_tool_uv_publish_url_manifest() {
    let temp = tempfile::tempdir().unwrap();
    let manifest = temp.path().join("pyproject.toml");
    write_file(
        &manifest,
        r#"
[project]
name = "pkg"
version = "1.0.0"

[tool.uv]
publish-url = "https://private.example.com/upload/"
"#,
    );
    assert!(has_private_publish_index(&manifest));
}

#[test]
fn has_private_publish_index_false_for_blank_tool_uv_publish_url() {
    let temp = tempfile::tempdir().unwrap();
    let manifest = temp.path().join("pyproject.toml");
    write_file(
        &manifest,
        r#"
[project]
name = "pkg"
version = "1.0.0"

[tool.uv]
publish-url = "  "
"#,
    );
    assert!(!has_private_publish_index(&manifest));
}

#[test]
fn has_private_publish_index_false_for_public_manifest() {
    let temp = tempfile::tempdir().unwrap();
    let manifest = temp.path().join("pyproject.toml");
    write_file(
        &manifest,
        r#"
[project]
name = "pkg"
version = "1.0.0"
"#,
    );
    assert!(!has_private_publish_index(&manifest));
}

mod constraint_validation {
    use super::*;
    use crate::types::ConstraintCheckResult;

    fn assert_constraint(constraint: &str, new_version: &str) -> ConstraintCheckResult {
        let temp = tempfile::tempdir().unwrap();
        let manifest_path = temp.path().join("pyproject.toml");
        let content = format!(
            r#"[project]
name = "test-pkg"
version = "1.0.0"
dependencies = ["test-dep{}"]
"#,
            constraint
        );
        fs::write(&manifest_path, &content).unwrap();

        let text = fs::read_to_string(&manifest_path).unwrap();
        let constraint = match find_dependency_constraint(&text, "test-dep").unwrap() {
            Some(c) => c,
            None => {
                return ConstraintCheckResult::Skipped {
                    reason: "dependency 'test-dep' not found in manifest".to_string(),
                };
            }
        };
        check_pep440_constraint(&constraint, new_version).unwrap()
    }

    fn assert_satisfied(constraint: &str, new_version: &str) {
        assert_eq!(
            assert_constraint(constraint, new_version),
            ConstraintCheckResult::Satisfied,
            "expected '{}' to be satisfied by '{}'",
            constraint,
            new_version
        );
    }

    fn assert_not_satisfied(constraint: &str, new_version: &str) {
        let result = assert_constraint(constraint, new_version);
        assert!(
            matches!(result, ConstraintCheckResult::NotSatisfied { .. }),
            "expected '{}' to be not satisfied by '{}', got {:?}",
            constraint,
            new_version,
            result
        );
    }

    fn assert_skipped(constraint: &str, new_version: &str) {
        let result = assert_constraint(constraint, new_version);
        assert!(
            matches!(result, ConstraintCheckResult::Skipped { .. }),
            "expected '{}' to be skipped for '{}', got {:?}",
            constraint,
            new_version,
            result
        );
    }

    #[test]
    fn compatible_release_3_part_satisfied() {
        assert_satisfied("~=1.4.2", "1.4.5");
    }

    #[test]
    fn compatible_release_2_part_satisfied() {
        assert_satisfied("~=1.4", "1.5.0");
    }

    #[test]
    fn compatible_release_3_part_not_satisfied() {
        assert_not_satisfied("~=1.4.2", "1.5.0");
    }

    #[test]
    fn compatible_release_2_part_not_satisfied() {
        assert_not_satisfied("~=1.4", "2.0.0");
    }

    #[test]
    fn exact_satisfied() {
        assert_satisfied("==1.2.3", "1.2.3");
    }

    #[test]
    fn exact_not_satisfied() {
        assert_not_satisfied("==1.2.3", "1.2.4");
    }

    #[test]
    fn exact_wildcard_satisfied() {
        assert_satisfied("==1.2.*", "1.2.5");
    }

    #[test]
    fn exact_wildcard_not_satisfied() {
        assert_not_satisfied("==1.2.*", "1.3.0");
    }

    #[test]
    fn not_equal_satisfied() {
        assert_satisfied("!=1.0.0", "2.0.0");
    }

    #[test]
    fn not_equal_not_satisfied() {
        assert_not_satisfied("!=1.0.0", "1.0.0");
    }

    #[test]
    fn not_equal_wildcard_satisfied() {
        assert_satisfied("!=1.0.*", "2.0.0");
    }

    #[test]
    fn not_equal_wildcard_not_satisfied() {
        assert_not_satisfied("!=1.0.*", "1.0.5");
    }

    #[test]
    fn gte_satisfied() {
        assert_satisfied(">=1.0.0", "2.0.0");
    }

    #[test]
    fn gte_not_satisfied() {
        assert_not_satisfied(">=2.0.0", "1.9.9");
    }

    #[test]
    fn gt_satisfied() {
        assert_satisfied(">1.0.0", "1.0.1");
    }

    #[test]
    fn gt_not_satisfied_equal() {
        assert_not_satisfied(">1.0.0", "1.0.0");
    }

    #[test]
    fn lte_satisfied() {
        assert_satisfied("<=2.0.0", "2.0.0");
    }

    #[test]
    fn lte_not_satisfied() {
        assert_not_satisfied("<=2.0.0", "2.0.1");
    }

    #[test]
    fn lt_satisfied() {
        assert_satisfied("<2.0.0", "1.9.9");
    }

    #[test]
    fn lt_not_satisfied() {
        assert_not_satisfied("<2.0.0", "2.0.0");
    }

    #[test]
    fn compound_and_satisfied() {
        assert_satisfied(">=1.0.0,<2.0.0", "1.5.0");
    }

    #[test]
    fn compound_and_not_satisfied() {
        assert_not_satisfied(">=1.0.0,<2.0.0", "2.0.0");
    }

    #[test]
    fn compound_and_whitespace_satisfied() {
        assert_satisfied(">=1.0, <2.0", "1.5.0");
    }

    #[test]
    fn one_segment_bound_satisfied() {
        assert_satisfied(">=2.8.1,<4", "2.9.0");
    }

    #[test]
    fn one_segment_bound_not_satisfied() {
        assert_not_satisfied(">=1.0,<2", "3.0.0");
    }

    #[test]
    fn exact_one_segment_satisfied() {
        assert_satisfied("==4", "4.0.0");
    }

    #[test]
    fn exact_one_segment_not_satisfied() {
        assert_not_satisfied("==4", "4.1.0");
    }

    #[test]
    fn skip_compatible_release_with_one_segment() {
        assert_skipped("~=2", "2.5.0");
        assert_skipped("~=2.post1", "2.5.0");
    }

    #[test]
    fn skip_bare_one_segment_version_as_pinned() {
        assert_eq!(
            check_pep440_constraint("4", "5.0.0").unwrap(),
            ConstraintCheckResult::Skipped {
                reason: "pinned version".to_string()
            }
        );
    }

    #[test]
    fn skip_pinned_version() {
        assert_skipped("1.2.3", "2.0.0");
    }

    #[test]
    fn skip_prerelease_version() {
        assert_skipped("~=1.0.0", "2.0.0-beta.1");
    }

    #[test]
    fn skip_url_dependency() {
        let temp = tempfile::tempdir().unwrap();
        let manifest_path = temp.path().join("pyproject.toml");
        let content = r#"[project]
name = "test-pkg"
version = "1.0.0"
dependencies = ["test-dep @ https://example.com/archive.tar.gz"]
"#;
        fs::write(&manifest_path, content).unwrap();

        let text = fs::read_to_string(&manifest_path).unwrap();
        let constraint = find_dependency_constraint(&text, "test-dep")
            .unwrap()
            .unwrap();
        let result = check_pep440_constraint(&constraint, "2.0.0").unwrap();
        assert!(
            matches!(result, ConstraintCheckResult::Skipped { .. }),
            "expected URL dependency to be skipped, got {:?}",
            result
        );
    }

    #[test]
    fn skip_dep_not_found() {
        let temp = tempfile::tempdir().unwrap();
        let manifest_path = temp.path().join("pyproject.toml");
        let content = r#"[project]
name = "test-pkg"
version = "1.0.0"
dependencies = []
"#;
        fs::write(&manifest_path, content).unwrap();

        let text = fs::read_to_string(&manifest_path).unwrap();
        let result = find_dependency_constraint(&text, "missing-dep").unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn skip_empty_constraint() {
        assert_skipped("", "1.0.0");
    }

    #[test]
    fn skip_prerelease_in_constraint() {
        assert_skipped(">=1.0.0a1", "2.0.0");
    }

    #[test]
    fn extras_parsed_correctly() {
        let temp = tempfile::tempdir().unwrap();
        let manifest_path = temp.path().join("pyproject.toml");
        let content = r#"[project]
name = "test-pkg"
version = "1.0.0"
dependencies = ["test-dep[extra]>=1.0.0"]
"#;
        fs::write(&manifest_path, content).unwrap();

        let text = fs::read_to_string(&manifest_path).unwrap();
        let constraint = find_dependency_constraint(&text, "test-dep")
            .unwrap()
            .unwrap();
        let result = check_pep440_constraint(&constraint, "1.5.0").unwrap();
        assert_eq!(result, ConstraintCheckResult::Satisfied);
    }

    #[test]
    fn marker_stripped_constraint_evaluated() {
        let temp = tempfile::tempdir().unwrap();
        let manifest_path = temp.path().join("pyproject.toml");
        let content = r#"[project]
name = "test-pkg"
version = "1.0.0"
dependencies = ["test-dep>=1.0.0; python_version>=\"3.8\""]
"#;
        fs::write(&manifest_path, content).unwrap();

        let text = fs::read_to_string(&manifest_path).unwrap();
        let constraint = find_dependency_constraint(&text, "test-dep")
            .unwrap()
            .unwrap();
        let result = check_pep440_constraint(&constraint, "1.5.0").unwrap();
        assert_eq!(result, ConstraintCheckResult::Satisfied);
    }

    #[test]
    fn extras_and_marker_stripped() {
        let temp = tempfile::tempdir().unwrap();
        let manifest_path = temp.path().join("pyproject.toml");
        let content = r#"[project]
name = "test-pkg"
version = "1.0.0"
dependencies = ["test-dep[extra]>=1.0.0; python_version>=\"3.8\""]
"#;
        fs::write(&manifest_path, content).unwrap();

        let text = fs::read_to_string(&manifest_path).unwrap();
        let constraint = find_dependency_constraint(&text, "test-dep")
            .unwrap()
            .unwrap();
        let result = check_pep440_constraint(&constraint, "1.5.0").unwrap();
        assert_eq!(result, ConstraintCheckResult::Satisfied);
    }

    #[test]
    fn pep503_normalization() {
        let temp = tempfile::tempdir().unwrap();
        let manifest_path = temp.path().join("pyproject.toml");
        let content = r#"[project]
name = "test-pkg"
version = "1.0.0"
dependencies = ["Test_Dep>=1.0.0"]
"#;
        fs::write(&manifest_path, content).unwrap();

        let text = fs::read_to_string(&manifest_path).unwrap();
        let constraint = find_dependency_constraint(&text, "test-dep")
            .unwrap()
            .unwrap();
        let result = check_pep440_constraint(&constraint, "1.5.0").unwrap();
        assert_eq!(result, ConstraintCheckResult::Satisfied);
    }

    #[test]
    fn optional_dependency_found() {
        let temp = tempfile::tempdir().unwrap();
        let manifest_path = temp.path().join("pyproject.toml");
        let content = r#"[project]
name = "test-pkg"
version = "1.0.0"
dependencies = []

[project.optional-dependencies]
dev = ["test-dep>=1.0.0"]
"#;
        fs::write(&manifest_path, content).unwrap();

        let text = fs::read_to_string(&manifest_path).unwrap();
        let constraint = find_dependency_constraint(&text, "test-dep")
            .unwrap()
            .unwrap();
        let result = check_pep440_constraint(&constraint, "1.5.0").unwrap();
        assert_eq!(result, ConstraintCheckResult::Satisfied);
    }

    #[test]
    fn post_release_version_not_skipped() {
        // .post is stable, must not be skipped as pre-release
        assert_satisfied(">=1.0.0", "1.0.0.post1");
    }

    #[test]
    fn post_release_constraint_not_skipped() {
        // .post in constraint is stable, must not be skipped
        assert_satisfied(">=1.0.0.post1", "2.0.0");
    }
}
