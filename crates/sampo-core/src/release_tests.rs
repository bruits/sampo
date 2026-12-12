#[cfg(test)]
mod tests {
    use rustc_hash::FxHashMap;
    use std::{
        collections::{BTreeMap, BTreeSet},
        fs,
        path::PathBuf,
        sync::Once,
    };

    use crate::*;

    /// Test workspace builder for reducing test boilerplate
    struct TestWorkspace {
        root: PathBuf,
        _temp_dir: tempfile::TempDir,
        crates: FxHashMap<String, PathBuf>,
    }

    /// Tests read `SAMPO_RELEASE_BRANCH` without a lock, so it is set to `main` once and never
    /// changed. A test on another branch uses `override_current_branch_for_tests`.
    fn pin_main_branch() {
        static PINNED: Once = Once::new();
        PINNED.call_once(|| unsafe { std::env::set_var("SAMPO_RELEASE_BRANCH", "main") });
    }

    impl TestWorkspace {
        fn new() -> Self {
            let temp_dir = tempfile::tempdir().unwrap();
            let root = temp_dir.path().to_path_buf();

            pin_main_branch();

            // Create .sampo/ directory (required for discover_workspace)
            fs::create_dir_all(root.join(".sampo")).unwrap();

            // Create basic workspace structure
            fs::write(
                root.join("Cargo.toml"),
                "[workspace]\nmembers=[\"crates/*\"]\n",
            )
            .unwrap();

            Self {
                root,
                _temp_dir: temp_dir,
                crates: FxHashMap::default(),
            }
        }

        fn add_crate(&mut self, name: &str, version: &str) -> &mut Self {
            let crate_dir = self.root.join("crates").join(name);
            fs::create_dir_all(crate_dir.join("src")).unwrap();

            fs::write(
                crate_dir.join("Cargo.toml"),
                format!("[package]\nname=\"{}\"\nversion=\"{}\"\n", name, version),
            )
            .unwrap();

            fs::write(
                crate_dir.join("src/lib.rs"),
                "pub fn __sampo_test_marker() {}\n",
            )
            .unwrap();

            self.crates.insert(name.to_string(), crate_dir);
            self
        }

        fn add_dependency(&mut self, from: &str, to: &str, version: &str) -> &mut Self {
            let from_dir = self.crates.get(from).expect("from crate must exist");
            let current_manifest = fs::read_to_string(from_dir.join("Cargo.toml")).unwrap();

            let dependency_section = format!(
                "\n[dependencies]\n{} = {{ path=\"../{}\", version=\"{}\" }}\n",
                to, to, version
            );

            fs::write(
                from_dir.join("Cargo.toml"),
                current_manifest + &dependency_section,
            )
            .unwrap();

            self
        }

        /// Like `add_dependency`, but uses the raw constraint string as-is.
        /// Useful for testing range constraints like `"^0.1"` or `"~1.0"`.
        fn add_dependency_with_constraint(
            &mut self,
            from: &str,
            to: &str,
            constraint: &str,
        ) -> &mut Self {
            let from_dir = self.crates.get(from).expect("from crate must exist");
            let current_manifest = fs::read_to_string(from_dir.join("Cargo.toml")).unwrap();

            let dependency_section = format!(
                "\n[dependencies]\n{} = {{ path=\"../{}\", version=\"{}\" }}\n",
                to, to, constraint
            );

            fs::write(
                from_dir.join("Cargo.toml"),
                current_manifest + &dependency_section,
            )
            .unwrap();

            self
        }

        fn write_changeset_to_dir(
            dir: &std::path::Path,
            packages: &[&str],
            release: Bump,
            message: &str,
        ) {
            fs::create_dir_all(dir).unwrap();

            let mut frontmatter = String::from("---\n");
            for p in packages {
                frontmatter.push_str(&format!("{}: {}\n", p, release));
            }
            frontmatter.push_str("---\n\n");
            let content = format!("{}{}\n", frontmatter, message);

            let filename = message
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '-')
                .collect::<String>()
                .to_lowercase()
                + ".md";

            fs::write(dir.join(filename), content).unwrap();
        }

        fn add_changeset(&self, packages: &[&str], release: Bump, message: &str) -> &Self {
            Self::write_changeset_to_dir(
                &self.root.join(".sampo/changesets"),
                packages,
                release,
                message,
            );
            self
        }

        fn add_preserved_changeset(
            &self,
            packages: &[&str],
            release: Bump,
            message: &str,
        ) -> &Self {
            Self::write_changeset_to_dir(
                &self.root.join(".sampo/prerelease"),
                packages,
                release,
                message,
            );
            self
        }

        fn set_config(&self, config_content: &str) -> &Self {
            fs::create_dir_all(self.root.join(".sampo")).unwrap();
            fs::write(self.root.join(".sampo/config.toml"), config_content).unwrap();
            self
        }

        fn add_existing_changelog(&self, crate_name: &str, content: &str) -> &Self {
            let crate_dir = self.crates.get(crate_name).expect("crate must exist");
            fs::write(crate_dir.join("CHANGELOG.md"), content).unwrap();
            self
        }

        fn set_publishable(&self, crate_name: &str, publishable: bool) -> &Self {
            let crate_dir = self.crates.get(crate_name).expect("crate must exist");
            let manifest_path = crate_dir.join("Cargo.toml");
            let current_manifest = fs::read_to_string(&manifest_path).unwrap();

            let new_manifest = if publishable {
                // Remove any publish = false lines (simple approach)
                current_manifest
                    .lines()
                    .filter(|l| !l.trim_start().starts_with("publish = false"))
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                let mut s = current_manifest;
                if !s.contains("publish = false") {
                    s.push_str("\npublish = false\n");
                }
                s
            };

            fs::write(manifest_path, new_manifest).unwrap();
            self
        }

        fn run_release(&self, dry_run: bool) -> crate::errors::Result<ReleaseOutput> {
            run_release(&self.root, dry_run)
        }

        fn assert_crate_version(&self, crate_name: &str, expected_version: &str) {
            let crate_dir = self.crates.get(crate_name).expect("crate must exist");
            let manifest = fs::read_to_string(crate_dir.join("Cargo.toml")).unwrap();

            let version_check = format!("version=\"{}\"", expected_version);
            let version_check_spaces = format!("version = \"{}\"", expected_version);

            assert!(
                manifest.contains(&version_check) || manifest.contains(&version_check_spaces),
                "Expected {} to have version {}, but manifest was:\n{}",
                crate_name,
                expected_version,
                manifest
            );
        }

        fn assert_dependency_version(
            &self,
            from_crate: &str,
            to_crate: &str,
            expected_version: &str,
        ) {
            let from_dir = self.crates.get(from_crate).expect("from crate must exist");
            let manifest = fs::read_to_string(from_dir.join("Cargo.toml")).unwrap();
            let manifest_toml: toml::Value = toml::from_str(&manifest).unwrap();

            let dep_entry = manifest_toml
                .get("dependencies")
                .and_then(toml::Value::as_table)
                .and_then(|t| t.get(to_crate))
                .cloned()
                .unwrap_or_else(|| {
                    panic!("dependency '{}' must exist in {}", to_crate, from_crate)
                });

            match dep_entry {
                toml::Value::String(v) => assert_eq!(v, expected_version),
                toml::Value::Table(tbl) => {
                    let v = tbl.get("version").and_then(toml::Value::as_str).unwrap();
                    assert_eq!(v, expected_version);
                }
                _ => panic!("unexpected dependency entry type"),
            }
        }

        fn assert_changelog_contains(&self, crate_name: &str, content: &str) {
            let crate_dir = self.crates.get(crate_name).expect("crate must exist");
            let changelog_path = crate_dir.join("CHANGELOG.md");
            assert!(
                changelog_path.exists(),
                "CHANGELOG.md should exist for {}",
                crate_name
            );

            let changelog = fs::read_to_string(changelog_path).unwrap();
            assert!(
                changelog.contains(content),
                "Expected changelog for {} to contain '{}', but was:\n{}",
                crate_name,
                content,
                changelog
            );
        }

        fn read_changelog(&self, crate_name: &str) -> String {
            let crate_dir = self.crates.get(crate_name).expect("crate must exist");
            let changelog_path = crate_dir.join("CHANGELOG.md");
            if changelog_path.exists() {
                fs::read_to_string(changelog_path).unwrap()
            } else {
                String::new()
            }
        }

        /// Every file of the workspace by path relative to its root.
        fn file_contents(&self) -> BTreeMap<PathBuf, String> {
            fn collect(
                root: &std::path::Path,
                dir: &std::path::Path,
                files: &mut BTreeMap<PathBuf, String>,
            ) {
                for entry in fs::read_dir(dir).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        collect(root, &path, files);
                    } else {
                        let relative = path.strip_prefix(root).unwrap().to_path_buf();
                        files.insert(relative, fs::read_to_string(&path).unwrap());
                    }
                }
            }
            let mut files = BTreeMap::new();
            collect(&self.root, &self.root, &mut files);
            files
        }
    }

    #[test]
    fn run_release_rejects_unconfigured_branch() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "0.1.0");
        workspace.set_config("[git]\nrelease_branches = [\"main\"]\n");

        let _branch = crate::git::override_current_branch_for_tests("feature");
        let err = workspace.run_release(true).unwrap_err();
        match err {
            crate::errors::SampoError::Release(message) => {
                assert!(
                    message.contains("not configured for releases"),
                    "unexpected message: {message}"
                );
            }
            other => panic!("expected Release error, got {other:?}"),
        }
    }

    #[test]
    fn run_release_allows_configured_branch() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "0.1.0");
        workspace.set_config("[git]\nrelease_branches = [\"3.x\"]\n");

        let _branch = crate::git::override_current_branch_for_tests("3.x");
        let output = workspace
            .run_release(true)
            .expect("release should succeed on configured branch");
        assert!(output.released_packages.is_empty());
        assert!(output.dry_run);
    }

    #[test]
    fn pre_release_preserves_changesets() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "1.0.0-alpha");
        workspace.add_changeset(&["foo"], Bump::Minor, "feat: alpha launch");

        workspace
            .run_release(false)
            .expect("pre-release should succeed");

        let changesets_dir = workspace.root.join(".sampo/changesets");
        let prerelease_dir = workspace.root.join(".sampo/prerelease");

        let pending = fs::read_dir(&changesets_dir)
            .unwrap()
            .map(|entry| entry.expect("dir entry"))
            .collect::<Vec<_>>();
        assert!(pending.is_empty(), "changesets directory should be empty");

        let preserved = fs::read_dir(&prerelease_dir)
            .unwrap()
            .map(|entry| entry.expect("dir entry"))
            .collect::<Vec<_>>();
        assert!(
            !preserved.is_empty(),
            "pre-release changesets should be preserved"
        );
    }

    #[test]
    fn final_release_restores_preserved_changesets() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "1.0.0-alpha");
        workspace.add_changeset(&["foo"], Bump::Major, "feat: release candidate");

        workspace
            .run_release(false)
            .expect("initial pre-release should succeed");
        workspace.assert_crate_version("foo", "2.0.0-alpha");

        exit_prerelease(&workspace.root, &[String::from("foo")]).unwrap();

        workspace
            .run_release(false)
            .expect("final release should succeed");

        let changesets_dir = workspace.root.join(".sampo/changesets");
        let prerelease_dir = workspace.root.join(".sampo/prerelease");

        let remaining = fs::read_dir(&changesets_dir)
            .unwrap()
            .map(|entry| entry.expect("dir entry"))
            .collect::<Vec<_>>();
        assert!(remaining.is_empty(), "all changesets should be consumed");

        let preserved = fs::read_dir(&prerelease_dir)
            .unwrap()
            .map(|entry| entry.expect("dir entry"))
            .collect::<Vec<_>>();
        assert!(
            preserved.is_empty(),
            "pre-release cache should be empty after final release"
        );

        workspace.assert_crate_version("foo", "2.0.0");
    }

    #[test]
    fn preserved_changesets_do_not_retrigger_prerelease_bump() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "0.1.0-alpha.1");
        workspace.add_preserved_changeset(&["foo"], Bump::Minor, "Added some feature");

        let output = workspace.run_release(true).expect("release should succeed");

        assert!(
            output.released_packages.is_empty(),
            "preserved changesets should NOT trigger a new prerelease bump"
        );
    }

    #[test]
    fn preserved_changesets_proceed_when_target_is_stable() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0-alpha.1")
            .add_crate("b", "2.0.0");
        workspace.add_preserved_changeset(&["b"], Bump::Minor, "Added feature for b");

        let output = workspace
            .run_release(false)
            .expect("release should succeed");

        assert_eq!(output.released_packages.len(), 1);
        assert_eq!(output.released_packages[0].name, "b");
        assert_eq!(output.released_packages[0].new_version, "2.1.0");

        workspace.assert_crate_version("a", "1.0.0-alpha.1");
    }

    #[test]
    fn preserved_changesets_skip_when_all_targets_prerelease() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0-alpha.1")
            .add_crate("b", "2.0.0");
        workspace.add_preserved_changeset(&["a"], Bump::Minor, "Added feature for a");

        let output = workspace.run_release(true).expect("release should succeed");

        assert!(
            output.released_packages.is_empty(),
            "should skip when all preserved targets are in prerelease"
        );
    }

    #[test]
    fn preserved_changesets_proceed_when_mixed_targets() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0-alpha.1")
            .add_crate("b", "2.0.0");
        workspace.add_preserved_changeset(&["a", "b"], Bump::Minor, "Added shared feature");

        let output = workspace
            .run_release(false)
            .expect("release should succeed");

        let released_names: Vec<&str> = output
            .released_packages
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert!(
            released_names.contains(&"b"),
            "stable package B should be released"
        );
        assert!(
            !released_names.contains(&"a"),
            "prerelease package A should NOT be released (entry stays preserved)"
        );

        workspace.assert_crate_version("b", "2.1.0");
        workspace.assert_crate_version("a", "1.0.0-alpha.1");

        // The prerelease entry for 'a' should remain in the prerelease dir
        let prerelease_dir = workspace.root.join(".sampo/prerelease");
        let preserved_files: Vec<_> = fs::read_dir(&prerelease_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().map(|ext| ext == "md").unwrap_or(false))
            .collect();
        assert_eq!(
            preserved_files.len(),
            1,
            "one preserved changeset should remain for prerelease entry"
        );

        // Verify the preserved file only contains the prerelease entry for 'a'
        let preserved_content = fs::read_to_string(preserved_files[0].path()).unwrap();
        assert!(
            preserved_content.contains("a:"),
            "preserved file should contain entry for 'a'"
        );
        assert!(
            !preserved_content.contains("b:"),
            "preserved file should NOT contain entry for 'b'"
        );
    }

    #[test]
    fn preserved_changesets_skip_when_all_workspace_prerelease() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0-alpha.1")
            .add_crate("b", "2.0.0-beta.1");
        workspace.add_preserved_changeset(&["a", "b"], Bump::Minor, "Added cross feature");

        let output = workspace.run_release(true).expect("release should succeed");

        assert!(
            output.released_packages.is_empty(),
            "should skip when all targets in preserved changesets are in prerelease"
        );
    }

    #[test]
    fn preserved_mixed_changeset_keeps_prerelease_entries_preserved() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0-alpha.1")
            .add_crate("b", "2.0.0")
            .add_crate("c", "3.0.0");
        // Mixed changeset: a (prerelease) + b (stable)
        workspace.add_preserved_changeset(&["a", "b"], Bump::Minor, "Added shared feature");
        // Pure stable changeset for c
        workspace.add_preserved_changeset(&["c"], Bump::Patch, "Fixed c bug");

        let output = workspace
            .run_release(false)
            .expect("release should succeed");

        let released_names: Vec<&str> = output
            .released_packages
            .iter()
            .map(|p| p.name.as_str())
            .collect();

        // b and c should be released, a should not
        assert!(released_names.contains(&"b"), "b should be released");
        assert!(released_names.contains(&"c"), "c should be released");
        assert!(!released_names.contains(&"a"), "a should NOT be released");

        workspace.assert_crate_version("b", "2.1.0");
        workspace.assert_crate_version("c", "3.0.1");
        workspace.assert_crate_version("a", "1.0.0-alpha.1");

        // The prerelease entry for a should remain preserved
        let prerelease_dir = workspace.root.join(".sampo/prerelease");
        let preserved_files: Vec<_> = fs::read_dir(&prerelease_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().map(|ext| ext == "md").unwrap_or(false))
            .collect();
        assert_eq!(
            preserved_files.len(),
            1,
            "one file should remain in prerelease dir (the rewritten mixed changeset)"
        );

        let preserved_content = fs::read_to_string(preserved_files[0].path()).unwrap();
        assert!(
            preserved_content.contains("a:"),
            "preserved file should still have entry for prerelease package a"
        );
        assert!(
            !preserved_content.contains("b:"),
            "preserved file should NOT have entry for stable package b"
        );

        // Changesets dir should be empty (all consumed)
        let changesets_dir = workspace.root.join(".sampo/changesets");
        let remaining: Vec<_> = fs::read_dir(&changesets_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().map(|ext| ext == "md").unwrap_or(false))
            .collect();
        assert!(
            remaining.is_empty(),
            "changesets dir should be empty after release"
        );
    }

    #[test]
    fn preserved_mixed_changeset_dry_run_only_plans_stable() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0-alpha.1")
            .add_crate("b", "2.0.0");
        workspace.add_preserved_changeset(&["a", "b"], Bump::Minor, "Added shared feature");

        let output = workspace
            .run_release(true)
            .expect("dry-run release should succeed");

        let released_names: Vec<&str> = output
            .released_packages
            .iter()
            .map(|p| p.name.as_str())
            .collect();

        assert!(
            released_names.contains(&"b"),
            "stable package b should appear in dry-run plan"
        );
        assert!(
            !released_names.contains(&"a"),
            "prerelease package a should NOT appear in dry-run plan"
        );
        assert!(output.dry_run);
    }

    #[test]
    fn prerelease_second_changeset_bumps_again() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("pkg1", "1.0.0-alpha");
        workspace.add_crate("pkg2", "1.0.0");
        workspace.add_crate("pkg3", "1.0.0");
        workspace.add_changeset(&["pkg1"], Bump::Minor, "feat: first prerelease change");

        let output = workspace
            .run_release(false)
            .expect("first release should succeed");
        assert_eq!(output.released_packages.len(), 1);
        assert_eq!(output.released_packages[0].name, "pkg1");
        workspace.assert_crate_version("pkg1", "1.1.0-alpha");

        let prerelease_dir = workspace.root.join(".sampo/prerelease");
        assert!(prerelease_dir.exists());

        workspace.add_changeset(&["pkg1"], Bump::Patch, "fix: second prerelease fix");

        let output = workspace
            .run_release(false)
            .expect("second release should succeed");
        assert_eq!(output.released_packages.len(), 1);
        assert_eq!(output.released_packages[0].name, "pkg1");
        workspace.assert_crate_version("pkg1", "1.1.0-alpha.1");
        workspace.assert_crate_version("pkg2", "1.0.0");
        workspace.assert_crate_version("pkg3", "1.0.0");
    }

    #[test]
    fn prerelease_mixed_changesets_only_preserve_prerelease_entries() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("pkg1", "1.0.0-alpha");
        workspace.add_crate("pkg2", "1.0.0");
        workspace.add_changeset(&["pkg1"], Bump::Minor, "feat: prerelease change");
        workspace.add_changeset(&["pkg2"], Bump::Patch, "fix: stable change");

        let output = workspace
            .run_release(false)
            .expect("release should succeed");
        assert_eq!(output.released_packages.len(), 2);
        workspace.assert_crate_version("pkg1", "1.1.0-alpha");
        workspace.assert_crate_version("pkg2", "1.0.1");

        let changesets_dir = workspace.root.join(".sampo/changesets");
        let pending = fs::read_dir(&changesets_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_file())
            .collect::<Vec<_>>();
        assert!(pending.is_empty(), "changesets directory should be empty");

        let prerelease_dir = workspace.root.join(".sampo/prerelease");
        let preserved = fs::read_dir(&prerelease_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_file())
            .collect::<Vec<_>>();
        assert_eq!(preserved.len(), 1);

        let preserved_text = fs::read_to_string(preserved[0].path()).unwrap();
        assert!(preserved_text.contains("pkg1"));
        assert!(!preserved_text.contains("pkg2"));
    }

    #[test]
    fn prerelease_entry_bumps_base_before_counter() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("pkg1", "1.2.3-alpha");
        workspace.add_changeset(&["pkg1"], Bump::Patch, "fix: prerelease patch");

        workspace
            .run_release(false)
            .expect("entry prerelease release should succeed");

        workspace.assert_crate_version("pkg1", "1.2.4-alpha");
    }

    #[test]
    fn new_stable_changeset_with_preserved_prerelease_changesets() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("pkg1", "1.0.0-alpha");
        workspace.add_crate("pkg2", "1.0.0");
        workspace.add_crate("pkg3", "1.0.0");
        workspace.add_changeset(&["pkg1"], Bump::Minor, "feat: prerelease feature");

        workspace
            .run_release(false)
            .expect("prerelease should succeed");
        workspace.assert_crate_version("pkg1", "1.1.0-alpha");

        let prerelease_dir = workspace.root.join(".sampo/prerelease");
        assert!(prerelease_dir.exists());

        workspace.add_changeset(&["pkg2"], Bump::Patch, "fix: stable bug fix");

        let output = workspace
            .run_release(false)
            .expect("release should succeed");
        let released_names: Vec<&str> = output
            .released_packages
            .iter()
            .map(|p| p.name.as_str())
            .collect();

        assert!(
            released_names.contains(&"pkg2"),
            "pkg2 should be released, got: {:?}",
            released_names
        );
        workspace.assert_crate_version("pkg2", "1.0.1");
        workspace.assert_crate_version("pkg3", "1.0.0");
    }

    #[test]
    fn preserved_changesets_after_exit_prerelease_proceeds() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("pkg1", "1.0.0");
        workspace.add_crate("pkg2", "2.0.0");
        workspace.add_preserved_changeset(&["pkg1"], Bump::Minor, "feat: from prerelease era");

        let output = workspace
            .run_release(false)
            .expect("release should succeed");

        assert_eq!(output.released_packages.len(), 1);
        assert_eq!(output.released_packages[0].name, "pkg1");
        workspace.assert_crate_version("pkg1", "1.1.0");
    }

    #[test]
    fn switching_prerelease_label_restores_changesets() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "1.0.0-alpha");
        workspace.add_changeset(&["foo"], Bump::Minor, "feat: alpha foundation");

        workspace
            .run_release(false)
            .expect("initial alpha pre-release should succeed");

        workspace.assert_crate_version("foo", "1.1.0-alpha");

        let packages = vec![String::from("foo")];
        let exit_updates = exit_prerelease(&workspace.root, &packages).unwrap();
        assert!(!exit_updates.is_empty());

        let restored = restore_preserved_changesets(&workspace.root).unwrap();
        assert_eq!(restored, 1);

        enter_prerelease(&workspace.root, &packages, "beta").unwrap();

        workspace
            .run_release(false)
            .expect("beta pre-release should succeed");

        workspace.assert_crate_version("foo", "1.2.0-beta");

        let changelog_path = workspace
            .crates
            .get("foo")
            .expect("crate should exist")
            .join("CHANGELOG.md");
        let changelog = fs::read_to_string(changelog_path).expect("changelog to exist");

        assert!(
            changelog.contains("## 1.2.0-beta"),
            "expected changelog to include beta entry"
        );
        assert!(
            changelog.contains("feat: alpha foundation"),
            "expected changelog to include preserved alpha changes"
        );
    }

    #[test]
    fn stable_release_after_exit_keeps_prerelease_sections() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "1.0.0-alpha");
        workspace.add_changeset(&["foo"], Bump::Minor, "feat: alpha foundation");
        workspace.run_release(false).unwrap();
        workspace.add_changeset(&["foo"], Bump::Patch, "fix: alpha follow-up");
        workspace.run_release(false).unwrap();
        workspace.assert_crate_version("foo", "1.1.0-alpha.1");

        exit_prerelease(&workspace.root, &[String::from("foo")]).unwrap();
        workspace.run_release(false).unwrap();
        workspace.assert_crate_version("foo", "1.1.0");

        let changelog = workspace.read_changelog("foo");
        let stable = changelog.find("\n## 1.1.0 ").expect("stable section");
        let alpha_1 = changelog
            .find("## 1.1.0-alpha.1")
            .expect("alpha.1 section should be kept");
        let alpha = changelog
            .rfind("## 1.1.0-alpha")
            .expect("alpha section should be kept");
        assert!(
            stable < alpha_1 && alpha_1 < alpha,
            "unexpected changelog:\n{changelog}"
        );
        assert!(changelog[alpha_1..alpha].contains("- fix: alpha follow-up"));
        assert!(changelog[stable..alpha_1].contains("- feat: alpha foundation"));

        workspace.add_changeset(&["foo"], Bump::Patch, "fix: after the stable release");
        workspace.run_release(false).unwrap();
        workspace.assert_crate_version("foo", "1.1.1");
    }

    #[test]
    fn stable_release_after_exit_finds_the_prerelease_section_below_an_intro() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("foo", "1.1.0-alpha.1")
            .set_config("[changelog]\nshow_release_date = false\n")
            .add_existing_changelog(
                "foo",
                "# foo

## About

Hand-written notes.

## 1.1.0-alpha.1

### Minor changes

- feat: alpha foundation
",
            )
            .add_preserved_changeset(&["foo"], Bump::Minor, "feat: alpha foundation");

        exit_prerelease(&workspace.root, &[String::from("foo")]).unwrap();
        workspace.run_release(false).unwrap();

        workspace.assert_crate_version("foo", "1.1.0");
        assert_eq!(
            workspace.read_changelog("foo"),
            "# foo

## About

Hand-written notes.

## 1.1.0

### Minor changes

- feat: alpha foundation

## 1.1.0-alpha.1

### Minor changes

- feat: alpha foundation
"
        );
    }

    #[test]
    fn stable_release_after_exit_keeps_dependents_on_their_base() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "0.1.0-alpha");
        workspace.add_crate("bar", "0.1.0-alpha");
        workspace.add_dependency("bar", "foo", "0.1.0-alpha");
        workspace.add_changeset(&["foo"], Bump::Minor, "feat: alpha foundation");
        workspace.run_release(false).unwrap();
        workspace.assert_crate_version("foo", "0.2.0-alpha");
        workspace.assert_crate_version("bar", "0.1.1-alpha");

        let packages = [String::from("foo"), String::from("bar")];
        exit_prerelease(&workspace.root, &packages).unwrap();
        let output = workspace.run_release(false).unwrap();

        workspace.assert_crate_version("foo", "0.2.0");
        workspace.assert_crate_version("bar", "0.1.1");
        assert!(output.released_packages.iter().any(|pkg| pkg.name == "bar"));
    }

    #[test]
    fn stable_release_after_exit_bumps_a_version_already_tagged() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "1.0.0-alpha");
        workspace.add_changeset(&["foo"], Bump::Minor, "feat: alpha foundation");
        workspace.run_release(false).unwrap();
        exit_prerelease(&workspace.root, &[String::from("foo")]).unwrap();

        let tag = Config::load(&workspace.root).unwrap().build_tag_name(
            PackageKind::Cargo,
            "foo",
            "1.1.0",
        );
        for args in [
            vec!["init", "-q"],
            vec!["add", "-A"],
            vec!["commit", "-qm", "release"],
            vec!["tag", tag.as_str()],
        ] {
            let status = std::process::Command::new("git")
                .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
                .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
                .args(["-c", "core.hooksPath=/dev/null"])
                .args(&args)
                .current_dir(&workspace.root)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        }

        workspace.add_changeset(&["foo"], Bump::Patch, "fix: after the stable release");
        workspace.run_release(false).unwrap();
        // The alpha's minor changeset, still preserved, is applied again and outranks the patch.
        workspace.assert_crate_version("foo", "1.2.0");
    }

    #[test]
    fn stable_release_after_exit_applies_a_larger_bump() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "1.0.0-alpha");
        workspace.add_changeset(&["foo"], Bump::Minor, "feat: alpha foundation");
        workspace.run_release(false).unwrap();

        exit_prerelease(&workspace.root, &[String::from("foo")]).unwrap();
        workspace.add_changeset(&["foo"], Bump::Major, "breaking: stable redesign");
        workspace.run_release(false).unwrap();

        workspace.assert_crate_version("foo", "2.0.0");
    }

    #[test]
    fn stable_release_after_partial_exit_leaves_prerelease_packages() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "0.1.0-alpha");
        workspace.add_crate("bar", "0.1.0-alpha");
        workspace.add_changeset(&["foo", "bar"], Bump::Minor, "feat: shared alpha");
        workspace.run_release(false).unwrap();

        exit_prerelease(&workspace.root, &[String::from("foo")]).unwrap();
        workspace.run_release(false).unwrap();

        workspace.assert_crate_version("foo", "0.2.0");
        workspace.assert_crate_version("bar", "0.2.0-alpha");
    }

    #[test]
    fn prerelease_run_after_partial_exit_releases_exited_dependents_once() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "0.1.0-alpha");
        workspace.add_crate("bar", "0.1.0-alpha");
        workspace.add_dependency("foo", "bar", "0.1.0-alpha");
        workspace.add_changeset(&["foo", "bar"], Bump::Minor, "feat: alpha foundation");
        workspace.run_release(false).unwrap();

        exit_prerelease(&workspace.root, &[String::from("foo")]).unwrap();
        workspace.add_changeset(&["bar"], Bump::Patch, "fix: bar alpha");
        let planned = workspace.run_release(true).unwrap().released_packages;
        workspace.run_release(false).unwrap();

        let planned = planned
            .iter()
            .map(|pkg| (pkg.name.as_str(), pkg.new_version.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(planned, [("bar", "0.2.0-alpha.1"), ("foo", "0.2.0")]);
        workspace.assert_crate_version("foo", "0.2.0");
        workspace.assert_crate_version("bar", "0.2.0-alpha.1");
        let changelog = workspace.read_changelog("foo");
        let alpha = changelog.find("\n## 0.2.0-alpha").unwrap();
        assert!(
            changelog[..alpha].contains("- feat: alpha foundation"),
            "unexpected changelog:\n{changelog}"
        );

        exit_prerelease(&workspace.root, &[String::from("bar")]).unwrap();
        workspace.run_release(false).unwrap();

        workspace.assert_crate_version("bar", "0.2.0");
        workspace.assert_crate_version("foo", "0.2.1");
    }

    #[test]
    fn prerelease_run_after_partial_exit_releases_exited_group_members_once() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "0.1.0-alpha");
        workspace.add_crate("bar", "0.1.0-alpha");
        workspace.set_config("[packages]\nfixed = [[\"foo\", \"bar\"]]\n");
        workspace.add_changeset(&["foo"], Bump::Minor, "feat: alpha foundation");
        workspace.run_release(false).unwrap();

        exit_prerelease(&workspace.root, &[String::from("foo")]).unwrap();
        workspace.add_changeset(&["bar"], Bump::Patch, "fix: bar alpha");
        workspace.run_release(false).unwrap();
        workspace.assert_crate_version("foo", "0.2.0");
        let changelog = workspace.read_changelog("foo");
        let alpha = changelog.find("\n## 0.2.0-alpha").unwrap();
        assert!(changelog[..alpha].contains("- feat: alpha foundation"));

        exit_prerelease(&workspace.root, &[String::from("bar")]).unwrap();
        workspace.run_release(false).unwrap();
        workspace.assert_crate_version("foo", "0.2.1");
    }

    #[test]
    fn stabilize_after_partial_exit_keeps_exited_packages_on_their_base() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "0.1.0-alpha");
        workspace.add_crate("bar", "0.1.0-alpha");
        workspace.add_changeset(&["foo", "bar"], Bump::Minor, "feat: shared alpha");
        workspace.run_release(false).unwrap();

        exit_prerelease(&workspace.root, &[String::from("foo")]).unwrap();
        run_stabilize_release(&workspace.root, false).unwrap();

        workspace.assert_crate_version("foo", "0.2.0");
        workspace.assert_crate_version("bar", "0.2.0");
    }

    #[test]
    fn bumps_versions() {
        assert_eq!(bump_version("0.0.0", Bump::Patch).unwrap(), "0.0.1");
        assert_eq!(bump_version("0.1.2", Bump::Minor).unwrap(), "0.2.0");
        assert_eq!(bump_version("1.2.3", Bump::Major).unwrap(), "2.0.0");
        assert_eq!(bump_version("1.2", Bump::Patch).unwrap(), "1.2.1");
    }

    #[test]
    fn bumps_prerelease_versions() {
        assert_eq!(
            bump_version("1.8.0-alpha", Bump::Patch).unwrap(),
            "1.8.0-alpha.1"
        );
        assert_eq!(
            bump_version("1.8.0-alpha.1", Bump::Minor).unwrap(),
            "1.8.0-alpha.2"
        );
        assert_eq!(
            bump_version("1.8.0-alpha.2", Bump::Major).unwrap(),
            "2.0.0-alpha"
        );
        assert_eq!(
            bump_version("2.0.0-beta.3", Bump::Major).unwrap(),
            "2.0.0-beta.4"
        );
        assert_eq!(
            bump_version("1.2.3-alpha", Bump::Minor).unwrap(),
            "1.3.0-alpha"
        );
    }

    #[test]
    fn rejects_numeric_only_prerelease_when_escalating() {
        let err = bump_version("1.2.3-1", Bump::Minor).unwrap_err();
        assert!(
            err.contains("must include a non-numeric identifier"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn updates_version_in_toml() {
        let input = "[package]\nname=\"x\"\nversion = \"0.1.0\"\n\n[dependencies]\n";
        let new_versions = BTreeMap::new();
        let manifest_path = std::path::Path::new("/test/crates/x/Cargo.toml");
        let (out, _) = crate::adapters::PackageAdapter::Cargo
            .update_manifest_versions(manifest_path, input, Some("0.2.0"), &new_versions)
            .unwrap();
        assert!(out.contains("version = \"0.2.0\""));
        assert!(out.contains("[dependencies]"));
    }

    #[test]
    fn preserves_original_formatting() {
        let input = r#"[package]
name = "sampo-github-action"
version = "0.1.0"
license = "MIT"
authors = ["Goulven Clech <goulven.clech@protonmail.com>"]
edition = "2024"
description = "GitHub Action runner for Sampo CLI (release/publish orchestrator)"
homepage = "https://github.com/bruits/sampo"
repository = "https://github.com/bruits/sampo"
readme = "README.md"
keywords = ["changeset", "versioning", "publishing", "semver", "monorepo"]
categories = ["development-tools"]

[dependencies]
sampo-core = { version = "0.2.0", path = "../sampo-core" }
clap = { version = "4.5", features = ["derive"] }
thiserror = "1.0"
toml = "0.8"
rustc-hash = "2.0"

[dev-dependencies]
tempfile = "3.0"
"#;

        let new_versions = BTreeMap::new();
        let manifest_path = std::path::Path::new("/test/crates/sampo-github-action/Cargo.toml");
        let (out, _) = crate::adapters::PackageAdapter::Cargo
            .update_manifest_versions(manifest_path, input, Some("0.2.0"), &new_versions)
            .unwrap();

        // Should update version but preserve all other formatting
        assert!(out.contains("version = \"0.2.0\""));
        assert!(out.contains("license = \"MIT\""));
        assert!(out.contains("authors = [\"Goulven Clech <goulven.clech@protonmail.com>\"]"));
        assert!(out.contains("clap = { version = \"4.5\", features = [\"derive\"] }"));
        assert!(out.contains("sampo-core = { version = \"0.2.0\", path = \"../sampo-core\" }"));

        // Check that sections remain in original order
        let package_pos = out.find("[package]").unwrap();
        let deps_pos = out.find("[dependencies]").unwrap();
        let dev_deps_pos = out.find("[dev-dependencies]").unwrap();
        assert!(package_pos < deps_pos);
        assert!(deps_pos < dev_deps_pos);
    }

    #[test]
    fn no_changesets_returns_ok_and_no_changes() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("x", "0.1.0");

        // No changesets directory created -> load_all returns empty
        workspace.run_release(false).unwrap();

        // Verify no change to manifest
        workspace.assert_crate_version("x", "0.1.0");

        // No changelog created
        let crate_dir = workspace.crates.get("x").unwrap();
        assert!(!crate_dir.join("CHANGELOG.md").exists());
    }

    #[test]
    fn changelog_top_section_is_merged_and_reheaded() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("x", "0.1.0")
            .add_existing_changelog(
                "x",
                "# x\n\n## 0.1.1\n\n### Patch changes\n\n- fix: a bug\n\n",
            )
            .add_changeset(&["x"], Bump::Minor, "feat: new thing");

        workspace.run_release(false).unwrap();

        workspace.assert_crate_version("x", "0.2.0");
        workspace.assert_changelog_contains("x", "# x");
        workspace.assert_changelog_contains("x", "## 0.2.0");
        workspace.assert_changelog_contains("x", "### Minor changes");
        workspace.assert_changelog_contains("x", "feat: new thing");
        workspace.assert_changelog_contains("x", "### Patch changes");
        workspace.assert_changelog_contains("x", "fix: a bug");

        // Ensure only one top section, and previous 0.1.1 header is gone
        let crate_dir = workspace.crates.get("x").unwrap();
        let log = fs::read_to_string(crate_dir.join("CHANGELOG.md")).unwrap();
        assert!(!log.contains("## 0.1.1\n"));
    }

    #[test]
    fn published_top_section_is_preserved_and_new_section_is_added() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("x", "0.1.0")
            .add_existing_changelog(
                "x",
                "# x\n\n## 0.1.0\n\n### Patch changes\n\n- initial patch\n\n",
            )
            .add_changeset(&["x"], Bump::Minor, "feat: new minor");

        workspace.run_release(false).unwrap();

        workspace.assert_crate_version("x", "0.2.0");

        // The new section should be present and come before 0.1.0
        let crate_dir = workspace.crates.get("x").unwrap();
        let log = fs::read_to_string(crate_dir.join("CHANGELOG.md")).unwrap();
        let idx_new = log.find("## 0.2.0").unwrap();
        let idx_old = log.find("## 0.1.0").unwrap();
        assert!(idx_new < idx_old, "new section must precede published one");

        workspace.assert_changelog_contains("x", "### Minor changes");
        workspace.assert_changelog_contains("x", "feat: new minor");
        workspace.assert_changelog_contains("x", "### Patch changes");
        workspace.assert_changelog_contains("x", "initial patch");
    }

    fn changelog_after_patch_release(changelog: &str) -> String {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("x", "1.0.1")
            .set_config("[changelog]\nshow_release_date = false\n")
            .add_existing_changelog("x", changelog)
            .add_changeset(&["x"], Bump::Patch, "fix: new fix");

        workspace.run_release(false).unwrap();

        workspace.assert_crate_version("x", "1.0.2");
        workspace.read_changelog("x")
    }

    #[test]
    fn release_goes_above_the_first_heading_with_a_digit() {
        let cases = [
            (
                "",
                "## [1.0.1] - 2024-01-01\n\n### Fixed\n\n- Old fix.\n\n[1.0.1]: https://example.com/releases/v1.0.1\n",
            ),
            ("", "## v1.0.1\n\n- Old fix.\n"),
            (
                "",
                "## [1.0.1](https://example.com/compare/v1.0.0...v1.0.1) (2024-01-01)\n\n* old fix\n",
            ),
            ("", "## 1.0.1 (2024-01-01)\n\n- Old fix.\n"),
            ("", "## x@1.0.1\n\n- Old fix.\n"),
            ("", "## 2024-01-01\n\n- Old fix.\n"),
            ("", "## 1.0.0\n\n### Patch changes\n\n- Initial release.\n"),
            (
                "",
                "## 2.0 migration guide\n\n### Steps\n\n- Step.\n\n## 1.0.1\n\n- Old fix.\n",
            ),
            (
                "## About\n\nUser-facing changes only.\n\n## [Unreleased]\n\n### Added\n\n- Pending entry.\n\n",
                "## 1.0.1\n\n- Old fix.\n",
            ),
            ("## [Unreleased]\n\n", ""),
        ];
        for (above, below) in cases {
            let before = format!("# Changelog\n\n{above}{below}");
            let after = format!(
                "# Changelog\n\n{above}## 1.0.2\n\n### Patch changes\n\n- fix: new fix\n\n{below}"
            );
            assert_eq!(changelog_after_patch_release(&before), after, "{before}");
        }
    }

    #[test]
    fn prerelease_keeps_the_stable_release_it_was_entered_from() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("x", "1.2.3")
            .set_config("[changelog]\nshow_release_date = false\n")
            .add_existing_changelog(
                "x",
                "# x

## 1.2.3

### Patch changes

- Published fix.
",
            );
        enter_prerelease(&workspace.root, &[String::from("x")], "alpha").unwrap();
        workspace.add_changeset(&["x"], Bump::Patch, "feat: pre work");

        workspace.run_release(false).unwrap();

        workspace.assert_crate_version("x", "1.2.4-alpha");
        assert_eq!(
            workspace.read_changelog("x"),
            "# x

## 1.2.4-alpha

### Patch changes

- feat: pre work

## 1.2.3

### Patch changes

- Published fix.
"
        );
    }

    #[test]
    fn switching_back_to_an_earlier_label_keeps_its_section() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("x", "1.0.0-beta")
            .set_config("[changelog]\nshow_release_date = false\n")
            .add_changeset(&["x"], Bump::Patch, "fix: beta work");
        workspace.run_release(false).unwrap();
        workspace.assert_crate_version("x", "1.0.1-beta");

        let packages = [String::from("x")];
        exit_prerelease(&workspace.root, &packages).unwrap();
        restore_preserved_changesets(&workspace.root).unwrap();
        enter_prerelease(&workspace.root, &packages, "alpha").unwrap();
        workspace.run_release(false).unwrap();

        workspace.assert_crate_version("x", "1.0.2-alpha");
        assert_eq!(
            workspace.read_changelog("x"),
            "# x

## 1.0.2-alpha

### Patch changes

- fix: beta work

## 1.0.1-beta

### Patch changes

- fix: beta work

"
        );
    }

    #[test]
    fn auto_bumps_dependents_and_updates_internal_dep_versions() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "0.1.0")
            .add_crate("b", "0.1.0")
            .add_dependency("a", "b", "0.1.0")
            .add_changeset(&["b"], Bump::Minor, "feat: b adds new feature");

        workspace.run_release(false).unwrap();

        // Verify b bumped minor -> 0.2.0
        workspace.assert_crate_version("b", "0.2.0");

        // Verify a auto-bumped patch and its dependency updated to 0.2.0
        workspace.assert_crate_version("a", "0.1.1");
        workspace.assert_dependency_version("a", "b", "0.2.0");

        // Changelog for a exists with 0.1.1 section and dependency update message
        workspace.assert_changelog_contains("a", "# a");
        workspace.assert_changelog_contains("a", "## 0.1.1");
        workspace.assert_changelog_contains("a", "Updated dependencies: b@0.2.0");
    }

    #[test]
    fn auto_bumps_dependents_through_a_renamed_workspace_dependency() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("a", "0.1.0").add_crate("b", "0.1.0");
        fs::write(
            workspace.root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n\n[workspace.dependencies]\nb_alias = { path = \"crates/b\", version = \"0.1.0\", package = \"b\" }\n",
        )
        .unwrap();
        let a_manifest = workspace.crates["a"].join("Cargo.toml");
        let manifest = fs::read_to_string(&a_manifest).unwrap();
        fs::write(
            &a_manifest,
            manifest + "\n[dependencies]\nb_alias = { workspace = true }\n",
        )
        .unwrap();
        workspace.add_changeset(&["b"], Bump::Minor, "feat: b adds new feature");

        workspace.run_release(false).unwrap();

        workspace.assert_crate_version("b", "0.2.0");
        workspace.assert_crate_version("a", "0.1.1");
        workspace.assert_changelog_contains("a", "Updated dependencies: b@0.2.0");
        let root_manifest = fs::read_to_string(workspace.root.join("Cargo.toml")).unwrap();
        assert!(
            root_manifest.contains("version = \"0.2.0\"")
                && root_manifest.contains("package = \"b\""),
            "workspace dependency should point at b 0.2.0, got:\n{root_manifest}"
        );
    }

    #[test]
    fn fixed_dependencies_bump_with_same_level() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .add_dependency("a", "b", "1.0.0")
            .set_config("[packages]\nfixed = [[\"a\", \"b\"]]\n")
            .add_changeset(&["b"], Bump::Major, "breaking: b breaking change");

        workspace.run_release(false).unwrap();

        // Both should be bumped to 2.0.0 (same level as fixed dependencies)
        workspace.assert_crate_version("a", "2.0.0");
        workspace.assert_crate_version("b", "2.0.0");
        workspace.assert_dependency_version("a", "b", "2.0.0");

        // Both should have changelogs with major bump
        workspace.assert_changelog_contains("a", "# a");
        workspace.assert_changelog_contains("a", "## 2.0.0");
        workspace.assert_changelog_contains("b", "# b");
        workspace.assert_changelog_contains("b", "## 2.0.0");
        // Check that the automatically bumped package 'a' has dependency update message
        workspace.assert_changelog_contains("a", "Updated dependencies: b@2.0.0");
    }

    #[test]
    fn fixed_dependencies_bidirectional() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .add_dependency("b", "a", "1.0.0") // b depends on a (reverse)
            .set_config("[packages]\nfixed = [[\"a\", \"b\"]]\n")
            .add_changeset(&["a"], Bump::Minor, "feat: a adds new feature");

        workspace.run_release(false).unwrap();

        // Both should be bumped to 1.1.0 (bidirectional)
        workspace.assert_crate_version("a", "1.1.0");
        workspace.assert_crate_version("b", "1.1.0");
        workspace.assert_dependency_version("b", "a", "1.1.0");

        // Both should have changelogs
        workspace.assert_changelog_contains("a", "# a");
        workspace.assert_changelog_contains("a", "## 1.1.0");
        workspace.assert_changelog_contains("b", "# b");
        workspace.assert_changelog_contains("b", "## 1.1.0");
    }

    #[test]
    fn multiple_fixed_dependency_groups() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .add_crate("c", "1.0.0")
            .add_crate("d", "1.0.0")
            .set_config("[packages]\nfixed = [[\"a\", \"b\"], [\"c\", \"d\"]]\n")
            .add_changeset(&["a"], Bump::Minor, "feat: a feature");

        workspace.run_release(false).unwrap();

        // Only a and b should be bumped (same group)
        workspace.assert_crate_version("a", "1.1.0");
        workspace.assert_crate_version("b", "1.1.0");

        // c and d should remain unchanged (different group)
        workspace.assert_crate_version("c", "1.0.0");
        workspace.assert_crate_version("d", "1.0.0");
    }

    #[test]
    fn rejects_nonexistent_package_in_fixed_dependencies() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .set_config("[packages]\nfixed = [[\"a\", \"nonexistent\"]]\n");

        let result = workspace.run_release(false);
        assert!(result.is_err());
        let error_msg = format!("{}", result.unwrap_err());
        assert!(error_msg.contains("packages.fixed group 1"));
        assert!(error_msg.contains("package 'nonexistent' not found in the workspace"));
    }

    #[test]
    fn linked_dependencies_basic_scenario() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .add_dependency("a", "b", "1.0.0") // a depends on b
            .set_config("[packages]\nlinked = [[\"a\", \"b\"]]\n")
            .add_changeset(&["b"], Bump::Major, "breaking: b breaking change");

        workspace.run_release(false).unwrap();

        // Both should be bumped to 2.0.0 (highest bump level)
        workspace.assert_crate_version("a", "2.0.0");
        workspace.assert_crate_version("b", "2.0.0");
        workspace.assert_dependency_version("a", "b", "2.0.0");
    }

    #[test]
    fn linked_dependencies_mixed_bump_levels() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .add_crate("c", "1.0.0")
            .add_dependency("a", "b", "1.0.0") // a depends on b
            .add_dependency("c", "b", "1.0.0") // c depends on b
            .set_config("[packages]\nlinked = [[\"a\", \"b\", \"c\"]]\n")
            .add_changeset(&["b"], Bump::Minor, "feat: b new feature")
            .add_changeset(&["c"], Bump::Patch, "fix: c bug fix");

        workspace.run_release(false).unwrap();

        // All should be bumped to 1.1.0 (highest bump level is minor)
        workspace.assert_crate_version("a", "1.1.0");
        workspace.assert_crate_version("b", "1.1.0");
        workspace.assert_crate_version("c", "1.1.0");

        // Check that auto-bumped package 'a' has dependency update message
        workspace.assert_changelog_contains("a", "Updated dependencies: b@1.1.0");
    }

    #[test]
    fn linked_dependencies_only_affected_packages() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .add_crate("c", "1.0.0") // c is in group but has no dependencies
            .add_dependency("a", "b", "1.0.0") // a depends on b
            .set_config("[packages]\nlinked = [[\"a\", \"b\", \"c\"]]\n")
            .add_changeset(&["b"], Bump::Minor, "feat: b new feature");

        workspace.run_release(false).unwrap();

        // Only a and b should be bumped (affected by changes)
        workspace.assert_crate_version("a", "1.1.0");
        workspace.assert_crate_version("b", "1.1.0");

        // c should remain unchanged (not affected by dependency cascade)
        workspace.assert_crate_version("c", "1.0.0");
    }

    #[test]
    fn linked_dependencies_comprehensive_behavior() {
        // Comprehensive test to document linked dependencies behavior
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("affected_directly", "1.0.0")      // Has changeset
            .add_crate("affected_by_cascade", "1.0.0")    // Depends on affected_directly
            .add_crate("unaffected_in_group", "1.0.0")    // In group but no relation
            .add_crate("outside_group", "1.0.0")          // Not in group at all
            .add_dependency("affected_by_cascade", "affected_directly", "1.0.0")
            .set_config("[packages]\nlinked = [[\"affected_directly\", \"affected_by_cascade\", \"unaffected_in_group\"]]\n")
            .add_changeset(&["affected_directly"], Bump::Minor, "feat: new feature");

        workspace.run_release(false).unwrap();

        // affected_directly: has changeset -> bumped to 1.1.0 (minor)
        workspace.assert_crate_version("affected_directly", "1.1.0");

        // affected_by_cascade: depends on affected_directly -> bumped by cascade,
        // then upgraded to 1.1.0 due to linked group highest bump
        workspace.assert_crate_version("affected_by_cascade", "1.1.0");

        // unaffected_in_group: in linked group but no changeset and no dependencies
        // -> should NOT be bumped (key behavior!)
        workspace.assert_crate_version("unaffected_in_group", "1.0.0");

        // outside_group: not in any group -> should NOT be bumped
        workspace.assert_crate_version("outside_group", "1.0.0");

        // Verify changelogs
        workspace.assert_changelog_contains("affected_directly", "feat: new feature");
        workspace.assert_changelog_contains(
            "affected_by_cascade",
            "Updated dependencies: affected_directly@1.1.0",
        );

        // unaffected_in_group should have no changelog (not bumped)
        let changelog = workspace.read_changelog("unaffected_in_group");
        assert!(
            changelog.is_empty(),
            "unaffected_in_group should have no changelog"
        );
    }

    #[test]
    fn linked_dependencies_multiple_direct_changes() {
        // Test case: multiple packages in linked group have their own changesets
        // The unaffected package should still not be bumped
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("pkg_a", "1.0.0") // Has major changeset
            .add_crate("pkg_b", "1.0.0") // Has minor changeset
            .add_crate("pkg_c", "1.0.0") // In group but no changeset, no deps
            .add_crate("pkg_d", "1.0.0") // Depends on pkg_a
            .add_dependency("pkg_d", "pkg_a", "1.0.0")
            .set_config("[packages]\nlinked = [[\"pkg_a\", \"pkg_b\", \"pkg_c\", \"pkg_d\"]]\n")
            .add_changeset(&["pkg_a"], Bump::Major, "breaking: major change in a")
            .add_changeset(&["pkg_b"], Bump::Minor, "feat: minor change in b");

        workspace.run_release(false).unwrap();

        // pkg_a: major changeset -> 2.0.0 (highest bump in group)
        workspace.assert_crate_version("pkg_a", "2.0.0");

        // pkg_b: minor changeset, but upgraded to major due to linked group -> 2.0.0
        workspace.assert_crate_version("pkg_b", "2.0.0");

        // pkg_d: depends on pkg_a, affected by cascade, upgraded to major -> 2.0.0
        workspace.assert_crate_version("pkg_d", "2.0.0");

        // pkg_c: in linked group but no changeset and no dependencies -> NOT bumped
        workspace.assert_crate_version("pkg_c", "1.0.0");

        // Verify changelog messages
        workspace.assert_changelog_contains("pkg_a", "breaking: major change in a");
        workspace.assert_changelog_contains("pkg_b", "feat: minor change in b");
        workspace.assert_changelog_contains("pkg_d", "Updated dependencies: pkg_a@2.0.0");

        // pkg_c should have no changelog
        let changelog = workspace.read_changelog("pkg_c");
        assert!(
            changelog.is_empty(),
            "pkg_c should have no changelog since it wasn't affected"
        );
    }

    #[test]
    fn fixed_dependencies_without_actual_dependency() {
        // Test case: two packages in fixed group but no actual dependency between them
        // Should the auto-bumped package still show "Updated dependencies" message?
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            // Note: no dependency between a and b
            .set_config("[packages]\nfixed = [[\"a\", \"b\"]]\n")
            .add_changeset(&["b"], Bump::Major, "breaking: b breaking change");

        workspace.run_release(false).unwrap();

        // Both should be bumped to 2.0.0 (same level as fixed dependencies)
        workspace.assert_crate_version("a", "2.0.0");
        workspace.assert_crate_version("b", "2.0.0");

        // The question: should 'a' have "Updated dependencies" message when
        // it doesn't actually depend on 'b'? Currently it won't because
        // apply_releases only adds dependency update messages for actual dependencies.

        // Let's verify this behavior
        workspace.assert_changelog_contains("a", "# a");
        workspace.assert_changelog_contains("a", "## 2.0.0");
        // This should NOT contain "Updated dependencies" since there's no actual dependency

        // Let's check what the actual changelog content is
        let changelog_content = workspace.read_changelog("a");
        println!("Changelog content for 'a':\n{}", changelog_content);

        // Package 'a' should have a changelog but with empty sections since no explicit changes
        assert!(!changelog_content.contains("Updated dependencies"));
        assert!(!changelog_content.contains("breaking: b breaking change"));

        // FIXED: Package 'a' should now have an explanation for why it was bumped!
        workspace.assert_changelog_contains("a", "Bumped due to fixed dependency group policy");
    }

    #[test]
    fn fixed_dependencies_complex_scenario() {
        // Test case: multiple packages in fixed group, some with dependencies, some without
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("pkg_a", "1.0.0") // In group but no changes, no dependencies
            .add_crate("pkg_b", "1.0.0") // In group with changeset
            .add_crate("pkg_c", "1.0.0") // In group, depends on pkg_d (outside group)
            .add_crate("pkg_d", "1.0.0") // Not in group but has changeset
            .add_dependency("pkg_c", "pkg_d", "1.0.0")
            .set_config("[packages]\nfixed = [[\"pkg_a\", \"pkg_b\", \"pkg_c\"]]\n")
            .add_changeset(&["pkg_b"], Bump::Minor, "feat: pkg_b new feature")
            .add_changeset(&["pkg_d"], Bump::Patch, "fix: pkg_d bug fix");

        workspace.run_release(false).unwrap();

        // All packages in fixed group should be bumped to 1.1.0 (highest bump in group)
        workspace.assert_crate_version("pkg_a", "1.1.0");
        workspace.assert_crate_version("pkg_b", "1.1.0");
        workspace.assert_crate_version("pkg_c", "1.1.0");
        // pkg_d is bumped to 1.0.1 (its own patch changeset)
        workspace.assert_crate_version("pkg_d", "1.0.1");

        // Check changelog messages
        workspace.assert_changelog_contains("pkg_a", "Bumped due to fixed dependency group policy");
        workspace.assert_changelog_contains("pkg_b", "feat: pkg_b new feature");
        workspace.assert_changelog_contains("pkg_c", "Updated dependencies: pkg_d@1.0.1");
        workspace.assert_changelog_contains("pkg_d", "fix: pkg_d bug fix");
    }

    #[test]
    fn fixed_group_dependent_of_an_outside_package_gets_a_patch() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("core", "1.0.0");
        workspace.add_crate("cli", "1.0.0");
        workspace.add_crate("other", "1.0.0");
        workspace.add_dependency("cli", "core", "1.0.0");
        workspace.set_config("[packages]\nfixed = [[\"cargo/cli\", \"cargo/other\"]]\n");
        workspace.add_changeset(&["core"], Bump::Minor, "feat: core");
        workspace.add_changeset(&["cli"], Bump::Patch, "fix: cli");

        workspace
            .run_release(false)
            .expect("release should succeed");

        workspace.assert_crate_version("core", "1.1.0");
        workspace.assert_crate_version("cli", "1.0.1");
        workspace.assert_crate_version("other", "1.0.1");
        assert!(!workspace.read_changelog("cli").contains("group policy"));
    }

    #[test]
    fn overlapping_fixed_groups_release_as_one() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("a", "1.0.0");
        workspace.add_crate("b", "1.0.0");
        workspace.add_crate("c", "1.0.0");
        workspace.set_config(
            "[packages]\nfixed = [[\"cargo/a\", \"cargo/b\"], [\"cargo/b\", \"cargo/c\"]]\n",
        );
        workspace.add_changeset(&["a"], Bump::Minor, "feat: a");

        workspace
            .run_release(false)
            .expect("release should succeed");

        for name in ["a", "b", "c"] {
            workspace.assert_crate_version(name, "1.1.0");
        }
    }

    #[test]
    fn overlapping_linked_groups_couple_through_a_released_member() {
        for (b_released, c_version) in [(true, "1.1.0"), (false, "1.0.1")] {
            let mut workspace = TestWorkspace::new();
            workspace.add_crate("a", "1.0.0");
            workspace.add_crate("b", "1.0.0");
            workspace.add_crate("c", "1.0.0");
            workspace.set_config(
                "[packages]\nlinked = [[\"cargo/a\", \"cargo/b\"], [\"cargo/b\", \"cargo/c\"]]\n",
            );
            workspace.add_changeset(&["a"], Bump::Minor, "feat: a");
            workspace.add_changeset(&["c"], Bump::Patch, "fix: c");
            if b_released {
                workspace.add_changeset(&["b"], Bump::Patch, "fix: b");
            }

            workspace
                .run_release(false)
                .expect("release should succeed");

            workspace.assert_crate_version("a", "1.1.0");
            workspace.assert_crate_version("c", c_version);
        }
    }

    #[test]
    fn group_raise_is_explained_in_both_changelog_modes() {
        // `cli` asks for a patch, its linked group raises it to `core`'s minor, and its
        // fixed group carries that to `shim`.
        for collapse in [false, true] {
            let mut workspace = TestWorkspace::new();
            workspace.add_crate("core", "1.0.0");
            workspace.add_crate("cli", "1.0.0");
            workspace.add_crate("shim", "1.0.0");
            workspace.add_dependency("cli", "core", "1.0.0");
            let changelog = if collapse {
                "[changelog]\nautomatic_entries = \"collapse\"\n"
            } else {
                ""
            };
            workspace.set_config(&format!(
                "{changelog}[packages]\nfixed = [[\"cargo/cli\", \"cargo/shim\"]]\nlinked = [[\"cargo/cli\", \"cargo/core\"]]\n"
            ));
            workspace.add_changeset(&["core"], Bump::Minor, "feat: core");
            workspace.add_changeset(&["cli"], Bump::Patch, "fix: cli");

            workspace
                .run_release(false)
                .expect("release should succeed");

            for name in ["core", "cli", "shim"] {
                workspace.assert_crate_version(name, "1.1.0");
            }
            let cli = workspace.read_changelog("cli");
            assert!(
                cli.contains("### Minor changes\n\n- Bumped due to linked dependency group policy"),
                "collapse={collapse}: {cli}"
            );
            assert!(cli.contains("### Patch changes\n\n- fix: cli"), "{cli}");
            let shim = workspace.read_changelog("shim");
            if collapse {
                assert!(shim.contains("Version bump only"), "{shim}");
            } else {
                assert!(
                    shim.contains(
                        "### Minor changes\n\n- Bumped due to fixed dependency group policy"
                    ),
                    "{shim}"
                );
            }
        }
    }

    #[test]
    fn collapsed_automatic_entries_share_one_section_per_run_of_bumps() {
        const BUMP_ONLY: &str = "Version bump only, to follow other packages.";
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("core", "1.0.0")
            .add_crate("cli", "1.0.0")
            .add_crate("other", "1.0.0")
            .add_dependency("cli", "core", "1.0.0")
            // A format without specifiers renders as-is, keeping the headings deterministic.
            .set_config(
                "[changelog]\nautomatic_entries = \"collapse\"\nrelease_date_format = \"DATE\"\n\n[packages]\nfixed = [[\"core\", \"cli\", \"other\"]]\n",
            )
            .add_existing_changelog("other", "# other\n\n## 1.0.0\n\n### Patch changes\n\n- Old entry\n");
        let old_entry = "## 1.0.0\n\n### Patch changes\n\n- Old entry\n";

        workspace.add_changeset(&["core"], Bump::Minor, "feat: one");
        let output = workspace.run_release(false).unwrap();
        assert_eq!(output.released_packages.len(), 3);
        workspace.assert_crate_version("other", "1.1.0");
        workspace.assert_dependency_version("cli", "core", "1.1.0");
        assert_eq!(
            workspace.read_changelog("cli"),
            format!("# cli\n\n## 1.1.0 — DATE\n\n{BUMP_ONLY}\n\n")
        );
        assert_eq!(
            workspace.read_changelog("other"),
            format!("# other\n\n## 1.1.0 — DATE\n\n{BUMP_ONLY}\n\n{old_entry}")
        );

        workspace.add_changeset(&["core"], Bump::Patch, "fix: two");
        workspace.run_release(false).unwrap();
        workspace.assert_crate_version("other", "1.1.1");
        assert_eq!(
            workspace.read_changelog("other"),
            format!("# other\n\n## 1.1.0 ... 1.1.1 — DATE\n\n{BUMP_ONLY}\n\n{old_entry}")
        );

        workspace.add_changeset(&["other"], Bump::Patch, "fix: three");
        workspace.run_release(false).unwrap();
        workspace.assert_crate_version("other", "1.1.2");
        assert_eq!(
            workspace.read_changelog("other"),
            format!(
                "# other\n\n## 1.1.2 — DATE\n\n### Patch changes\n\n- fix: three\n\n## 1.1.0 ... 1.1.1 — DATE\n\n{BUMP_ONLY}\n\n{old_entry}"
            )
        );
        assert!(
            workspace
                .read_changelog("core")
                .starts_with(&format!(
                    "# core\n\n## 1.1.2 — DATE\n\n{BUMP_ONLY}\n\n## 1.1.1 — DATE\n\n### Patch changes\n\n- fix: two\n\n"
                )),
            "unexpected core changelog:\n{}",
            workspace.read_changelog("core")
        );

        workspace.add_changeset(&["core"], Bump::Patch, "fix: four");
        workspace.run_release(false).unwrap();
        workspace.assert_crate_version("other", "1.1.3");
        assert_eq!(
            workspace.read_changelog("other"),
            format!(
                "# other\n\n## 1.1.3 — DATE\n\n{BUMP_ONLY}\n\n## 1.1.2 — DATE\n\n### Patch changes\n\n- fix: three\n\n## 1.1.0 ... 1.1.1 — DATE\n\n{BUMP_ONLY}\n\n{old_entry}"
            )
        );
    }

    #[test]
    fn collapsed_automatic_entries_keep_only_changeset_entries() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "0.1.0")
            .add_crate("b", "0.1.0")
            .add_dependency("a", "b", "0.1.0")
            .set_config(
                "[changelog]\nautomatic_entries = \"collapse\"\nshow_release_date = false\n",
            )
            .add_changeset(&["a"], Bump::Minor, "feat: a adds new feature")
            .add_changeset(&["b"], Bump::Patch, "fix: b bug fix");

        workspace.run_release(false).unwrap();

        workspace.assert_crate_version("a", "0.2.0");
        workspace.assert_dependency_version("a", "b", "0.1.1");
        assert_eq!(
            workspace.read_changelog("a"),
            "# a\n\n## 0.2.0\n\n### Minor changes\n\n- feat: a adds new feature\n\n"
        );
    }

    #[test]
    fn package_with_both_changeset_and_dependency_update() {
        // Test case: package has its own changeset AND gets dependency updates
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "0.1.0")
            .add_crate("b", "0.1.0")
            .add_dependency("a", "b", "0.1.0")
            .add_changeset(&["a"], Bump::Minor, "feat: a adds new feature")
            .add_changeset(&["b"], Bump::Patch, "fix: b bug fix");

        workspace.run_release(false).unwrap();

        // a should be bumped minor (0.2.0) due to its own changeset
        workspace.assert_crate_version("a", "0.2.0");
        // b should be bumped patch (0.1.1) due to its changeset
        workspace.assert_crate_version("b", "0.1.1");

        // a should have both its own message AND dependency update message
        workspace.assert_changelog_contains("a", "# a");
        workspace.assert_changelog_contains("a", "## 0.2.0");
        workspace.assert_changelog_contains("a", "feat: a adds new feature");
        workspace.assert_changelog_contains("a", "Updated dependencies: b@0.1.1");
    }

    /// Test the complete README scenario: multiple releases in sequence
    #[test]
    fn linked_dependencies_readme_scenario_complete() {
        let mut workspace = TestWorkspace::new();

        // Step 1: Initial state a@1.0.0 depends on b@1.0.0
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .add_dependency("a", "b", "1.0.0")
            .set_config("[packages]\nlinked = [[\"a\", \"b\"]]\n");

        // Step 2: b is updated to 2.0.0 (major), a should also get 2.0.0
        workspace.add_changeset(&["b"], Bump::Major, "breaking: b major update");
        workspace.run_release(false).unwrap();

        workspace.assert_crate_version("a", "2.0.0");
        workspace.assert_crate_version("b", "2.0.0");
        workspace.assert_dependency_version("a", "b", "2.0.0");

        // Step 3: Manually update manifests to simulate progression
        // In real scenario, these would be updated by previous release
        let a_dir = workspace.crates.get("a").unwrap();
        let b_dir = workspace.crates.get("b").unwrap();

        fs::write(
            a_dir.join("Cargo.toml"),
            "[package]\nname=\"a\"\nversion=\"2.0.0\"\n\n[dependencies]\nb = { path=\"../b\", version=\"2.0.0\" }\n",
        ).unwrap();
        fs::write(
            b_dir.join("Cargo.toml"),
            "[package]\nname=\"b\"\nversion=\"2.0.0\"\n",
        )
        .unwrap();

        // Step 4: a is updated to 2.1.0 (minor), b should remain at 2.0.0
        workspace.add_changeset(&["a"], Bump::Minor, "feat: a minor update");
        workspace.run_release(false).unwrap();

        workspace.assert_crate_version("a", "2.1.0");
        workspace.assert_crate_version("b", "2.0.0"); // b not affected
    }

    #[test]
    fn formats_single_dependency_update() {
        let updates = vec![DependencyUpdate {
            name: "pkg1".to_string(),
            new_version: "1.2.0".to_string(),
        }];
        let msg = format_dependency_updates_message(&updates).unwrap();
        assert_eq!(msg, "Updated dependencies: pkg1@1.2.0");
    }

    #[test]
    fn formats_multiple_dependency_updates() {
        let updates = vec![
            DependencyUpdate {
                name: "pkg1".to_string(),
                new_version: "1.2.0".to_string(),
            },
            DependencyUpdate {
                name: "pkg2".to_string(),
                new_version: "2.0.0".to_string(),
            },
        ];
        let msg = format_dependency_updates_message(&updates).unwrap();
        assert_eq!(msg, "Updated dependencies: pkg1@1.2.0, pkg2@2.0.0");
    }

    #[test]
    fn returns_none_for_empty_updates() {
        let updates = vec![];
        let msg = format_dependency_updates_message(&updates);
        assert_eq!(msg, None);
    }

    #[test]
    fn formats_dependency_updates_with_canonical_identifiers() {
        let updates = vec![DependencyUpdate {
            name: "cargo/pkg1".to_string(),
            new_version: "1.2.0".to_string(),
        }];
        let msg = format_dependency_updates_message(&updates).unwrap();
        assert_eq!(msg, "Updated dependencies: pkg1@1.2.0");
    }

    #[test]
    fn formats_dependency_updates_with_ambiguous_ecosystems() {
        let updates = vec![
            DependencyUpdate {
                name: "cargo/shared".to_string(),
                new_version: "1.1.0".to_string(),
            },
            DependencyUpdate {
                name: "npm/shared".to_string(),
                new_version: "2.0.0".to_string(),
            },
        ];
        let msg = format_dependency_updates_message(&updates).unwrap();
        assert_eq!(
            msg,
            "Updated dependencies: cargo/shared@1.1.0, npm/shared@2.0.0"
        );
    }

    #[test]
    fn formats_dependency_updates_keeping_slashes_that_belong_to_the_name() {
        let updates = build_dependency_updates(&[
            ("@scope/single-kind".to_string(), "1.1.0".to_string()),
            ("@scope/mixed-kinds (npm)".to_string(), "1.2.0".to_string()),
            ("npm/@scope/canonical".to_string(), "1.3.0".to_string()),
            ("com.example/app (Maven)".to_string(), "2.0.0".to_string()),
        ]);
        let msg = format_dependency_updates_message(&updates).unwrap();
        assert_eq!(
            msg,
            "Updated dependencies: @scope/single-kind@1.1.0, @scope/mixed-kinds (npm)@1.2.0, \
             @scope/canonical@1.3.0, com.example/app (Maven)@2.0.0"
        );
    }

    #[test]
    fn builds_dependency_updates_from_tuples() {
        let tuples = vec![
            ("pkg1".to_string(), "1.2.0".to_string()),
            ("pkg2".to_string(), "2.0.0".to_string()),
        ];
        let updates = build_dependency_updates(&tuples);
        assert_eq!(updates.len(), 2);
        assert_eq!(updates[0].name, "pkg1");
        assert_eq!(updates[0].new_version, "1.2.0");
        assert_eq!(updates[1].name, "pkg2");
        assert_eq!(updates[1].new_version, "2.0.0");
    }

    #[test]
    fn creates_dependency_update_entry() {
        let updates = vec![DependencyUpdate {
            name: "pkg1".to_string(),
            new_version: "1.2.0".to_string(),
        }];
        let (msg, bump) = create_dependency_update_entry(&updates).unwrap();
        assert_eq!(msg, "Updated dependencies: pkg1@1.2.0");
        assert_eq!(bump, Bump::Patch);
    }

    #[test]
    fn creates_fixed_dependency_policy_entry() {
        let (msg, bump) = create_fixed_dependency_policy_entry(Bump::Major);
        assert_eq!(msg, "Bumped due to fixed dependency group policy");
        assert_eq!(bump, Bump::Major);

        let (msg, bump) = create_fixed_dependency_policy_entry(Bump::Minor);
        assert_eq!(msg, "Bumped due to fixed dependency group policy");
        assert_eq!(bump, Bump::Minor);
    }

    #[test]
    fn release_consumes_changesets_with_quoted_package_names() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("sampo-core", "0.1.0");

        let changesets_dir = workspace.root.join(".sampo/changesets");
        fs::create_dir_all(&changesets_dir).unwrap();
        fs::write(
            changesets_dir.join("quoted.md"),
            "---\n\"sampo-core\": minor\n---\n\nfeat: quoted release\n",
        )
        .unwrap();

        let result = workspace.run_release(false).unwrap();

        assert_eq!(result.released_packages.len(), 1);
        let released = &result.released_packages[0];
        assert_eq!(released.name, "sampo-core");
        assert_eq!(released.bump, Bump::Minor);

        workspace.assert_crate_version("sampo-core", "0.2.0");
    }

    #[test]
    fn ignores_unpublished_packages_when_configured() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("public", "1.0.0")
            .add_crate("private", "1.0.0");

        // Mark private as non-publishable
        workspace.set_publishable("private", false);

        // Configure to ignore unpublished packages
        workspace.set_config("[packages]\nignore_unpublished = true\n");

        // Add changesets for both
        workspace
            .add_changeset(&["public"], Bump::Patch, "fix: public bug")
            .add_changeset(&["private"], Bump::Patch, "fix: private bug");

        let result = workspace.run_release(false).unwrap();
        // Only one package should be released
        assert_eq!(result.released_packages.len(), 1);
        assert_eq!(result.released_packages[0].name, "public");

        // Verify versions: public bumped, private unchanged
        workspace.assert_crate_version("public", "1.0.1");
        workspace.assert_crate_version("private", "1.0.0");

        // Verify that the changeset for private was NOT consumed (still present)
        let changesets_dir = workspace.root.join(".sampo/changesets");
        let remaining_files: Vec<_> = std::fs::read_dir(&changesets_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
            .collect();
        // One changeset should remain (the private one)
        assert_eq!(remaining_files.len(), 1);
    }

    #[test]
    fn ignores_specific_packages_by_pattern() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("internal-tool", "0.1.0")
            .add_crate("example-lib", "0.1.0")
            .add_crate("normal-lib", "0.1.0");

        // Configure ignore patterns (by name)
        workspace.set_config("[packages]\nignore = [\"internal-*\", \"example-*\"]\n");

        // Add one changeset that only targets ignored packages
        workspace.add_changeset(
            &["internal-tool", "example-lib"],
            Bump::Patch,
            "ignored changes",
        );
        // And one for a normal package
        workspace.add_changeset(&["normal-lib"], Bump::Minor, "feat: normal update");

        let out = workspace.run_release(false).unwrap();

        // Only normal-lib should be released
        assert_eq!(out.released_packages.len(), 1);
        assert_eq!(out.released_packages[0].name, "normal-lib");

        // Versions: normal updated, ignored unchanged
        workspace.assert_crate_version("normal-lib", "0.2.0");
        workspace.assert_crate_version("internal-tool", "0.1.0");
        workspace.assert_crate_version("example-lib", "0.1.0");

        // The changeset that only targeted ignored packages should remain on disk
        let changesets_dir = workspace.root.join(".sampo/changesets");
        let remaining_files: Vec<_> = std::fs::read_dir(&changesets_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
            .collect();
        // After consuming the normal changeset, one ignored-only changeset should remain
        assert_eq!(remaining_files.len(), 1);
    }

    #[test]
    fn infers_bump_from_version_changes() {
        assert_eq!(infer_bump_from_versions("1.0.0", "2.0.0"), Bump::Major);
        assert_eq!(infer_bump_from_versions("1.0.0", "1.1.0"), Bump::Minor);
        assert_eq!(infer_bump_from_versions("1.0.0", "1.0.1"), Bump::Patch);

        // Edge cases
        assert_eq!(infer_bump_from_versions("0.1", "0.2"), Bump::Minor);
        assert_eq!(
            infer_bump_from_versions("1.0.0-alpha", "2.0.0-alpha"),
            Bump::Major
        );
        assert_eq!(
            infer_bump_from_versions("1.1.0-alpha.1", "2.0.0-alpha"),
            Bump::Major
        );
        assert_eq!(
            infer_bump_from_versions("1.0.0-alpha.1", "1.0.0-alpha.2"),
            Bump::Patch
        );
        assert_eq!(infer_bump_from_versions("invalid", "1.0.0"), Bump::Patch);
    }

    #[test]
    fn detect_all_dependency_explanations_comprehensive() {
        // Create test workspace with dependencies
        let ws = Workspace {
            root: PathBuf::from("/test"),
            members: vec![
                PackageInfo {
                    name: "pkg-a".to_string(),
                    identifier: "cargo/pkg-a".to_string(),
                    version: "1.0.0".to_string(),
                    path: PathBuf::from("/test/pkg-a"),
                    internal_deps: BTreeSet::from(["cargo/pkg-b".to_string()]),
                    internal_dev_deps: BTreeSet::new(),
                    kind: PackageKind::Cargo,
                },
                PackageInfo {
                    name: "pkg-b".to_string(),
                    identifier: "cargo/pkg-b".to_string(),
                    version: "1.0.0".to_string(),
                    path: PathBuf::from("/test/pkg-b"),
                    internal_deps: BTreeSet::new(),
                    internal_dev_deps: BTreeSet::new(),
                    kind: PackageKind::Cargo,
                },
                PackageInfo {
                    name: "pkg-c".to_string(),
                    identifier: "cargo/pkg-c".to_string(),
                    version: "1.0.0".to_string(),
                    path: PathBuf::from("/test/pkg-c"),
                    internal_deps: BTreeSet::new(),
                    internal_dev_deps: BTreeSet::new(),
                    kind: PackageKind::Cargo,
                },
            ],
        };

        // Create config with fixed dependencies
        let config = Config {
            fixed_dependencies: vec![vec!["pkg-a".to_string(), "pkg-c".to_string()]],
            ..Config::default()
        };

        // Create changeset that affects pkg-b only
        let changesets = vec![ChangesetInfo {
            entries: vec![(
                crate::types::PackageSpecifier::parse("pkg-b").unwrap(),
                Bump::Minor,
                None,
            )],
            message: "feat: new feature".to_string(),
            path: PathBuf::from("/test/.sampo/changesets/test.md"),
        }];

        // Simulate releases: pkg-a gets a cascade patch its fixed group shares with pkg-c,
        // pkg-b gets its direct bump
        let mut releases = BTreeMap::new();
        releases.insert(
            "cargo/pkg-a".to_string(),
            ("1.0.0".to_string(), "1.0.1".to_string()),
        );
        releases.insert(
            "cargo/pkg-b".to_string(),
            ("1.0.0".to_string(), "1.1.0".to_string()),
        );
        releases.insert(
            "cargo/pkg-c".to_string(),
            ("1.0.0".to_string(), "1.0.1".to_string()),
        );

        let explanations =
            detect_all_dependency_explanations(&changesets, &ws, &config, &releases).unwrap();

        // pkg-a should have dependency update message (depends on pkg-b)
        let pkg_a_messages = explanations.get("cargo/pkg-a").unwrap();
        assert_eq!(pkg_a_messages.len(), 1);
        assert!(
            pkg_a_messages[0]
                .0
                .contains("Updated dependencies: pkg-b@1.1.0")
        );
        assert_eq!(pkg_a_messages[0].1, ChangelogCategory::Bump(Bump::Patch));

        // pkg-c should have fixed dependency policy message (no deps but in fixed group)
        let pkg_c_messages = explanations.get("cargo/pkg-c").unwrap();
        assert_eq!(pkg_c_messages.len(), 1);
        assert_eq!(
            pkg_c_messages[0].0,
            "Bumped due to fixed dependency group policy"
        );
        assert_eq!(pkg_c_messages[0].1, ChangelogCategory::Bump(Bump::Patch));

        // pkg-b should have no messages (explicit changeset)
        assert!(!explanations.contains_key("cargo/pkg-b"));
    }

    #[test]
    fn detect_all_dependency_explanations_empty_cases() {
        let ws = Workspace {
            root: PathBuf::from("/test"),
            members: vec![PackageInfo {
                name: "pkg-a".to_string(),
                identifier: "cargo/pkg-a".to_string(),
                version: "1.0.0".to_string(),
                path: PathBuf::from("/test/pkg-a"),
                internal_deps: BTreeSet::new(),
                internal_dev_deps: BTreeSet::new(),
                kind: PackageKind::Cargo,
            }],
        };

        let config = Config::default();
        let changesets = vec![];
        let releases = BTreeMap::new();

        let explanations =
            detect_all_dependency_explanations(&changesets, &ws, &config, &releases).unwrap();
        assert!(explanations.is_empty());
    }

    #[test]
    fn preserved_mixed_changeset_does_not_overwrite_existing_changeset() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0-alpha.1")
            .add_crate("b", "2.0.0");

        // Mixed preserved changeset: a (prerelease) + b (stable)
        workspace.add_preserved_changeset(&["a", "b"], Bump::Minor, "Added shared feature");

        // Place a pre-existing changeset in changesets_dir with the SAME filename
        let changesets_dir = workspace.root.join(".sampo/changesets");
        fs::create_dir_all(&changesets_dir).unwrap();
        let colliding_name = "addedsharedfeature.md";
        let original_content = "---\nb: patch\n---\n\nOriginal unrelated changeset\n";
        fs::write(changesets_dir.join(colliding_name), original_content).unwrap();

        let output = workspace
            .run_release(false)
            .expect("release should succeed");

        let released_names: Vec<&str> = output
            .released_packages
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert!(released_names.contains(&"b"), "b should be released");
        assert!(!released_names.contains(&"a"), "a should NOT be released");

        // The minor bump from the preserved changeset wins over the patch from
        // the original, so b ends up at 2.1.0.
        workspace.assert_crate_version("b", "2.1.0");

        // The real invariant: both changeset messages must appear in b's
        // changelog. If the stable split had overwritten the pre-existing file,
        // "Original unrelated changeset" would be lost.
        workspace.assert_changelog_contains("b", "Original unrelated changeset");
        workspace.assert_changelog_contains("b", "Added shared feature");

        // Prerelease entry for a should remain preserved
        let prerelease_dir = workspace.root.join(".sampo/prerelease");
        let preserved_files: Vec<_> = fs::read_dir(&prerelease_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().map(|ext| ext == "md").unwrap_or(false))
            .collect();
        assert_eq!(
            preserved_files.len(),
            1,
            "prerelease dir should keep the rewritten mixed changeset"
        );
    }

    /// Crates `foo` and `bar` inherit `workspace.package.version`, and `bar` can depend on `foo`.
    fn inheriting_workspace(bar_depends_on_foo: bool) -> TestWorkspace {
        let mut ws = TestWorkspace::new();
        ws.add_crate("foo", "1.0.0").add_crate("bar", "1.0.0");
        fs::write(
            ws.root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n[workspace.package]\nversion = \"1.0.0\"\n\
             [workspace.dependencies]\nfoo = { version = \"1.0.0\", path = \"crates/foo\" }\n",
        )
        .unwrap();
        for name in ["foo", "bar"] {
            let dependency = if name == "bar" && bar_depends_on_foo {
                "[dependencies]\nfoo = { workspace = true }\n"
            } else {
                ""
            };
            fs::write(
                ws.crates[name].join("Cargo.toml"),
                format!("[package]\nname = \"{name}\"\nversion.workspace = true\n{dependency}"),
            )
            .unwrap();
        }
        ws
    }

    #[test]
    fn workspace_inherited_versions_conflict_is_refused_before_any_write() {
        // Either two changesets or a dependency cascade can give the crates different versions.
        for (bar_depends_on_foo, bar_version) in [(false, "2.0.0"), (true, "1.0.1")] {
            let ws = inheriting_workspace(bar_depends_on_foo);
            ws.add_changeset(&["foo"], Bump::Minor, "Changed foo");
            if !bar_depends_on_foo {
                ws.add_changeset(&["bar"], Bump::Major, "Changed bar");
            }
            let files_before_release = ws.file_contents();

            for dry_run in [false, true] {
                let result = ws.run_release(dry_run);
                assert_eq!(ws.file_contents(), files_before_release);
                let error = result.unwrap_err().to_string();
                assert!(
                    error.contains("'foo' 1.1.0")
                        && error.contains(&format!("'bar' {bar_version}")),
                    "{error}"
                );
            }
        }
    }

    #[test]
    fn workspace_inherited_version_protects_the_implicit_root_package() {
        let mut ws = TestWorkspace::new();
        ws.add_crate("child", "1.0.0")
            .add_changeset(&["child"], Bump::Minor, "Changed child");
        fs::create_dir(ws.root.join("src")).unwrap();
        fs::write(ws.root.join("src/lib.rs"), "").unwrap();
        fs::write(
            ws.root.join("Cargo.toml"),
            "[package]\nname = \"root-crate\"\nversion.workspace = true\n\
             [dependencies]\nchild = { path = \"crates/child\", version = \"1.0.0\" }\n\
             [workspace]\nmembers = [\"crates/child\"]\n[workspace.package]\nversion = \"1.0.0\"\n",
        )
        .unwrap();
        fs::write(
            ws.crates["child"].join("Cargo.toml"),
            "[package]\nname = \"child\"\nversion.workspace = true\n",
        )
        .unwrap();

        // The cascade gives the root a patch, conflicting with the child's minor bump.
        let before = ws.file_contents();
        for dry_run in [true, false] {
            let error = ws.run_release(dry_run).unwrap_err().to_string();
            assert!(
                error.contains("'root-crate' 1.0.1") && error.contains("'child' 1.1.0"),
                "{error}"
            );
            assert_eq!(ws.file_contents(), before);
        }
    }

    #[test]
    fn releasing_one_workspace_inheriting_crate_moves_the_others_with_it() {
        let ws = inheriting_workspace(false);
        ws.add_changeset(&["foo"], Bump::Minor, "Changed foo");
        let output = ws.run_release(false).unwrap();
        assert_eq!(released_versions(&output), [("cargo/foo", "1.1.0")]);
        let root: toml::Value =
            toml::from_str(&fs::read_to_string(ws.root.join("Cargo.toml")).unwrap()).unwrap();
        assert_eq!(
            root["workspace"]["package"]["version"].as_str(),
            Some("1.1.0")
        );
        assert!(!ws.crates["bar"].join("CHANGELOG.md").exists());
    }

    #[test]
    fn stabilize_release_patch_on_prerelease_patch_base() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "0.2.7-alpha.6");
        workspace.add_changeset(&["foo"], Bump::Patch, "fix: patch fix");

        let output = run_stabilize_release(&workspace.root, false)
            .expect("stabilize release should succeed");
        assert!(!output.released_packages.is_empty());
        workspace.assert_crate_version("foo", "0.2.7");
    }

    #[test]
    fn stabilize_release_minor_on_prerelease_patch_base() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "0.2.7-alpha.6");
        workspace.add_changeset(&["foo"], Bump::Minor, "feat: new feature");

        let output = run_stabilize_release(&workspace.root, false)
            .expect("stabilize release should succeed");
        assert!(!output.released_packages.is_empty());
        workspace.assert_crate_version("foo", "0.3.0");
    }

    #[test]
    fn stabilize_release_patch_on_prerelease_minor_base() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "0.3.0-alpha");
        workspace.add_changeset(&["foo"], Bump::Patch, "fix: patch fix");

        let output = run_stabilize_release(&workspace.root, false)
            .expect("stabilize release should succeed");
        assert!(!output.released_packages.is_empty());
        workspace.assert_crate_version("foo", "0.3.0");
    }

    #[test]
    fn stabilize_release_minor_on_prerelease_minor_base() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "0.3.0-alpha");
        workspace.add_changeset(&["foo"], Bump::Minor, "feat: feature");

        let output = run_stabilize_release(&workspace.root, false)
            .expect("stabilize release should succeed");
        assert!(!output.released_packages.is_empty());
        workspace.assert_crate_version("foo", "0.3.0");
    }

    #[test]
    fn stabilize_release_from_preserved_changeset() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "0.2.7-alpha.7");
        workspace.add_preserved_changeset(&["foo"], Bump::Patch, "fix: preserved patch fix");

        let output = run_stabilize_release(&workspace.root, false)
            .expect("stabilize release should succeed");
        assert!(!output.released_packages.is_empty());
        workspace.assert_crate_version("foo", "0.2.7");
    }

    #[test]
    fn stabilize_release_from_preserved_minor_changeset() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "0.3.0-alpha.1");
        workspace.add_preserved_changeset(&["foo"], Bump::Minor, "feat: preserved feature");

        let output = run_stabilize_release(&workspace.root, false)
            .expect("stabilize release should succeed");
        assert!(!output.released_packages.is_empty());
        workspace.assert_crate_version("foo", "0.3.0");
    }

    #[test]
    fn stabilize_release_dry_run_patch_on_prerelease() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("foo", "0.2.7-alpha.6");
        workspace.add_changeset(&["foo"], Bump::Patch, "fix: patch fix");

        let output =
            run_stabilize_release(&workspace.root, true).expect("dry-run stabilize should succeed");
        assert!(output.dry_run);
        assert!(!output.released_packages.is_empty());
        assert_eq!(output.released_packages[0].new_version, "0.2.7");
        workspace.assert_crate_version("foo", "0.2.7-alpha.6");
    }

    #[test]
    fn range_constraint_preserved_through_release() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "0.1.0")
            .add_crate("b", "0.1.0")
            .add_dependency_with_constraint("a", "b", "^0.1")
            .add_changeset(&["b"], Bump::Patch, "fix: b patch fix");

        workspace.run_release(false).unwrap();

        // b gets a patch bump -> 0.1.1
        workspace.assert_crate_version("b", "0.1.1");

        // a's dependency constraint "^0.1" should be preserved (0.1.1 satisfies ^0.1)
        workspace.assert_dependency_version("a", "b", "^0.1");
    }

    #[test]
    fn pinned_version_updated_through_release() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "0.1.0")
            .add_crate("b", "0.1.0")
            .add_dependency("a", "b", "0.1.0")
            .add_changeset(&["b"], Bump::Minor, "feat: b minor");

        workspace.run_release(false).unwrap();

        // b gets a minor bump -> 0.2.0
        workspace.assert_crate_version("b", "0.2.0");

        // a's pinned version "0.1.0" should be updated to "0.2.0"
        workspace.assert_dependency_version("a", "b", "0.2.0");
    }

    #[test]
    fn constraint_violation_in_fixed_group_blocks_release() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .add_dependency_with_constraint("a", "b", "~1.0.0") // tilde: allows 1.0.x only
            .set_config("[packages]\nfixed = [[\"cargo/a\", \"cargo/b\"]]\n")
            .add_changeset(&["cargo/b"], Bump::Minor, "bump b minor"); // b -> 1.1.0, violates ~1.0.0

        let result = workspace.run_release(true);
        assert!(
            result.is_err(),
            "Expected release to fail due to constraint violation in fixed group"
        );
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("constraint") || err_msg.contains("Constraint"),
            "Error should mention constraint violation, got: {}",
            err_msg
        );
    }

    #[test]
    fn constraint_violation_without_group_allows_release() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .add_dependency_with_constraint("a", "b", "~1.0.0") // tilde: allows 1.0.x only
            .add_changeset(&["cargo/b"], Bump::Minor, "bump b minor"); // b -> 1.1.0, violates ~1.0.0
        // No fixed/linked config — violation is only a warning, release proceeds

        let result = workspace.run_release(true);
        assert!(
            result.is_ok(),
            "Expected release to succeed with warning, got: {:?}",
            result.err()
        );
    }

    #[test]
    fn exact_pins_follow_release_in_fixed_group() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .add_crate("c", "1.0.0")
            .add_dependency_with_constraint("a", "b", "=1.0.0")
            .set_config("[packages]\nfixed = [[\"cargo/a\", \"cargo/b\", \"cargo/c\"]]\n")
            .add_changeset(&["cargo/b"], Bump::Minor, "bump b minor");
        fs::write(
            workspace.root.join("Cargo.toml"),
            "[workspace]\nmembers=[\"crates/*\"]\n\n[workspace.dependencies]\nb = { path=\"crates/b\", version=\"=1.0.0\" }\n",
        )
        .unwrap();
        let c_manifest = workspace.crates["c"].join("Cargo.toml");
        let c_content = fs::read_to_string(&c_manifest).unwrap();
        fs::write(
            &c_manifest,
            c_content + "\n[dependencies]\nb.workspace = true\n",
        )
        .unwrap();

        workspace.run_release(false).unwrap();

        workspace.assert_dependency_version("a", "b", "=1.1.0");
        let root_manifest: toml::Value =
            toml::from_str(&fs::read_to_string(workspace.root.join("Cargo.toml")).unwrap())
                .unwrap();
        assert_eq!(
            root_manifest["workspace"]["dependencies"]["b"]["version"].as_str(),
            Some("=1.1.0")
        );
    }

    fn fixed_target_dependency_workspace(version: &str, bump: Bump) -> TestWorkspace {
        let mut fixture = TestWorkspace::new();
        fixture
            .add_crate("a", version)
            .add_crate("b", version)
            .set_config("[packages]\nfixed = [[\"cargo/a\", \"cargo/b\"]]\n")
            .add_changeset(&["cargo/b"], bump, "Update b");
        fixture
    }

    fn target_prerelease_workspace(
        member_deps: &str,
        workspace_dep: Option<&str>,
    ) -> TestWorkspace {
        let fixture = fixed_target_dependency_workspace("1.0.0-alpha", Bump::Major);
        let a = fixture.crates["a"].join("Cargo.toml");
        let manifest = fs::read_to_string(&a).unwrap();
        fs::write(
            a,
            format!("{manifest}\n[target.'cfg(unix)'.dependencies]\n{member_deps}\n"),
        )
        .unwrap();
        if let Some(dep) = workspace_dep {
            let root = fixture.root.join("Cargo.toml");
            let manifest = fs::read_to_string(&root).unwrap();
            fs::write(
                root,
                format!("{manifest}\n[workspace.dependencies]\n{dep}\n"),
            )
            .unwrap();
        }
        fixture
    }

    #[test]
    fn target_prerelease_checks_rewritten_workspace_shorthand_before_files_change() {
        let fixture = target_prerelease_workspace(
            "b.workspace = true",
            Some("b = { path = 'crates/b', version = '1' }"),
        );
        let files = [
            fixture.root.join("Cargo.toml"),
            fixture.crates["a"].join("Cargo.toml"),
            fixture.crates["b"].join("Cargo.toml"),
            fixture.root.join(".sampo/changesets/updateb.md"),
        ];
        let before = files.each_ref().map(|path| fs::read(path).unwrap());

        let err = fixture.run_release(false).unwrap_err();
        assert!(
            matches!(err, SampoError::ConstraintViolation(ref msg) if msg.contains("constraint '1'") && msg.contains("2.0.0-alpha")),
            "{err}"
        );
        assert_eq!(files.each_ref().map(|path| fs::read(path).unwrap()), before);
        assert!(!fixture.root.join("Cargo.lock").exists());
        assert!(!fixture.root.join(".sampo/prerelease/updateb.md").exists());
        for member in fixture.crates.values() {
            assert!(!member.join("CHANGELOG.md").exists());
        }
    }

    #[test]
    fn target_prerelease_allows_path_only_dependencies() {
        for (member, root) in [
            ("b = { path = '../b' }", None),
            ("b.workspace = true", Some("b = { path = 'crates/b' }")),
        ] {
            let fixture = target_prerelease_workspace(member, root);
            let plan = fixture.run_release(true).unwrap();
            assert_eq!(
                released_versions(&plan),
                [("cargo/a", "2.0.0-alpha"), ("cargo/b", "2.0.0-alpha")]
            );

            fixture.set_config("[packages]\nbump_dependents = 'out-of-range'\n");
            let output = fixture.run_release(false).unwrap();
            assert_eq!(released_versions(&output), [("cargo/b", "2.0.0-alpha")]);
        }
    }

    #[test]
    fn target_prerelease_checks_explicit_wildcards() {
        for (member, root) in [
            ("b = { path = '../b', version = '*' }", None),
            (
                "b.workspace = true",
                Some("b = { path = 'crates/b', version = '*' }"),
            ),
            (
                "b = { path = '../b' }\n[target.'cfg( unix )'.dependencies]\nb = { path = '../b', version = '*' }",
                None,
            ),
        ] {
            let fixture = target_prerelease_workspace(member, root);
            let err = fixture.run_release(false).unwrap_err();
            assert!(
                matches!(err, SampoError::ConstraintViolation(ref msg) if msg.contains("constraint '*'") && msg.contains("2.0.0-alpha")),
                "{err}"
            );
        }
    }

    #[test]
    fn target_ranges_in_either_order_block_release_before_files_change() {
        let unix = ("unix", "^1.0");
        let windows = ("windows", "~1.0");
        for targets in [[unix, windows], [windows, unix], [unix, (" unix ", "~1.0")]] {
            let fixture = fixed_target_dependency_workspace("1.0.0", Bump::Minor);
            let a = fixture.crates["a"].join("Cargo.toml");
            let mut manifest = fs::read_to_string(&a).unwrap();
            for (target, range) in targets {
                manifest.push_str(&format!(
                    "\n[target.'cfg({target})'.dependencies]\nb = {{ path = '../b', version = '{range}' }}\n"
                ));
            }
            fs::write(&a, manifest).unwrap();
            let files = [
                a,
                fixture.crates["b"].join("Cargo.toml"),
                fixture.root.join(".sampo/changesets/updateb.md"),
            ];
            let before = files.each_ref().map(|path| fs::read(path).unwrap());

            let err = fixture.run_release(false).unwrap_err();
            assert!(
                matches!(err, SampoError::ConstraintViolation(ref msg) if msg.contains("~1.0") && msg.contains("1.1.0")),
                "{err}"
            );
            assert_eq!(files.each_ref().map(|path| fs::read(path).unwrap()), before);
        }
    }

    #[test]
    fn target_inherited_bare_pin_moves_but_caret_range_blocks_major_release() {
        for requirement in ["1.0.0", "^1.0.0"] {
            let fixture = fixed_target_dependency_workspace("1.0.0", Bump::Major);
            let root = fixture.root.join("Cargo.toml");
            let workspace_manifest = fs::read_to_string(&root).unwrap();
            let dependencies = format!(
                "\n[workspace.dependencies]\nb = {{ path = 'crates/b', version = '{requirement}' }}\n"
            );
            fs::write(&root, workspace_manifest + &dependencies).unwrap();
            let a = fixture.crates["a"].join("Cargo.toml");
            let manifest = fs::read_to_string(&a).unwrap();
            fs::write(
                a,
                manifest + "\n[target.'cfg(unix)'.dependencies]\nb.workspace = true\n",
            )
            .unwrap();

            let result = fixture.run_release(false);
            if requirement == "1.0.0" {
                result.unwrap();
                let manifest: toml::Value =
                    toml::from_str(&fs::read_to_string(root).unwrap()).unwrap();
                assert_eq!(
                    manifest["workspace"]["dependencies"]["b"]["version"].as_str(),
                    Some("2.0.0")
                );
            } else {
                let err = result.unwrap_err();
                assert!(
                    matches!(err, SampoError::ConstraintViolation(ref msg) if msg.contains(requirement) && msg.contains("2.0.0")),
                    "{err}"
                );
            }
        }
    }

    #[test]
    fn target_inline_dependency_updates_its_exact_pin() {
        let fixture = fixed_target_dependency_workspace("1.0.0", Bump::Minor);
        let a = fixture.crates["a"].join("Cargo.toml");
        let manifest = fs::read_to_string(&a).unwrap();
        let target = "target = { 'cfg(unix)' = { dependencies = { b = { path = '../b', version = '=1.0.0' } } } }";
        fs::write(&a, format!("{target}\n{manifest}")).unwrap();

        fixture.run_release(false).unwrap();
        let updated: toml::Value = toml::from_str(&fs::read_to_string(a).unwrap()).unwrap();
        assert_eq!(
            updated["target"]["cfg(unix)"]["dependencies"]["b"]["version"].as_str(),
            Some("=1.1.0")
        );
    }

    #[test]
    fn target_inherited_registry_dependency_does_not_order_or_bump_its_dependent() {
        let mut fixture = TestWorkspace::new();
        fixture
            .add_crate("app", "1.0.0")
            .add_crate("private", "1.0.0")
            .add_crate("local", "1.0.0")
            .set_publishable("private", false)
            .add_changeset(&["cargo/private"], Bump::Patch, "Update private");
        fs::write(
            fixture.root.join("Cargo.toml"),
            r#"
[workspace]
members = ["crates/*"]
[workspace.dependencies]
private = "1"
builder = { package = "local", path = "crates/local" }
"#,
        )
        .unwrap();
        let app = fixture.crates["app"].join("Cargo.toml");
        let manifest = fs::read_to_string(&app).unwrap();
        fs::write(
            app,
            manifest
                + r#"
[target.'cfg(unix)'.dependencies]
private.workspace = true
[target.'cfg(windows)'.build-dependencies]
builder.workspace = true
"#,
        )
        .unwrap();

        let workspace = discover_workspace(&fixture.root).unwrap();
        let app = workspace.find_by_identifier("cargo/app").unwrap();
        assert_eq!(app.internal_deps, BTreeSet::from(["cargo/local".into()]));
        let packages = workspace
            .members
            .iter()
            .map(|pkg| (pkg.identifier.clone(), pkg))
            .collect();
        assert_eq!(
            topo_order(
                &packages,
                &BTreeSet::from(["cargo/app".into(), "cargo/local".into()])
            )
            .unwrap(),
            ["cargo/local", "cargo/app"]
        );
        assert_eq!(
            released_versions(&fixture.run_release(true).unwrap()),
            [("cargo/private", "1.0.1")]
        );
    }

    #[test]
    fn inherited_dev_dependency_pin_bumps_its_dependent() {
        let mut fixture = TestWorkspace::new();
        fixture
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .add_changeset(&["cargo/b"], Bump::Patch, "Update b");
        fs::write(
            fixture.root.join("Cargo.toml"),
            r#"
[workspace]
members = ["crates/*"]
[workspace.dependencies]
b = { path = "crates/b", version = "=1.0.0" }
"#,
        )
        .unwrap();
        let a = fixture.crates["a"].join("Cargo.toml");
        let manifest = fs::read_to_string(&a).unwrap();
        fs::write(a, manifest + "\n[dev-dependencies]\nb.workspace = true\n").unwrap();

        assert_eq!(
            released_versions(&fixture.run_release(true).unwrap()),
            [("cargo/a", "1.0.1"), ("cargo/b", "1.0.1")]
        );
    }

    #[test]
    fn target_inherited_local_pin_ignores_a_registry_range_for_the_same_package() {
        let fixture = fixed_target_dependency_workspace("1.0.0", Bump::Patch);
        fs::write(
            fixture.root.join("Cargo.toml"),
            r#"
[workspace]
members = ["crates/*"]
[workspace.dependencies]
b = { path = "crates/b", version = "=1.0.0" }
"#,
        )
        .unwrap();
        let a = fixture.crates["a"].join("Cargo.toml");
        let manifest = fs::read_to_string(&a).unwrap();
        fs::write(
            a,
            manifest
                + r#"
[dependencies]
legacy = { package = "b", version = "~0.9" }
[target.'cfg(unix)'.dependencies]
b.workspace = true
"#,
        )
        .unwrap();

        assert_eq!(
            released_versions(&fixture.run_release(true).unwrap()),
            [("cargo/a", "1.0.1"), ("cargo/b", "1.0.1")]
        );
    }

    #[test]
    fn exact_pin_does_not_hide_a_range_in_another_section() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .add_dependency_with_constraint("a", "b", "=1.0.0")
            .set_config("[packages]\nfixed = [[\"cargo/a\", \"cargo/b\"]]\n")
            .add_changeset(&["cargo/b"], Bump::Minor, "bump b minor");
        let a_manifest = workspace.crates["a"].join("Cargo.toml");
        let a_content = fs::read_to_string(&a_manifest).unwrap();
        fs::write(
            &a_manifest,
            a_content + "\n[dev-dependencies]\nb = { path=\"../b\", version=\"~1.0.0\" }\n",
        )
        .unwrap();

        match workspace.run_release(true) {
            Err(crate::errors::SampoError::ConstraintViolation(message)) => {
                assert!(message.contains("~1.0.0"), "{message}");
                assert!(!message.contains("=1.0.0"), "{message}");
            }
            other => panic!("Expected SampoError::ConstraintViolation, got {other:?}"),
        }
    }

    #[test]
    fn dependents_in_range_are_bumped_by_default() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "0.1.0")
            .add_crate("b", "0.1.0")
            .add_dependency_with_constraint("a", "b", "^0.1")
            .add_changeset(&["b"], Bump::Patch, "fix: b patch fix");

        let output = workspace.run_release(true).unwrap();

        assert_eq!(
            released_versions(&output),
            [("cargo/a", "0.1.1"), ("cargo/b", "0.1.1")]
        );
    }

    #[test]
    fn out_of_range_bump_dependents_leaves_dependents_in_range_unreleased() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "0.1.0")
            .add_crate("b", "0.1.0")
            .add_dependency_with_constraint("a", "b", "^0.1")
            .set_config("[packages]\nbump_dependents = \"out-of-range\"\n")
            .add_changeset(&["b"], Bump::Patch, "fix: b patch fix");

        let output = workspace.run_release(false).unwrap();

        assert_eq!(released_versions(&output), [("cargo/b", "0.1.1")]);
        workspace.assert_crate_version("a", "0.1.0");
        workspace.assert_dependency_version("a", "b", "^0.1");
        assert!(!workspace.crates["a"].join("CHANGELOG.md").exists());
    }

    #[test]
    fn out_of_range_bump_dependents_bumps_dependents_the_new_version_leaves() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .add_dependency_with_constraint("a", "b", "~1.0.0")
            .set_config("[packages]\nbump_dependents = \"out-of-range\"\n")
            .add_changeset(&["b"], Bump::Minor, "feat: b minor");

        let output = workspace.run_release(true).unwrap();

        assert_eq!(
            released_versions(&output),
            [("cargo/a", "1.0.1"), ("cargo/b", "1.1.0")]
        );
    }

    #[test]
    fn out_of_range_bump_dependents_bumps_pinned_dependents() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "0.1.0")
            .add_crate("b", "0.1.0")
            .add_dependency("a", "b", "0.1.0")
            .set_config("[packages]\nbump_dependents = \"out-of-range\"\n")
            .add_changeset(&["b"], Bump::Patch, "fix: b patch fix");

        workspace.run_release(false).unwrap();

        workspace.assert_crate_version("a", "0.1.1");
        workspace.assert_dependency_version("a", "b", "0.1.1");
        workspace.assert_changelog_contains("a", "Updated dependencies: b@0.1.1");
    }

    #[test]
    fn out_of_range_bump_dependents_stops_the_cascade_at_dependents_in_range() {
        // c pins a, so a release of a would pull it in.
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "0.1.0")
            .add_crate("b", "0.1.0")
            .add_crate("c", "0.1.0")
            .add_dependency_with_constraint("a", "b", "^0.1")
            .add_dependency("c", "a", "0.1.0")
            .set_config("[packages]\nbump_dependents = \"out-of-range\"\n")
            .add_changeset(&["b"], Bump::Patch, "fix: b patch fix");

        let output = workspace.run_release(true).unwrap();

        assert_eq!(released_versions(&output), [("cargo/b", "0.1.1")]);
    }

    #[test]
    fn out_of_range_bump_dependents_rewrites_a_pin_beside_a_range() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .add_dependency_with_constraint("a", "b", "^1.0")
            .set_config("[packages]\nbump_dependents = \"out-of-range\"\n")
            .add_changeset(&["b"], Bump::Minor, "feat: b minor");
        let manifest = workspace.crates["a"].join("Cargo.toml");
        let content = fs::read_to_string(&manifest).unwrap();
        fs::write(
            &manifest,
            content + "\n[dev-dependencies]\nb = { path=\"../b\", version=\"=1.0.0\" }\n",
        )
        .unwrap();

        workspace.run_release(false).unwrap();

        workspace.assert_crate_version("a", "1.0.1");
        let content = fs::read_to_string(&manifest).unwrap();
        assert!(content.contains("version = \"=1.1.0\""), "{content}");
    }

    #[test]
    fn out_of_range_bump_dependents_follows_a_pin_inherited_from_the_workspace() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .set_config("[packages]\nbump_dependents = \"out-of-range\"\n")
            .add_changeset(&["b"], Bump::Minor, "feat: b minor");
        fs::write(
            workspace.root.join("Cargo.toml"),
            "[workspace]\nmembers=[\"crates/*\"]\n\n[workspace.dependencies]\nb = { path=\"crates/b\", version=\"1.0.0\" }\n",
        )
        .unwrap();
        let manifest = workspace.crates["a"].join("Cargo.toml");
        let content = fs::read_to_string(&manifest).unwrap();
        fs::write(
            &manifest,
            content + "\n[dependencies]\nb.workspace = true\n",
        )
        .unwrap();

        let output = workspace.run_release(true).unwrap();

        assert_eq!(
            released_versions(&output),
            [("cargo/a", "1.0.1"), ("cargo/b", "1.1.0")]
        );
    }

    #[test]
    fn out_of_range_bump_dependents_releases_dependents_leaving_a_prerelease() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .add_dependency_with_constraint("b", "a", "^1.0")
            .set_config("[packages]\nbump_dependents = \"out-of-range\"\n");
        let packages = [String::from("a"), String::from("b")];
        enter_prerelease(&workspace.root, &packages, "alpha").unwrap();
        workspace.add_changeset(&["a"], Bump::Minor, "feat: a minor");
        workspace.run_release(false).unwrap();
        workspace.assert_crate_version("b", "1.0.1-alpha");

        exit_prerelease(&workspace.root, &packages).unwrap();
        let output = workspace.run_release(false).unwrap();

        assert_eq!(
            released_versions(&output),
            [("cargo/a", "1.1.0"), ("cargo/b", "1.0.1")]
        );
        workspace.assert_changelog_contains("b", "## 1.0.1 ");
    }

    #[test]
    fn out_of_range_bump_dependents_keeps_linked_members_together() {
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .add_dependency_with_constraint("b", "a", "^1.0")
            .set_config(
                "[packages]\nbump_dependents = \"out-of-range\"\nlinked = [[\"a\", \"b\"]]\n",
            )
            .add_changeset(&["a"], Bump::Minor, "feat: a minor");

        let output = workspace.run_release(true).unwrap();

        assert_eq!(
            released_versions(&output),
            [("cargo/a", "1.1.0"), ("cargo/b", "1.1.0")]
        );
    }

    #[test]
    fn out_of_range_bump_dependents_explains_a_fixed_member_behind_a_skipped_dependent() {
        // b is in range of a, so c is only released because d is, through their fixed group.
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .add_crate("c", "1.0.0")
            .add_crate("d", "1.0.0")
            .add_dependency_with_constraint("b", "a", "^1.0")
            .add_dependency_with_constraint("c", "b", "^1.0")
            .set_config(
                "[packages]\nbump_dependents = \"out-of-range\"\nfixed = [[\"c\", \"d\"]]\n",
            )
            .add_changeset(&["a"], Bump::Minor, "feat: a minor")
            .add_changeset(&["d"], Bump::Patch, "fix: d patch");

        let output = workspace.run_release(false).unwrap();

        assert_eq!(
            released_versions(&output),
            [
                ("cargo/a", "1.1.0"),
                ("cargo/c", "1.0.1"),
                ("cargo/d", "1.0.1")
            ]
        );
        workspace.assert_changelog_contains("c", "Bumped due to fixed dependency group policy");
    }

    fn setup_sampo_root(
        dir: &std::path::Path,
        config: &str,
        changeset_packages: &[&str],
        bump: Bump,
        message: &str,
    ) {
        pin_main_branch();
        fs::create_dir_all(dir.join(".sampo")).unwrap();
        fs::write(dir.join(".sampo/config.toml"), config).unwrap();
        TestWorkspace::write_changeset_to_dir(
            &dir.join(".sampo/changesets"),
            changeset_packages,
            bump,
            message,
        );
    }

    fn assert_constraint_violation_blocks(result: crate::errors::Result<ReleaseOutput>) {
        match result {
            Ok(output) => panic!(
                "Expected release to fail due to constraint violation in fixed group, got Ok({:?})",
                output.released_packages
            ),
            Err(crate::errors::SampoError::ConstraintViolation(_)) => {}
            Err(other) => panic!("Expected SampoError::ConstraintViolation, got {:?}", other),
        }
    }

    #[test]
    fn npm_constraint_violation_in_fixed_group_blocks_release() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();

        // pnpm-lock.yaml is the cheapest way to satisfy detect_workspace_package_manager
        fs::write(root.join("pnpm-lock.yaml"), "lockfileVersion: 9\n").unwrap();
        fs::write(
            root.join("package.json"),
            r#"{
  "name": "root-workspace",
  "version": "1.0.0",
  "private": true,
  "workspaces": ["packages/*"]
}
"#,
        )
        .unwrap();

        fs::create_dir_all(root.join("packages/pkg-a")).unwrap();
        fs::write(
            root.join("packages/pkg-a/package.json"),
            r#"{
  "name": "pkg-a",
  "version": "1.0.0",
  "dependencies": { "pkg-b": "~1.0.0" }
}
"#,
        )
        .unwrap();

        fs::create_dir_all(root.join("packages/pkg-b")).unwrap();
        fs::write(
            root.join("packages/pkg-b/package.json"),
            r#"{
  "name": "pkg-b",
  "version": "1.0.0"
}
"#,
        )
        .unwrap();

        setup_sampo_root(
            root,
            "[git]\nrelease_branches = [\"main\"]\n[packages]\nfixed = [[\"npm/pkg-a\", \"npm/pkg-b\"]]\n",
            &["npm/pkg-b"],
            Bump::Minor,
            "bump pkg-b minor",
        );

        // pkg-b 1.0.0 -> 1.1.0 violates `~1.0.0` (1.0.x only) on pkg-a; the
        // fixed group must hard-error rather than rewrite the manifest.
        assert_constraint_violation_blocks(run_release(root, true));
    }

    #[test]
    fn fixed_group_releases_scoped_npm_carriers_and_rewrites_the_shim_pins() {
        pin_main_branch();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let carriers = ["@bruits/sampo-linux-x64", "@bruits/sampo-win32-x64"];
        let carrier_dir = |carrier: &str| {
            root.join("packages")
                .join(carrier.trim_start_matches("@bruits/"))
        };
        let read_json = |path: &std::path::Path| -> serde_json::Value {
            serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
        };

        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("crates/sampo/src")).unwrap();
        fs::write(
            root.join("crates/sampo/Cargo.toml"),
            "[package]\nname = \"sampo\"\nversion = \"0.21.0\"\n",
        )
        .unwrap();
        fs::write(root.join("crates/sampo/src/lib.rs"), "").unwrap();

        fs::write(
            root.join("package.json"),
            r#"{"name":"root","private":true,"workspaces":["packages/*"]}"#,
        )
        .unwrap();
        fs::create_dir_all(root.join("packages/sampo")).unwrap();
        fs::write(
            root.join("packages/sampo/package.json"),
            r#"{
  "name": "sampo",
  "version": "0.21.0",
  "optionalDependencies": {
    "@bruits/sampo-linux-x64": "0.21.0",
    "@bruits/sampo-win32-x64": "0.21.0"
  }
}
"#,
        )
        .unwrap();
        for carrier in carriers {
            fs::create_dir_all(carrier_dir(carrier)).unwrap();
            fs::write(
                carrier_dir(carrier).join("package.json"),
                format!(r#"{{"name":"{carrier}","version":"0.21.0"}}"#),
            )
            .unwrap();
        }

        fs::create_dir_all(root.join(".sampo")).unwrap();
        fs::write(
            root.join(".sampo/config.toml"),
            "[git]\nrelease_branches = [\"main\"]\n[packages]\nfixed = [[\"cargo/sampo\", \
             \"npm/sampo\", \"npm/@bruits/sampo-linux-x64\", \"npm/@bruits/sampo-win32-x64\"]]\n",
        )
        .unwrap();
        TestWorkspace::write_changeset_to_dir(
            &root.join(".sampo/changesets"),
            &["cargo/sampo"],
            Bump::Minor,
            "feat: a CLI change",
        );

        run_release(root, false).unwrap();

        let shim = read_json(&root.join("packages/sampo/package.json"));
        assert_eq!(shim["version"], "0.22.0");
        for carrier in carriers {
            assert_eq!(shim["optionalDependencies"][carrier], "0.22.0", "{carrier}");
            assert_eq!(
                read_json(&carrier_dir(carrier).join("package.json"))["version"],
                "0.22.0"
            );
        }
        let changelog = fs::read_to_string(root.join("packages/sampo/CHANGELOG.md")).unwrap();
        assert!(
            changelog.contains(
                "Updated dependencies: @bruits/sampo-linux-x64 (npm)@0.22.0, \
                 @bruits/sampo-win32-x64 (npm)@0.22.0"
            ),
            "{changelog}"
        );
    }

    /// An npm workspace of `@acme/<name>` packages, all at 1.0.0, with the given Sampo config.
    fn write_scoped_npm_workspace(root: &std::path::Path, names: &[&str], config: &str) {
        pin_main_branch();
        fs::write(
            root.join("package.json"),
            r#"{"name":"root","private":true,"workspaces":["packages/*"]}"#,
        )
        .unwrap();
        for name in names {
            let dir = root.join("packages").join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("package.json"),
                format!(r#"{{"name":"@acme/{name}","version":"1.0.0"}}"#),
            )
            .unwrap();
        }
        fs::create_dir_all(root.join(".sampo")).unwrap();
        fs::write(root.join(".sampo/config.toml"), config).unwrap();
    }

    fn released_versions(output: &ReleaseOutput) -> Vec<(&str, &str)> {
        let mut released: Vec<_> = output
            .released_packages
            .iter()
            .map(|package| (package.identifier.as_str(), package.new_version.as_str()))
            .collect();
        released.sort();
        released
    }

    #[test]
    fn release_reads_scoped_npm_names_in_changesets_without_the_ecosystem_prefix() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write_scoped_npm_workspace(root, &["a", "b"], "");
        TestWorkspace::write_changeset_to_dir(
            &root.join(".sampo/changesets"),
            // Quoted, as Changesets writes a scoped name
            &["\"@acme/a\""],
            Bump::Patch,
            "fix: a bug",
        );

        let output = run_release(root, false).unwrap();

        assert_eq!(released_versions(&output), [("npm/@acme/a", "1.0.1")]);
    }

    #[test]
    fn fixed_group_reads_scoped_npm_names_without_the_ecosystem_prefix() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write_scoped_npm_workspace(
            root,
            &["a", "b"],
            "[packages]\nfixed = [[\"@acme/a\", \"@acme/b\"]]\n",
        );
        TestWorkspace::write_changeset_to_dir(
            &root.join(".sampo/changesets"),
            &["\"@acme/a\""],
            Bump::Minor,
            "feat: a feature",
        );

        let output = run_release(root, false).unwrap();

        assert_eq!(
            released_versions(&output),
            [("npm/@acme/a", "1.1.0"), ("npm/@acme/b", "1.1.0")]
        );
    }

    #[test]
    fn same_name_packages_take_the_version_of_their_own_ecosystem() {
        let mut ws = TestWorkspace::new();
        ws.add_crate("core", "1.0.0")
            .add_crate("app", "0.1.0")
            .add_dependency("app", "core", "=1.0.0")
            .add_changeset(&["cargo/core", "npm/core"], Bump::Minor, "feat: both");
        fs::write(
            ws.root.join("Cargo.toml"),
            "[workspace]\nmembers=[\"crates/*\"]\n[workspace.dependencies]\n\
             core={path=\"crates/core\",version=\"=1.0.0\"}\n",
        )
        .unwrap();
        fs::write(
            ws.root.join("package.json"),
            r#"{"name":"root","private":true,"workspaces":["packages/*"]}"#,
        )
        .unwrap();
        for (name, manifest) in [
            ("core", r#"{"name":"core","version":"2.0.0"}"#),
            (
                "web",
                r#"{"name":"web","version":"0.1.0","dependencies":{"core":"2.0.0"}}"#,
            ),
        ] {
            let dir = ws.root.join("packages").join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("package.json"), manifest).unwrap();
        }

        ws.run_release(false).unwrap();

        ws.assert_crate_version("core", "1.1.0");
        ws.assert_dependency_version("app", "core", "=1.1.0");
        let root: toml::Value =
            toml::from_str(&fs::read_to_string(ws.root.join("Cargo.toml")).unwrap()).unwrap();
        assert_eq!(
            root["workspace"]["dependencies"]["core"]["version"].as_str(),
            Some("=1.1.0")
        );
        let read_npm = |name: &str| -> serde_json::Value {
            let path = ws.root.join("packages").join(name).join("package.json");
            serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
        };
        assert_eq!(read_npm("core")["version"], "2.1.0");
        assert_eq!(read_npm("web")["dependencies"]["core"], "2.1.0");
    }

    #[test]
    fn pypi_constraint_violation_in_fixed_group_blocks_release() {
        for requirement in ["pkg-b>=1.0,<2.0", "pkg-b>=1.0,<2"] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();

            fs::write(
                root.join("pyproject.toml"),
                r#"
[project]
name = "workspace-root"
version = "1.0.0"
dependencies = []

[tool.uv.workspace]
members = ["packages/*"]
"#,
            )
            .unwrap();

            fs::create_dir_all(root.join("packages/pkg-a")).unwrap();
            fs::write(
                root.join("packages/pkg-a/pyproject.toml"),
                format!(
                    r#"
[project]
name = "pkg-a"
version = "1.0.0"
dependencies = ["{requirement}"]
"#
                ),
            )
            .unwrap();

            fs::create_dir_all(root.join("packages/pkg-b")).unwrap();
            fs::write(
                root.join("packages/pkg-b/pyproject.toml"),
                r#"
[project]
name = "pkg-b"
version = "1.5.0"
dependencies = []
"#,
            )
            .unwrap();

            setup_sampo_root(
                root,
                "[git]\nrelease_branches = [\"main\"]\n[packages]\nfixed = [[\"pypi/pkg-a\", \"pypi/pkg-b\"]]\n",
                &["pypi/pkg-b"],
                Bump::Major,
                "bump pkg-b major",
            );

            // pkg-b 1.5.0 -> 2.0.0 violates the upper bound on pkg-a.
            assert_constraint_violation_blocks(run_release(root, true));
        }
    }

    #[test]
    fn out_of_range_bump_dependents_checks_npm_ranges() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();

        fs::write(root.join("pnpm-lock.yaml"), "lockfileVersion: 9\n").unwrap();
        fs::write(
            root.join("package.json"),
            r#"{
  "name": "root-workspace",
  "version": "1.0.0",
  "private": true,
  "workspaces": ["packages/*"]
}
"#,
        )
        .unwrap();

        // `workspace:*` is published as the exact current version.
        for (name, dependencies) in [
            ("pkg-core", ""),
            (
                "pkg-ranged",
                r#", "dependencies": { "pkg-core": "^1.0.0" }"#,
            ),
            (
                "pkg-pinned",
                r#", "dependencies": { "pkg-core": "^1.0.0" }, "devDependencies": { "pkg-core": "1.0.0" }"#,
            ),
            (
                "pkg-protocol",
                r#", "dependencies": { "pkg-core": "workspace:*" }"#,
            ),
        ] {
            fs::create_dir_all(root.join("packages").join(name)).unwrap();
            fs::write(
                root.join("packages").join(name).join("package.json"),
                format!(r#"{{ "name": "{name}", "version": "1.0.0"{dependencies} }}"#),
            )
            .unwrap();
        }

        setup_sampo_root(
            root,
            "[git]\nrelease_branches = [\"main\"]\n[packages]\nbump_dependents = \"out-of-range\"\n",
            &["npm/pkg-core"],
            Bump::Minor,
            "feat: pkg-core minor",
        );

        let output = run_release(root, true).unwrap();

        assert_eq!(
            released_versions(&output),
            [
                ("npm/pkg-core", "1.1.0"),
                ("npm/pkg-pinned", "1.0.1"),
                ("npm/pkg-protocol", "1.0.1")
            ]
        );
    }

    #[test]
    fn out_of_range_bump_dependents_leaves_hex_ranges_alone() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();

        fs::write(
            root.join("mix.exs"),
            r#"
defmodule Workspace.MixProject do
  use Mix.Project

  def project do
    [apps_path: "apps", version: "0.0.0"]
  end
end
"#,
        )
        .unwrap();
        // `~> 1.0` covers 1.1.0, although Hex would rewrite it to `~> 1.1.0` on a release.
        for (module, app, deps) in [
            ("PkgA", "pkg_a", r#"[{:pkg_b, "~> 1.0"}]"#),
            ("PkgB", "pkg_b", "[]"),
        ] {
            fs::create_dir_all(root.join("apps").join(app)).unwrap();
            fs::write(
                root.join("apps").join(app).join("mix.exs"),
                format!(
                    "defmodule {module}.MixProject do\n  use Mix.Project\n\n  def project do\n    [app: :{app}, version: \"1.0.0\", deps: deps()]\n  end\n\n  defp deps do\n    {deps}\n  end\nend\n"
                ),
            )
            .unwrap();
        }

        setup_sampo_root(
            root,
            "[git]\nrelease_branches = [\"main\"]\n[packages]\nbump_dependents = \"out-of-range\"\n",
            &["hex/pkg_b"],
            Bump::Minor,
            "feat: pkg_b minor",
        );

        let output = run_release(root, true).unwrap();

        assert_eq!(released_versions(&output), [("hex/pkg_b", "1.1.0")]);
    }

    #[test]
    fn out_of_range_bump_dependents_checks_pypi_specifiers() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();

        fs::write(
            root.join("pyproject.toml"),
            r#"
[project]
name = "workspace-root"
version = "1.0.0"
dependencies = []

[tool.uv.workspace]
members = ["packages/*"]
"#,
        )
        .unwrap();

        for (name, dependencies) in [
            ("pkg-core", ""),
            ("pkg-ranged", r#""pkg-core>=2.0,<4.0""#),
            ("pkg-capped", r#""pkg-core>=2.0,<3.0""#),
        ] {
            fs::create_dir_all(root.join("packages").join(name)).unwrap();
            fs::write(
                root.join("packages").join(name).join("pyproject.toml"),
                format!(
                    "[project]\nname = \"{name}\"\nversion = \"2.4.0\"\ndependencies = [{dependencies}]\n"
                ),
            )
            .unwrap();
        }

        setup_sampo_root(
            root,
            "[git]\nrelease_branches = [\"main\"]\n[packages]\nbump_dependents = \"out-of-range\"\n",
            &["pypi/pkg-core"],
            Bump::Major,
            "feat!: pkg-core major",
        );

        let output = run_release(root, true).unwrap();

        assert_eq!(
            released_versions(&output),
            [("pypi/pkg-capped", "2.4.1"), ("pypi/pkg-core", "3.0.0")]
        );
    }

    #[test]
    fn hex_constraint_violation_in_fixed_group_blocks_release() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();

        // Hex umbrella project: root mix.exs with apps_path, two apps under apps/.
        fs::write(
            root.join("mix.exs"),
            r#"
defmodule Workspace.MixProject do
  use Mix.Project

  def project do
    [apps_path: "apps", version: "0.0.0"]
  end
end
"#,
        )
        .unwrap();

        fs::create_dir_all(root.join("apps/pkg_a")).unwrap();
        fs::write(
            root.join("apps/pkg_a/mix.exs"),
            r#"
defmodule PkgA.MixProject do
  use Mix.Project

  def project do
    [app: :pkg_a, version: "1.0.0", deps: deps()]
  end

  defp deps do
    [{:pkg_b, "~> 1.0.0"}]
  end
end
"#,
        )
        .unwrap();

        fs::create_dir_all(root.join("apps/pkg_b")).unwrap();
        fs::write(
            root.join("apps/pkg_b/mix.exs"),
            r#"
defmodule PkgB.MixProject do
  use Mix.Project

  def project do
    [app: :pkg_b, version: "1.0.0"]
  end
end
"#,
        )
        .unwrap();

        setup_sampo_root(
            root,
            "[git]\nrelease_branches = [\"main\"]\n[packages]\nfixed = [[\"hex/pkg_a\", \"hex/pkg_b\"]]\n",
            &["hex/pkg_b"],
            Bump::Minor,
            "bump pkg_b minor",
        );

        // pkg_b 1.0.0 -> 1.1.0 violates the pessimistic `~> 1.0.0` on pkg_a
        // (which means >=1.0.0 <1.1.0 in Hex semantics).
        assert_constraint_violation_blocks(run_release(root, true));
    }

    #[test]
    fn ignored_package_bypasses_constraint_validation() {
        // Regression (PR #181): `ignore` filters in `compute_initial_bumps`
        // before `validate_dependency_constraints`, so an ignored package
        // can't trigger a fixed-group violation. `c` carries an unrelated
        // changeset so the release isn't vacuously the "nothing to release"
        // path.
        let mut workspace = TestWorkspace::new();
        workspace
            .add_crate("a", "1.0.0")
            .add_crate("b", "1.0.0")
            .add_crate("c", "1.0.0")
            .add_dependency_with_constraint("a", "b", "~1.0.0")
            .set_config(
                "[packages]\nfixed = [[\"cargo/a\", \"cargo/b\"]]\nignore = [\"cargo/b\"]\n",
            )
            .add_changeset(&["cargo/b"], Bump::Minor, "bump b minor")
            .add_changeset(&["cargo/c"], Bump::Patch, "fix c patch");

        let output = workspace
            .run_release(true)
            .expect("ignored packages must not trigger constraint validation");

        let released: Vec<&str> = output
            .released_packages
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert!(
            released.contains(&"c"),
            "expected `c` to be released, got {:?}",
            released
        );
        assert!(
            !released.contains(&"b"),
            "ignored package `b` must not appear in released packages, got {:?}",
            released
        );
    }

    #[test]
    fn merge_overlapping_groups_unions_shared_members() {
        let merged = crate::release::merge_overlapping_groups(vec![
            vec!["a".into(), "b".into()],
            vec!["b".into(), "c".into()],
            vec!["c".into(), "d".into()],
            vec!["x".into(), "y".into()],
        ]);
        assert_eq!(merged.len(), 2);
        let big = merged
            .iter()
            .find(|g| g.contains(&"a".to_string()))
            .unwrap();
        assert_eq!(big.len(), 4);
        for m in ["a", "b", "c", "d"] {
            assert!(big.contains(&m.to_string()));
        }
        assert!(
            merged
                .iter()
                .any(|g| g.contains(&"x".to_string()) && g.len() == 2)
        );
    }

    fn maven_child(parent_artifact: &str, artifact: &str, parent_version: &str) -> String {
        format!(
            "<project>\n  <parent>\n    <groupId>com.example</groupId>\n    <artifactId>{parent_artifact}</artifactId>\n    <version>{parent_version}</version>\n  </parent>\n  <artifactId>{artifact}</artifactId>\n</project>\n"
        )
    }

    fn read_pom(path: &std::path::Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn maven_inherited_child_follows_parent_version() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        fs::write(
            root.join("pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>parent</artifactId>\n  <version>1.0.0</version>\n  <packaging>pom</packaging>\n  <modules>\n    <module>core</module>\n  </modules>\n</project>\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("core")).unwrap();
        fs::write(
            root.join("core/pom.xml"),
            maven_child("parent", "core", "1.0.0"),
        )
        .unwrap();

        fs::write(
            root.join(".sampo/changesets/p.md"),
            "---\nmaven/com.example/parent: minor\n---\n\nfeat: parent change\n",
        )
        .unwrap();

        run_release(root, false).unwrap();

        // Both land on 1.1.0, never a divergent cascade patch.
        assert!(read_pom(&root.join("pom.xml")).contains("<version>1.1.0</version>"));
        let child = read_pom(&root.join("core/pom.xml"));
        assert!(
            child.contains("<version>1.1.0</version>"),
            "child parent-version not bumped: {child}"
        );
        assert!(!child.contains("1.0.1"), "child diverged: {child}");
    }

    #[test]
    fn maven_inheritance_chain_converges() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        // grandparent -> parent -> leaf: a changeset on the leaf must pull the whole
        // chain to one version.
        fs::write(
            root.join("pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>grandparent</artifactId>\n  <version>2.0.0</version>\n  <packaging>pom</packaging>\n  <modules>\n    <module>parent</module>\n  </modules>\n</project>\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("parent")).unwrap();
        fs::write(
            root.join("parent/pom.xml"),
            "<project>\n  <parent>\n    <groupId>com.example</groupId>\n    <artifactId>grandparent</artifactId>\n    <version>2.0.0</version>\n  </parent>\n  <artifactId>parent</artifactId>\n  <packaging>pom</packaging>\n  <modules>\n    <module>leaf</module>\n  </modules>\n</project>\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("parent/leaf")).unwrap();
        fs::write(
            root.join("parent/leaf/pom.xml"),
            maven_child("parent", "leaf", "2.0.0"),
        )
        .unwrap();

        fs::write(
            root.join(".sampo/changesets/l.md"),
            "---\nmaven/com.example/leaf: minor\n---\n\nfeat: leaf change\n",
        )
        .unwrap();

        run_release(root, false).unwrap();

        assert!(read_pom(&root.join("pom.xml")).contains("<version>2.1.0</version>"));
        assert!(read_pom(&root.join("parent/pom.xml")).contains("<version>2.1.0</version>"));
        assert!(read_pom(&root.join("parent/leaf/pom.xml")).contains("<version>2.1.0</version>"));
    }

    #[test]
    fn maven_inherited_child_of_external_parent_fails_before_writing() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        // Module inherits its version from a parent outside the workspace, yet carries
        // its own changeset.
        let child = "<project>\n  <parent>\n    <groupId>org.springframework.boot</groupId>\n    <artifactId>spring-boot-starter-parent</artifactId>\n    <version>3.2.0</version>\n  </parent>\n  <groupId>com.example</groupId>\n  <artifactId>app</artifactId>\n</project>\n";
        fs::write(root.join("pom.xml"), child).unwrap();
        fs::write(
            root.join(".sampo/changesets/a.md"),
            "---\nmaven/com.example/app: minor\n---\n\nfeat: app change\n",
        )
        .unwrap();

        let err = run_release(root, false).expect_err("inheriting from external parent must fail");
        match err {
            crate::errors::SampoError::Release(message) => {
                assert!(
                    message.contains("outside this workspace"),
                    "unexpected error: {message}"
                );
            }
            other => panic!("expected Release error, got {other:?}"),
        }

        // Atomic: the manifest was left byte-for-byte untouched.
        assert_eq!(read_pom(&root.join("pom.xml")), child);
    }

    #[test]
    fn maven_stale_parent_version_fails_atomically() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        // The child's <parent> block points at an out-of-date parent version (1.0.0 vs
        // the parent's actual 2.0.0), so same-level bumps yield divergent targets.
        let parent = "<project>\n  <groupId>com.example</groupId>\n  <artifactId>parent</artifactId>\n  <version>2.0.0</version>\n  <packaging>pom</packaging>\n  <modules>\n    <module>core</module>\n  </modules>\n</project>\n";
        fs::write(root.join("pom.xml"), parent).unwrap();
        fs::create_dir_all(root.join("core")).unwrap();
        let child = maven_child("parent", "core", "1.0.0");
        fs::write(root.join("core/pom.xml"), &child).unwrap();

        fs::write(
            root.join(".sampo/changesets/p.md"),
            "---\nmaven/com.example/parent: minor\n---\n\nfeat: parent change\n",
        )
        .unwrap();

        let err = run_release(root, false).expect_err("divergent inherited versions must fail");
        match err {
            crate::errors::SampoError::Release(message) => {
                assert!(
                    message.contains("from 'com.example/parent'"),
                    "expected preflight rejection, got: {message}"
                );
                // The child's <parent><version> really is stale here, so the message must
                // say so rather than blame diverging bumps.
                assert!(
                    message.contains("out of date"),
                    "expected the staleness diagnosis, got: {message}"
                );
            }
            other => panic!("expected Release error, got {other:?}"),
        }

        // Neither manifest was touched before the plan was rejected.
        assert_eq!(read_pom(&root.join("pom.xml")), parent);
        assert_eq!(read_pom(&root.join("core/pom.xml")), child);
    }

    #[test]
    fn linked_group_raise_carries_the_structural_partner_along() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        let parent = "<project>\n  <groupId>com.example</groupId>\n  <artifactId>parent</artifactId>\n  <version>1.0.0</version>\n  <packaging>pom</packaging>\n  <modules>\n    <module>core</module>\n    <module>other</module>\n  </modules>\n</project>\n";
        fs::write(root.join("pom.xml"), parent).unwrap();
        fs::create_dir_all(root.join("core")).unwrap();
        let child = maven_child("parent", "core", "1.0.0");
        fs::write(root.join("core/pom.xml"), &child).unwrap();
        fs::create_dir_all(root.join("other")).unwrap();
        fs::write(
            root.join("other/pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>other</artifactId>\n  <version>1.0.0</version>\n</project>\n",
        )
        .unwrap();

        // A linked group is resolved without the structural groups folded in, so raising
        // `core` to `other`'s major happens after the cascade settled the parent at patch.
        // The parent has to follow, or it releases below the module inheriting from it.
        fs::write(
            root.join(".sampo/config.toml"),
            "[packages]\nlinked = [[\"maven/com.example/core\", \"maven/com.example/other\"]]\n",
        )
        .unwrap();
        fs::write(
            root.join(".sampo/changesets/a.md"),
            "---\nmaven/com.example/core: patch\n---\n\nfix: core change\n",
        )
        .unwrap();
        fs::write(
            root.join(".sampo/changesets/b.md"),
            "---\nmaven/com.example/other: major\n---\n\nfeat: other change\n",
        )
        .unwrap();

        run_release(root, false).expect("a linked raise must not strand the parent");

        for path in ["pom.xml", "core/pom.xml", "other/pom.xml"] {
            assert!(
                read_pom(&root.join(path)).contains("<version>2.0.0</version>"),
                "{path} should have followed the linked group's major bump"
            );
        }
    }

    #[test]
    fn a_dependency_major_leaves_structural_partners_at_patch() {
        // The inheriting module takes its version from the parent and depends on a
        // sibling.
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        fs::write(
            root.join("pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>parent</artifactId>\n  <version>1.0.0</version>\n  <packaging>pom</packaging>\n  <modules>\n    <module>dependency</module>\n    <module>inheritor</module>\n  </modules>\n</project>\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("dependency")).unwrap();
        fs::write(
            root.join("dependency/pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>dependency</artifactId>\n  <version>1.0.0</version>\n</project>\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("inheritor")).unwrap();
        fs::write(
            root.join("inheritor/pom.xml"),
            "<project>\n  <parent>\n    <groupId>com.example</groupId>\n    <artifactId>parent</artifactId>\n    <version>1.0.0</version>\n  </parent>\n  <artifactId>inheritor</artifactId>\n  <dependencies>\n    <dependency>\n      <groupId>com.example</groupId>\n      <artifactId>dependency</artifactId>\n      <version>1.0.0</version>\n    </dependency>\n  </dependencies>\n</project>\n",
        )
        .unwrap();
        fs::write(
            root.join(".sampo/changesets/a.md"),
            "---\nmaven/com.example/dependency: major\n---\n\nfeat: a change\n",
        )
        .unwrap();

        run_release(root, false).expect("release should succeed");

        assert!(read_pom(&root.join("dependency/pom.xml")).contains("<version>2.0.0</version>"));
        let parent = read_pom(&root.join("pom.xml"));
        assert!(parent.contains("<version>1.0.1</version>"), "{parent}");
        let inheritor = read_pom(&root.join("inheritor/pom.xml"));
        assert!(
            inheritor.contains("<version>1.0.1</version>")
                && inheritor.contains("<version>2.0.0</version>"),
            "the inheritor follows its parent's patch and pins the new dependency: {inheritor}"
        );
    }

    #[test]
    fn maven_snapshot_target_is_refused_on_the_release_path() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        // A release version to Maven, so discovery keeps it, but bumping strips the
        // counter and lands back on a snapshot.
        let manifest = "<project>\n  <groupId>com.example</groupId>\n  <artifactId>lib</artifactId>\n  <version>1.2.3-SNAPSHOT.1</version>\n</project>\n";
        fs::write(root.join("pom.xml"), manifest).unwrap();

        let changeset = root.join(".sampo/changesets/c.md");
        fs::write(
            &changeset,
            "---\nmaven/com.example/lib: major\n---\n\nfeat: a breaking change\n",
        )
        .unwrap();

        let err = run_release(root, false).expect_err("a snapshot target must be refused");
        match err {
            crate::errors::SampoError::Release(message) => {
                assert!(
                    message.contains("2.0.0-SNAPSHOT") && message.contains("snapshot cycle"),
                    "expected a snapshot rejection, got: {message}"
                );
            }
            other => panic!("expected Release error, got {other:?}"),
        }

        assert_eq!(read_pom(&root.join("pom.xml")), manifest);
        assert!(changeset.exists(), "the changeset must survive");
    }

    #[test]
    fn unparseable_version_fails_without_consuming_the_changeset() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        // A mainstream Java version shape (Spring, Netty, JBoss) that Sampo cannot bump.
        let manifest = "<project>\n  <groupId>com.example</groupId>\n  <artifactId>lib</artifactId>\n  <version>1.0.0.RELEASE</version>\n</project>\n";
        fs::write(root.join("pom.xml"), manifest).unwrap();

        let changeset = root.join(".sampo/changesets/c.md");
        fs::write(
            &changeset,
            "---\nmaven/com.example/lib: minor\n---\n\nfeat: a change\n",
        )
        .unwrap();

        let err = run_release(root, false).expect_err("an unbumpable version must fail the run");
        match err {
            crate::errors::SampoError::Release(message) => {
                assert!(
                    message.contains("com.example/lib"),
                    "expected the package to be named, got: {message}"
                );
                // The package was named in the changeset, so it must not be blamed on
                // the cascade — that clause is reserved for packages the user never named.
                assert!(
                    !message.contains("joined this release"),
                    "a directly-named package must not be reported as pulled in: {message}"
                );
            }
            other => panic!("expected Release error, got {other:?}"),
        }

        assert!(
            changeset.exists(),
            "the changeset must survive a failed release"
        );
        assert_eq!(read_pom(&root.join("pom.xml")), manifest);
        assert!(
            !root.join("CHANGELOG.md").exists(),
            "no changelog entry may be written for a version that never moved"
        );
    }

    #[test]
    fn unbumpable_prerelease_fails_and_names_its_version() {
        // `npm version prerelease` produces this shape: the base bump outruns the implied
        // one, leaving no non-numeric identifier to hang the counter on.
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("demo", "1.2.4-0");
        workspace.add_changeset(&["demo"], Bump::Minor, "feat: a change");

        let err = workspace
            .run_release(false)
            .expect_err("an unbumpable pre-release must fail the run");
        match err {
            crate::errors::SampoError::Release(message) => {
                assert!(
                    message.contains("cargo/demo") && message.contains("1.2.4-0"),
                    "the message must name the package and its version, got: {message}"
                );
            }
            other => panic!("expected Release error, got {other:?}"),
        }

        workspace.assert_crate_version("demo", "1.2.4-0");
        let pending = fs::read_dir(workspace.root.join(".sampo/changesets"))
            .unwrap()
            .count();
        assert_eq!(pending, 1, "the changeset must survive a failed release");
    }

    #[test]
    fn cascade_pulled_package_explains_why_it_blocks_the_release() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        // Only `app` has a changeset; `lib` is dragged in as a dependent, on a valid
        // PEP 440 version Sampo cannot bump.
        fs::write(
            root.join("pyproject.toml"),
            "[project]\nname = \"root\"\nversion = \"0.1.0\"\n\n[tool.uv.workspace]\nmembers = [\"app\", \"lib\"]\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("app")).unwrap();
        fs::write(
            root.join("app/pyproject.toml"),
            "[project]\nname = \"app\"\nversion = \"1.0.0\"\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("lib")).unwrap();
        fs::write(
            root.join("lib/pyproject.toml"),
            "[project]\nname = \"lib\"\nversion = \"1.0.0.post1\"\ndependencies = [\"app>=1.0\"]\n",
        )
        .unwrap();

        fs::write(
            root.join(".sampo/changesets/c.md"),
            "---\npypi/app: minor\n---\n\nfeat: a change\n",
        )
        .unwrap();

        let err = run_release(root, false).expect_err("an unbumpable dependent must fail the run");
        match err {
            crate::errors::SampoError::Release(message) => {
                assert!(
                    message.contains("pypi/lib") && message.contains("joined this release"),
                    "the message must explain why an untouched package blocks the run, got: {message}"
                );
            }
            other => panic!("expected Release error, got {other:?}"),
        }
    }

    #[test]
    fn unparseable_version_fails_for_any_ecosystem() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        // The guard lives in shared planning code, not in an adapter.
        let manifest = "[project]\nname = \"demo\"\nversion = \"1.0.0.post1\"\n";
        fs::write(root.join("pyproject.toml"), manifest).unwrap();

        let changeset = root.join(".sampo/changesets/c.md");
        fs::write(&changeset, "---\npypi/demo: minor\n---\n\nfeat: a change\n").unwrap();

        let err = run_release(root, false).expect_err("an unbumpable version must fail the run");
        match err {
            crate::errors::SampoError::Release(message) => {
                assert!(
                    message.contains("pypi/demo") && message.contains("1.0.0.post1"),
                    "expected the package and its version to be named, got: {message}"
                );
                assert!(
                    !message.contains("joined this release"),
                    "a directly-named package must not be reported as pulled in, got: {message}"
                );
                assert!(
                    message.contains("fix its version, or exclude it with packages.ignore"),
                    "the remedy must not depend on how the package entered the plan, got: {message}"
                );
            }
            other => panic!("expected Release error, got {other:?}"),
        }

        assert!(
            changeset.exists(),
            "the changeset must survive a failed release"
        );
        assert_eq!(
            fs::read_to_string(root.join("pyproject.toml")).unwrap(),
            manifest
        );
    }

    #[test]
    fn versionless_package_fails_the_release_before_any_write() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        fs::write(
            root.join("pyproject.toml"),
            "[tool.uv.workspace]\nmembers = [\"good\", \"noversion\"]\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("good")).unwrap();
        let good_manifest = "[project]\nname = \"good\"\nversion = \"1.0.0\"\n";
        fs::write(root.join("good/pyproject.toml"), good_manifest).unwrap();
        fs::create_dir_all(root.join("noversion")).unwrap();
        fs::write(
            root.join("noversion/pyproject.toml"),
            "[project]\nname = \"noversion\"\n",
        )
        .unwrap();

        let changeset = root.join(".sampo/changesets/c.md");
        fs::write(
            &changeset,
            "---\npypi/good: minor\npypi/noversion: minor\n---\n\nfeat: a change\n",
        )
        .unwrap();

        let err = run_release(root, false).expect_err("a versionless package must fail the run");
        match err {
            crate::errors::SampoError::Release(message) => {
                assert!(
                    message.contains("noversion") && message.contains("`[project].version`"),
                    "the message must name the package and the missing field, got: {message}"
                );
            }
            other => panic!("expected Release error, got {other:?}"),
        }

        assert_eq!(
            fs::read_to_string(root.join("good/pyproject.toml")).unwrap(),
            good_manifest,
            "no manifest may be written when the plan is invalid"
        );
        assert!(
            !root.join("good/CHANGELOG.md").exists(),
            "no changelog may be written when the plan is invalid"
        );
        assert!(
            changeset.exists(),
            "the changeset must survive a failed release"
        );
    }

    const PRIVATE_VERSIONLESS_APP: &str =
        r#"{"name":"web","private":true,"dependencies":{"lib":"^1.0.0"}}"#;

    fn write_npm_lib_and_private_app(root: &std::path::Path, changeset: &str) {
        fs::write(
            root.join("package.json"),
            r#"{"name":"root","private":true,"workspaces":["packages/*","apps/*"]}"#,
        )
        .unwrap();
        fs::create_dir_all(root.join("packages/lib")).unwrap();
        fs::write(
            root.join("packages/lib/package.json"),
            r#"{"name":"lib","version":"1.0.0"}"#,
        )
        .unwrap();
        fs::create_dir_all(root.join("apps/web")).unwrap();
        fs::write(root.join("apps/web/package.json"), PRIVATE_VERSIONLESS_APP).unwrap();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();
        fs::write(root.join(".sampo/changesets/c.md"), changeset).unwrap();
    }

    #[test]
    fn private_versionless_npm_dependent_is_left_out_of_the_release() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        write_npm_lib_and_private_app(root, "---\nnpm/lib: patch\n---\n\nfix: a change\n");

        let output = run_release(root, false).unwrap();

        let released: Vec<&str> = output
            .released_packages
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(released, ["lib"]);
        assert_eq!(
            fs::read_to_string(root.join("packages/lib/package.json")).unwrap(),
            r#"{"name":"lib","version":"1.0.1"}"#
        );
        assert_eq!(
            fs::read_to_string(root.join("apps/web/package.json")).unwrap(),
            PRIVATE_VERSIONLESS_APP
        );
        assert!(!root.join("apps/web/CHANGELOG.md").exists());
    }

    #[test]
    fn changeset_naming_a_private_versionless_npm_package_fails_before_any_write() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        write_npm_lib_and_private_app(
            root,
            "---\nnpm/lib: minor\nnpm/web: minor\n---\n\nfeat: a change\n",
        );

        let message = run_release(root, false)
            .expect_err("web is not a release target")
            .to_string();

        assert!(
            message.contains("'npm/web'") && message.contains("not found"),
            "got: {message}"
        );
        assert_eq!(
            fs::read_to_string(root.join("packages/lib/package.json")).unwrap(),
            r#"{"name":"lib","version":"1.0.0"}"#
        );
        assert!(!root.join("packages/lib/CHANGELOG.md").exists());
        assert!(root.join(".sampo/changesets/c.md").exists());
    }

    #[test]
    fn coupled_pair_advances_together_across_successive_prereleases() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();
        fs::create_dir_all(root.join(".sampo/prerelease")).unwrap();

        // Naming the module you changed but not the aggregator POM you didn't is the
        // normal workflow, so the parent reaches the second release with no changeset
        // of its own.
        let parent = "<project>\n  <groupId>com.example</groupId>\n  <artifactId>parent</artifactId>\n  <version>1.0.1-rc</version>\n  <packaging>pom</packaging>\n  <modules>\n    <module>core</module>\n  </modules>\n</project>\n";
        fs::write(root.join("pom.xml"), parent).unwrap();
        fs::create_dir_all(root.join("core")).unwrap();
        fs::write(
            root.join("core/pom.xml"),
            maven_child("parent", "core", "1.0.1-rc"),
        )
        .unwrap();

        let entry = "---\nmaven/com.example/core: patch\n---\n\nfix: a change\n";
        fs::write(root.join(".sampo/prerelease/old.md"), entry).unwrap();
        fs::write(root.join(".sampo/changesets/new.md"), entry).unwrap();

        run_release(root, false).expect("a coupled pair must survive a second pre-release");

        let released = read_pom(&root.join("pom.xml"));
        assert!(
            released.contains("<version>1.0.1-rc.1</version>"),
            "parent should follow the module it is coupled to, got: {released}"
        );
        assert!(
            read_pom(&root.join("core/pom.xml")).contains("<version>1.0.1-rc.1</version>"),
            "the inheriting module's <parent><version> must match"
        );
    }

    #[test]
    fn fixed_group_raise_reaches_dependents_left_in_range_at_patch() {
        // `b` can be settled at patch, leaving `c`'s `~1.0` in range, before `a`'s minor
        // raises it out of that range. The raise must reach `c` again, or `c` keeps a
        // requirement `b`'s new version no longer meets.
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("a", "1.0.0");
        workspace.add_crate("b", "1.0.0");
        workspace.add_crate("c", "1.0.0");
        workspace.add_dependency_with_constraint("c", "b", "~1.0");
        workspace.set_config(
            "[packages]\nbump_dependents = \"out-of-range\"\nfixed = [[\"cargo/a\", \"cargo/b\"]]\n",
        );
        workspace.add_changeset(&["a"], Bump::Minor, "feat: a");
        workspace.add_changeset(&["b"], Bump::Patch, "fix: b");

        workspace
            .run_release(false)
            .expect("release should succeed");

        workspace.assert_crate_version("a", "1.1.0");
        workspace.assert_crate_version("b", "1.1.0");
        workspace.assert_crate_version("c", "1.0.1");
    }

    #[test]
    fn fixed_group_follows_a_linked_raise() {
        // The linked raise on `d` lands after the cascade settled `d`/`e` at patch, so the
        // fixed group has to be re-settled or `e` releases below `d`.
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("x", "1.0.0");
        workspace.add_crate("y", "1.0.0");
        workspace.add_crate("d", "1.0.0");
        workspace.add_crate("e", "1.0.0");
        workspace.add_dependency("d", "x", "1.0.0");
        workspace.set_config(
            "[packages]\nlinked = [[\"cargo/x\", \"cargo/y\", \"cargo/d\"]]\nfixed = [[\"cargo/d\", \"cargo/e\"]]\n",
        );
        workspace.add_changeset(&["x"], Bump::Patch, "fix: x");
        workspace.add_changeset(&["y"], Bump::Major, "feat: y");

        workspace
            .run_release(false)
            .expect("release should succeed");

        workspace.assert_crate_version("x", "2.0.0");
        workspace.assert_crate_version("d", "2.0.0");
        workspace.assert_crate_version("e", "2.0.0");
        workspace.assert_changelog_contains("d", "Bumped due to linked dependency group policy");
        workspace.assert_changelog_contains("e", "Bumped due to fixed dependency group policy");
    }

    #[test]
    fn fixed_member_raised_by_its_linked_group_names_the_linked_group() {
        // `p` has no changeset: its fixed group alone would patch it, the major comes
        // from `r` through its linked group.
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("p", "1.0.0");
        workspace.add_crate("q", "1.0.0");
        workspace.add_crate("r", "1.0.0");
        workspace.set_config(
            "[packages]\nfixed = [[\"cargo/p\", \"cargo/q\"]]\nlinked = [[\"cargo/p\", \"cargo/r\"]]\n",
        );
        workspace.add_changeset(&["q"], Bump::Patch, "fix: q");
        workspace.add_changeset(&["r"], Bump::Major, "feat: r");

        workspace
            .run_release(false)
            .expect("release should succeed");

        workspace.assert_crate_version("p", "2.0.0");
        let p = workspace.read_changelog("p");
        assert!(
            p.contains("### Major changes\n\n- Bumped due to linked dependency group policy"),
            "{p}"
        );
        assert!(!p.contains("fixed dependency group policy"), "{p}");
    }

    #[test]
    fn mirror_takes_its_parent_version_and_changelog_section() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("cli", "1.0.0");
        workspace.add_crate("bin", "1.0.0");
        workspace.add_crate("core", "1.0.0");
        workspace.add_dependency("cli", "core", "1.0.0");
        workspace.set_config("[packages]\nmirrored = [[\"cargo/cli\", \"cargo/bin\"]]\n");
        workspace.add_changeset(&["core"], Bump::Major, "feat: core");
        workspace.add_changeset(&["cli"], Bump::Minor, "feat: cli");

        workspace
            .run_release(false)
            .expect("release should succeed");

        workspace.assert_crate_version("cli", "1.1.0");
        workspace.assert_crate_version("bin", "1.1.0");
        let cli = workspace.read_changelog("cli");
        let bin = workspace.read_changelog("bin");
        assert_eq!(bin.replacen("# bin", "# cli", 1), cli);
        assert!(bin.contains("- feat: cli"), "{bin}");
        assert!(bin.contains("Updated dependencies"), "{bin}");
    }

    #[test]
    fn mirror_follows_its_parent_into_and_out_of_prerelease() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("cli", "1.0.0");
        workspace.add_crate("bin", "1.0.0");
        workspace.set_config("[packages]\nmirrored = [[\"cargo/cli\", \"cargo/bin\"]]\n");

        let err = enter_prerelease(&workspace.root, &[String::from("bin")], "alpha").unwrap_err();
        assert!(err.to_string().contains("mirrors 'cargo/cli'"), "{err}");

        enter_prerelease(&workspace.root, &[String::from("cli")], "alpha").unwrap();
        workspace.assert_crate_version("bin", "1.0.0-alpha");
        workspace.add_changeset(&["cli"], Bump::Minor, "feat: cli");
        workspace
            .run_release(false)
            .expect("release should succeed");
        workspace.assert_crate_version("cli", "1.1.0-alpha");
        workspace.assert_crate_version("bin", "1.1.0-alpha");

        // The parent bumps its counter, while a package it only pulls along would start
        // a new base: the mirror must take the parent's version, not its own plan.
        workspace.add_changeset(&["cli"], Bump::Patch, "fix: cli");
        workspace
            .run_release(false)
            .expect("release should succeed");
        workspace.assert_crate_version("cli", "1.1.0-alpha.1");
        workspace.assert_crate_version("bin", "1.1.0-alpha.1");

        run_stabilize_release(&workspace.root, false).unwrap();
        workspace.assert_crate_version("cli", "1.1.0");
        workspace.assert_crate_version("bin", "1.1.0");

        enter_prerelease(&workspace.root, &[String::from("cli")], "beta").unwrap();
        exit_prerelease(&workspace.root, &[String::from("cli")]).unwrap();
        workspace.assert_crate_version("bin", "1.1.0");
    }

    #[test]
    fn parent_released_by_its_mirror_explains_why() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("cli", "1.0.0");
        workspace.add_crate("bin", "1.0.0");
        workspace.add_crate("core", "1.0.0");
        workspace.add_dependency("bin", "core", "1.0.0");
        workspace.set_config("[packages]\nmirrored = [[\"cargo/cli\", \"cargo/bin\"]]\n");
        workspace.add_changeset(&["core"], Bump::Minor, "feat: core");

        workspace
            .run_release(false)
            .expect("release should succeed");

        workspace.assert_crate_version("cli", "1.0.1");
        workspace.assert_crate_version("bin", "1.0.1");
        for name in ["cli", "bin"] {
            workspace.assert_changelog_contains(
                name,
                "Bumped to stay aligned with the packages it shares a version with",
            );
        }
    }

    #[test]
    fn mirrored_config_the_workspace_cannot_honour_is_refused_before_any_write() {
        for (bin_version, packages, expected) in [
            (
                "1.0.1",
                "mirrored = [[\"cargo/cli\", \"cargo/bin\"]]",
                "'cargo/bin' is at 1.0.1, but it mirrors 'cargo/cli' at 1.0.0",
            ),
            (
                "1.0.0",
                "mirrored = [[\"cargo/cli\", \"cargo/bin\"], [\"cargo/other\", \"cargo/bin\"]]",
                "'cargo/bin' already mirrors 'cargo/cli'",
            ),
            (
                "1.0.0",
                "mirrored = [[\"cargo/cli\", \"cargo/other\"], [\"cargo/other\", \"cargo/bin\"]]",
                "'cargo/other' is a parent",
            ),
            (
                "1.0.0",
                "mirrored = [[\"cargo/cli\"]]",
                "list a parent, then at least one mirror",
            ),
            (
                "1.0.0",
                "ignore = [\"bin\"]\nmirrored = [[\"cargo/cli\", \"cargo/bin\"]]",
                "'cargo/bin' is ignored",
            ),
        ] {
            let mut workspace = TestWorkspace::new();
            workspace.add_crate("cli", "1.0.0");
            workspace.add_crate("bin", bin_version);
            workspace.add_crate("other", "1.0.0");
            workspace.set_config(&format!("[packages]\n{packages}\n"));
            workspace.add_changeset(&["cli"], Bump::Minor, "feat: cli");
            let files_before_release = workspace.file_contents();

            let err = workspace.run_release(false).unwrap_err();

            assert!(err.to_string().contains(expected), "{packages}: {err}");
            assert_eq!(workspace.file_contents(), files_before_release);
        }
    }

    #[test]
    fn changeset_naming_a_mirror_is_refused_before_any_write() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("cli", "1.0.0");
        workspace.add_crate("bin", "1.0.0");
        workspace.set_config("[packages]\nmirrored = [[\"cargo/cli\", \"cargo/bin\"]]\n");
        workspace.add_changeset(&["bin"], Bump::Patch, "fix: bin");
        let files_before_release = workspace.file_contents();

        let err = workspace.run_release(false).unwrap_err();

        assert!(
            err.to_string()
                .contains("names 'cargo/bin', which mirrors 'cargo/cli'"),
            "{err}"
        );
        assert_eq!(workspace.file_contents(), files_before_release);
    }

    #[test]
    fn linked_group_is_not_named_for_a_patch_its_fixed_group_gave() {
        // `p` only follows `q`'s cascade patch through its fixed group: a linked group
        // never releases a package, so its linked partner's patch is not the cause.
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("core", "1.0.0");
        workspace.add_crate("p", "1.0.0");
        workspace.add_crate("q", "1.0.0");
        workspace.add_crate("r", "1.0.0");
        workspace.add_dependency("q", "core", "1.0.0");
        workspace.set_config(
            "[packages]\nfixed = [[\"cargo/p\", \"cargo/q\"]]\nlinked = [[\"cargo/p\", \"cargo/r\"]]\n",
        );
        workspace.add_changeset(&["core"], Bump::Minor, "feat: core");
        workspace.add_changeset(&["r"], Bump::Patch, "fix: r");

        workspace
            .run_release(false)
            .expect("release should succeed");

        workspace.assert_crate_version("p", "1.0.1");
        let p = workspace.read_changelog("p");
        assert!(
            p.contains("### Patch changes\n\n- Bumped due to fixed dependency group policy"),
            "{p}"
        );
        assert!(!p.contains("linked dependency group policy"), "{p}");
    }

    #[test]
    fn declared_fixed_group_does_not_inherit_a_prerelease_counter() {
        let mut workspace = TestWorkspace::new();
        workspace.add_crate("a", "1.0.0");
        workspace.add_crate("b", "1.0.0");
        workspace.set_config("[packages]\nfixed = [[\"cargo/a\", \"cargo/b\"]]\n");

        // `fixed` is a bump-level policy, not structural coupling, so `sampo pre` leaves
        // `b` behind and the release below publishes it as a stable version.
        enter_prerelease(&workspace.root, &["cargo/a".to_string()], "rc").unwrap();
        workspace.add_changeset(&["a"], Bump::Patch, "fix: one");
        workspace.run_release(false).expect("first release");
        workspace.assert_crate_version("b", "1.0.1");

        // `b` now joins pre-release from a published 1.0.1. Treating it as preserved
        // because `a` is would give it `a`'s counter and land it on 1.0.1-rc.1, below
        // what it just published.
        enter_prerelease(&workspace.root, &["cargo/b".to_string()], "rc").unwrap();
        workspace.add_changeset(&["b"], Bump::Patch, "fix: two");
        workspace.run_release(false).expect("second release");
        workspace.assert_crate_version("b", "1.0.2-rc");
    }

    #[test]
    fn structurally_coupled_bump_does_not_cite_fixed_group_policy() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        fs::write(
            root.join("pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>parent</artifactId>\n  <version>1.0.0</version>\n  <packaging>pom</packaging>\n  <modules>\n    <module>core</module>\n  </modules>\n</project>\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("core")).unwrap();
        fs::write(
            root.join("core/pom.xml"),
            maven_child("parent", "core", "1.0.0"),
        )
        .unwrap();

        // No config at all: the parent is pulled up purely by the POM structure.
        fs::write(
            root.join(".sampo/changesets/c.md"),
            "---\nmaven/com.example/core: minor\n---\n\nfeat: core change\n",
        )
        .unwrap();

        run_release(root, false).unwrap();

        let parent_changelog = fs::read_to_string(root.join("CHANGELOG.md")).unwrap();
        assert!(
            !parent_changelog.contains("fixed dependency group policy"),
            "structural coupling must not be attributed to a policy the user never \
             declared: {parent_changelog}"
        );
        assert!(
            parent_changelog
                .contains("Bumped to stay aligned with the packages it shares a version with"),
            "expected the structural coupling entry: {parent_changelog}"
        );
    }

    #[test]
    fn structural_raise_above_own_changesets_is_explained() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        fs::write(
            root.join("pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>parent</artifactId>\n  <version>1.0.0</version>\n  <packaging>pom</packaging>\n  <modules>\n    <module>core</module>\n  </modules>\n</project>\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("core")).unwrap();
        fs::write(
            root.join("core/pom.xml"),
            maven_child("parent", "core", "1.0.0"),
        )
        .unwrap();
        fs::write(
            root.join(".sampo/changesets/c.md"),
            "---\nmaven/com.example/core: minor\n---\n\nfeat: core change\n",
        )
        .unwrap();
        fs::write(
            root.join(".sampo/changesets/p.md"),
            "---\nmaven/com.example/parent: patch\n---\n\nfix: parent change\n",
        )
        .unwrap();

        run_release(root, false).unwrap();

        let parent_changelog = fs::read_to_string(root.join("CHANGELOG.md")).unwrap();
        assert!(
            parent_changelog.contains(
                "### Minor changes\n\n- Bumped to stay aligned with the packages it shares a version with"
            ),
            "{parent_changelog}"
        );
        assert!(
            parent_changelog.contains("### Patch changes\n\n- fix: parent change"),
            "{parent_changelog}"
        );
    }

    #[test]
    fn structurally_coupled_inheritor_gets_the_same_wording_as_its_parent() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        fs::write(
            root.join("pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>parent</artifactId>\n  <version>1.0.0</version>\n  <packaging>pom</packaging>\n  <modules>\n    <module>core</module>\n    <module>util</module>\n  </modules>\n</project>\n",
        )
        .unwrap();
        for module in ["core", "util"] {
            fs::create_dir_all(root.join(module)).unwrap();
            fs::write(
                root.join(module).join("pom.xml"),
                maven_child("parent", module, "1.0.0"),
            )
            .unwrap();
        }

        fs::write(
            root.join(".sampo/changesets/c.md"),
            "---\nmaven/com.example/core: minor\n---\n\nfeat: core change\n",
        )
        .unwrap();

        run_release(root, false).unwrap();

        // `util` is pulled along as an inheritor, not as something others inherit from,
        // so the wording has to hold in both directions of the coupling.
        let util_changelog = fs::read_to_string(root.join("util/CHANGELOG.md")).unwrap();
        assert!(
            util_changelog
                .contains("Bumped to stay aligned with the packages it shares a version with"),
            "inheritor got no structural entry: {util_changelog}"
        );
        assert!(
            !util_changelog.contains("fixed dependency group policy"),
            "structural coupling must not be attributed to a policy the user never \
             declared: {util_changelog}"
        );
    }

    #[test]
    fn a_dependency_declared_twice_is_listed_once() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        fs::write(
            root.join("pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>parent</artifactId>\n  <version>1.0.0</version>\n  <packaging>pom</packaging>\n  <modules>\n    <module>app</module>\n    <module>core</module>\n  </modules>\n</project>\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("core")).unwrap();
        fs::write(
            root.join("core/pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>core</artifactId>\n  <version>1.0.0</version>\n</project>\n",
        )
        .unwrap();
        // `core` is a normal dependency and pinned again inside a profile, so it lands in
        // both the ordering and the rewrite-only sets.
        fs::create_dir_all(root.join("app")).unwrap();
        fs::write(
            root.join("app/pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>app</artifactId>\n  <version>1.0.0</version>\n  <dependencies>\n    <dependency>\n      <groupId>com.example</groupId>\n      <artifactId>core</artifactId>\n      <version>1.0.0</version>\n    </dependency>\n  </dependencies>\n  <profiles>\n    <profile>\n      <id>extras</id>\n      <dependencies>\n        <dependency>\n          <groupId>com.example</groupId>\n          <artifactId>core</artifactId>\n          <version>1.0.0</version>\n        </dependency>\n      </dependencies>\n    </profile>\n  </profiles>\n</project>\n",
        )
        .unwrap();

        fs::write(
            root.join(".sampo/changesets/c.md"),
            "---\nmaven/com.example/core: minor\n---\n\nfeat: core change\n",
        )
        .unwrap();

        run_release(root, false).unwrap();

        let app_changelog = fs::read_to_string(root.join("app/CHANGELOG.md")).unwrap();
        assert_eq!(
            app_changelog.matches("core@1.1.0").count(),
            1,
            "dependency listed more than once: {app_changelog}"
        );
    }

    #[test]
    fn declared_and_structural_groups_keep_their_own_wording() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        fs::write(
            root.join("pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>parent</artifactId>\n  <version>1.0.0</version>\n  <packaging>pom</packaging>\n  <modules>\n    <module>app</module>\n    <module>core</module>\n  </modules>\n</project>\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("app")).unwrap();
        fs::write(
            root.join("app/pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>app</artifactId>\n  <version>1.0.0</version>\n</project>\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("core")).unwrap();
        fs::write(
            root.join("core/pom.xml"),
            maven_child("parent", "core", "1.0.0"),
        )
        .unwrap();

        // `app` and `parent` are coupled by user policy; `core` only by the POM tree.
        fs::write(
            root.join(".sampo/config.toml"),
            "[packages]\nfixed = [[\"maven/com.example/app\", \"maven/com.example/parent\"]]\n",
        )
        .unwrap();
        fs::write(
            root.join(".sampo/changesets/a.md"),
            "---\nmaven/com.example/app: minor\n---\n\nfeat: app change\n",
        )
        .unwrap();

        run_release(root, false).unwrap();

        let parent_changelog = fs::read_to_string(root.join("CHANGELOG.md")).unwrap();
        assert!(
            parent_changelog.contains("fixed dependency group policy"),
            "a declared group member should cite the policy it opted into: {parent_changelog}"
        );
        let core_changelog = fs::read_to_string(root.join("core/CHANGELOG.md")).unwrap();
        assert!(
            core_changelog
                .contains("Bumped to stay aligned with the packages it shares a version with"),
            "a package outside the declared group must not cite it: {core_changelog}"
        );
    }

    #[test]
    fn ignored_inheriting_module_keeps_its_parent_reference_current() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        fs::write(
            root.join("pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>parent</artifactId>\n  <version>1.0.0</version>\n  <packaging>pom</packaging>\n  <modules>\n    <module>core</module>\n    <module>lib</module>\n  </modules>\n</project>\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("lib")).unwrap();
        fs::write(
            root.join("lib/pom.xml"),
            maven_child("parent", "lib", "1.0.0"),
        )
        .unwrap();
        fs::create_dir_all(root.join("core")).unwrap();
        fs::write(
            root.join("core/pom.xml"),
            "<project>\n  <parent>\n    <groupId>com.example</groupId>\n    <artifactId>parent</artifactId>\n    <version>1.0.0</version>\n  </parent>\n  <artifactId>core</artifactId>\n  <dependencies>\n    <dependency>\n      <groupId>com.example</groupId>\n      <artifactId>lib</artifactId>\n      <version>1.0.0</version>\n    </dependency>\n  </dependencies>\n</project>\n",
        )
        .unwrap();
        fs::write(
            root.join(".sampo/config.toml"),
            "[packages]\nignore = [\"maven/com.example/core\"]\n",
        )
        .unwrap();

        fs::write(
            root.join(".sampo/changesets/p.md"),
            "---\nmaven/com.example/parent: minor\n---\n\nfeat: parent change\n",
        )
        .unwrap();

        run_release(root, false).unwrap();

        // The ignored module takes no part in the release, but Maven reads its
        // effective version from the parent's file: its references must follow.
        assert!(read_pom(&root.join("pom.xml")).contains("<version>1.1.0</version>"));
        let child = read_pom(&root.join("core/pom.xml"));
        assert!(
            !child.contains("1.0.0"),
            "ignored child's references went stale: {child}"
        );
        assert_eq!(
            child.matches("<version>1.1.0</version>").count(),
            2,
            "parent reference and sibling pin must both follow: {child}"
        );
        assert!(
            !root.join("core/CHANGELOG.md").exists(),
            "an ignored module must not receive a changelog"
        );
        let pending = fs::read_dir(root.join(".sampo/changesets"))
            .unwrap()
            .count();
        assert_eq!(pending, 0, "the parent's changeset must be consumed");
    }

    #[test]
    fn excluded_members_pins_on_each_other_settle_before_writing() {
        // `alpha` sorts before `beta`, so a single-phase walk would write alpha's pin
        // on beta before beta's effective version is known — and never come back.
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        fs::write(
            root.join("pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>parent</artifactId>\n  <version>1.0.0</version>\n  <packaging>pom</packaging>\n  <modules>\n    <module>alpha</module>\n    <module>beta</module>\n  </modules>\n</project>\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("alpha")).unwrap();
        fs::write(
            root.join("alpha/pom.xml"),
            "<project>\n  <parent>\n    <groupId>com.example</groupId>\n    <artifactId>parent</artifactId>\n    <version>1.0.0</version>\n  </parent>\n  <artifactId>alpha</artifactId>\n  <dependencies>\n    <dependency>\n      <groupId>com.example</groupId>\n      <artifactId>beta</artifactId>\n      <version>1.0.0</version>\n    </dependency>\n  </dependencies>\n</project>\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("beta")).unwrap();
        fs::write(
            root.join("beta/pom.xml"),
            maven_child("parent", "beta", "1.0.0"),
        )
        .unwrap();
        fs::write(
            root.join(".sampo/config.toml"),
            "[packages]\nignore = [\"maven/com.example/alpha\", \"maven/com.example/beta\"]\n",
        )
        .unwrap();

        fs::write(
            root.join(".sampo/changesets/p.md"),
            "---\nmaven/com.example/parent: minor\n---\n\nfeat: parent change\n",
        )
        .unwrap();

        run_release(root, false).unwrap();

        let alpha = read_pom(&root.join("alpha/pom.xml"));
        assert!(
            !alpha.contains("1.0.0"),
            "alpha's pin on beta must see beta's settled version: {alpha}"
        );
        assert!(read_pom(&root.join("beta/pom.xml")).contains("<version>1.1.0</version>"));
    }

    #[test]
    fn dependency_management_property_pin_warns_without_blocking() {
        // The canonical enterprise layout: the parent pins `core` through a property in
        // its <dependencyManagement>, the modules declare versionless dependencies.
        // Sampo cannot move the property; the release must still go through.
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        fs::write(
            root.join("pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>parent</artifactId>\n  <version>1.0.0</version>\n  <packaging>pom</packaging>\n  <modules>\n    <module>core</module>\n    <module>app</module>\n  </modules>\n  <properties>\n    <core.version>1.0.0</core.version>\n  </properties>\n  <dependencyManagement>\n    <dependencies>\n      <dependency>\n        <groupId>com.example</groupId>\n        <artifactId>core</artifactId>\n        <version>${core.version}</version>\n      </dependency>\n    </dependencies>\n  </dependencyManagement>\n</project>\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("core")).unwrap();
        fs::write(
            root.join("core/pom.xml"),
            maven_child("parent", "core", "1.0.0"),
        )
        .unwrap();
        fs::create_dir_all(root.join("app")).unwrap();
        fs::write(
            root.join("app/pom.xml"),
            "<project>\n  <parent>\n    <groupId>com.example</groupId>\n    <artifactId>parent</artifactId>\n    <version>1.0.0</version>\n  </parent>\n  <artifactId>app</artifactId>\n  <dependencies>\n    <dependency>\n      <groupId>com.example</groupId>\n      <artifactId>core</artifactId>\n    </dependency>\n  </dependencies>\n</project>\n",
        )
        .unwrap();

        fs::write(
            root.join(".sampo/changesets/c.md"),
            "---\nmaven/com.example/core: minor\n---\n\nfeat: core change\n",
        )
        .unwrap();

        // run_release only prints warnings, so capture them from the validator directly.
        let workspace = discover_workspace(root).unwrap();
        let config = Config::load(root).unwrap();
        let releases: Vec<(String, String, String)> = [
            ("maven/com.example/parent", "1.0.0", "1.1.0"),
            ("maven/com.example/core", "1.0.0", "1.1.0"),
            ("maven/com.example/app", "1.0.0", "1.1.0"),
        ]
        .into_iter()
        .map(|(id, old, new)| (id.to_string(), old.to_string(), new.to_string()))
        .collect();
        let warnings =
            crate::release::validate_dependency_constraints(&releases, &workspace, &config)
                .unwrap();
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("pins com.example/core through '${core.version}'")),
            "the dependencyManagement pin must be surfaced: {warnings:?}"
        );

        run_release(root, false).expect("a dependencyManagement property pin must not block");

        let parent = read_pom(&root.join("pom.xml"));
        assert!(
            parent.contains("<core.version>1.0.0</core.version>"),
            "the property is the user's to move: {parent}"
        );
        assert!(parent.contains("<version>1.1.0</version>"));
    }

    #[test]
    fn ignored_inheritance_chain_is_maintained_to_the_leaf() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        fs::write(
            root.join("pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>grandparent</artifactId>\n  <version>2.0.0</version>\n  <packaging>pom</packaging>\n  <modules>\n    <module>parent</module>\n  </modules>\n</project>\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("parent")).unwrap();
        fs::write(
            root.join("parent/pom.xml"),
            "<project>\n  <parent>\n    <groupId>com.example</groupId>\n    <artifactId>grandparent</artifactId>\n    <version>2.0.0</version>\n  </parent>\n  <artifactId>parent</artifactId>\n  <packaging>pom</packaging>\n  <modules>\n    <module>leaf</module>\n  </modules>\n</project>\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("parent/leaf")).unwrap();
        fs::write(
            root.join("parent/leaf/pom.xml"),
            maven_child("parent", "leaf", "2.0.0"),
        )
        .unwrap();
        fs::write(
            root.join(".sampo/config.toml"),
            "[packages]\nignore = [\"maven/com.example/parent\", \"maven/com.example/leaf\"]\n",
        )
        .unwrap();

        fs::write(
            root.join(".sampo/changesets/g.md"),
            "---\nmaven/com.example/grandparent: minor\n---\n\nfeat: grandparent change\n",
        )
        .unwrap();

        run_release(root, false).unwrap();

        // The middle member's effective version moves with the grandparent, so the
        // leaf's reference to it must settle in the same pass.
        assert!(read_pom(&root.join("pom.xml")).contains("<version>2.1.0</version>"));
        assert!(read_pom(&root.join("parent/pom.xml")).contains("<version>2.1.0</version>"));
        assert!(read_pom(&root.join("parent/leaf/pom.xml")).contains("<version>2.1.0</version>"));
    }

    #[test]
    fn unpublished_inheriting_module_keeps_its_parent_reference_current() {
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        fs::write(
            root.join("pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>parent</artifactId>\n  <version>1.0.0</version>\n  <packaging>pom</packaging>\n  <modules>\n    <module>examples</module>\n  </modules>\n</project>\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("examples")).unwrap();
        // The conventional deploy-skipped examples module: inherits its version, never
        // published, ignored globally through `ignore_unpublished`.
        fs::write(
            root.join("examples/pom.xml"),
            "<project>\n  <parent>\n    <groupId>com.example</groupId>\n    <artifactId>parent</artifactId>\n    <version>1.0.0</version>\n  </parent>\n  <artifactId>examples</artifactId>\n  <properties>\n    <maven.deploy.skip>true</maven.deploy.skip>\n  </properties>\n</project>\n",
        )
        .unwrap();
        fs::write(
            root.join(".sampo/config.toml"),
            "[packages]\nignore_unpublished = true\n",
        )
        .unwrap();

        fs::write(
            root.join(".sampo/changesets/p.md"),
            "---\nmaven/com.example/parent: minor\n---\n\nfeat: parent change\n",
        )
        .unwrap();

        run_release(root, false).unwrap();

        assert!(read_pom(&root.join("pom.xml")).contains("<version>1.1.0</version>"));
        let examples = read_pom(&root.join("examples/pom.xml"));
        assert!(
            examples.contains("<version>1.1.0</version>"),
            "deploy-skipped module's parent reference went stale: {examples}"
        );
    }

    #[test]
    fn property_pin_in_a_structural_group_warns_without_blocking() {
        // `app` pins `core` through a custom property inside a parent-inherited group.
        // Sampo cannot move the property, and hard-erroring here would block the
        // standard enterprise reactor layout; the release must go through.
        pin_main_branch();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::create_dir_all(root.join(".sampo/changesets")).unwrap();

        fs::write(
            root.join("pom.xml"),
            "<project>\n  <groupId>com.example</groupId>\n  <artifactId>parent</artifactId>\n  <version>1.0.0</version>\n  <packaging>pom</packaging>\n  <modules>\n    <module>core</module>\n    <module>app</module>\n  </modules>\n</project>\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("core")).unwrap();
        fs::write(
            root.join("core/pom.xml"),
            maven_child("parent", "core", "1.0.0"),
        )
        .unwrap();
        fs::create_dir_all(root.join("app")).unwrap();
        fs::write(
            root.join("app/pom.xml"),
            "<project>\n  <parent>\n    <groupId>com.example</groupId>\n    <artifactId>parent</artifactId>\n    <version>1.0.0</version>\n  </parent>\n  <artifactId>app</artifactId>\n  <properties>\n    <core.version>1.0.0</core.version>\n  </properties>\n  <dependencies>\n    <dependency>\n      <groupId>com.example</groupId>\n      <artifactId>core</artifactId>\n      <version>${core.version}</version>\n    </dependency>\n  </dependencies>\n</project>\n",
        )
        .unwrap();

        fs::write(
            root.join(".sampo/changesets/c.md"),
            "---\nmaven/com.example/core: minor\n---\n\nfeat: core change\n",
        )
        .unwrap();

        run_release(root, false).expect("an unverifiable pin must warn, not block");

        let app = read_pom(&root.join("app/pom.xml"));
        assert!(
            app.contains("<core.version>1.0.0</core.version>"),
            "the property is the user's to move: {app}"
        );
        assert!(
            app.contains("<version>1.1.0</version>"),
            "the coupled parent reference must still advance: {app}"
        );
    }

    /// A `bundle gem` scaffold: the gemspec reads `<Module>::VERSION` from
    /// `lib/<name>/version.rb`.
    fn write_scaffolded_gem(dir: &std::path::Path, name: &str, version: &str, deps: &str) {
        let module = name[..1].to_uppercase() + &name[1..];
        fs::create_dir_all(dir.join("lib").join(name)).unwrap();
        fs::write(
            dir.join(format!("{name}.gemspec")),
            format!(
                "require_relative \"lib/{name}/version\"\n\nGem::Specification.new do |spec|\n  \
                 spec.name = \"{name}\"\n  spec.version = {module}::VERSION\n{deps}end\n"
            ),
        )
        .unwrap();
        fs::write(
            dir.join("lib").join(name).join("version.rb"),
            format!("module {module}\n  VERSION = \"{version}\"\nend\n"),
        )
        .unwrap();
    }

    #[test]
    fn ruby_release_writes_version_files_and_sibling_requirements() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write_scaffolded_gem(&root.join("core"), "core", "1.4.0", "");
        write_scaffolded_gem(
            &root.join("app"),
            "app",
            "0.1.0",
            "  spec.add_dependency \"core\", \"~> 1.4\"\n",
        );
        setup_sampo_root(
            root,
            "[git]\nrelease_branches = [\"main\"]\n",
            &["rubygems/core"],
            Bump::Major,
            "feat!: core major",
        );

        let output = run_release(root, false).unwrap();

        assert_eq!(
            released_versions(&output),
            [("rubygems/app", "0.1.1"), ("rubygems/core", "2.0.0")]
        );
        assert_eq!(
            fs::read_to_string(root.join("core/lib/core/version.rb")).unwrap(),
            "module Core\n  VERSION = \"2.0.0\"\nend\n"
        );
        assert_eq!(
            fs::read_to_string(root.join("app/lib/app/version.rb")).unwrap(),
            "module App\n  VERSION = \"0.1.1\"\nend\n"
        );
        assert!(
            fs::read_to_string(root.join("app/app.gemspec"))
                .unwrap()
                .contains("spec.add_dependency \"core\", \"~> 2.0\"\n")
        );
    }

    #[test]
    fn shared_name_gem_version_file_is_left_alone_when_only_the_crate_releases() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers=[\"crates/*\"]\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("crates/foo/src")).unwrap();
        fs::write(
            root.join("crates/foo/Cargo.toml"),
            "[package]\nname = \"foo\"\nversion = \"1.0.0\"\n",
        )
        .unwrap();
        fs::write(root.join("crates/foo/src/lib.rs"), "").unwrap();
        write_scaffolded_gem(&root.join("gems/foo"), "foo", "0.3.0", "");
        setup_sampo_root(
            root,
            "[git]\nrelease_branches = [\"main\"]\n",
            &["cargo/foo"],
            Bump::Minor,
            "feat: crate only",
        );

        let output = run_release(root, false).unwrap();

        assert_eq!(released_versions(&output), [("cargo/foo", "1.1.0")]);
        assert_eq!(
            fs::read_to_string(root.join("gems/foo/lib/foo/version.rb")).unwrap(),
            "module Foo\n  VERSION = \"0.3.0\"\nend\n"
        );
    }

    #[test]
    fn out_of_range_bump_dependents_checks_gem_requirements() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write_scaffolded_gem(&root.join("core"), "core", "1.4.0", "");
        write_scaffolded_gem(
            &root.join("ranged"),
            "ranged",
            "0.1.0",
            "  spec.add_dependency \"core\", \"~> 1.4\"\n",
        );
        write_scaffolded_gem(
            &root.join("pinned"),
            "pinned",
            "0.1.0",
            "  spec.add_dependency \"core\", \"= 1.4.0\"\n",
        );
        setup_sampo_root(
            root,
            "[git]\nrelease_branches = [\"main\"]\n[packages]\nbump_dependents = \"out-of-range\"\n",
            &["rubygems/core"],
            Bump::Minor,
            "feat: core minor",
        );

        let output = run_release(root, false).unwrap();

        assert_eq!(
            released_versions(&output),
            [("rubygems/core", "1.5.0"), ("rubygems/pinned", "0.1.1")]
        );
        assert!(
            fs::read_to_string(root.join("ranged/ranged.gemspec"))
                .unwrap()
                .contains("\"~> 1.4\"")
        );
        assert!(
            fs::read_to_string(root.join("pinned/pinned.gemspec"))
                .unwrap()
                .contains("\"= 1.5.0\"")
        );
    }

    #[test]
    fn gem_pin_in_a_fixed_group_is_rewritten_not_a_violation() {
        for requirement in ["= 1.4.0", "1.4.0"] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            write_scaffolded_gem(&root.join("core"), "core", "1.4.0", "");
            write_scaffolded_gem(
                &root.join("app"),
                "app",
                "0.1.0",
                &format!("  spec.add_dependency \"core\", \"{requirement}\"\n"),
            );
            setup_sampo_root(
                root,
                "[git]\nrelease_branches = [\"main\"]\n[packages]\nfixed = [[\"rubygems/core\", \"rubygems/app\"]]\n",
                &["rubygems/core"],
                Bump::Minor,
                "feat: core minor",
            );

            let output = run_release(root, false)
                .unwrap_or_else(|err| panic!("pin `{requirement}` blocked the release: {err}"));

            assert_eq!(
                released_versions(&output),
                [("rubygems/app", "0.2.0"), ("rubygems/core", "1.5.0")]
            );
            assert!(
                fs::read_to_string(root.join("app/app.gemspec"))
                    .unwrap()
                    .contains(&requirement.replace("1.4.0", "1.5.0"))
            );
        }
    }

    #[test]
    fn hand_written_gem_prerelease_round_trips_through_a_release() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write_scaffolded_gem(root, "core", "1.0.0.rc1", "");
        setup_sampo_root(
            root,
            "[git]\nrelease_branches = [\"main\"]\n",
            &["rubygems/core"],
            Bump::Patch,
            "fix: a bug",
        );

        let output = run_release(root, false).unwrap();

        assert_eq!(released_versions(&output), [("rubygems/core", "1.0.1-rc1")]);
        assert_eq!(
            fs::read_to_string(root.join("lib/core/version.rb")).unwrap(),
            "module Core\n  VERSION = \"1.0.1.rc1\"\nend\n"
        );
    }
}
