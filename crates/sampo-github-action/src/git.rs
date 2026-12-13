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
    let output = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(cwd)
        .output()
        .map_err(ActionError::Io)?;

    if !output.status.success() {
        return Err(ActionError::SampoCommandFailed {
            operation: "git-status".to_string(),
            message: format!("git status failed: {}", output.status),
        });
    }

    Ok(!String::from_utf8_lossy(&output.stdout).trim().is_empty())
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

/// A file a commit changed, as a tree entry on top of its parent's tree
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    pub mode: String,
    /// The object the path now holds, or `None` when the commit deleted it
    pub object: Option<String>,
}

const MISSING_MODE: &str = "000000";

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
        changes.push(if new_mode == MISSING_MODE {
            FileChange {
                path,
                mode: old_mode.to_string(),
                object: None,
            }
        } else {
            FileChange {
                path,
                mode: new_mode.to_string(),
                object: Some(new_object.to_string()),
            }
        });
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "1111111111111111111111111111111111111111";
    const NEW: &str = "2222222222222222222222222222222222222222";
    const NONE: &str = "0000000000000000000000000000000000000000";

    fn raw(entries: &[(&str, &str, &str, &str, &str, &str)]) -> Vec<u8> {
        entries
            .iter()
            .flat_map(|(old_mode, new_mode, old, new, status, path)| {
                format!(":{old_mode} {new_mode} {old} {new} {status}\0{path}\0").into_bytes()
            })
            .collect()
    }

    #[test]
    fn parse_diff_tree_reads_added_modified_and_deleted_files() {
        let changes = parse_diff_tree(&raw(&[
            ("000000", "100644", NONE, NEW, "A", "CHANGELOG.md"),
            ("100644", "100644", OLD, NEW, "M", "Cargo.toml"),
            (
                "100644",
                "000000",
                OLD,
                NONE,
                "D",
                ".sampo/changesets/a b.md",
            ),
            ("100644", "100755", OLD, NEW, "M", "bin/run"),
        ]))
        .unwrap();

        assert_eq!(
            changes,
            vec![
                FileChange {
                    path: "CHANGELOG.md".to_string(),
                    mode: "100644".to_string(),
                    object: Some(NEW.to_string()),
                },
                FileChange {
                    path: "Cargo.toml".to_string(),
                    mode: "100644".to_string(),
                    object: Some(NEW.to_string()),
                },
                FileChange {
                    path: ".sampo/changesets/a b.md".to_string(),
                    mode: "100644".to_string(),
                    object: None,
                },
                FileChange {
                    path: "bin/run".to_string(),
                    mode: "100755".to_string(),
                    object: Some(NEW.to_string()),
                },
            ]
        );
    }

    #[test]
    fn parse_diff_tree_reads_nothing_from_empty_output() {
        assert_eq!(parse_diff_tree(b"").unwrap(), vec![]);
    }

    #[test]
    fn parse_diff_tree_refuses_a_change_without_a_path() {
        let raw = format!(":100644 100644 {OLD} {NEW} M\0");
        assert!(parse_diff_tree(raw.as_bytes()).is_err());
    }

    #[test]
    fn head_changes_turns_a_rename_into_a_deletion_and_an_addition() {
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let run = |args: &[&str]| git(args, Some(dir)).unwrap();
        run(&["init", "-q"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Test"]);
        std::fs::write(dir.join("old.md"), "changeset\n").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-q", "-m", "base"]);
        run(&["mv", "old.md", "new.md"]);
        run(&["commit", "-q", "-m", "rename"]);

        let mut changes = head_changes(dir).unwrap();
        changes.sort_by(|a, b| a.path.cmp(&b.path));

        let blob = rev_parse("HEAD:new.md", dir).unwrap();
        assert_eq!(
            changes,
            vec![
                FileChange {
                    path: "new.md".to_string(),
                    mode: "100644".to_string(),
                    object: Some(blob),
                },
                FileChange {
                    path: "old.md".to_string(),
                    mode: "100644".to_string(),
                    object: None,
                },
            ]
        );
    }
}
