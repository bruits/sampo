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

/// What names the branch whatever is checked out.
const BRANCH_VARIABLES: [&str; 2] = ["SAMPO_RELEASE_BRANCH", "GITHUB_REF_NAME"];

fn branch_from_env(env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    BRANCH_VARIABLES
        .iter()
        .filter_map(|name| env(name))
        .map(|value| value.trim().to_string())
        .find(|value| !value.is_empty())
}

/// The branch of the detached commit that GitLab CI and Woodpecker check out.
fn detached_branch_from_env(env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    // Woodpecker names there the target of a pull request, whose commit is on another branch.
    let on_pull_request =
        env("CI_PIPELINE_EVENT").is_some_and(|event| event.starts_with("pull_request"));
    env("CI_COMMIT_BRANCH")
        .filter(|_| !on_pull_request)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Detect the current git branch, preferring explicit overrides when provided.
///
/// Order of precedence:
/// 1. `SAMPO_RELEASE_BRANCH`
/// 2. `GITHUB_REF_NAME`
/// 3. `git rev-parse --abbrev-ref HEAD`
/// 4. `CI_COMMIT_BRANCH` when git names no branch, except in a pull request pipeline
pub fn current_branch() -> Result<String> {
    #[cfg(test)]
    if let Some(branch) = branch_override() {
        return Ok(branch);
    }

    branch_in(Path::new("."), &|name| std::env::var(name).ok())
}

/// The branch the CI job or the checkout is on, whatever branch `SAMPO_RELEASE_BRANCH` says a
/// release is for.
pub(crate) fn job_branch() -> Option<String> {
    let env = |name: &str| match name {
        "SAMPO_RELEASE_BRANCH" => None,
        name => std::env::var(name).ok(),
    };
    branch_in(Path::new("."), &env).ok()
}

fn branch_in(dir: &Path, env: &dyn Fn(&str) -> Option<String>) -> Result<String> {
    if let Some(branch) = branch_from_env(env) {
        return Ok(branch);
    }
    checked_out_branch(dir).or_else(|error| detached_branch_from_env(env).ok_or(error))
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

    /// A repository on the branch `trunk`, or on a detached commit.
    fn checkout(detached: bool) -> tempfile::TempDir {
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
        if detached {
            git(&["checkout", "--quiet", "--detach"]);
        }
        temp
    }

    fn branch(dir: &Path, env: &[(&str, &str)]) -> Result<String> {
        branch_in(dir, &|name| {
            env.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        })
    }

    #[test]
    fn the_branch_comes_from_the_first_variable_that_names_one() {
        let all = [
            ("CI_COMMIT_BRANCH", "ci"),
            ("GITHUB_REF_NAME", "github"),
            ("SAMPO_RELEASE_BRANCH", " sampo "),
        ];
        for detached in [true, false] {
            let temp = checkout(detached);
            assert_eq!(branch(temp.path(), &all).unwrap(), "sampo");
            assert_eq!(branch(temp.path(), &all[..2]).unwrap(), "github");
            let blank = [("SAMPO_RELEASE_BRANCH", " "), all[1]];
            assert_eq!(branch(temp.path(), &blank).unwrap(), "github");
        }
    }

    #[test]
    fn ci_commit_branch_names_the_branch_of_a_detached_commit_alone() {
        let ci = ("CI_COMMIT_BRANCH", " ci ");
        let attached = checkout(false);
        assert_eq!(branch(attached.path(), &[ci]).unwrap(), "trunk");

        let detached = checkout(true);
        assert_eq!(branch(detached.path(), &[ci]).unwrap(), "ci");
        let push = [("CI_PIPELINE_EVENT", "push"), ci];
        assert_eq!(branch(detached.path(), &push).unwrap(), "ci");
        for event in ["pull_request", "pull_request_closed"] {
            let env = [("CI_PIPELINE_EVENT", event), ci];
            assert!(branch(detached.path(), &env).is_err());
        }
    }

    #[test]
    fn a_detached_checkout_asks_for_the_variable() {
        let attached = checkout(false);
        assert_eq!(branch(attached.path(), &[]).unwrap(), "trunk");

        let detached = checkout(true);
        for env in [&[][..], &[("CI_COMMIT_BRANCH", " ")]] {
            let error = branch(detached.path(), env).unwrap_err().to_string();
            assert!(error.contains("Set SAMPO_RELEASE_BRANCH"), "{error}");
        }
    }
}
