//! Updates a git repository that serves as a package index, such as a Homebrew tap.

use super::run;
use crate::errors::{Result, SampoError};
use semver::Version;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::{NamedTempFile, TempDir};

/// The environment variable that authenticates against a remote, when it is set. Git's own
/// credentials do otherwise.
#[derive(Clone, Copy)]
pub(super) enum Credential {
    Token(&'static str),
    SshKey(&'static str),
}

impl Credential {
    fn variable(self) -> &'static str {
        match self {
            Self::Token(variable) | Self::SshKey(variable) => variable,
        }
    }

    fn value(self) -> Option<String> {
        std::env::var(self.variable())
            .ok()
            .filter(|value| !value.trim().is_empty())
    }
}

pub(super) struct Manifest<'a> {
    pub url: &'a str,
    pub credential: Credential,
    /// The remote's default branch when `None`.
    pub branch: Option<&'a str>,
    /// Paths and contents. The first file is the one that declares the version.
    pub files: &'a [(&'a str, &'a str)],
    pub declared_version: fn(&str) -> Option<&str>,
    pub version: &'a str,
    pub message: &'a str,
}

impl Manifest<'_> {
    /// Returns whether the repository changed, and what happened in words.
    pub fn push(&self, identity: &[String]) -> Result<(bool, String)> {
        let checkout = Checkout::clone(self.url, self.credential)?;
        // An older release, distributed late, must not take the repository backwards.
        let current = self.files.first().and_then(|(path, _)| checkout.read(path));
        if let Some(current) = current.as_deref().and_then(self.declared_version)
            && let (Ok(current), Ok(new)) = (Version::parse(current), Version::parse(self.version))
            && current > new
        {
            return Ok((
                false,
                format!("left alone, as it already holds the newer {current}"),
            ));
        }

        Ok(
            if checkout.push(self.files, self.message, identity, self.branch)? {
                let paths: Vec<&str> = self.files.iter().map(|(path, _)| *path).collect();
                (true, format!("pushed {}", paths.join(" and ")))
            } else {
                (false, "already up to date".to_string())
            },
        )
    }
}

/// A shallow clone in a temporary directory. Commands that reach the remote run there and never
/// in the workspace, whose git configuration may hold the workflow's own credentials
/// (`actions/checkout` stores its token as an `http.extraheader`).
struct Checkout {
    dir: TempDir,
    url: String,
    config: Vec<(String, String)>,
    /// Kept until the checkout goes, as it holds the private key `ssh_command` names.
    _ssh_key: Option<NamedTempFile>,
    ssh_command: Option<String>,
    hint: Option<String>,
}

impl Checkout {
    fn clone(url: &str, credential: Credential) -> Result<Self> {
        let value = credential.value();
        let variable = credential.variable();
        let mut checkout = Self {
            dir: tempfile::tempdir()?,
            url: url.to_string(),
            config: Vec::new(),
            _ssh_key: None,
            ssh_command: None,
            hint: None,
        };
        match (credential, value) {
            (Credential::Token(_), Some(_)) => checkout.config = token_config(url, variable),
            (Credential::Token(_), None) if http_origin(url).is_some() => {
                checkout.hint = Some(format!(
                    "Set {variable} to a token with write access to the repository"
                ));
            }
            (Credential::Token(_), None) => {}
            (Credential::SshKey(_), Some(key)) => {
                let file = ssh_key_file(&key)?;
                checkout.ssh_command = Some(ssh_command(file.path()));
                checkout._ssh_key = Some(file);
            }
            (Credential::SshKey(_), None) => {
                checkout.hint = Some(format!(
                    "Set {variable} to an SSH private key with write access to the repository"
                ));
            }
        }
        // No `--branch`: it fails on an empty repository, which a new tap is.
        let cloned = run(
            checkout
                .git(checkout.dir.path())
                .args(["clone", "--quiet", "--depth", "1", "--", url, "repo"]),
            &format!("git clone of {url}"),
        );
        // An HTTP remote is read without a token, while SSH needs its key from the clone on.
        match credential {
            Credential::Token(_) => cloned?,
            Credential::SshKey(_) => checkout.hinted(cloned)?,
        };
        Ok(checkout)
    }

    fn hinted<T>(&self, result: Result<T>) -> Result<T> {
        result.map_err(|error| match (&self.hint, error) {
            (Some(hint), SampoError::Distribute(message)) => {
                SampoError::Distribute(format!("{message}. {hint}"))
            }
            (_, error) => error,
        })
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn read(&self, file: &str) -> Option<String> {
        fs::read_to_string(self.path().join(file)).ok()
    }

    fn push(
        &self,
        files: &[(&str, &str)],
        message: &str,
        identity: &[String],
        branch: Option<&str>,
    ) -> Result<bool> {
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
        let branch = match branch {
            Some(branch) => branch.to_string(),
            // The remote's default branch, or git's own on an empty repository.
            None => {
                let head = run(
                    self.git(&repo).args(["symbolic-ref", "--short", "HEAD"]),
                    "git symbolic-ref",
                )?;
                String::from_utf8_lossy(&head.stdout).trim().to_string()
            }
        };
        self.hinted(run(
            self.git(&repo).args([
                "push",
                "--quiet",
                "origin",
                &format!("HEAD:refs/heads/{branch}"),
            ]),
            &format!("git push to {}", self.url),
        ))?;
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
        if let Some(ssh_command) = &self.ssh_command {
            command.env("GIT_SSH_COMMAND", ssh_command);
        }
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
fn token_config(url: &str, variable: &str) -> Vec<(String, String)> {
    let Some(origin) = http_origin(url) else {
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

/// A key pasted into a CI secret may come with CRLF line ends or without its last newline, and
/// ssh refuses both.
fn ssh_key_file(key: &str) -> Result<NamedTempFile> {
    // Created for its owner alone, which ssh requires of a private key.
    let mut file = NamedTempFile::new()?;
    for line in key.trim().lines() {
        writeln!(file, "{}", line.trim_end())?;
    }
    file.flush()?;
    Ok(file)
}

/// `accept-new` trusts the host a runner meets for the first time, and still refuses a host
/// whose known key changed.
fn ssh_command(key: &Path) -> String {
    format!(
        "ssh -i '{}' -o IdentitiesOnly=yes -o StrictHostKeyChecking=accept-new",
        key.display().to_string().replace('\'', "'\\''")
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    const TAP: &str = "https://github.com/owner/homebrew-tap.git";

    fn tap_git(token: bool, user_config: &str) -> (Checkout, Command) {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
            url: TAP.to_string(),
            config: if token {
                token_config(TAP, "SAMPO_TEST_TAP_TOKEN")
            } else {
                Vec::new()
            },
            _ssh_key: None,
            ssh_command: None,
            hint: None,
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
    #[cfg(unix)]
    fn the_ssh_command_names_any_key_path_as_one_argument() {
        let key = Path::new("/tmp/a b'c $HOME/key");
        let command = ssh_command(key);
        let arguments = command.strip_prefix("ssh ").unwrap();

        let output = Command::new("sh")
            .args(["-c", &format!("set -- {arguments}; printf '%s' \"$2\"")])
            .output()
            .unwrap();

        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "/tmp/a b'c $HOME/key"
        );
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
    fn a_remote_that_is_not_http_leaves_git_to_its_own_credentials() {
        for url in [
            "git@github.com:o/r.git",
            "ssh://git@github.com/o/r.git",
            "file:///tmp/tap.git",
        ] {
            assert!(token_config(url, "SAMPO_TEST_TAP_TOKEN").is_empty());
        }
    }
}
