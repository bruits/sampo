use super::git::{Checkout, output, rev_parse};
use super::options::Options;
use crate::Config;
use crate::check::{ChangesetCheck, ChangesetFile, is_release_request};
use crate::errors::{Result, SampoError};
use crate::forge::{CommentOutcome, ForgeClient, is_agit_branch};
use crate::git::job_branch;
use serde_json::Value;
use std::path::Path;

/// Not the GitHub App's, so that a repository which has both gets a comment from each.
const COMMENT_MARKER: &str = "<!-- sampo-ci:changeset-check -->";
const CHANGESETS_DIR: &str = ".sampo/changesets/";

/// Says which changesets a change request adds, in the log and in a comment on it.
///
/// The job can hold a token that writes to the repository while the change request comes from
/// anyone, as under `pull_request_target`. So this reads what the change request adds as text,
/// through the API or git, and never checks it out, builds it, or runs any of it. The
/// configuration comes from the checkout the job already has.
pub(super) fn check(checkout: Checkout, options: &Options, config: &Config) -> Result<()> {
    run_check(checkout, options, config).map_err(|error| match error {
        SampoError::Forge(message) => SampoError::Forge(printable(&message)),
        SampoError::Git(message) => SampoError::Git(printable(&message)),
        SampoError::Changeset(message) => SampoError::Changeset(printable(&message)),
        error => error,
    })
}

fn run_check(mut checkout: Checkout, options: &Options, config: &Config) -> Result<()> {
    let ci = CiRequest::from_env(&|name| std::env::var(name).ok().filter(|v| !v.is_empty()));
    // A fork's pipeline on GitLab runs in the fork, where the merge request is not.
    if let (Some(forge), Some(repository)) = (&mut checkout.forge, &ci.repository) {
        forge.repository.clone_from(repository);
    }
    let directory = changesets_directory(checkout.root)?;

    let from_forge = options
        .pull_request
        .or(ci.number)
        .map(|number| {
            let client = checkout.client_to("read the PR on")?;
            let request = read_from_forge(&client, number, &directory)?;
            Ok((request, client, number))
        })
        .transpose();
    // The checkout is the target branch, or may not be the PR the option names.
    let only_on_forge = ci.is_on_target || options.pull_request.is_some();
    let (request, commentable) = match from_forge {
        Ok(Some((request, client, number))) => (request, Some((client, number))),
        Ok(None) => (read_from_git(&checkout, &ci, config, &directory)?, None),
        Err(error) if only_on_forge => return Err(error),
        Err(error) => {
            let error = printable(&error.to_string());
            eprintln!("{error}. Sampo reads the changesets from git, and leaves no comment.");
            (read_from_git(&checkout, &ci, config, &directory)?, None)
        }
    };

    if request.is_release {
        println!("This is a release PR, which adds no changeset.");
        return Ok(());
    }
    let check = ChangesetCheck::new(&request.files, &config.changesets_tags);
    // A malformed one fails the job in any case.
    let can_be_ignored = !options.require_changeset && check.issues.is_empty();
    let text = check.comment(can_be_ignored);
    println!("{}", printable(&text));
    match commentable {
        Some(_) if options.dry_run => println!("Dry-run: the PR gets no comment."),
        Some((client, number)) => {
            // The check has its answer by now, and the log shows it. A comment that fails is no
            // reason to fail the job: a fork's token often cannot write one.
            match client.upsert_comment(number, COMMENT_MARKER, &text) {
                Ok(CommentOutcome::Created) => println!("The PR has a new comment."),
                Ok(CommentOutcome::Updated) => println!("The comment on the PR is updated."),
                Ok(CommentOutcome::Unchanged) => println!("The comment on the PR is up to date."),
                Err(error) => {
                    eprintln!("The PR gets no comment: {error}")
                }
            }
        }
        None => {}
    }

    // A malformed changeset stops the next release for everyone, or loses its change, so it fails
    // with or without `require_changeset`.
    if !check.issues.is_empty() {
        let paths: Vec<&str> = check
            .issues
            .iter()
            .map(|issue| issue.path.as_str())
            .collect();
        return Err(SampoError::Changeset(format!(
            "{} cannot be used, see above",
            paths.join(", ")
        )));
    }
    if options.require_changeset && !check.has_changeset() {
        return Err(SampoError::Changeset(
            "the PR adds no changeset. Run `sampo add`, and commit the file it creates.".into(),
        ));
    }
    Ok(())
}

/// What the check needs to know of a change request.
struct Request {
    is_release: bool,
    files: Vec<ChangesetFile>,
}

fn read_from_forge(client: &ForgeClient, number: u64, directory: &str) -> Result<Request> {
    let details = client.change_request(number)?;
    // Sampo pushes the release branch to the repository itself. A fork can take its name, or copy
    // its text, to get past the check.
    let is_release = !details.from_fork && is_release_request(&details.head_branch, &details.body);
    let mut files = Vec::new();
    if !is_release {
        for path in client.added_files(number, directory)? {
            if is_changeset(&path, directory) {
                let content = client.file_at(&path, &details.head_commit)?;
                // Both end up in the log and the comment.
                files.push(ChangesetFile {
                    path: client.redacted(&path),
                    content: client.redacted(&content),
                });
            }
        }
    }
    Ok(Request { is_release, files })
}

fn read_from_git(
    checkout: &Checkout,
    ci: &CiRequest,
    config: &Config,
    directory: &str,
) -> Result<Request> {
    // Without a change request, the branch of the job is all there is to go by.
    let head_branch = match &ci.head_branch {
        None if ci.number.is_none() => job_branch(),
        branch => branch.clone(),
    };
    if !ci.from_fork && is_release_request(&head_branch.unwrap_or_default(), &ci.body) {
        return Ok(Request {
            is_release: true,
            files: Vec::new(),
        });
    }

    let root = checkout.root;
    // A merged results pipeline checks out a merge with the target branch.
    let head = ci.head_commit.as_deref().unwrap_or("HEAD");
    let base = match &ci.merge_base {
        Some(base) => {
            if rev_parse(&format!("{base}^{{commit}}"), root).is_err() {
                checkout.check_history()?;
            }
            base.clone()
        }
        None => {
            // The commit both branches share may be missing from a shallow clone, or git may find
            // an older one. No front end gets around it here, whatever `accept_any_checkout` says:
            // that is for the runs that already accepted it.
            checkout.check_history()?;
            let target = ci.base_branch.as_deref().unwrap_or(config.default_branch());
            merge_base(target, head, root)?
        }
    };
    let range = [base.as_str(), head];
    let changed = output(
        &[
            &[
                "diff",
                "--name-only",
                "-z",
                "--find-renames",
                "--diff-filter=A",
            ],
            &range[..],
            // A changeset moved in from elsewhere is added, and git has to be blind to its old
            // place to say so.
            &["--", CHANGESETS_DIR],
        ]
        .concat(),
        root,
    )?;
    let files = changed
        .split(|byte| *byte == 0)
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .filter(|path| is_changeset(path, directory))
        .map(|path| {
            let content = output(&["cat-file", "blob", &format!("{head}:{path}")], root)?;
            Ok(ChangesetFile {
                path,
                content: String::from_utf8_lossy(&content).into_owned(),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Request {
        is_release: false,
        files,
    })
}

/// The commit `head` started from on the branch `target`, which a CI often only has as a
/// remote-tracking one.
fn merge_base(target: &str, head: &str, root: &Path) -> Result<String> {
    let commit = [format!("refs/remotes/origin/{target}"), format!("refs/heads/{target}")]
        .iter()
        .find_map(|name| rev_parse(name, root).ok())
        .ok_or_else(|| {
            SampoError::Git(format!(
                "this checkout does not have the branch {target}, which the changesets are compared with. Fetch it first, with `git fetch origin {target}:refs/remotes/origin/{target}`."
            ))
        })?;
    let base = output(&["merge-base", &commit, head], root)?;
    Ok(String::from_utf8_lossy(&base).trim().to_string())
}

/// The directory of the changesets, from the root of the repository as forges and git write it.
fn changesets_directory(root: &Path) -> Result<String> {
    let prefix = output(&["rev-parse", "--show-prefix"], root)?;
    let prefix = String::from_utf8_lossy(&prefix);
    Ok(format!("{}{CHANGESETS_DIR}", prefix.trim_end_matches('\n')))
}

/// Whether a release would read `path`: it looks at the Markdown files of the directory alone.
fn is_changeset(path: &str, directory: &str) -> bool {
    path.strip_prefix(directory)
        .is_some_and(|name| name.ends_with(".md") && !name.contains('/'))
}

/// `text` made safe for a job log. A runner obeys `::command::` at the start of a line and
/// `##[command]` anywhere, and the text can come from a fork.
fn printable(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace("##[", "# #[");
    let lines: Vec<String> = text
        .split('\n')
        .map(|line| {
            let line = line.replace(|c: char| c.is_control() && c != '\t', " ");
            if line.trim_start().starts_with("::") {
                format!("\\{}", line.trim_start())
            } else {
                line
            }
        })
        .collect();
    lines.join("\n")
}

/// The change request of a pipeline, as its CI describes it.
#[derive(Debug, Default, PartialEq, Eq)]
struct CiRequest {
    number: Option<u64>,
    /// The repository the change request goes to, when it may not be the job's.
    repository: Option<String>,
    head_branch: Option<String>,
    base_branch: Option<String>,
    body: String,
    from_fork: bool,
    /// The commit both branches share.
    merge_base: Option<String>,
    /// The last commit of the change request, when HEAD may be another one.
    head_commit: Option<String>,
    /// Whether the job checked out the target branch.
    is_on_target: bool,
}

impl CiRequest {
    fn from_env(env: &dyn Fn(&str) -> Option<String>) -> Self {
        let number = |name| env(name).and_then(|number| number.trim().parse().ok());
        // GitHub, Forgejo, and Gitea Actions.
        let event: Option<Value> = env("GITHUB_EVENT_PATH")
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|event| serde_json::from_slice(&event).ok());
        if let Some(pull) = event.as_ref().and_then(|event| event.get("pull_request")) {
            let text = |pointer| pull.pointer(pointer).and_then(Value::as_str);
            return Self {
                number: pull["number"].as_u64(),
                head_branch: text("/head/ref").map(str::to_string),
                base_branch: text("/base/ref").map(str::to_string),
                body: text("/body").unwrap_or_default().to_string(),
                from_fork: text("/head/repo/full_name") != text("/base/repo/full_name")
                    || text("/head/ref").is_some_and(is_agit_branch),
                is_on_target: env("GITHUB_EVENT_NAME").as_deref() == Some("pull_request_target"),
                ..Self::default()
            };
        }
        if let Some(iid) = number("CI_MERGE_REQUEST_IID") {
            return Self {
                number: Some(iid),
                repository: env("CI_MERGE_REQUEST_PROJECT_PATH"),
                head_branch: env("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME"),
                base_branch: env("CI_MERGE_REQUEST_TARGET_BRANCH_NAME"),
                body: env("CI_MERGE_REQUEST_DESCRIPTION").unwrap_or_default(),
                from_fork: env("CI_MERGE_REQUEST_SOURCE_PROJECT_ID")
                    != env("CI_MERGE_REQUEST_PROJECT_ID"),
                merge_base: env("CI_MERGE_REQUEST_DIFF_BASE_SHA"),
                head_commit: env("CI_MERGE_REQUEST_SOURCE_BRANCH_SHA"),
                is_on_target: false,
            };
        }
        // Woodpecker, which does not say whether it is a fork's.
        if let Some(number) = number("CI_COMMIT_PULL_REQUEST") {
            return Self {
                number: Some(number),
                head_branch: env("CI_COMMIT_SOURCE_BRANCH"),
                base_branch: env("CI_COMMIT_TARGET_BRANCH"),
                ..Self::default()
            };
        }
        Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(variables: &[(&str, &str)]) -> CiRequest {
        CiRequest::from_env(&|name| {
            let found = variables.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| value.to_string())
        })
    }

    #[test]
    fn a_pipeline_without_a_change_request_names_none() {
        let dir = tempfile::tempdir().unwrap();
        let push = dir.path().join("push.json");
        std::fs::write(&push, r#"{"ref":"refs/heads/main"}"#).unwrap();
        for variables in [
            &[][..],
            &[("GITHUB_EVENT_PATH", push.to_str().unwrap())],
            &[("GITHUB_EVENT_PATH", "/no/such/file")],
            &[("CI_COMMIT_PULL_REQUEST", "")],
        ] {
            assert_eq!(request(variables), CiRequest::default(), "{variables:?}");
        }
    }

    #[test]
    fn a_deleted_fork_is_still_a_fork() {
        let dir = tempfile::tempdir().unwrap();
        let event = dir.path().join("event.json");
        std::fs::write(
            &event,
            r#"{"pull_request":{"number":7,"body":null,"head":{"ref":"release/x","repo":null},"base":{"ref":"main","repo":{"full_name":"owner/repo"}}}}"#,
        )
        .unwrap();
        let request = request(&[("GITHUB_EVENT_PATH", event.to_str().unwrap())]);
        assert_eq!(request.number, Some(7));
        assert!(request.from_fork && !request.is_on_target);
        assert_eq!(request.base_branch.as_deref(), Some("main"));
    }

    #[test]
    fn a_pull_request_without_a_branch_counts_as_a_fork() {
        let dir = tempfile::tempdir().unwrap();
        let event = dir.path().join("event.json");
        let repository = r#"{"full_name":"owner/repo"}"#;
        for (branch, from_fork) in [("topic", false), ("refs/pull/7/head", true)] {
            let payload = format!(
                r#"{{"pull_request":{{"head":{{"ref":"{branch}","repo":{repository}}},"base":{{"ref":"main","repo":{repository}}}}}}}"#
            );
            std::fs::write(&event, payload).unwrap();
            let request = request(&[("GITHUB_EVENT_PATH", event.to_str().unwrap())]);
            assert_eq!(request.from_fork, from_fork);
        }
    }

    #[test]
    fn a_changeset_is_a_markdown_file_a_release_reads() {
        for (path, expected) in [
            ("app/.sampo/changesets/a.md", true),
            ("app/.sampo/changesets/a.txt", false),
            ("app/.sampo/changesets/old/a.md", false),
            (".sampo/changesets/a.md", false),
        ] {
            assert_eq!(
                is_changeset(path, "app/.sampo/changesets/"),
                expected,
                "{path}"
            );
        }
    }

    #[test]
    fn a_log_keeps_its_text_and_loses_its_commands() {
        for (text, expected) in [
            ("## A\n\n- b :: c\n", "## A\n\n- b :: c\n"),
            ("  ::error::x\r\n::debug::y", "\\::error::x\n\\::debug::y"),
            ("a\r::error::x", "a ::error::x"),
            ("a ##[group]b\u{1b}[31m", "a # #[group]b [31m"),
        ] {
            assert_eq!(printable(text), expected);
        }
    }
}
