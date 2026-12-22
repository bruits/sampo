use crate::error::{Failure, failed};
use sampo_core::check::{AddedChangesets, CHANGESETS_DIR, ReadLimit, added_changesets};
use sampo_core::{Approval, ForgeClient, ForgeKind};
use serde_json::json;

const COMMENT_MARKER: &str = "<!-- sampo-bot:changeset-check -->";
const DISMISSAL: &str = "Dismissed by Sampo GitHub Bot: changeset removed from PR.";

/// Anyone can open a pull request from a fork, and each changeset costs a request and stays in memory
/// until the end of the check.
const LIMIT_FROM_FORK: ReadLimit = ReadLimit {
    files: 100,
    bytes: 64 * 1024,
};

pub struct ChangesetAnalysis {
    pub has_changeset: bool,
    pub comment_markdown: String,
}

/// What the bot found on a pull request or merge request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// A release one, which adds no changeset. The bot leaves it alone.
    Release,
    Checked {
        has_changeset: bool,
    },
}

/// Says in one comment which changesets a pull request or merge request adds. Approves it when it
/// has one, where the forge counts the approval of the bot's account.
///
/// Everything comes from the API as it is now, so a webhook that is late or sent twice changes
/// nothing.
pub fn check(client: &ForgeClient, number: u64) -> Result<Outcome, Failure> {
    let details = client
        .change_request(number)
        .map_err(failed("failed to read the pull request"))?;
    let limit = if details.from_fork {
        LIMIT_FROM_FORK
    } else {
        ReadLimit::NONE
    };
    let Some(changesets) = added_changesets(client, number, &details, CHANGESETS_DIR, limit)
        .map_err(failed("failed to evaluate changesets"))?
    else {
        return Ok(Outcome::Release);
    };
    let analysis = analyze(&changesets);

    let approval = update_approval(client, number, &details.head_commit, analysis.has_changeset);
    let mut text = analysis.comment_markdown;
    if client.forge().kind == ForgeKind::GitHub {
        let approval = approval.as_ref().ok().and_then(Option::as_ref);
        text.push_str(&review_state(approval, &details.head_commit));
    }
    // The comment is useful even when the approval failed.
    let commented = client
        .upsert_comment(number, COMMENT_MARKER, &text)
        .map_err(failed("failed to comment"));
    approval?;
    commented?;
    Ok(Outcome::Checked {
        has_changeset: analysis.has_changeset,
    })
}

/// Brings the approval of the bot's account in line with `has_changeset`, and returns the one that
/// stands.
fn update_approval(
    client: &ForgeClient,
    number: u64,
    head: &str,
    has_changeset: bool,
) -> Result<Option<Approval>, Failure> {
    if !has_changeset {
        client
            .withdraw_approval(number, DISMISSAL)
            .map_err(failed("failed to dismiss review"))?;
        return Ok(None);
    }
    let inspected = failed("failed to inspect review state");
    if let Some(approval) = client.own_approval(number).map_err(inspected)? {
        return Ok(Some(approval));
    }
    let inspected = failed("failed to inspect review state");
    if !client.can_approve(number).map_err(inspected)? {
        return Ok(None);
    }
    client
        .approve(number, head)
        .map(Some)
        .map_err(failed("failed to submit review"))
}

/// The end of the comment on GitHub. The bot finds its review without it, but its versions up to
/// 0.4 do not, and a deployment may go back to one of them.
fn review_state(approval: Option<&Approval>, head: &str) -> String {
    let state = json!({
        "approval_review_id": approval.and_then(|approval| approval.review),
        "approved_head": approval.map(|_| head),
    });
    format!("<!-- sampo-bot:review-state {state} -->\n")
}

fn analyze(changesets: &AddedChangesets) -> ChangesetAnalysis {
    // The bot has no checkout, so it does not know the tags the configuration allows. The release
    // checks them.
    let check = changesets.check(&[]);
    ChangesetAnalysis {
        has_changeset: check.has_changeset(),
        comment_markdown: check.comment(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sampo_core::check::ChangesetFile;

    /// The comment for a pull request that adds `files`, as (path, content).
    fn comment(files: &[(&str, &str)]) -> String {
        let files: Vec<ChangesetFile> = files
            .iter()
            .map(|(path, content)| ChangesetFile {
                path: path.to_string(),
                content: content.to_string(),
            })
            .collect();
        analyze(&AddedChangesets { files, unread: 0 }).comment_markdown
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
}
