use super::options::{Options, Signature};
use crate::distribute::distribute_from;
use crate::errors::{Result, SampoError};
use crate::forge::GITLAB_JOB_USER;
use crate::git::{config_value, credential_helper};
use crate::{Config, Forge, ForgeClient, ForgeKind, Token};
use reqwest::Url;
use std::collections::HashSet;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Where the credential helper of a git command finds the token.
const TOKEN_VARIABLE: &str = "SAMPO_GIT_TOKEN";

/// The repository a run works in, and the forge it writes to.
pub(super) struct Checkout<'a> {
    pub root: &'a Path,
    pub forge: Option<Forge>,
    token: Option<Token>,
    job_forge_only: bool,
}

impl<'a> Checkout<'a> {
    /// `job_forge_only` is [`Options::job_forge_only`](super::Options::job_forge_only).
    pub fn new(root: &'a Path, config: &Config, job_forge_only: bool) -> Self {
        let forge = if job_forge_only {
            Forge::of_ci_run(root, &Config::default())
        } else {
            Forge::of_ci_run(root, config)
        };
        let token = forge.as_ref().and_then(Forge::token);
        Self {
            root,
            forge,
            token,
            job_forge_only,
        }
    }

    /// The client of the forge, which writing needs a token for.
    pub fn client(&self) -> Result<ForgeClient> {
        self.client_to("write to")
    }

    /// Like [`Self::client`], to do something else: `action` completes "no token to …".
    pub fn client_to(&self, action: &str) -> Result<ForgeClient> {
        let forge = self.forge.clone().ok_or_else(|| {
            let fix = if self.job_forge_only {
                "the runner has to set GITHUB_REPOSITORY"
            } else {
                "set kind under [forge] in .sampo/config.toml, and url and repository if the origin remote does not give them (an instance under a path needs url)"
            };
            SampoError::Config(format!(
                "cannot tell which repository to use: {fix}"
            ))
        })?;
        if self.token.is_none() {
            let fix = if self.job_forge_only {
                "pass one in the github-token input, or in GITHUB_TOKEN".to_string()
            } else {
                format!("set {} in the environment", forge.kind.token_variables()[0])
            };
            return Err(SampoError::Forge(format!(
                "no token to {action} {} ({}): {fix}",
                forge.kind, forge.repository
            )));
        }
        Ok(ForgeClient::new(forge, self.token.clone()))
    }

    /// Sends the releases of `tags`, or of the tags at HEAD, to their channels. They are read where
    /// a run creates them. The GitHub Action has always read them where the configuration says.
    pub fn distribute(&self, options: &Options, tags: &[String]) -> Result<()> {
        let client = match options.signature {
            Signature::Cli => self
                .forge
                .clone()
                .map(|forge| ForgeClient::new(forge, self.token.clone())),
            Signature::GitHubAction => None,
        };
        distribute_from(client, self.root, options.dry_run, tags).map(drop)
    }

    /// Gives git the committer it lacks, `github-actions[bot]` on GitHub. The GitHub Action also
    /// replaces the one it has there.
    pub fn set_identity(&self, signature: Signature) -> Result<()> {
        let on_github = matches!(&self.forge, Some(forge) if forge.kind == ForgeKind::GitHub);
        let identity = if on_github {
            [
                ("user.name", "github-actions[bot]"),
                ("user.email", "github-actions[bot]@users.noreply.github.com"),
            ]
        } else {
            // A reserved domain, so that no forge takes the address for someone's account.
            [
                ("user.name", "Sampo"),
                ("user.email", "sampo@noreply.invalid"),
            ]
        };
        let replaces = on_github && signature == Signature::GitHubAction;
        // Half an identity is none: git refuses to commit with it.
        let is_missing = |(key, _): &(&str, &str)| config_value(self.root, key).is_none();
        if replaces || identity.iter().any(is_missing) {
            for (key, value) in identity {
                git(&["config", key, value], Some(self.root))?;
            }
        }
        Ok(())
    }

    /// Runs `work` on `branch`, created or moved to `start_point`, then goes back to what was
    /// checked out, for the steps that follow the run. Files that are untracked before `work` count
    /// as its changes with `takes_untracked` only.
    pub fn on_branch<T>(
        &self,
        branch: &str,
        start_point: &str,
        takes_untracked: bool,
        work: impl FnOnce(&Worktree) -> Result<T>,
    ) -> Result<T> {
        let start = head(self.root)?;
        git(&["checkout", "-B", branch, start_point], Some(self.root))?;
        let worktree = Worktree {
            root: self.root,
            left_out: if takes_untracked {
                None
            } else {
                Some(untracked(self.root)?)
            },
        };
        let error = match work(&worktree) {
            Ok(done) => return checkout(&start, self.root).map(|()| done),
            Err(error) => error,
        };
        // Git would carry the changes of an unfinished release over to where the run started.
        let returned = match worktree.has_changes() {
            Ok(false) => checkout(&start, self.root).is_ok(),
            _ => false,
        };
        if !returned {
            eprintln!("Warning: the checkout is left on {branch}. It was on {start}.");
        }
        Err(error)
    }

    /// Refuses a shallow clone. Git credits there every earlier change to the oldest commit it has,
    /// and the tags that say what is released are often missing, as is the commit where a PR
    /// started.
    pub fn check_history(&self) -> Result<()> {
        let shallow = output(&["rev-parse", "--is-shallow-repository"], self.root);
        if shallow.is_ok_and(|answer| answer.trim_ascii() == b"true") {
            return Err(SampoError::Git(
                "this checkout is a shallow clone, without the history and tags Sampo reads. Fetch them all, with GIT_DEPTH: 0 in GitLab CI, or fetch-depth: 0 on actions/checkout.".into(),
            ));
        }
        Ok(())
    }

    pub fn fetch(&self) -> Result<()> {
        let remote = self.remote_url(&["remote", "get-url", "origin"]);
        let mut command = self.authenticated(remote.as_ref().map(|(_, url)| url));
        command.args(["fetch", "origin", "--prune"]);
        run(&mut command, "git fetch origin --prune")
    }

    /// Pushes `refspec` to `origin`.
    pub fn push(&self, refspec: &str, force: bool) -> Result<()> {
        self.push_with(refspec, if force { &["--force"] } else { &[] })
    }

    /// Asks GitLab whether it takes a push, without making one. Its job token cannot push by
    /// default and its access tokens all expire, which has to show before a package is out: the
    /// first release of one gets no tag from a rerun. A protected tag is only refused later.
    pub fn check_push(&self) -> Result<()> {
        match &self.forge {
            Some(forge) if forge.kind == ForgeKind::GitLab => {
                self.push_with("HEAD:refs/tags/sampo-push-check", &["--dry-run", "--quiet"])
            }
            _ => Ok(()),
        }
    }

    fn push_with(&self, refspec: &str, flags: &[&str]) -> Result<()> {
        let action = ["git push origin", refspec]
            .iter()
            .chain(flags)
            .copied()
            .collect::<Vec<_>>()
            .join(" ");
        let remote = self.remote_url(&["remote", "get-url", "--push", "origin"]);
        run(
            &mut self.push_command(remote.as_ref(), refspec, flags),
            &action,
        )
        .map_err(
            |error| match (error, self.push_hint(remote.as_ref(), refspec)) {
                (SampoError::Git(message), Some(hint)) => {
                    SampoError::Git(format!("{message}. {hint}"))
                }
                (error, _) => error,
            },
        )
    }

    /// What to check when GitLab refuses a push made with Sampo's token.
    fn push_hint(&self, remote: Option<&(String, Url)>, refspec: &str) -> Option<&'static str> {
        let (written, url) = remote?;
        let is_ours = |user: Option<String>| {
            user.is_none_or(|user| user.is_empty() || user == GITLAB_JOB_USER)
        };
        if !is_ours(user_of(written)) || !is_ours(self.stored_user(url)) {
            return None;
        }
        match (self.token.as_ref()?, self.forge.as_ref()?.kind) {
            (Token::GitLabJob(_), _) => Some(
                "A job token can only push when its project allows it: set GITLAB_TOKEN to an access token, or turn on \"Allow Git push requests to the repository\" in the job token permissions of the project.",
            ),
            // A tag goes on its own once the check passed: the token is good, the tag protected.
            (Token::Access(_), ForgeKind::GitLab) if refspec.starts_with("HEAD:") => Some(
                "GITLAB_TOKEN may be expired or revoked, or lack the write_repository scope or the Developer role.",
            ),
            _ => None,
        }
    }

    fn push_command(
        &self,
        remote: Option<&(String, Url)>,
        refspec: &str,
        flags: &[&str],
    ) -> Command {
        let mut command = self.authenticated(remote.map(|(_, url)| url));
        // Git takes the credentials of a URL before any other, and GitLab CI leaves there a job
        // token that may not push. Any other user in it was put there to push as them.
        let target = match remote {
            Some((written, url)) if user_of(written).as_deref() == Some(GITLAB_JOB_USER) => {
                // The token can also come from a rule that rewrites URLs. The longest match wins,
                // so this one keeps the URL as it is.
                for rule in ["insteadOf", "pushInsteadOf"] {
                    command.args(["-c", &format!("url.{url}.{rule}={url}")]);
                }
                url.as_str()
            }
            _ => "origin",
        };
        command.args(["push", target, refspec]).args(flags);
        command
    }

    /// The URL of `origin` as `command` prints it, and without its credentials, when Sampo holds
    /// a token for it: `origin` is on the forge over HTTP. An SSH key is a choice, so it stays.
    fn remote_url(&self, command: &[&str]) -> Option<(String, Url)> {
        self.token.as_ref()?;
        let written = output(command, self.root).ok()?;
        let written = String::from_utf8_lossy(&written).trim().to_string();
        let url = self.forge.as_ref()?.http_remote(&written)?;
        Some((written, url))
    }

    /// A git command that answers with the token when `url` asks for credentials. A header the
    /// checkout set (`actions/checkout`) goes first, then the credentials git has stored.
    fn authenticated(&self, url: Option<&Url>) -> Command {
        let mut command = Command::new("git");
        command.current_dir(self.root);
        let (Some(url), Some(forge), Some(token)) = (url, &self.forge, &self.token) else {
            return command;
        };

        let key = format!("credential.{}.helper", forge.web_url);
        let user = token.git_user(forge.kind);
        let keeps_stored = self
            .stored_user(url)
            .is_some_and(|stored| stored != GITLAB_JOB_USER || user == GITLAB_JOB_USER);
        if !keeps_stored {
            // Forgets the other helpers, which would be told to store the token once it worked.
            command.args(["-c", &format!("{key}=")]);
        }
        command
            .args([
                "-c",
                &format!("{key}={}", credential_helper(user, TOKEN_VARIABLE)),
            ])
            .env(TOKEN_VARIABLE, token.secret());
        command
    }

    /// The user name git already has credentials for at `url`, without asking anyone.
    fn stored_user(&self, url: &Url) -> Option<String> {
        let mut child = Command::new("git")
            .current_dir(self.root)
            .args(["credential", "fill"])
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ASKPASS", "")
            // Without it, Git Credential Manager may open a window.
            .env("GCM_INTERACTIVE", "never")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        writeln!(child.stdin.take()?, "url={url}\n").ok()?;
        let output = child.wait_with_output().ok()?;
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .find_map(|line| line.strip_prefix("username=").map(str::to_string))
            .filter(|_| output.status.success())
    }
}

/// The files of a checkout, while a run changes them
pub(super) struct Worktree<'a> {
    root: &'a Path,
    /// The files that were untracked before the run, such as the artifacts of earlier CI jobs, when
    /// they are not its changes
    left_out: Option<HashSet<Vec<u8>>>,
}

impl Worktree<'_> {
    pub fn has_changes(&self) -> Result<bool> {
        let Some(left_out) = &self.left_out else {
            return is_dirty(&["status", "--porcelain"], self.root);
        };
        Ok(is_dirty(
            &["status", "--porcelain", "--untracked-files=no"],
            self.root,
        )? || !untracked(self.root)?.is_subset(left_out))
    }

    pub fn commit(&self, message: &str) -> Result<()> {
        match &self.left_out {
            None => git(&["add", "-A"], Some(self.root))?,
            Some(left_out) => {
                git(&["add", "-u"], Some(self.root))?;
                // Adding everything and removing these after would first read them all, and fail on
                // a cloned repository without a commit.
                add(untracked(self.root)?.difference(left_out), self.root)?;
            }
        }
        git(&["commit", "-m", message], Some(self.root))
    }
}

fn is_dirty(status: &[&str], cwd: &Path) -> Result<bool> {
    Ok(!output(status, cwd)?.trim_ascii().is_empty())
}

/// The paths git neither tracks nor ignores
fn untracked(cwd: &Path) -> Result<HashSet<Vec<u8>>> {
    let paths = output(&["ls-files", "--others", "--exclude-standard", "-z"], cwd)?;
    Ok(paths
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(<[u8]>::to_vec)
        .collect())
}

/// Stage `paths`, given on the standard input for they can be many, and taken literally
fn add<'a>(paths: impl Iterator<Item = &'a Vec<u8>>, cwd: &Path) -> Result<()> {
    let mut child = Command::new("git")
        .args(["update-index", "--add", "-z", "--stdin"])
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .spawn()?;
    let mut input = Vec::new();
    for path in paths {
        input.extend_from_slice(path);
        input.push(0);
    }
    // When git stops early, its status says more than the broken pipe.
    let written = child
        .stdin
        .take()
        .map_or(Ok(()), |mut stdin| stdin.write_all(&input));
    let status = child.wait()?;
    if !status.success() {
        return Err(SampoError::Git(format!(
            "git update-index failed with status {status}"
        )));
    }
    Ok(written?)
}

fn user_of(url: &str) -> Option<String> {
    Url::parse(url).ok().map(|url| url.username().to_string())
}

fn run(command: &mut Command, action: &str) -> Result<()> {
    let status = command.status()?;
    if !status.success() {
        return Err(SampoError::Git(format!(
            "{action} failed with status {status}"
        )));
    }
    Ok(())
}

/// What is checked out: a branch, or a commit when `HEAD` is detached
fn head(cwd: &Path) -> Result<String> {
    match output(&["symbolic-ref", "--quiet", "--short", "HEAD"], cwd) {
        Ok(branch) => Ok(String::from_utf8_lossy(&branch).trim().to_string()),
        Err(_) => rev_parse("HEAD", cwd),
    }
}

/// Go back to what [`head`] returned
fn checkout(head: &str, cwd: &Path) -> Result<()> {
    git(
        &["-c", "advice.detachedHead=false", "checkout", head],
        Some(cwd),
    )
}

/// Execute git commands with error handling
pub(super) fn git(args: &[&str], cwd: Option<&Path>) -> Result<()> {
    let mut cmd = Command::new("git");
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    run(&mut cmd, &format!("git {}", args.join(" ")))
}

/// Run a git command and return its standard output
pub(super) fn output(args: &[&str], cwd: &Path) -> Result<Vec<u8>> {
    let output = Command::new("git").args(args).current_dir(cwd).output()?;

    if !output.status.success() {
        return Err(SampoError::Git(format!(
            "git {} failed with status {}: {}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    Ok(output.stdout)
}

/// The object ID a revision names, such as `HEAD~1^{tree}`
pub(super) fn rev_parse(revision: &str, cwd: &Path) -> Result<String> {
    let stdout = output(&["rev-parse", revision], cwd)?;
    Ok(String::from_utf8_lossy(&stdout).trim().to_string())
}

const MISSING_MODE: &str = "000000";
const SUBMODULE_MODE: &str = "160000";

/// A file a commit changed, as a tree entry on top of its parent's tree
#[derive(Debug, PartialEq, Eq)]
pub(super) struct FileChange {
    pub path: String,
    pub mode: String,
    /// The object the path now holds, or `None` when the commit deleted it
    pub object: Option<String>,
}

impl FileChange {
    /// A submodule entry points at a commit, which a tree takes by ID, not at a blob.
    pub(super) fn is_submodule(&self) -> bool {
        self.mode == SUBMODULE_MODE
    }

    /// The `type` of the tree entry: a submodule is a `commit`, anything else a `blob`
    pub(super) fn tree_type(&self) -> &'static str {
        if self.is_submodule() {
            "commit"
        } else {
            "blob"
        }
    }
}

/// The files `HEAD` changed from its parent. Renames come back as a deletion and an addition, which
/// is how a tree records them.
pub(super) fn head_changes(cwd: &Path) -> Result<Vec<FileChange>> {
    let raw = output(
        &["diff-tree", "-r", "-z", "--no-renames", "HEAD~1", "HEAD"],
        cwd,
    )?;
    parse_diff_tree(&raw)
}

/// Parse `git diff-tree -r -z --no-renames` output, where each change is
/// `:<old mode> <new mode> <old id> <new id> <status>` and its path, each ended by a NUL.
fn parse_diff_tree(raw: &[u8]) -> Result<Vec<FileChange>> {
    let malformed =
        |what: &str| SampoError::Git(format!("Unexpected git diff-tree output: {}", what));

    let mut fields = raw
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty());
    let mut changes = Vec::new();
    while let Some(header) = fields.next() {
        let header = String::from_utf8_lossy(header);
        let path = fields
            .next()
            .ok_or_else(|| malformed(&format!("no path after `{}`", header)))?;
        let path =
            String::from_utf8(path.to_vec()).map_err(|_| malformed("a path is not UTF-8"))?;
        let parts: Vec<&str> = header.trim_start_matches(':').split(' ').collect();
        let [old_mode, new_mode, _, new_object, _] = parts[..] else {
            return Err(malformed(&format!("`{}`", header)));
        };
        let deleted = new_mode == MISSING_MODE;
        changes.push(FileChange {
            path,
            mode: if deleted { old_mode } else { new_mode }.to_string(),
            object: (!deleted).then(|| new_object.to_string()),
        });
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkout_on(root: &Path, kind: ForgeKind, token: Option<Token>) -> Checkout<'_> {
        let forge = Forge {
            kind,
            web_url: "https://git.example.com".into(),
            api_url: "https://git.example.com/api".into(),
            repository: "owner/repo".into(),
        };
        Checkout {
            root,
            forge: Some(forge),
            token,
            job_forge_only: false,
        }
    }

    #[test]
    fn a_client_needs_a_forge_and_a_token() {
        let root = Path::new(".");
        let no_forge = |job_forge_only| Checkout {
            root,
            forge: None,
            token: None,
            job_forge_only,
        };
        let error = |checkout: &Checkout| checkout.client().err().unwrap().to_string();
        let no_section = error(&no_forge(false));
        assert!(
            no_section.contains("set kind under [forge]"),
            "{no_section}"
        );
        let no_job_forge = error(&no_forge(true));
        assert!(
            no_job_forge.contains("GITHUB_REPOSITORY") && !no_job_forge.contains("[forge]"),
            "{no_job_forge}"
        );
        let no_token = error(&checkout_on(root, ForgeKind::Forgejo, None));
        assert!(no_token.contains("set FORGEJO_TOKEN"), "{no_token}");
        let no_job_token = error(&Checkout {
            job_forge_only: true,
            ..checkout_on(root, ForgeKind::Gitea, None)
        });
        assert!(no_job_token.contains("github-token"), "{no_job_token}");

        let token = Some(Token::Access("token".into()));
        assert!(
            checkout_on(root, ForgeKind::Forgejo, token)
                .client()
                .is_ok()
        );
    }

    #[test]
    fn an_unfinished_release_stays_on_its_branch() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let run = |args: &[&str]| git(args, Some(root)).unwrap();
        run(&["init", "--quiet", "--initial-branch", "main"]);
        run(&["config", "user.name", "Test"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "commit.gpgsign", "false"]);
        run(&["config", "core.hooksPath", "/dev/null"]);
        run(&["commit", "--quiet", "--allow-empty", "--message", "init"]);

        let checkout = checkout_on(root, ForgeKind::Forgejo, None);
        let fail = |is_dirty: bool| {
            let work = |_: &Worktree| -> Result<()> {
                if is_dirty {
                    std::fs::write(root.join("CHANGELOG.md"), "half")?;
                }
                Err(SampoError::Release("first".into()))
            };
            let error = checkout.on_branch("release/main", "main", false, work);
            assert!(matches!(error, Err(SampoError::Release(_))), "{error:?}");
            head(root).unwrap()
        };
        std::fs::write(root.join("artifact"), "built before").unwrap();
        assert_eq!(fail(false), "main");
        assert_eq!(fail(true), "release/main");
        assert!(root.join("CHANGELOG.md").exists());
    }

    #[test]
    fn only_the_action_on_github_replaces_the_identity_of_the_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        git(&["init", "--quiet"], Some(root)).unwrap();
        git(&["config", "user.name", "Release Bot"], Some(root)).unwrap();
        git(&["config", "user.email", "bot@example.com"], Some(root)).unwrap();
        let name_after = |kind, signature| {
            checkout_on(root, kind, None)
                .set_identity(signature)
                .unwrap();
            config_value(root, "user.name").unwrap()
        };
        let action = Signature::GitHubAction;
        assert_eq!(name_after(ForgeKind::GitHub, Signature::Cli), "Release Bot");
        assert_eq!(name_after(ForgeKind::Forgejo, action), "Release Bot");
        assert_eq!(name_after(ForgeKind::GitHub, action), "github-actions[bot]");
    }

    #[test]
    fn head_changes_lists_what_the_commit_changed_as_tree_entries() {
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let run = |args: &[&str]| git(args, Some(dir)).unwrap();
        run(&["init", "-q"]);
        run(&["config", "user.name", "Test"]);
        run(&["config", "user.email", "test@example.com"]);
        // The user's own git configuration must not sign the commits or run their hooks.
        run(&["config", "commit.gpgsign", "false"]);
        run(&["config", "core.hooksPath", "/dev/null"]);
        std::fs::write(dir.join("old changeset.md"), "changeset\n").unwrap();
        std::fs::write(dir.join("Cargo.toml"), "version = \"1.0.0\"\n").unwrap();
        std::fs::write(dir.join("run.sh"), "echo run\n").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-q", "-m", "base"]);

        run(&["mv", "old changeset.md", "new changeset.md"]);
        std::fs::write(dir.join("Cargo.toml"), "version = \"1.1.0\"\n").unwrap();
        run(&["add", "Cargo.toml"]);
        run(&["update-index", "--chmod=+x", "run.sh"]);
        run(&["commit", "-q", "-m", "release"]);

        let mut changes = head_changes(dir).unwrap();
        changes.sort_by(|a, b| a.path.cmp(&b.path));

        let blob = |path: &str| Some(rev_parse(&format!("HEAD:{path}"), dir).unwrap());
        let change = |path: &str, mode: &str, object: Option<String>| FileChange {
            path: path.to_string(),
            mode: mode.to_string(),
            object,
        };
        assert_eq!(
            changes,
            vec![
                change("Cargo.toml", "100644", blob("Cargo.toml")),
                change("new changeset.md", "100644", blob("new changeset.md")),
                change("old changeset.md", "100644", None),
                change("run.sh", "100755", blob("run.sh")),
            ]
        );
    }

    #[test]
    fn only_a_submodule_is_a_commit_in_the_tree() {
        let change = |mode: &str| FileChange {
            path: "path".to_string(),
            mode: mode.to_string(),
            object: Some("abc".to_string()),
        };
        assert_eq!(change("160000").tree_type(), "commit");
        for mode in ["100644", "100755", "120000"] {
            assert_eq!(change(mode).tree_type(), "blob");
        }
    }
}
