use crate::errors::{Result, SampoError};
#[cfg(test)]
use std::cell::RefCell;
use std::path::Path;
use std::process::Command;

#[cfg(test)]
thread_local! {
    static BRANCH_OVERRIDE: RefCell<Option<String>> = const { RefCell::new(None) };
}

#[cfg(test)]
pub(crate) struct BranchOverrideGuard {
    previous: Option<String>,
}

#[cfg(test)]
pub(crate) fn override_current_branch_for_tests(branch: &str) -> BranchOverrideGuard {
    let previous = BRANCH_OVERRIDE.with(|cell| cell.borrow_mut().replace(branch.to_string()));
    BranchOverrideGuard { previous }
}

#[cfg(test)]
impl Drop for BranchOverrideGuard {
    fn drop(&mut self) {
        BRANCH_OVERRIDE.with(|cell| {
            let mut slot = cell.borrow_mut();
            if let Some(prev) = self.previous.take() {
                slot.replace(prev);
            } else {
                slot.take();
            }
        });
    }
}

#[cfg(test)]
fn branch_override() -> Option<String> {
    BRANCH_OVERRIDE.with(|cell| cell.borrow().clone())
}

/// GitLab CI and Woodpecker check out a detached commit, and name its branch in
/// `CI_COMMIT_BRANCH`.
const BRANCH_VARIABLES: [&str; 3] = [
    "SAMPO_RELEASE_BRANCH",
    "GITHUB_REF_NAME",
    "CI_COMMIT_BRANCH",
];

fn branch_from_env(env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    // Woodpecker names there the target of a pull request, whose commit is on another branch.
    let on_pull_request =
        env("CI_PIPELINE_EVENT").is_some_and(|event| event.starts_with("pull_request"));
    BRANCH_VARIABLES
        .iter()
        .filter(|name| !(on_pull_request && **name == "CI_COMMIT_BRANCH"))
        .filter_map(|name| env(name))
        .map(|value| value.trim().to_string())
        .find(|value| !value.is_empty())
}

/// Detect the current git branch, preferring explicit overrides when provided.
///
/// Order of precedence:
/// 1. `SAMPO_RELEASE_BRANCH`
/// 2. `GITHUB_REF_NAME`
/// 3. `CI_COMMIT_BRANCH`, except in a pull request pipeline
/// 4. `git rev-parse --abbrev-ref HEAD`
pub fn current_branch() -> Result<String> {
    #[cfg(test)]
    if let Some(branch) = branch_override() {
        return Ok(branch);
    }

    match branch_from_env(&|name| std::env::var(name).ok()) {
        Some(branch) => Ok(branch),
        None => checked_out_branch(Path::new(".")),
    }
}

/// The branch the CI job or the checkout is on, whatever branch `SAMPO_RELEASE_BRANCH` says a
/// release is for.
pub(crate) fn job_branch() -> Option<String> {
    let env = |name: &str| match name {
        "SAMPO_RELEASE_BRANCH" => None,
        name => std::env::var(name).ok(),
    };
    branch_from_env(&env).or_else(|| checked_out_branch(Path::new(".")).ok())
}

fn checked_out_branch(dir: &Path) -> Result<String> {
    let output = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(dir)
        .output()
        .map_err(SampoError::Io)?;

    if !output.status.success() {
        return Err(SampoError::Release(
            "Unable to determine current git branch (git rev-parse failed)".into(),
        ));
    }

    let branch = String::from_utf8_lossy(&output.stdout)
        .trim()
        .trim_start_matches("refs/heads/")
        .to_string();

    if branch.is_empty() || branch == "HEAD" {
        return Err(SampoError::Release(
            "Unable to determine current git branch (detached HEAD). Set SAMPO_RELEASE_BRANCH to the branch this commit is released from.".into(),
        ));
    }

    Ok(branch)
}

/// The tags that point at the commit checked out in `repo_root`.
pub fn tags_at_head(repo_root: &Path) -> Result<Vec<String>> {
    let output = Command::new("git")
        .args(["tag", "--points-at", "HEAD"])
        .current_dir(repo_root)
        .output()?;

    if !output.status.success() {
        return Err(SampoError::Git(format!(
            "git tag --points-at HEAD failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_string)
        .collect())
}

/// What git's configuration says of `key` in `dir`, if anything.
pub(crate) fn config_value(dir: &Path, key: &str) -> Option<String> {
    let output = Command::new("git")
        .current_dir(dir)
        .args(["config", "--get", key])
        .output()
        .ok()?;
    let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (output.status.success() && !value.is_empty()).then_some(value)
}

/// A git credential helper that answers `user` and the token the environment holds in
/// `variable`, so that the token reaches no argument, URL, or file.
pub(crate) fn credential_helper(user: &str, variable: &str) -> String {
    format!(
        "!f() {{ test \"$1\" = get && printf 'username={user}\\npassword=%s\\n' \"${variable}\"; }}; f"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_branch_comes_from_the_first_variable_that_names_one() {
        let branch = |env: &[(&str, &str)]| {
            branch_from_env(&|name| {
                env.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_string())
            })
        };
        let all = [
            ("CI_COMMIT_BRANCH", "ci"),
            ("GITHUB_REF_NAME", "github"),
            ("SAMPO_RELEASE_BRANCH", " sampo "),
        ];
        assert_eq!(branch(&all).as_deref(), Some("sampo"));
        assert_eq!(branch(&all[..2]).as_deref(), Some("github"));
        assert_eq!(branch(&all[..1]).as_deref(), Some("ci"));
        assert_eq!(branch(&[]), None);
        for event in ["pull_request", "pull_request_closed"] {
            let env = [("CI_PIPELINE_EVENT", event), all[0]];
            assert_eq!(branch(&env), None);
        }
        let push = [("CI_PIPELINE_EVENT", "push"), all[0]];
        assert_eq!(branch(&push).as_deref(), Some("ci"));
        assert_eq!(
            branch(&[("SAMPO_RELEASE_BRANCH", " "), ("CI_COMMIT_BRANCH", "ci")]).as_deref(),
            Some("ci")
        );
    }

    #[test]
    fn a_detached_checkout_asks_for_the_variable() {
        let temp = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .current_dir(temp.path())
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .status();
            assert!(status.unwrap().success(), "git {args:?}");
        };
        git(&["init", "--quiet", "--initial-branch", "trunk"]);
        git(&["commit", "--quiet", "--allow-empty", "--message", "init"]);
        assert_eq!(checked_out_branch(temp.path()).unwrap(), "trunk");

        git(&["checkout", "--quiet", "--detach"]);
        let error = checked_out_branch(temp.path()).unwrap_err().to_string();
        assert!(error.contains("Set SAMPO_RELEASE_BRANCH"), "{error}");
    }
}
