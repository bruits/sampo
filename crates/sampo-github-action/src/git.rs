use crate::error::{ActionError, Result};
use std::path::Path;
use std::process::Command;

/// Execute git commands with error handling
pub fn git(args: &[&str], cwd: Option<&Path>) -> Result<()> {
    let mut cmd = Command::new("git");
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }

    let status = cmd.status().map_err(ActionError::Io)?;

    if !status.success() {
        return Err(ActionError::SampoCommandFailed {
            operation: "git".to_string(),
            message: format!("git {} failed with status {}", args.join(" "), status),
        });
    }

    Ok(())
}

/// Check if the git repository has uncommitted changes
pub fn has_changes(cwd: &Path) -> Result<bool> {
    Ok(!output(&["status", "--porcelain"], cwd)?
        .trim_ascii()
        .is_empty())
}

/// Setup git user for automated commits
pub fn setup_bot_user(workspace: &Path) -> Result<()> {
    git(
        &[
            "config",
            "user.email",
            "github-actions[bot]@users.noreply.github.com",
        ],
        Some(workspace),
    )?;
    git(
        &["config", "user.name", "github-actions[bot]"],
        Some(workspace),
    )?;
    Ok(())
}

/// Run a git command and return its standard output
pub fn output(args: &[&str], cwd: &Path) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .map_err(ActionError::Io)?;

    if !output.status.success() {
        return Err(ActionError::SampoCommandFailed {
            operation: "git".to_string(),
            message: format!(
                "git {} failed with status {}: {}",
                args.join(" "),
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        });
    }

    Ok(output.stdout)
}

/// The object ID a revision names, such as `HEAD~1^{tree}`
pub fn rev_parse(revision: &str, cwd: &Path) -> Result<String> {
    let stdout = output(&["rev-parse", revision], cwd)?;
    Ok(String::from_utf8_lossy(&stdout).trim().to_string())
}

const MISSING_MODE: &str = "000000";
const SUBMODULE_MODE: &str = "160000";

/// A file a commit changed, as a tree entry on top of its parent's tree
#[derive(Debug, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    pub mode: String,
    /// The object the path now holds, or `None` when the commit deleted it
    pub object: Option<String>,
}

impl FileChange {
    /// A submodule entry points at a commit, which a tree takes by ID, not at a blob.
    pub fn is_submodule(&self) -> bool {
        self.mode == SUBMODULE_MODE
    }

    /// The `type` of the tree entry: a submodule is a `commit`, anything else a `blob`
    pub fn tree_type(&self) -> &'static str {
        if self.is_submodule() {
            "commit"
        } else {
            "blob"
        }
    }
}

/// The files `HEAD` changed from its parent. Renames come back as a deletion and an addition, which
/// is how a tree records them.
pub fn head_changes(cwd: &Path) -> Result<Vec<FileChange>> {
    let raw = output(
        &["diff-tree", "-r", "-z", "--no-renames", "HEAD~1", "HEAD"],
        cwd,
    )?;
    parse_diff_tree(&raw)
}

/// Parse `git diff-tree -r -z --no-renames` output, where each change is
/// `:<old mode> <new mode> <old id> <new id> <status>` and its path, each ended by a NUL.
fn parse_diff_tree(raw: &[u8]) -> Result<Vec<FileChange>> {
    let malformed = |what: &str| ActionError::SampoCommandFailed {
        operation: "git-diff-tree".to_string(),
        message: format!("Unexpected git diff-tree output: {}", what),
    };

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

    #[test]
    fn head_changes_lists_what_the_commit_changed_as_tree_entries() {
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let run = |args: &[&str]| git(args, Some(dir)).unwrap();
        run(&["init", "-q"]);
        setup_bot_user(dir).unwrap();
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
