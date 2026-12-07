//! Updates a git repository that serves as a package index, such as a Homebrew tap.

use crate::adapters::spawn_error;
use crate::errors::{Result, SampoError};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

/// A shallow clone in a temporary directory. Commands that reach the remote run there and never
/// in the workspace, whose git configuration may hold the workflow's own credentials
/// (`actions/checkout` stores its token as an `http.extraheader`).
pub(super) struct Checkout {
    dir: TempDir,
    url: String,
    config: Vec<(String, String)>,
    /// Named when a push fails, as an HTTP remote was given no token.
    missing_token: Option<String>,
}

impl Checkout {
    /// Authenticates with the token in `token_variable` when it is set, and with git's own
    /// credentials otherwise.
    pub fn clone(url: &str, token_variable: &str) -> Result<Self> {
        let has_token = std::env::var(token_variable).is_ok_and(|token| !token.is_empty());
        let checkout = Self {
            dir: tempfile::tempdir()?,
            url: url.to_string(),
            config: token_config(url, has_token.then_some(token_variable)),
            missing_token: (!has_token && http_origin(url).is_some())
                .then(|| token_variable.to_string()),
        };
        // No `--branch`: it fails on an empty repository, which a new tap is.
        run(
            checkout
                .git(checkout.dir.path())
                .args(["clone", "--quiet", "--depth", "1", "--", url, "repo"]),
            &format!("git clone of {url}"),
        )?;
        Ok(checkout)
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    pub fn read(&self, file: &str) -> Option<String> {
        fs::read_to_string(self.path().join(file)).ok()
    }

    /// Commits and pushes `files` when they change the repository, and returns whether anything
    /// was pushed. `identity` comes from [`identity`].
    pub fn push(&self, files: &[(&str, &str)], message: &str, identity: &[String]) -> Result<bool> {
        let repo = self.path();
        for (file, contents) in files {
            let target = repo.join(file);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(target, contents)?;
        }
        let paths = files.iter().map(|(file, _)| *file);

        run(
            self.git(&repo).args(["add", "--"]).args(paths.clone()),
            "git add",
        )?;
        // `git commit` fails on an unchanged tree, so the status decides.
        let status = run(
            self.git(&repo)
                .args(["status", "--porcelain", "--"])
                .args(paths),
            "git status",
        )?;
        if status.stdout.is_empty() {
            return Ok(false);
        }

        run(
            self.git(&repo)
                .args(identity)
                .args(["commit", "--quiet", "-m", message]),
            "git commit",
        )?;
        // The branch is the remote's default one, or git's own on an empty repository.
        let branch = run(
            self.git(&repo).args(["symbolic-ref", "--short", "HEAD"]),
            "git symbolic-ref",
        )?;
        let branch = String::from_utf8_lossy(&branch.stdout);
        run(
            self.git(&repo).args([
                "push",
                "--quiet",
                "origin",
                &format!("HEAD:refs/heads/{}", branch.trim()),
            ]),
            &format!("git push to {}", self.url),
        )
        .map_err(|error| match (&self.missing_token, error) {
            (Some(variable), SampoError::Git(message)) => SampoError::Git(format!(
                "{message}. Set {variable} to a token with write access to the repository"
            )),
            (_, error) => error,
        })?;
        Ok(true)
    }

    fn git(&self, dir: &Path) -> Command {
        let mut command = Command::new("git");
        let inherited = std::env::var("GIT_CONFIG_COUNT")
            .ok()
            .and_then(|count| count.parse().ok())
            .unwrap_or(0);
        command
            .current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .envs(config_env(inherited, &self.config));
        command
    }
}

fn config_env(inherited: usize, config: &[(String, String)]) -> Vec<(String, String)> {
    let mut env = Vec::new();
    for (offset, (key, value)) in config.iter().enumerate() {
        let index = inherited + offset;
        env.push((format!("GIT_CONFIG_KEY_{index}"), key.clone()));
        env.push((format!("GIT_CONFIG_VALUE_{index}"), value.clone()));
    }
    if !config.is_empty() {
        env.push((
            "GIT_CONFIG_COUNT".to_string(),
            (inherited + config.len()).to_string(),
        ));
    }
    env
}

fn http_origin(url: &str) -> Option<String> {
    reqwest::Url::parse(url)
        .ok()
        .filter(|parsed| matches!(parsed.scheme(), "http" | "https"))
        .map(|parsed| parsed.origin().ascii_serialization())
}

/// The token stays in the environment, where the helper reads it, so it reaches no argument,
/// URL, or file. The empty values clear the user's stored credential and `Authorization`
/// header for this remote, which would win over the token otherwise.
fn token_config(url: &str, variable: Option<&str>) -> Vec<(String, String)> {
    let (Some(variable), Some(origin)) = (variable, http_origin(url)) else {
        return Vec::new();
    };

    let helper = format!("credential.{origin}.helper");
    vec![
        (helper.clone(), String::new()),
        (
            helper,
            format!(
                "!f() {{ test \"$1\" = get && printf 'username=x-access-token\\npassword=%s\\n' \"${variable}\"; }}; f"
            ),
        ),
        (format!("http.{url}.extraheader"), String::new()),
    ]
}

/// The `-c` options carrying the committer identity of `workspace` to a commit made elsewhere.
pub(super) fn identity(workspace: &Path) -> Vec<String> {
    ["user.name", "user.email"]
        .into_iter()
        .filter_map(|key| {
            let output = Command::new("git")
                .current_dir(workspace)
                .args(["config", "--get", key])
                .output()
                .ok()?;
            let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
            (output.status.success() && !value.is_empty())
                .then(|| ["-c".to_string(), format!("{key}={value}")])
        })
        .flatten()
        .collect()
}

pub(super) fn run(command: &mut Command, action: &str) -> Result<Output> {
    let output = command.output().map_err(|e| {
        spawn_error(e, || {
            SampoError::Git("git not found in PATH; install git to distribute releases".into())
        })
    })?;
    if !output.status.success() {
        return Err(SampoError::Git(format!(
            "{action} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAP: &str = "https://github.com/owner/homebrew-tap.git";

    fn tap_git(token: bool, user_config: &str) -> (Checkout, Command) {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
            url: TAP.to_string(),
            config: token_config(TAP, token.then_some("SAMPO_TEST_TAP_TOKEN")),
            missing_token: None,
        };
        let global = checkout.dir.path().join("gitconfig");
        fs::write(&global, user_config).unwrap();
        let mut git = checkout.git(checkout.dir.path());
        git.env("GIT_CONFIG_GLOBAL", global)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("SAMPO_TEST_TAP_TOKEN", "s3cret");
        (checkout, git)
    }

    #[test]
    #[cfg(unix)]
    fn the_token_answers_for_its_host_only_and_stays_out_of_the_configuration() {
        use std::io::Write;
        use std::process::Stdio;

        let stored = "[credential]\n\thelper = \"!f() { echo username=stored; echo password=stored; }; f\"\n";
        let credential_for = |url: &str| {
            let (checkout, mut git) = tap_git(true, stored);
            assert!(
                checkout
                    .config
                    .iter()
                    .all(|(_, value)| !value.contains("s3cret")),
                "{:?}",
                checkout.config
            );
            let mut child = git
                .args(["credential", "fill"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            writeln!(child.stdin.take().unwrap(), "url={url}\n").unwrap();
            String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
        };

        let own = credential_for(TAP);
        assert!(
            own.contains("username=x-access-token") && own.contains("password=s3cret"),
            "{own}"
        );
        let other = credential_for("https://example.com/owner/repo.git");
        assert!(
            other.contains("password=stored") && !other.contains("s3cret"),
            "{other}"
        );
    }

    #[test]
    fn a_host_wide_authorization_header_does_not_reach_the_tap() {
        // What `actions/checkout` leaves behind when it persists its token globally.
        let persisted =
            "[http \"https://github.com/\"]\n\textraheader = AUTHORIZATION: basic xxx\n";
        let header = |token: bool| {
            let (_checkout, mut git) = tap_git(token, persisted);
            let output = git
                .args(["config", "--get-urlmatch", "http.extraheader", TAP])
                .output()
                .unwrap();
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        };

        assert_eq!(header(false), "AUTHORIZATION: basic xxx");
        assert_eq!(header(true), "");
    }

    #[test]
    fn the_configuration_is_numbered_after_what_the_environment_carries() {
        let config = [
            ("a.b".to_string(), "1".to_string()),
            ("c.d".to_string(), String::new()),
        ];
        let env = config_env(1, &config);
        let env: Vec<(&str, &str)> = env
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();

        assert_eq!(
            env,
            [
                ("GIT_CONFIG_KEY_1", "a.b"),
                ("GIT_CONFIG_VALUE_1", "1"),
                ("GIT_CONFIG_KEY_2", "c.d"),
                ("GIT_CONFIG_VALUE_2", ""),
                ("GIT_CONFIG_COUNT", "3"),
            ]
        );
        assert!(config_env(1, &[]).is_empty());
    }

    #[test]
    fn no_token_or_no_http_remote_leaves_git_to_its_own_credentials() {
        assert!(token_config(TAP, None).is_empty());
        for url in [
            "git@github.com:o/r.git",
            "ssh://git@github.com/o/r.git",
            "file:///tmp/tap.git",
        ] {
            assert!(token_config(url, Some("SAMPO_TEST_TAP_TOKEN")).is_empty());
        }
    }
}
