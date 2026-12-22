use crate::error::{BotError, Result};
use octocrab::models::repos::{DiffEntry, DiffEntryStatus};
use sampo_core::check::{ChangesetCheck, ChangesetFile};

pub struct ChangesetAnalysis {
    pub has_changeset: bool,
    pub comment_markdown: String,
}

pub async fn analyze_pr_changesets(
    octo: &octocrab::Octocrab,
    owner: &str,
    repo: &str,
    pr: u64,
    head_ref: &str,
) -> Result<ChangesetAnalysis> {
    let files = collect_changeset_files(octo, owner, repo, pr, head_ref).await?;
    Ok(analyze(&files))
}

fn analyze(files: &[ChangesetFile]) -> ChangesetAnalysis {
    // The bot has no checkout, so it does not know the tags the configuration allows. The release
    // checks them.
    let check = ChangesetCheck::new(files, &[]);
    ChangesetAnalysis {
        has_changeset: check.has_changeset(),
        comment_markdown: check.comment(true),
    }
}

async fn collect_changeset_files(
    octo: &octocrab::Octocrab,
    owner: &str,
    repo: &str,
    pr: u64,
    head_ref: &str,
) -> Result<Vec<ChangesetFile>> {
    let mut files = Vec::new();
    let mut page = octo
        .pulls(owner, repo)
        .list_files(pr)
        .await
        .map_err(BotError::from_pr_files)?;

    let dir_prefix = ".sampo/changesets/";

    loop {
        for entry in &page {
            if !is_new_changeset(entry, dir_prefix) {
                continue;
            }
            let content = extract_changeset_content(octo, owner, repo, entry, head_ref).await?;
            files.push(ChangesetFile {
                path: entry.filename.clone(),
                content,
            });
        }

        if let Some(next_page) = octo
            .get_page::<DiffEntry>(&page.next)
            .await
            .map_err(BotError::from_pr_files)?
        {
            page = next_page;
        } else {
            break;
        }
    }

    Ok(files)
}

fn is_new_changeset(entry: &DiffEntry, dir_prefix: &str) -> bool {
    entry.filename.starts_with(dir_prefix)
        && entry.filename.ends_with(".md")
        && matches!(entry.status, DiffEntryStatus::Added)
}

async fn extract_changeset_content(
    octo: &octocrab::Octocrab,
    owner: &str,
    repo: &str,
    entry: &DiffEntry,
    head_ref: &str,
) -> Result<String> {
    if let Some(patch) = &entry.patch
        && let Some(content) = content_from_patch(patch)
    {
        return Ok(content);
    }

    let mut response = octo
        .repos(owner, repo)
        .get_content()
        .path(&entry.filename)
        .r#ref(head_ref)
        .send()
        .await
        .map_err(|err| BotError::Internal(format!("failed to fetch changeset content: {err}")))?;

    let items = response.take_items();
    let content = items
        .first()
        .and_then(|item| item.decoded_content())
        .ok_or_else(|| {
            BotError::Internal(format!(
                "failed to decode content for changeset {}",
                entry.filename
            ))
        })?;
    Ok(content)
}

fn content_from_patch(patch: &str) -> Option<String> {
    let mut content = String::new();
    let mut has_lines = false;
    for line in patch.lines() {
        if line.starts_with("@@") || line.starts_with("---") || line.starts_with("+++") {
            continue;
        }
        if line.starts_with('\\') {
            continue;
        }
        if let Some(stripped) = line.strip_prefix('+') {
            content.push_str(stripped);
            content.push('\n');
            has_lines = true;
        }
    }
    if has_lines { Some(content) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The comment for a pull request that adds `files`, as (path, content).
    fn comment(files: &[(&str, &str)]) -> String {
        let files: Vec<ChangesetFile> = files
            .iter()
            .map(|(path, content)| ChangesetFile {
                path: path.to_string(),
                content: content.to_string(),
            })
            .collect();
        analyze(&files).comment_markdown
    }

    #[test]
    fn the_whole_comment_is_pinned() {
        const MISSING: &str = "\
## ⚠️ No changeset detected

No new `.sampo/changesets/*.md` files were detected in this PR. To add one:

- run `sampo add`
- follow the prompts to pick the affected packages and describe the change
- commit the generated file to this pull request, and it will be detected automatically

If this PR isn't supposed to introduce any changes (e.g., documentation updates), you can ignore this message.
";
        assert_eq!(comment(&[]), MISSING);

        let first = (
            ".sampo/changesets/first.md",
            "---\ncargo/example: minor\nnpm/web: patch\n---\n\nAdded a flag.\n\nWith details.\n",
        );
        let second = (
            ".sampo/changesets/second.md",
            "---\ncargo/example: major\n---\n\nRemoved a flag.\n",
        );
        const PRESENT: &str = "\
## 🧭 Changeset detected

Merging this PR will release the following updates:

## example (Cargo) — major version bump

### Major changes

- Removed a flag.

### Minor changes

- Added a flag.
  
  With details.

## web (npm) — patch version bump

### Patch changes

- Added a flag.
  
  With details.

";
        assert_eq!(comment(&[first, second]), PRESENT);

        let malformed = (".sampo/changesets/broken.md", "Fixed a bug.\n");
        let tagged = (
            ".sampo/changesets/tagged.md",
            "---\ncargo/example: minor (Added)\n---\n\nAdded a flag.\n",
        );
        let empty = (
            ".sampo/changesets/empty.md",
            "---\ncargo/example: minor\n---\n\n",
        );
        const ISSUES: &str = "\
Detected issues with these files:
- `.sampo/changesets/broken.md`: Changeset error: Failed to parse changeset: missing front matter
- `.sampo/changesets/tagged.md`: Changeset error: Unsupported change type 'minor (Added)' for package 'cargo/example'. Only 'patch', 'minor', and 'major' are supported. To use custom tags like 'minor (Added)', configure changesets.tags in .sampo/config.toml.
- `.sampo/changesets/empty.md`: changeset missing package entries or summary message
";
        assert_eq!(
            comment(&[malformed, tagged, empty]),
            format!("{MISSING}{ISSUES}")
        );
        assert_eq!(
            comment(&[malformed, first, tagged, second, empty]),
            format!("{PRESENT}{ISSUES}")
        );
    }

    #[test]
    fn content_from_patch_extracts_new_file() {
        let patch = "\
diff --git a/.sampo/changesets/example.md b/.sampo/changesets/example.md
new file mode 100644
index 0000000..f1c2d3e
--- /dev/null
+++ b/.sampo/changesets/example.md
@@ -0,0 +1,5 @@
+---
+cargo/example: minor
+---
+
+feat: add new feature
";
        let content = content_from_patch(patch).expect("content expected");
        assert!(content.contains("cargo/example: minor"));
        assert!(content.contains("feat: add new feature"));
    }
}
