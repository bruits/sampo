use sampo_core::adapters::PackageAdapter;
use sampo_core::discover_packages_at;
use sampo_core::errors::Result;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub struct InitReport {
    pub root: PathBuf,
    pub created_dir: bool,
    pub created_readme: bool,
    pub created_config: bool,
    pub created_example: bool,
}

/// Initialize Sampo in the current working directory.
///
/// Unlike other commands, `init` works directly in `cwd` without walking up
/// the directory tree. The user must run it from their project root.
pub fn init_from_cwd(cwd: &Path) -> Result<InitReport> {
    // Check if there's a package manifest in cwd for any supported ecosystem.
    let packages = discover_packages_at(cwd)?;
    if packages.is_empty() {
        let manifest_present = PackageAdapter::all()
            .iter()
            .any(|adapter| adapter.can_discover(cwd));
        let error = if manifest_present {
            sampo_core::errors::WorkspaceError::InvalidWorkspace(
                "a package manifest exists here, but no packages could be discovered from it"
                    .to_string(),
            )
        } else {
            sampo_core::errors::WorkspaceError::NotFound
        };
        return Err(sampo_core::errors::SampoError::Workspace(error));
    }
    init_at_root(cwd)
}

fn init_at_root(root: &Path) -> Result<InitReport> {
    let dir = root.join(".sampo");

    let mut created_dir = false;
    let mut created_readme = false;
    let mut created_config = false;
    let mut created_example = false;

    if !dir.exists() {
        fs::create_dir_all(&dir)?;
        created_dir = true;
    }

    let readme_path = dir.join("README.md");
    if !readme_path.exists() {
        fs::write(&readme_path, README_SNIPPET)?;
        created_readme = true;
    }

    let config_path = dir.join("config.toml");
    if !config_path.exists() {
        fs::write(&config_path, DEFAULT_CONFIG)?;
        created_config = true;
    }

    let example_path = dir.join("changeset.md.example");
    if !example_path.exists() {
        fs::write(&example_path, EXAMPLE_CHANGESET)?;
        created_example = true;
    }

    Ok(InitReport {
        root: root.to_path_buf(),
        created_dir,
        created_readme,
        created_config,
        created_example,
    })
}

const README_SNIPPET: &str = r#"# Sampo

Automate changelogs, versioning, and publishing—even for monorepos across multiple package registries.

## Quick links
- Documentation: https://github.com/bruits/sampo/blob/main/crates/sampo/README.md
- Getting started: https://github.com/bruits/sampo/blob/main/crates/sampo/README.md#getting-started
- Configuration: https://github.com/bruits/sampo/blob/main/crates/sampo/README.md#configuration
- Commands: https://github.com/bruits/sampo/blob/main/crates/sampo/README.md#commands
- GitHub Action (CI): https://github.com/bruits/sampo/blob/main/crates/sampo-github-action/README.md
- GitHub Bot: https://github.com/bruits/sampo/blob/main/crates/sampo-github-bot/README.md
"#;

const EXAMPLE_CHANGESET: &str = "---
cargo/example: minor
npm/web-app: patch
---

A helpful description of the change, to be read by your users.
";

const DEFAULT_CONFIG: &str = r#"# Sampo configuration
version = 1

[forge]
# Where the repository lives. By default, Sampo infers it from the CI or the git remote.
# Outside its CI, a self-hosted instance needs its kind: github, gitlab, forgejo, or gitea.
# kind = "gitlab"
# url = "https://gitlab.example.com"
# repository = "group/project"

[changelog]
# Options for release notes generation.
# show_commit_hash = true (default)
# show_acknowledgments = true (default)

[packages]
# Options for package discovery and filtering.
# ignore_unpublished = false (default)
# ignore = ["internal-*", "examples/*"]
"#;

#[cfg(test)]
mod tests {
    use std::fs;

    #[test]
    fn init_discovers_python_packages_in_subdirectories() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("package1")).unwrap();
        fs::write(
            root.join("package1/pyproject.toml"),
            "[project]\nname = \"package1\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("group1/package2")).unwrap();
        fs::write(
            root.join("group1/package2/pyproject.toml"),
            "[project]\nname = \"package2\"\nversion = \"0.2.0\"\n",
        )
        .unwrap();

        let report = super::init_from_cwd(root).unwrap();
        assert_eq!(report.root, root);
        assert!(root.join(".sampo/config.toml").exists());
    }

    #[test]
    fn init_error_names_the_supported_manifests() {
        let temp = tempfile::tempdir().unwrap();

        let err = super::init_from_cwd(temp.path()).unwrap_err();

        let message = err.to_string();
        assert!(
            message.contains("pyproject.toml") && message.contains("Cargo.toml"),
            "error should enumerate what Sampo looks for: {message}"
        );
    }

    #[test]
    fn init_reports_manifest_without_packages() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();

        let err = super::init_from_cwd(root).unwrap_err();

        let message = err.to_string();
        assert!(
            message.contains("no packages could be discovered"),
            "a manifest without packages is not a missing manifest: {message}"
        );
    }

    #[test]
    fn init_presents_the_forge_section() {
        let temp = tempfile::tempdir().unwrap();
        super::init_at_root(temp.path()).unwrap();

        let config = fs::read_to_string(temp.path().join(".sampo/config.toml")).unwrap();
        assert!(config.contains("[forge]"), "{config}");
        assert!(!config.contains("[github]"), "{config}");
        let config = sampo_core::Config::load(temp.path()).unwrap();
        assert_eq!(config.forge, sampo_core::ForgeConfig::default());
    }

    #[test]
    fn init_creates_dir_and_files_idempotently() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();

        // Add a minimal workspace file so discovery would pass if used
        fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();

        let r1 = super::init_at_root(root).unwrap();
        assert!(r1.created_dir);
        assert!(r1.created_readme);
        assert!(r1.created_config);
        assert!(r1.created_example);

        // Running again should not recreate existing files
        let r2 = super::init_at_root(root).unwrap();
        assert!(!r2.created_dir);
        assert!(!r2.created_readme);
        assert!(!r2.created_config);
        assert!(!r2.created_example);

        assert!(root.join(".sampo/README.md").exists());
        assert!(root.join(".sampo/config.toml").exists());
        assert!(root.join(".sampo/changeset.md.example").exists());
    }
}
