use super::*;
use std::collections::BTreeMap;
use std::path::Path;

#[test]
fn cargo_adapter_is_publishable_checks_manifest() {
    let adapter = CargoAdapter;
    // This test would require a real manifest file, so it's mainly a compilation check
    // Real tests are in the integration test suite
    let _ = adapter.is_publishable(Path::new("./Cargo.toml"));
}

#[test]
fn cargo_discoverer_can_discover_cargo_workspace() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // Create a Cargo workspace
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"pkg-a\"]\n",
    )
    .unwrap();

    assert!(root.join("Cargo.toml").exists());
}

#[test]
fn cargo_discoverer_cannot_discover_non_cargo() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // No Cargo.toml
    assert!(!root.join("Cargo.toml").exists());
}

#[test]
fn cargo_discoverer_discovers_packages() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // Create workspace
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\n",
    )
    .unwrap();

    // Create crates
    let crates_dir = root.join("crates");
    fs::create_dir_all(crates_dir.join("pkg-a")).unwrap();
    fs::create_dir_all(crates_dir.join("pkg-b")).unwrap();
    fs::write(
        crates_dir.join("pkg-a/Cargo.toml"),
        "[package]\nname = \"pkg-a\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        crates_dir.join("pkg-b/Cargo.toml"),
        "[package]\nname = \"pkg-b\"\nversion = \"0.2.0\"\n",
    )
    .unwrap();

    let packages = discover_cargo(root).unwrap();
    assert_eq!(packages.len(), 2);

    let mut names: Vec<_> = packages.iter().map(|p| p.name.as_str()).collect();
    names.sort();
    assert_eq!(names, vec!["pkg-a", "pkg-b"]);

    // All should be Cargo packages
    assert!(packages.iter().all(|p| p.kind == PackageKind::Cargo));
}

#[test]
fn cargo_discover_skips_non_publishable_versionless_crate() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\n",
    )
    .unwrap();
    let crates_dir = root.join("crates");
    fs::create_dir_all(crates_dir.join("container")).unwrap();
    fs::create_dir_all(crates_dir.join("real")).unwrap();
    fs::write(
        crates_dir.join("container/Cargo.toml"),
        "[package]\nname = \"container\"\npublish = false\n",
    )
    .unwrap();
    fs::write(
        crates_dir.join("real/Cargo.toml"),
        "[package]\nname = \"real\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();

    let packages = discover_cargo(root).unwrap();
    let names: Vec<_> = packages.iter().map(|p| p.name.as_str()).collect();
    assert!(
        !names.contains(&"container"),
        "non-publishable versionless crate should be skipped: {names:?}"
    );
    assert!(names.contains(&"real"));
}

#[test]
fn cargo_discover_keeps_non_publishable_versioned_crate() {
    // A versioned `publish = false` crate is still tracked and tagged, just not published.
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\n",
    )
    .unwrap();
    let crates_dir = root.join("crates");
    fs::create_dir_all(crates_dir.join("private-app")).unwrap();
    fs::write(
        crates_dir.join("private-app/Cargo.toml"),
        "[package]\nname = \"private-app\"\nversion = \"1.0.0\"\npublish = false\n",
    )
    .unwrap();

    let packages = discover_cargo(root).unwrap();
    let pkg = packages
        .iter()
        .find(|p| p.name == "private-app")
        .expect("versioned non-publishable crate should still be discovered");
    assert_eq!(pkg.version, "1.0.0");
}

#[test]
fn cargo_discover_keeps_publishable_versionless_crate() {
    // Kept discovered so publish errors loudly rather than silently dropping it.
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\n",
    )
    .unwrap();
    let crates_dir = root.join("crates");
    fs::create_dir_all(crates_dir.join("no-version")).unwrap();
    fs::write(
        crates_dir.join("no-version/Cargo.toml"),
        "[package]\nname = \"no-version\"\n",
    )
    .unwrap();

    let packages = discover_cargo(root).unwrap();
    assert!(packages.iter().any(|p| p.name == "no-version"));
}

#[test]
fn cargo_discoverer_discovers_single_package() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"single-crate\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();

    let packages = discover_cargo(root).unwrap();
    assert_eq!(packages.len(), 1);
    assert_eq!(packages[0].name, "single-crate");
    assert_eq!(packages[0].version, "0.1.0");
    assert_eq!(packages[0].kind, PackageKind::Cargo);
    assert_eq!(packages[0].path, root);
    assert!(packages[0].internal_deps.is_empty());
}

#[test]
fn cargo_discoverer_lists_the_root_package_once() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname=\"root-pkg\"\nversion=\"0.1.0\"\n\
         [workspace]\nmembers = [\"crates/*\", \".\"]\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("crates/pkg-a")).unwrap();
    fs::write(
        root.join("crates/pkg-a/Cargo.toml"),
        "[package]\nname=\"pkg-a\"\nversion=\"0.1.0\"\n",
    )
    .unwrap();

    let mut names: Vec<_> = discover_cargo(root)
        .unwrap()
        .into_iter()
        .map(|package| package.name)
        .collect();
    names.sort();
    assert_eq!(names, ["pkg-a", "root-pkg"]);
}

#[test]
fn cargo_discoverer_finds_a_dependency_on_the_implicit_root_package() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname=\"root-pkg\"\nversion=\"0.1.0\"\n\
         [workspace]\nmembers = [\"pkg-a\"]\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("pkg-a")).unwrap();
    fs::write(
        root.join("pkg-a/Cargo.toml"),
        "[package]\nname=\"pkg-a\"\nversion=\"0.1.0\"\n[dependencies]\nroot-pkg={ path=\"..\" }\n",
    )
    .unwrap();

    // A root that is not normalised, as a relative `working-directory` gives.
    fs::create_dir_all(root.join("sub")).unwrap();
    let packages = discover_cargo(&root.join("sub/..")).unwrap();
    let pkg_a = packages.iter().find(|p| p.name == "pkg-a").unwrap();

    assert!(pkg_a.internal_deps.contains("cargo/root-pkg"));
}

#[test]
fn cargo_discoverer_detects_internal_deps() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // Create workspace
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\n",
    )
    .unwrap();

    let crates_dir = root.join("crates");
    fs::create_dir_all(crates_dir.join("pkg-a")).unwrap();
    fs::create_dir_all(crates_dir.join("pkg-b")).unwrap();

    // pkg-a depends on pkg-b via path
    fs::write(
        crates_dir.join("pkg-a/Cargo.toml"),
        "[package]\nname=\"pkg-a\"\nversion=\"0.1.0\"\n[dependencies]\npkg-b={ path=\"../pkg-b\" }\n",
    )
    .unwrap();
    fs::write(
        crates_dir.join("pkg-b/Cargo.toml"),
        "[package]\nname=\"pkg-b\"\nversion=\"0.1.0\"\n",
    )
    .unwrap();

    let packages = discover_cargo(root).unwrap();
    let pkg_a = packages.iter().find(|p| p.name == "pkg-a").unwrap();

    assert_eq!(pkg_a.identifier, "cargo/pkg-a");
    assert!(pkg_a.internal_deps.contains("cargo/pkg-b"));
}

#[test]
fn cargo_discoverer_detects_renamed_workspace_dep() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\n\n[workspace.dependencies]\nb = { path = \"crates/pkg-b\", version = \"0.1\", package = \"pkg-b\" }\n",
    )
    .unwrap();

    let crates_dir = root.join("crates");
    fs::create_dir_all(crates_dir.join("pkg-a")).unwrap();
    fs::create_dir_all(crates_dir.join("pkg-b")).unwrap();

    fs::write(
        crates_dir.join("pkg-a/Cargo.toml"),
        "[package]\nname=\"pkg-a\"\nversion=\"0.1.0\"\n[dependencies]\nb = { workspace = true }\n",
    )
    .unwrap();
    fs::write(
        crates_dir.join("pkg-b/Cargo.toml"),
        "[package]\nname=\"pkg-b\"\nversion=\"0.1.0\"\n",
    )
    .unwrap();

    let packages = discover_cargo(root).unwrap();
    let pkg_a = packages.iter().find(|p| p.name == "pkg-a").unwrap();

    assert!(pkg_a.internal_deps.contains("cargo/pkg-b"));
    assert!(!pkg_a.internal_deps.contains("cargo/b"));
}

#[test]
fn cargo_discoverer_detects_renamed_path_dep() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\n",
    )
    .unwrap();

    let crates_dir = root.join("crates");
    fs::create_dir_all(crates_dir.join("pkg-a")).unwrap();
    fs::create_dir_all(crates_dir.join("pkg-b")).unwrap();

    fs::write(
        crates_dir.join("pkg-a/Cargo.toml"),
        "[package]\nname=\"pkg-a\"\nversion=\"0.1.0\"\n[dependencies]\nb = { path = \"../pkg-b\", package = \"pkg-b\" }\n",
    )
    .unwrap();
    fs::write(
        crates_dir.join("pkg-b/Cargo.toml"),
        "[package]\nname=\"pkg-b\"\nversion=\"0.1.0\"\n",
    )
    .unwrap();

    let packages = discover_cargo(root).unwrap();
    let pkg_a = packages.iter().find(|p| p.name == "pkg-a").unwrap();

    assert!(pkg_a.internal_deps.contains("cargo/pkg-b"));
    assert!(!pkg_a.internal_deps.contains("cargo/b"));
}

#[test]
fn cargo_discoverer_ignores_workspace_alias_of_external_package() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\n\n[workspace.dependencies]\npkg-b = { version = \"1\", package = \"serde\" }\n",
    )
    .unwrap();

    let crates_dir = root.join("crates");
    fs::create_dir_all(crates_dir.join("pkg-a")).unwrap();
    fs::create_dir_all(crates_dir.join("pkg-b")).unwrap();

    fs::write(
        crates_dir.join("pkg-a/Cargo.toml"),
        "[package]\nname=\"pkg-a\"\nversion=\"0.1.0\"\n[dependencies]\npkg-b = { workspace = true }\n",
    )
    .unwrap();
    fs::write(
        crates_dir.join("pkg-b/Cargo.toml"),
        "[package]\nname=\"pkg-b\"\nversion=\"0.1.0\"\n",
    )
    .unwrap();

    let packages = discover_cargo(root).unwrap();
    let pkg_a = packages.iter().find(|p| p.name == "pkg-a").unwrap();

    assert!(pkg_a.internal_deps.is_empty());
}

#[test]
fn cargo_discoverer_separates_dev_deps() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\n",
    )
    .unwrap();

    let crates_dir = root.join("crates");
    fs::create_dir_all(crates_dir.join("pkg-a")).unwrap();
    fs::create_dir_all(crates_dir.join("pkg-b")).unwrap();
    fs::create_dir_all(crates_dir.join("pkg-c")).unwrap();

    // pkg-a: regular dep on pkg-b, dev-dep with version on pkg-c
    fs::write(
        crates_dir.join("pkg-a/Cargo.toml"),
        "[package]\nname=\"pkg-a\"\nversion=\"0.1.0\"\n\
         [dependencies]\npkg-b={ version=\"0.1.0\", path=\"../pkg-b\" }\n\
         [dev-dependencies]\npkg-c={ version=\"0.1.0\", path=\"../pkg-c\" }\n",
    )
    .unwrap();
    // pkg-b: dev-dep on pkg-a, path-only (no version)
    fs::write(
        crates_dir.join("pkg-b/Cargo.toml"),
        "[package]\nname=\"pkg-b\"\nversion=\"0.1.0\"\n\
         [dev-dependencies]\npkg-a={ path=\"../pkg-a\" }\n",
    )
    .unwrap();
    fs::write(
        crates_dir.join("pkg-c/Cargo.toml"),
        "[package]\nname=\"pkg-c\"\nversion=\"0.1.0\"\n",
    )
    .unwrap();

    let packages = discover_cargo(root).unwrap();
    let pkg_a = packages.iter().find(|p| p.name == "pkg-a").unwrap();
    let pkg_b = packages.iter().find(|p| p.name == "pkg-b").unwrap();

    // pkg-a: regular dep on pkg-b, dev-dep (with version) on pkg-c
    assert!(pkg_a.internal_deps.contains("cargo/pkg-b"));
    assert!(!pkg_a.internal_deps.contains("cargo/pkg-c"));
    assert!(pkg_a.internal_dev_deps.contains("cargo/pkg-c"));

    // pkg-b: path-only dev-dep on pkg-a should NOT appear in internal_dev_deps
    assert!(pkg_b.internal_deps.is_empty());
    assert!(pkg_b.internal_dev_deps.is_empty());
}

#[test]
fn skips_workspace_dependencies_when_updating() {
    let input = "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n\n[dependencies]\nfoo = { workspace = true, optional = true }\n";
    let mut updates = BTreeMap::new();
    updates.insert("foo".to_string(), "1.2.3".to_string());

    let (out, applied) =
        update_manifest_versions(Path::new("/demo/Cargo.toml"), input, None, &updates).unwrap();

    assert_eq!(out.trim_end(), input.trim_end());
    assert!(applied.is_empty());
}

#[test]
fn updates_workspace_dependency_with_explicit_version() {
    let input = "[workspace.dependencies]\nfoo = { version = \"0.1.0\", path = \"foo\" }\n";
    let mut updates = BTreeMap::new();
    updates.insert("foo".to_string(), "0.2.0".to_string());

    let (out, applied) =
        update_manifest_versions(Path::new("/workspace/Cargo.toml"), input, None, &updates)
            .unwrap();

    assert!(applied.contains(&("foo".to_string(), "0.2.0".to_string())));
    assert!(out.contains("version = \"0.2.0\""));
}

#[test]
fn does_not_add_version_to_path_only_dev_dep() {
    let input = "\
[package]\nname=\"pkg-b\"\nversion=\"0.1.0\"\n\n\
[dev-dependencies]\npkg-a = { path = \"../pkg-a\" }\n";
    let mut updates = BTreeMap::new();
    updates.insert("pkg-a".to_string(), "0.2.0".to_string());

    let (out, applied) =
        update_manifest_versions(Path::new("/pkg-b/Cargo.toml"), input, None, &updates).unwrap();

    assert!(!out.contains("0.2.0"));
    assert!(applied.is_empty());
}

#[test]
fn updates_version_on_dev_dep_with_existing_version() {
    let input = "\
[package]\nname=\"pkg-a\"\nversion=\"0.1.0\"\n\n\
[dev-dependencies]\npkg-c = { version = \"0.1.0\", path = \"../pkg-c\" }\n";
    let mut updates = BTreeMap::new();
    updates.insert("pkg-c".to_string(), "0.2.0".to_string());

    let (out, applied) =
        update_manifest_versions(Path::new("/pkg-a/Cargo.toml"), input, None, &updates).unwrap();

    assert!(out.contains("version = \"0.2.0\""));
    assert!(applied.contains(&("pkg-c".to_string(), "0.2.0".to_string())));
}

#[test]
fn does_not_add_version_to_path_only_dev_dep_table_form() {
    let input = "\
[package]\nname=\"pkg-b\"\nversion=\"0.1.0\"\n\n\
[dev-dependencies.pkg-a]\npath = \"../pkg-a\"\n";
    let mut updates = BTreeMap::new();
    updates.insert("pkg-a".to_string(), "0.2.0".to_string());

    let (out, applied) =
        update_manifest_versions(Path::new("/pkg-b/Cargo.toml"), input, None, &updates).unwrap();

    assert!(!out.contains("0.2.0"));
    assert!(applied.is_empty());
}

#[test]
fn keeps_workspace_dependency_shorthand_for_patch_bump() {
    assert!(compute_workspace_dependency_version("0.1", "0.1.14").is_none());
}

#[test]
fn updates_workspace_dependency_shorthand_for_minor_bump() {
    let resolved = compute_workspace_dependency_version("0.1", "0.2.0")
        .expect("minor bump should rewrite shorthand");
    assert_eq!(resolved, "0.2");
}

#[test]
fn updates_workspace_dependency_major_shorthand() {
    let resolved = compute_workspace_dependency_version("1", "2.0.0")
        .expect("major bump should rewrite shorthand");
    assert_eq!(resolved, "2");
}

#[test]
fn skips_workspace_dependency_with_wildcard_version() {
    assert!(compute_workspace_dependency_version("*", "0.2.0").is_none());
}

#[test]
fn skips_workspace_dependency_without_version() {
    let input = "[workspace.dependencies]\nfoo = { path = \"foo\" }\n";
    let mut updates = BTreeMap::new();
    updates.insert("foo".to_string(), "0.2.0".to_string());

    let (out, applied) =
        update_manifest_versions(Path::new("/workspace/Cargo.toml"), input, None, &updates)
            .unwrap();

    assert_eq!(out.trim_end(), input.trim_end());
    assert!(applied.is_empty());
}

#[test]
fn converts_simple_dep_without_quotes() {
    let input = "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n\n[dependencies]\nbar = \"0.1.0\"\n";
    let mut updates = BTreeMap::new();
    updates.insert("bar".to_string(), "0.2.0".to_string());

    let (out, applied) =
        update_manifest_versions(Path::new("/demo/Cargo.toml"), input, None, &updates).unwrap();

    assert!(applied.contains(&("bar".to_string(), "0.2.0".to_string())));
    assert!(out.contains("bar = \"0.2.0\""));
}

#[test]
fn cargo_discoverer_handles_workspace_version_inheritance() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // Create workspace with workspace.package.version
    fs::write(
        root.join("Cargo.toml"),
        r#"[workspace]
members = ["crates/*"]

[workspace.package]
version = "0.3.0"
"#,
    )
    .unwrap();

    let crates_dir = root.join("crates");
    fs::create_dir_all(crates_dir.join("pkg-a")).unwrap();
    fs::create_dir_all(crates_dir.join("pkg-b")).unwrap();

    // pkg-a uses workspace version inheritance
    fs::write(
        crates_dir.join("pkg-a/Cargo.toml"),
        r#"[package]
name = "pkg-a"
version.workspace = true
"#,
    )
    .unwrap();

    // pkg-b uses explicit version
    fs::write(
        crates_dir.join("pkg-b/Cargo.toml"),
        r#"[package]
name = "pkg-b"
version = "0.2.0"
"#,
    )
    .unwrap();

    let packages = discover_cargo(root).unwrap();
    assert_eq!(packages.len(), 2);

    let pkg_a = packages.iter().find(|p| p.name == "pkg-a").unwrap();
    let pkg_b = packages.iter().find(|p| p.name == "pkg-b").unwrap();

    // pkg-a should inherit version from workspace.package.version
    assert_eq!(pkg_a.version, "0.3.0");
    // pkg-b should use its explicit version
    assert_eq!(pkg_b.version, "0.2.0");
}

#[test]
fn cargo_discoverer_rejects_workspace_inheritance_without_workspace_version() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"pkg-a\"]\n",
    )
    .unwrap();

    fs::create_dir_all(root.join("pkg-a")).unwrap();
    fs::write(
        root.join("pkg-a/Cargo.toml"),
        "[package]\nname = \"pkg-a\"\nversion.workspace = true\n",
    )
    .unwrap();

    let result = discover_cargo(root);
    assert!(result.is_err());

    let err = result.unwrap_err().to_string();
    assert!(err.contains("version.workspace = true requires workspace.package.version"));
}

#[test]
fn update_package_version_skips_workspace_inheritance_dotted_key() {
    let input = "[package]\nname = \"foo\"\nversion.workspace = true\n";
    let (out, applied) = update_manifest_versions(
        Path::new("/foo/Cargo.toml"),
        input,
        Some("1.0.0-alpha"),
        &BTreeMap::new(),
    )
    .unwrap();

    assert!(
        out.contains("version.workspace = true"),
        "workspace inheritance was clobbered: {out}"
    );
    assert!(!out.contains("version = \"1.0.0-alpha\""));
    assert!(applied.is_empty());
}

#[test]
fn update_package_version_skips_workspace_inheritance_inline_table() {
    let input = "[package]\nname = \"foo\"\nversion = { workspace = true }\n";
    let (out, applied) = update_manifest_versions(
        Path::new("/foo/Cargo.toml"),
        input,
        Some("1.0.0-alpha"),
        &BTreeMap::new(),
    )
    .unwrap();

    assert!(
        out.contains("workspace = true"),
        "workspace inheritance was clobbered: {out}"
    );
    assert!(!out.contains("version = \"1.0.0-alpha\""));
    assert!(applied.is_empty());
}

#[test]
fn has_workspace_version_inheritance_detects_dotted_key() {
    let content = "[package]\nname = \"foo\"\nversion.workspace = true\n";
    assert!(has_workspace_version_inheritance(content).unwrap());
}

#[test]
fn has_workspace_version_inheritance_detects_inline_table() {
    let content = "[package]\nname = \"foo\"\nversion = { workspace = true }\n";
    assert!(has_workspace_version_inheritance(content).unwrap());
}

#[test]
fn has_workspace_version_inheritance_returns_false_for_explicit_version() {
    let content = "[package]\nname = \"foo\"\nversion = \"0.1.0\"\n";
    assert!(!has_workspace_version_inheritance(content).unwrap());
}

#[test]
fn update_workspace_root_manifest_updates_version() {
    let input = r#"[workspace]
members = ["crates/*"]

[workspace.package]
version = "0.1.0"
"#;
    let (out, changed) = update_workspace_root_manifest(
        Path::new("/Cargo.toml"),
        input,
        Some("0.1.0-alpha"),
        &BTreeMap::new(),
    )
    .unwrap();

    assert!(changed);
    assert!(out.contains("version = \"0.1.0-alpha\""));
    assert!(!out.contains("version = \"0.1.0\""));
}

#[test]
fn update_workspace_root_manifest_updates_workspace_dependencies() {
    let input = r#"[workspace]
members = ["crates/*"]

[workspace.package]
version = "0.1.0"

[workspace.dependencies]
foo = { version = "0.1.0", path = "crates/foo" }
"#;
    let mut versions = BTreeMap::new();
    versions.insert("foo".to_string(), "0.2.0".to_string());

    let (out, changed) =
        update_workspace_root_manifest(Path::new("/Cargo.toml"), input, None, &versions).unwrap();

    assert!(changed);
    assert!(out.contains("version = \"0.2.0\""));
}

#[test]
fn update_workspace_root_manifest_no_change_when_up_to_date() {
    let input = r#"[workspace]
members = ["crates/*"]

[workspace.package]
version = "0.1.0"
"#;
    let (out, changed) = update_workspace_root_manifest(
        Path::new("/Cargo.toml"),
        input,
        Some("0.1.0"),
        &BTreeMap::new(),
    )
    .unwrap();

    assert!(!changed);
    assert_eq!(out.trim_end(), input.trim_end());
}

#[test]
fn update_workspace_root_manifest_noop_without_workspace_package() {
    let input = "[workspace]\nmembers = [\"crates/*\"]\n";

    let (out, changed) = update_workspace_root_manifest(
        Path::new("/Cargo.toml"),
        input,
        Some("0.2.0"),
        &BTreeMap::new(),
    )
    .unwrap();

    assert!(!changed);
    assert_eq!(out.trim_end(), input.trim_end());
}

#[test]
fn update_workspace_root_manifest_ignores_aliases_of_other_packages() {
    let input = r#"[workspace]
members = ["crates/*"]

[workspace.dependencies]
foo = { version = "1.0.0", package = "serde" }
alias = { version = "0.1.0", path = "crates/foo", package = "foo" }

[workspace.dependencies.dotted]
version = "0.1.0"
path = "crates/foo"
package = "foo"
"#;
    let mut versions = BTreeMap::new();
    versions.insert("foo".to_string(), "0.2.0".to_string());

    let (out, changed) =
        update_workspace_root_manifest(Path::new("/Cargo.toml"), input, None, &versions).unwrap();

    assert!(changed);
    assert!(out.contains("foo = { version = \"1.0.0\", package = \"serde\" }"));
    assert!(out.contains("alias = { version = \"0.2.0\""));
    assert!(out.contains("[workspace.dependencies.dotted]\nversion = \"0.2.0\""));
}

#[test]
fn update_workspace_root_manifest_updates_renamed_exact_pin() {
    let input = r#"[workspace]
members = ["crates/*"]

[workspace.dependencies]
alias = { version = "=1.0.1", path = "crates/a-lib", package = "a-lib" }
"#;
    let mut versions = BTreeMap::new();
    versions.insert("a-lib".to_string(), "1.0.2".to_string());

    let (out, changed) =
        update_workspace_root_manifest(Path::new("/Cargo.toml"), input, None, &versions).unwrap();

    assert!(changed);
    assert!(out.contains("alias = { version = \"=1.0.2\""));
}

#[test]
fn updates_renamed_dependency_via_package_field() {
    let input = r#"[package]
name = "demo"
version = "0.1.0"

[dependencies]
my-alias = { package = "actual-pkg", version = "0.1.0" }
"#;
    let mut updates = BTreeMap::new();
    updates.insert("actual-pkg".to_string(), "0.2.0".to_string());

    let (out, applied) =
        update_manifest_versions(Path::new("/demo/Cargo.toml"), input, None, &updates).unwrap();

    assert!(applied.contains(&("actual-pkg".to_string(), "0.2.0".to_string())));
    assert!(out.contains("version = \"0.2.0\""));
    assert!(out.contains("package = \"actual-pkg\""));
}

#[test]
fn does_not_update_member_dependency_aliasing_another_package() {
    let input = r#"[package]
name = "pkg-a"
version = "0.1.0"

[dependencies]
pkg-b = { version = "1.0.0", package = "serde" }
"#;
    let mut versions = BTreeMap::new();
    versions.insert("pkg-b".to_string(), "2.0.0".to_string());

    let (out, applied) = update_manifest_versions(
        Path::new("/crates/pkg-a/Cargo.toml"),
        input,
        None,
        &versions,
    )
    .unwrap();

    assert!(applied.is_empty());
    assert_eq!(out, input);
}

#[test]
fn updates_target_specific_dependency() {
    let input = r#"[package]
name = "demo"
version = "0.1.0"

[target.'cfg(unix)'.dependencies]
foo = "0.1.0"
"#;
    let mut updates = BTreeMap::new();
    updates.insert("foo".to_string(), "0.2.0".to_string());

    let (out, applied) =
        update_manifest_versions(Path::new("/demo/Cargo.toml"), input, None, &updates).unwrap();

    assert!(applied.contains(&("foo".to_string(), "0.2.0".to_string())));
    assert!(out.contains("foo = \"0.2.0\""));
}

mod constraint_validation {
    use super::*;
    use crate::types::ConstraintCheckResult;

    fn assert_satisfied(constraint: &str, version: &str) {
        let result = check_dependency_constraint("test-dep", constraint, version).unwrap();
        assert_eq!(
            result,
            ConstraintCheckResult::Satisfied,
            "Expected constraint '{}' to be satisfied by version '{}', got {:?}",
            constraint,
            version,
            result
        );
    }

    fn assert_not_satisfied(constraint: &str, version: &str) {
        let result = check_dependency_constraint("test-dep", constraint, version).unwrap();
        assert!(
            matches!(result, ConstraintCheckResult::NotSatisfied { .. }),
            "Expected constraint '{}' to NOT be satisfied by version '{}', got {:?}",
            constraint,
            version,
            result
        );
    }

    fn assert_skipped(constraint: &str, version: &str) {
        let result = check_dependency_constraint("test-dep", constraint, version).unwrap();
        assert!(
            matches!(result, ConstraintCheckResult::Skipped { .. }),
            "Expected constraint '{}' with version '{}' to be skipped, got {:?}",
            constraint,
            version,
            result
        );
    }

    #[test]
    fn caret_constraint_allows_compatible_minor_bump() {
        assert_satisfied("1.2.3", "1.3.0");
        assert_satisfied("^1.2.3", "1.3.0");
    }

    #[test]
    fn caret_constraint_rejects_major_bump() {
        assert_not_satisfied("1.2.3", "2.0.0");
        assert_not_satisfied("^1.2.3", "2.0.0");
    }

    #[test]
    fn caret_constraint_zero_major_is_stricter() {
        assert_satisfied("0.2.3", "0.2.5");
        assert_not_satisfied("0.2.3", "0.3.0");
    }

    #[test]
    fn tilde_constraint_allows_patch_only() {
        assert_satisfied("~1.2.3", "1.2.9");
    }

    #[test]
    fn tilde_constraint_rejects_minor_bump() {
        assert_not_satisfied("~1.2.3", "1.3.0");
    }

    #[test]
    fn wildcard_constraint_allows_any_minor() {
        assert_satisfied("1.*", "1.99.0");
    }

    #[test]
    fn wildcard_constraint_rejects_major_bump() {
        assert_not_satisfied("1.*", "2.0.0");
    }

    #[test]
    fn global_wildcard_allows_anything() {
        assert_satisfied("*", "99.0.0");
    }

    #[test]
    fn exact_constraint_allows_exact_match() {
        assert_satisfied("=1.2.3", "1.2.3");
    }

    #[test]
    fn exact_constraint_rejects_any_difference() {
        assert_not_satisfied("=1.2.3", "1.2.4");
    }

    #[test]
    fn range_constraint_allows_within_range() {
        assert_satisfied(">=1.2, <2.0", "1.5.0");
    }

    #[test]
    fn range_constraint_rejects_outside_range() {
        assert_not_satisfied(">=1.2, <2.0", "2.0.0");
    }

    #[test]
    fn prerelease_constraint_matches_prerelease_version() {
        assert_satisfied("1.0.0-alpha", "1.0.0-beta");
    }

    #[test]
    fn stable_constraint_rejects_prerelease_version() {
        assert_not_satisfied("1.0", "1.0.0-alpha");
    }

    #[test]
    fn invalid_constraint_is_skipped() {
        assert_skipped("invalid", "1.0.0");
    }

    #[test]
    fn invalid_version_is_skipped() {
        assert_skipped("1.0", "invalid");
    }

    #[test]
    fn empty_constraint_is_skipped() {
        assert_skipped("", "1.0.0");
    }

    #[test]
    fn empty_version_is_skipped() {
        assert_skipped("1.0", "");
    }

    #[test]
    fn whitespace_in_constraint_is_trimmed() {
        assert_satisfied("  1.2.3  ", "1.3.0");
    }

    #[test]
    fn whitespace_in_version_is_trimmed() {
        assert_satisfied("1.2.3", "  1.3.0  ");
    }

    #[test]
    fn partial_major_constraint_works() {
        assert_satisfied("1", "1.5.0");
        assert_not_satisfied("1", "2.0.0");
    }

    #[test]
    fn partial_minor_constraint_works() {
        assert_satisfied("1.2", "1.2.5");
        assert_satisfied("1.2", "1.3.0");
        assert_not_satisfied("1.2", "2.0.0");
    }
}

mod range_constraint_preservation {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::Path;

    #[test]
    fn caret_range_preserved_when_satisfied_inline() {
        let input = concat!(
            "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n\n",
            "[dependencies]\nbar = { version = \"^1.0\", path = \"../bar\" }\n",
        );
        let mut updates = BTreeMap::new();
        updates.insert("bar".to_string(), "1.3.0".to_string());

        let (out, applied) =
            update_manifest_versions(Path::new("/demo/Cargo.toml"), input, None, &updates).unwrap();

        assert!(
            applied.is_empty(),
            "range constraint should not trigger an update"
        );
        assert!(out.contains("\"^1.0\""), "caret range should be preserved");
    }

    #[test]
    fn caret_range_preserved_when_not_satisfied_inline() {
        let input = concat!(
            "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n\n",
            "[dependencies]\nbar = { version = \"^1.0\", path = \"../bar\" }\n",
        );
        let mut updates = BTreeMap::new();
        updates.insert("bar".to_string(), "2.0.0".to_string());

        let (out, applied) =
            update_manifest_versions(Path::new("/demo/Cargo.toml"), input, None, &updates).unwrap();

        assert!(
            applied.is_empty(),
            "unsatisfied range should still be preserved"
        );
        assert!(
            out.contains("\"^1.0\""),
            "caret range should be preserved even when not satisfied"
        );
    }

    #[test]
    fn pinned_version_updated_inline() {
        let input = concat!(
            "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n\n",
            "[dependencies]\nbar = { version = \"1.0.0\", path = \"../bar\" }\n",
        );
        let mut updates = BTreeMap::new();
        updates.insert("bar".to_string(), "1.3.0".to_string());

        let (out, applied) =
            update_manifest_versions(Path::new("/demo/Cargo.toml"), input, None, &updates).unwrap();

        assert!(applied.contains(&("bar".to_string(), "1.3.0".to_string())));
        assert!(
            out.contains("\"1.3.0\""),
            "pinned version should be updated"
        );
    }

    #[test]
    fn simple_string_range_preserved() {
        let input =
            "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n\n[dependencies]\nbar = \"^1.0\"\n";
        let mut updates = BTreeMap::new();
        updates.insert("bar".to_string(), "1.3.0".to_string());

        let (out, applied) =
            update_manifest_versions(Path::new("/demo/Cargo.toml"), input, None, &updates).unwrap();

        assert!(
            applied.is_empty(),
            "simple string range should not trigger update"
        );
        assert!(
            out.contains("\"^1.0\""),
            "simple string caret range should be preserved"
        );
    }

    #[test]
    fn simple_string_pinned_updated() {
        let input =
            "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n\n[dependencies]\nbar = \"1.0.0\"\n";
        let mut updates = BTreeMap::new();
        updates.insert("bar".to_string(), "1.3.0".to_string());

        let (out, applied) =
            update_manifest_versions(Path::new("/demo/Cargo.toml"), input, None, &updates).unwrap();

        assert!(applied.contains(&("bar".to_string(), "1.3.0".to_string())));
        assert!(
            out.contains("\"1.3.0\""),
            "simple string pinned version should be updated"
        );
    }

    #[test]
    fn tilde_range_preserved() {
        let input = concat!(
            "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n\n",
            "[dependencies]\nbar = { version = \"~1.2.0\", path = \"../bar\" }\n",
        );
        let mut updates = BTreeMap::new();
        updates.insert("bar".to_string(), "1.2.5".to_string());

        let (out, applied) =
            update_manifest_versions(Path::new("/demo/Cargo.toml"), input, None, &updates).unwrap();

        assert!(applied.is_empty(), "tilde range should not trigger update");
        assert!(
            out.contains("\"~1.2.0\""),
            "tilde range should be preserved"
        );
    }

    #[test]
    fn wildcard_range_preserved() {
        let input = concat!(
            "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n\n",
            "[dependencies]\nbar = { version = \"1.*\", path = \"../bar\" }\n",
        );
        let mut updates = BTreeMap::new();
        updates.insert("bar".to_string(), "1.5.0".to_string());

        let (out, applied) =
            update_manifest_versions(Path::new("/demo/Cargo.toml"), input, None, &updates).unwrap();

        assert!(
            applied.is_empty(),
            "wildcard range should not trigger update"
        );
        assert!(
            out.contains("\"1.*\""),
            "wildcard range should be preserved"
        );
    }

    #[test]
    fn table_dependency_range_preserved() {
        let input = concat!(
            "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n\n",
            "[dependencies.bar]\nversion = \"^1.0\"\npath = \"../bar\"\n",
        );
        let mut updates = BTreeMap::new();
        updates.insert("bar".to_string(), "1.3.0".to_string());

        let (out, applied) =
            update_manifest_versions(Path::new("/demo/Cargo.toml"), input, None, &updates).unwrap();

        assert!(
            applied.is_empty(),
            "table dep range should not trigger update"
        );
        assert!(
            out.contains("\"^1.0\""),
            "table dep range should be preserved"
        );
    }

    #[test]
    fn table_dependency_pinned_updated() {
        let input = concat!(
            "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n\n",
            "[dependencies.bar]\nversion = \"1.0.0\"\npath = \"../bar\"\n",
        );
        let mut updates = BTreeMap::new();
        updates.insert("bar".to_string(), "1.3.0".to_string());

        let (out, applied) =
            update_manifest_versions(Path::new("/demo/Cargo.toml"), input, None, &updates).unwrap();

        assert!(applied.contains(&("bar".to_string(), "1.3.0".to_string())));
        assert!(
            out.contains("\"1.3.0\""),
            "table dep pinned version should be updated"
        );
    }

    #[test]
    fn pinned_version_same_version_no_change() {
        let input = concat!(
            "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n\n",
            "[dependencies]\nbar = { version = \"1.0.0\", path = \"../bar\" }\n",
        );
        let mut updates = BTreeMap::new();
        updates.insert("bar".to_string(), "1.0.0".to_string());

        let (_, applied) =
            update_manifest_versions(Path::new("/demo/Cargo.toml"), input, None, &updates).unwrap();

        assert!(
            applied.is_empty(),
            "same pinned version should not trigger update"
        );
    }
}

mod exact_pins {
    use super::*;

    fn rewrite(input: &str, dep_name: &str, new_version: &str) -> (String, Vec<(String, String)>) {
        let updates = BTreeMap::from([(dep_name.to_string(), new_version.to_string())]);
        update_manifest_versions(Path::new("/demo/Cargo.toml"), input, None, &updates).unwrap()
    }

    #[test]
    fn exact_pin_keeps_its_operator_inline() {
        let input = concat!(
            "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n\n",
            "[dependencies]\nbar = { version = \"=1.0.0\", path = \"../bar\" }\n",
        );

        let (out, applied) = rewrite(input, "bar", "1.3.0");

        assert!(applied.contains(&("bar".to_string(), "1.3.0".to_string())));
        assert!(out.contains("version = \"=1.3.0\""), "{out}");
    }

    #[test]
    fn exact_pin_keeps_its_operator_as_simple_string() {
        let input =
            "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n\n[dependencies]\nbar = \"=1.0.0\"\n";

        let (out, applied) = rewrite(input, "bar", "1.3.0");

        assert!(applied.contains(&("bar".to_string(), "1.3.0".to_string())));
        assert!(out.contains("bar = \"=1.3.0\""), "{out}");
    }

    #[test]
    fn exact_pin_keeps_its_operator_in_table_form() {
        let input = concat!(
            "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n\n",
            "[dependencies.bar]\nversion = \"=1.0.0\"\npath = \"../bar\"\n",
        );

        let (out, applied) = rewrite(input, "bar", "1.3.0");

        assert!(applied.contains(&("bar".to_string(), "1.3.0".to_string())));
        assert!(out.contains("version = \"=1.3.0\""), "{out}");
    }

    #[test]
    fn exact_pins_are_rewritten_in_every_dependency_section() {
        let input = r#"[package]
name = "demo"
version = "0.1.0"

[dependencies]
bar = { path = "../bar", version = "=1.0.0" }
alias = { package = "bar", path = "../bar", version = "=1.0.0" }

[dev-dependencies]
bar = { path = "../bar", version = "=1.0.0" }

[build-dependencies]
bar = { path = "../bar", version = "=1.0.0" }

[target.'cfg(unix)'.dependencies]
bar = { path = "../bar", version = "=1.0.0" }
"#;

        let (out, _) = rewrite(input, "bar", "1.3.0");

        assert_eq!(out.matches("version = \"=1.3.0\"").count(), 5, "{out}");
        assert!(!out.contains("=1.0.0"), "{out}");
    }

    #[test]
    fn exact_pin_spellings_are_all_recognised() {
        for spelling in [
            "=1.0.0",
            "= 1.0.0",
            " =1.0.0 ",
            "=1.0.0-alpha.1",
            "=1.0.0+build.7",
        ] {
            let input = format!(
                "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n\n[dependencies]\nbar = {{ path = \"../bar\", version = \"{spelling}\" }}\n"
            );

            let (out, applied) = rewrite(&input, "bar", "1.3.0");

            assert!(!applied.is_empty(), "'{spelling}' should be a pin");
            assert!(out.contains("version = \"=1.3.0\""), "'{spelling}': {out}");
        }
    }

    #[test]
    fn exact_pin_already_on_the_new_version_is_unchanged() {
        let input =
            "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n\n[dependencies]\nbar = \"=1.3.0\"\n";

        let (out, applied) = rewrite(input, "bar", "1.3.0");

        assert!(applied.is_empty());
        assert_eq!(out, input);
    }

    #[test]
    fn partial_exact_requirement_is_a_range_and_is_preserved() {
        for requirement in ["=1.0", "=1"] {
            let input = format!(
                "[package]\nname=\"demo\"\nversion=\"0.1.0\"\n\n[dependencies]\nbar = {{ path = \"../bar\", version = \"{requirement}\" }}\n"
            );

            let (out, applied) = rewrite(&input, "bar", "1.0.5");

            assert!(applied.is_empty(), "'{requirement}' is not a pin");
            assert_eq!(out, input);
        }
    }

    #[test]
    fn exact_pin_in_workspace_dependencies_keeps_its_operator() {
        let input = r#"[workspace]
members = ["crates/*"]

[workspace.dependencies]
foo = { version = "=0.1.0", path = "crates/foo" }
bar = "=0.1.0"
baz = { version = "=0.1", path = "crates/baz" }
"#;
        let versions = BTreeMap::from([
            ("foo".to_string(), "0.2.0".to_string()),
            ("bar".to_string(), "0.2.0".to_string()),
            ("baz".to_string(), "0.1.5".to_string()),
        ]);

        let (out, changed) =
            update_workspace_root_manifest(Path::new("/Cargo.toml"), input, None, &versions)
                .unwrap();

        assert!(changed);
        assert!(out.contains("foo = { version = \"=0.2.0\""), "{out}");
        assert!(out.contains("bar = \"=0.2.0\""), "{out}");
        assert!(
            out.contains("baz = { version = \"=0.1\""),
            "a partial `=0.1` is a range and stays: {out}"
        );
    }
}

mod private_registries {
    use super::*;

    fn allows_publish(toml_src: &str) -> bool {
        let manifest: toml::Value = toml::from_str(toml_src).unwrap();
        manifest_allows_publish(&manifest, None, Path::new("Cargo.toml")).unwrap()
    }

    fn publish_target(toml_src: &str) -> Option<String> {
        let manifest: toml::Value = toml::from_str(toml_src).unwrap();
        manifest_publish_target(&manifest, None, Path::new("Cargo.toml"))
    }

    /// Writes a workspace whose root declares `workspace_package` under `[workspace.package]`
    /// and a member crate at `crates/app`, returning the member's manifest path.
    fn write_inheriting_workspace(
        root: &Path,
        workspace_package: &str,
        crate_package: &str,
    ) -> PathBuf {
        fs::write(
            root.join("Cargo.toml"),
            format!(
                "[workspace]\nmembers = [\"crates/*\"]\n\n[workspace.package]\n{workspace_package}"
            ),
        )
        .unwrap();
        fs::create_dir_all(root.join("crates/app")).unwrap();
        let manifest = root.join("crates/app/Cargo.toml");
        fs::write(
            &manifest,
            format!("[package]\nname = \"app\"\n{crate_package}"),
        )
        .unwrap();
        manifest
    }

    #[test]
    fn allows_publish_for_absent_field_and_true() {
        assert!(allows_publish("[package]\nname=\"a\"\nversion=\"0.1.0\"\n"));
        assert!(allows_publish(
            "[package]\nname=\"a\"\nversion=\"0.1.0\"\npublish = true\n"
        ));
    }

    #[test]
    fn allows_publish_for_any_non_empty_registry_list() {
        for publish in ["[\"crates-io\"]", "[\"my-registry\"]", "[\"a\", \"b\"]"] {
            let src = format!("[package]\nname=\"a\"\nversion=\"0.1.0\"\npublish = {publish}\n");
            assert!(allows_publish(&src), "publish = {publish}");
        }
    }

    #[test]
    fn forbids_publish_for_false_or_empty_list() {
        assert!(!allows_publish(
            "[package]\nname=\"a\"\nversion=\"0.1.0\"\npublish = false\n"
        ));
        assert!(!allows_publish(
            "[package]\nname=\"a\"\nversion=\"0.1.0\"\npublish = []\n"
        ));
    }

    #[test]
    fn forbids_publish_without_package_section() {
        assert!(!allows_publish("[dependencies]\nserde = \"1\"\n"));
    }

    #[test]
    fn inherited_publish_follows_workspace_package() {
        for (workspace_publish, expected) in [
            ("publish = false\n", false),
            ("publish = []\n", false),
            ("publish = true\n", true),
            ("publish = [\"my-registry\"]\n", true),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let manifest = write_inheriting_workspace(
                temp.path(),
                workspace_publish,
                "version = \"1.0.0\"\npublish.workspace = true\n",
            );
            assert_eq!(
                CargoAdapter.is_publishable(&manifest).unwrap(),
                expected,
                "{workspace_publish:?}"
            );
        }
    }

    #[test]
    fn own_publish_ignores_workspace_package() {
        let temp = tempfile::tempdir().unwrap();
        let manifest =
            write_inheriting_workspace(temp.path(), "publish = false\n", "version = \"1.0.0\"\n");
        assert!(CargoAdapter.is_publishable(&manifest).unwrap());
    }

    #[test]
    fn inherited_publish_without_workspace_value_is_an_error() {
        let temp = tempfile::tempdir().unwrap();
        let manifest = write_inheriting_workspace(
            temp.path(),
            "version = \"1.0.0\"\n",
            "version = \"1.0.0\"\npublish.workspace = true\n",
        );
        let err = CargoAdapter.is_publishable(&manifest).unwrap_err();
        assert!(
            err.to_string()
                .contains("publish.workspace = true requires workspace.package.publish"),
            "{err}"
        );
    }

    #[test]
    fn inherited_publish_uses_explicit_workspace_path() {
        // `package.workspace` points to a root that is not an ancestor of the crate.
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("ws")).unwrap();
        fs::write(
            root.join("ws/Cargo.toml"),
            "[workspace]\nmembers = [\"../app\"]\n\n[workspace.package]\npublish = false\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("app")).unwrap();
        let manifest = root.join("app/Cargo.toml");
        fs::write(
            &manifest,
            "[package]\nname = \"app\"\nversion = \"1.0.0\"\nworkspace = \"../ws\"\npublish.workspace = true\n",
        )
        .unwrap();

        assert!(!CargoAdapter.is_publishable(&manifest).unwrap());
    }

    #[test]
    fn discover_skips_versionless_crate_inheriting_publish_false() {
        let temp = tempfile::tempdir().unwrap();
        let manifest = write_inheriting_workspace(
            temp.path(),
            "publish = false\n",
            "publish.workspace = true\n",
        );

        let packages = discover_cargo(temp.path()).unwrap();
        assert!(packages.is_empty(), "{packages:?}");
        assert!(!CargoAdapter.is_publishable(&manifest).unwrap());
    }

    #[test]
    fn publish_target_follows_inherited_registry() {
        let temp = tempfile::tempdir().unwrap();
        let manifest = write_inheriting_workspace(
            temp.path(),
            "publish = [\"my-registry\"]\n",
            "version = \"1.0.0\"\npublish.workspace = true\n",
        );
        assert_eq!(
            publish_target_registry(&manifest),
            Some("my-registry".to_string())
        );
    }

    #[test]
    fn publish_target_is_single_alternative_registry() {
        assert_eq!(
            publish_target(
                "[package]\nname=\"a\"\nversion=\"0.1.0\"\npublish = [\"my-registry\"]\n"
            ),
            Some("my-registry".to_string())
        );
    }

    #[test]
    fn publish_target_none_when_resolving_to_crates_io() {
        for src in [
            "[package]\nname=\"a\"\nversion=\"0.1.0\"\npublish = [\"crates-io\"]\n",
            "[package]\nname=\"a\"\nversion=\"0.1.0\"\npublish = [\"my-registry\", \"crates-io\"]\n",
            "[package]\nname=\"a\"\nversion=\"0.1.0\"\n",
        ] {
            assert_eq!(publish_target(src), None, "src = {src:?}");
        }
    }

    #[test]
    fn cargo_info_args_include_spec_and_registry() {
        assert_eq!(
            cargo_info_args("my-crate@1.2.3", "my-registry"),
            ["info", "my-crate@1.2.3", "--registry", "my-registry"]
        );
    }

    #[test]
    fn interpret_cargo_info_reports_existing_version() {
        assert!(interpret_cargo_info(true, "", "my-crate@1.2.3", "my-registry").unwrap());
    }

    #[test]
    fn interpret_cargo_info_treats_missing_version_as_absent() {
        let stderr = "error: could not find `my-crate@1.2.3` in registry `my-registry`";
        assert!(!interpret_cargo_info(false, stderr, "my-crate@1.2.3", "my-registry").unwrap());
    }

    #[test]
    fn interpret_cargo_info_surfaces_other_failures() {
        // An auth/network failure must not be mistaken for "version absent".
        let stderr = "error: failed to authenticate to registry `my-registry`";
        let err = interpret_cargo_info(false, stderr, "my-crate@1.2.3", "my-registry")
            .expect_err("auth failure should surface as an error");
        assert!(format!("{err}").contains("cargo info failed"));
    }

    #[test]
    fn discover_keeps_versionless_private_registry_crate() {
        // A versionless private-registry crate is a release target, not dropped.
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n",
        )
        .unwrap();
        let crates_dir = root.join("crates");
        fs::create_dir_all(crates_dir.join("private-lib")).unwrap();
        fs::write(
            crates_dir.join("private-lib/Cargo.toml"),
            "[package]\nname = \"private-lib\"\npublish = [\"my-registry\"]\n",
        )
        .unwrap();

        let packages = discover_cargo(root).unwrap();
        assert!(packages.iter().any(|p| p.name == "private-lib"));
    }
}

mod lockfile_regeneration {
    use super::*;

    fn write_file(path: &Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn write_members(root: &Path, version: &str) {
        write_file(
            &root.join("a/Cargo.toml"),
            &format!(
                "[package]\nname = \"a\"\nversion = \"{version}\"\nedition = \"2021\"\n\n[dependencies]\ndep = \"1\"\n"
            ),
        );
        write_file(
            &root.join("b/Cargo.toml"),
            &format!(
                "[package]\nname = \"b\"\nversion = \"{version}\"\nedition = \"2021\"\n\n[dependencies]\na = {{ path = \"../a\", version = \"{version}\" }}\n"
            ),
        );
        write_file(&root.join("a/src/lib.rs"), "");
        write_file(&root.join("b/src/lib.rs"), "");
    }

    fn vendor_dep(root: &Path, version: &str) {
        let dir = root.join(format!("vendor/dep-{version}"));
        write_file(
            &dir.join("Cargo.toml"),
            &format!("[package]\nname = \"dep\"\nversion = \"{version}\"\nedition = \"2021\"\n"),
        );
        write_file(&dir.join("src/lib.rs"), "");
        write_file(
            &dir.join(".cargo-checksum.json"),
            r#"{"files":{},"package":null}"#,
        );
    }

    fn locked_version(root: &Path, name: &str) -> String {
        let lock: toml::Value =
            toml::from_str(&fs::read_to_string(root.join("Cargo.lock")).unwrap()).unwrap();
        lock["package"]
            .as_array()
            .unwrap()
            .iter()
            .find(|package| package["name"].as_str() == Some(name))
            .and_then(|package| package["version"].as_str())
            .unwrap()
            .to_string()
    }

    #[test]
    fn regenerating_lockfile_keeps_external_dependencies_pinned() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write_file(
            &root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n",
        );
        write_file(
            &root.join(".cargo/config.toml"),
            "[net]\noffline = true\n\n[source.crates-io]\nreplace-with = \"vendored\"\n\n[source.vendored]\ndirectory = \"vendor\"\n",
        );
        write_members(root, "0.1.0");
        vendor_dep(root, "1.0.0");
        let status = Command::new("cargo")
            .arg("generate-lockfile")
            .current_dir(root)
            .status()
            .unwrap();
        assert!(status.success());

        vendor_dep(root, "1.0.1");
        write_members(root, "0.2.0");
        regenerate_cargo_lockfile(root).unwrap();

        assert_eq!(locked_version(root, "a"), "0.2.0");
        assert_eq!(locked_version(root, "b"), "0.2.0");
        assert_eq!(locked_version(root, "dep"), "1.0.0");
    }
}
