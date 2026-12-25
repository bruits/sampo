//! Whether a change request adds the changesets it should, and what they would release.
//!
//! [`added_changesets`] reads the changesets through the API of their forge. Nothing else here reads
//! a forge, a file, or the network. Its users are `sampo ci check`, the GitHub Action, and the bot.

use crate::changeset::{ChangesetInfo, parse_changeset};
use crate::ci::Signature;
use crate::errors::Result;
use crate::forge::{ChangeRequestDetails, FileText, ForgeClient};
use crate::format_markdown_list_item;
use crate::types::{Bump, ChangelogCategory, PackageSpecifier};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

/// Where changesets wait, from the directory that holds Sampo's.
pub const CHANGESETS_DIR: &str = ".sampo/changesets/";

/// The longest comment, in bytes. GitHub refuses one over 65,536 characters, and the marker and the
/// state of the bot's review come on top.
const MAX_COMMENT: usize = 60_000;

/// What the line that ends a cut comment takes of it, at most.
const CUT_LINE: usize = 200;

/// A changeset a change request adds, which may be malformed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangesetFile {
    pub path: String,
    pub content: String,
}

/// How much [`added_changesets`] reads. Each file costs a request.
#[derive(Debug, Clone, Copy)]
pub struct ReadLimit {
    pub files: usize,
    /// In all the files together.
    pub bytes: usize,
}

impl ReadLimit {
    pub const NONE: Self = Self {
        files: usize::MAX,
        bytes: usize::MAX,
    };
}

/// The changesets a change request adds.
#[derive(Debug, Clone, Default)]
pub struct AddedChangesets {
    pub files: Vec<ChangesetFile>,
    /// How many more there are, which [`added_changesets`] did not read.
    pub unread: usize,
}

impl AddedChangesets {
    /// Like [`ChangesetCheck::new`], with an issue when some were not read.
    pub fn check(&self, allowed_tags: &[String]) -> ChangesetCheck {
        let mut check = ChangesetCheck::new(&self.files, allowed_tags);
        if self.unread > 0 {
            check.issues.push(ChangesetIssue {
                path: CHANGESETS_DIR.into(),
                reason: format!(
                    "too many changesets, or too much text in them. Not counted: {}. Shorten them, or split the PR",
                    self.unread
                ),
            });
        }
        check
    }
}

/// Why a changeset cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangesetIssue {
    pub path: String,
    pub reason: String,
}

/// What merging would release of one package.
#[derive(Debug, Clone)]
pub struct PackagePreview {
    pub spec: PackageSpecifier,
    pub highest_bump: Bump,
    /// The packages of a changeset share its text.
    pub changes_by_category: BTreeMap<ChangelogCategory, Vec<Arc<str>>>,
}

impl PackagePreview {
    fn new(spec: PackageSpecifier) -> Self {
        Self {
            spec,
            highest_bump: Bump::Patch,
            changes_by_category: BTreeMap::new(),
        }
    }

    fn display_name(&self) -> String {
        self.spec.display_name(self.spec.kind.is_some())
    }

    fn register_change(&mut self, bump: Bump, tag: Option<&str>, message: &Arc<str>) {
        if bump_priority(bump) > bump_priority(self.highest_bump) {
            self.highest_bump = bump;
        }
        let category = if let Some(t) = tag {
            ChangelogCategory::Tag(t.to_string())
        } else {
            ChangelogCategory::Bump(bump)
        };
        let changes = self.changes_by_category.entry(category).or_default();
        if !changes.iter().any(|existing| existing == message) {
            changes.push(message.clone());
        }
    }
}

/// What the changesets a change request adds say.
#[derive(Debug, Clone, Default)]
pub struct ChangesetCheck {
    /// By canonical name.
    pub packages: BTreeMap<String, PackagePreview>,
    pub issues: Vec<ChangesetIssue>,
}

impl ChangesetCheck {
    /// Reads `files`. `allowed_tags` is the `changesets.tags` of the configuration: without it, a
    /// changeset that has a tag is an issue.
    pub fn new(files: &[ChangesetFile], allowed_tags: &[String]) -> Self {
        let mut valid = Vec::new();
        let mut issues = Vec::new();
        for file in files {
            let reason = match parse_changeset(&file.content, Path::new(&file.path), allowed_tags) {
                Ok(Some(info)) => {
                    valid.push(info);
                    continue;
                }
                Ok(None) => "changeset missing package entries or summary message".to_string(),
                Err(err) => err.to_string(),
            };
            issues.push(ChangesetIssue {
                path: file.path.clone(),
                reason,
            });
        }
        Self {
            packages: summarize_packages(&valid),
            issues,
        }
    }

    /// Whether at least one changeset can be used.
    pub fn has_changeset(&self) -> bool {
        !self.packages.is_empty()
    }

    /// The comment to leave on the change request, in Markdown. `can_be_ignored` says whether one
    /// without a changeset may be merged as it is.
    ///
    /// A changeset repeats its text for every package it names. From the first package that does not
    /// fit in a comment, each is only named with its bump, and a last line says what is missing.
    pub fn comment(&self, can_be_ignored: bool) -> String {
        let mut out = String::new();
        if self.has_changeset() {
            out.push_str("## 🧭 Changeset detected\n\n");
            out.push_str("Merging this PR will release the following updates:\n\n");
        } else {
            out.push_str(MISSING_CHANGESET);
            if can_be_ignored {
                out.push_str(IGNORE_IT);
            }
        }
        let start = out.len();
        let packages = self.packages.values();
        if append_while_it_fits(&mut out, MAX_COMMENT, packages, append_package_preview)
            == self.packages.len()
            && append_issue_section(&mut out, &self.issues, MAX_COMMENT) == self.issues.len()
        {
            return out;
        }

        out.truncate(start);
        let room = MAX_COMMENT - CUT_LINE;
        let mut issues = String::new();
        let listed = append_issue_section(&mut issues, &self.issues, room / 2);
        let (previewed, named) = self.append_cut_packages(&mut out, room - issues.len());
        out.push_str(&issues);
        if !out.ends_with("\n\n") {
            out.push('\n');
        }
        let left_out: Vec<String> = [
            ("the changes of ", named, "package"),
            ("", self.packages.len() - previewed - named, "more package"),
            ("", self.issues.len() - listed, "issue"),
        ]
        .into_iter()
        .filter(|(_, count, _)| *count > 0)
        .map(|(start, count, name)| {
            format!("{start}{count} {name}{}", if count > 1 { "s" } else { "" })
        })
        .collect();
        out.push_str(&format!(
            "This comment is too long to show everything. Left out: {}.\n",
            left_out.join(", ")
        ));
        out
    }

    /// Appends previews as long as the next packages can still be named, then those names, within
    /// `limit`. Returns how many there are of each.
    fn append_cut_packages(&self, out: &mut String, limit: usize) -> (usize, usize) {
        const HEADING: &str = "## Other packages\n\n";
        let names: Vec<String> = self
            .packages
            .values()
            .map(|package| format!("- {}: {}\n", package.display_name(), package.highest_bump))
            .collect();

        let mut room_for_names = HEADING.len() + names.iter().map(String::len).sum::<usize>();
        let mut previewed = 0;
        for (package, name) in self.packages.values().zip(&names) {
            room_for_names -= name.len();
            let limit = limit.saturating_sub(room_for_names);
            if append_while_it_fits(out, limit, [package], append_package_preview) == 0 {
                break;
            }
            previewed += 1;
        }

        let start = out.len();
        if previewed > 0 {
            out.push_str(HEADING);
        }
        let named = append_while_it_fits(out, limit, &names[previewed..], |out, name, _| {
            out.push_str(name);
            Some(())
        });
        if named == 0 {
            out.truncate(start);
        } else {
            out.push('\n');
        }
        (previewed, named)
    }
}

/// Appends `items` until one makes `out` longer than `limit`, and returns how many there are.
/// `append` gives `None` when it stops halfway for lack of room, and that item is left out. The next
/// ones are not tried: thousands of packages can share a text that does not fit.
fn append_while_it_fits<T>(
    out: &mut String,
    limit: usize,
    items: impl IntoIterator<Item = T>,
    append: impl Fn(&mut String, T, usize) -> Option<()>,
) -> usize {
    let mut count = 0;
    for item in items {
        let start = out.len();
        if append(out, item, limit).is_none() || out.len() > limit {
            out.truncate(start);
            break;
        }
        count += 1;
    }
    count
}

const MISSING_CHANGESET: &str = "\
## ⚠️ No changeset detected

No new `.sampo/changesets/*.md` files were detected in this PR. To add one:

- run `sampo add`
- follow the prompts to pick the affected packages and describe the change
- commit the generated file to this pull request, and it will be detected automatically

";
const IGNORE_IT: &str = "If this PR isn't supposed to introduce any changes (e.g., documentation updates), you can ignore this message.\n";

/// Whether a change request looks like the release one Sampo opens, which consumes changesets and
/// adds none: from its body, or from the default name of its branch.
pub fn is_release_request(head_branch: &str, body: &str) -> bool {
    // The name or the link of a front end alone is also what a user writes to point at it.
    let generated_by =
        |signature: Signature| body.contains(&format!("generated by {}", signature.link()));
    generated_by(Signature::GitHubAction)
        || generated_by(Signature::Cli)
        || head_branch.starts_with("release/")
}

/// The changesets under `directory` that change request `number`, described by `details`, adds. A
/// release one adds none, and gives `None`. Each one costs a request, within `limit`.
///
/// They are read as text at the last commit, through the API: nothing of the change request is
/// checked out or run.
pub fn added_changesets(
    client: &ForgeClient,
    number: u64,
    details: &ChangeRequestDetails,
    directory: &str,
    limit: ReadLimit,
) -> Result<Option<AddedChangesets>> {
    // Sampo pushes the release branch to the repository itself. A fork can take its name, or copy
    // its text, to get past the check.
    if !details.from_fork && is_release_request(&details.head_branch, &details.body) {
        return Ok(None);
    }
    let mut paths = client.added_files(number, directory)?;
    paths.retain(|path| is_changeset(path, directory));
    let count = paths.len();
    let mut files = Vec::new();
    let mut bytes = 0;
    for path in paths.into_iter().take(limit.files) {
        let content = match client.file_at(&path, &details.head_commit, limit.bytes - bytes)? {
            FileText::Text(text) => text,
            // A malformed changeset.
            FileText::NotAFile => String::new(),
            FileText::TooLong => break,
        };
        bytes += content.len();
        // Both end up in a log and a comment.
        files.push(ChangesetFile {
            path: client.redacted(&path),
            content: client.redacted(&content),
        });
    }
    Ok(Some(AddedChangesets {
        unread: count - files.len(),
        files,
    }))
}

/// Whether a release would read `path`: it looks at the Markdown files of the directory alone.
pub(crate) fn is_changeset(path: &str, directory: &str) -> bool {
    path.strip_prefix(directory)
        .is_some_and(|name| name.ends_with(".md") && !name.contains('/'))
}

fn append_package_preview(out: &mut String, package: &PackagePreview, limit: usize) -> Option<()> {
    let display_name = package.display_name();
    let bump_label = match package.highest_bump {
        Bump::Major => "major version bump",
        Bump::Minor => "minor version bump",
        Bump::Patch => "patch version bump",
    };
    out.push_str(&format!("## {display_name} — {bump_label}\n\n"));

    // Sort categories: tags alphabetically first, then bump types by severity
    let mut categories: Vec<_> = package.changes_by_category.keys().cloned().collect();
    categories.sort_by_key(|c| c.sort_key());

    for category in categories {
        if let Some(changes) = package.changes_by_category.get(&category) {
            append_changes_section(out, &category.heading(), changes, limit)?;
        }
    }
    Some(())
}

fn append_changes_section(
    out: &mut String,
    title: &str,
    changes: &[Arc<str>],
    limit: usize,
) -> Option<()> {
    if changes.is_empty() {
        return Some(());
    }
    out.push_str(&format!("### {title}\n\n"));
    for change in changes {
        if out.len() + change.len() > limit {
            return None;
        }
        out.push_str(&format_markdown_list_item(change));
    }
    out.push('\n');
    Some(())
}

/// Appends the issues that keep `out` within `limit`, and returns how many there are.
fn append_issue_section(out: &mut String, issues: &[ChangesetIssue], limit: usize) -> usize {
    if issues.is_empty() {
        return 0;
    }
    let start = out.len();
    out.push_str("Detected issues with these files:\n");
    let count = append_while_it_fits(out, limit, issues.iter(), |out, issue, limit| {
        if out.len() + issue.path.len() + issue.reason.len() > limit {
            return None;
        }
        out.push_str(&format!("- `{}`: {}\n", issue.path, issue.reason));
        Some(())
    });
    if count == 0 {
        out.truncate(start);
    }
    count
}

fn summarize_packages(changesets: &[ChangesetInfo]) -> BTreeMap<String, PackagePreview> {
    let mut packages = BTreeMap::new();
    for cs in changesets {
        let message: Arc<str> = cs.message.as_str().into();
        for (spec, bump, tag) in &cs.entries {
            let key = spec.to_canonical_string();
            let preview = packages
                .entry(key)
                .or_insert_with(|| PackagePreview::new(spec.clone()));
            preview.register_change(*bump, tag.as_deref(), &message);
        }
    }
    packages
}

fn bump_priority(bump: Bump) -> u8 {
    match bump {
        Bump::Patch => 0,
        Bump::Minor => 1,
        Bump::Major => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::PackageKind;

    fn with_packages(packages: BTreeMap<String, PackagePreview>) -> ChangesetCheck {
        ChangesetCheck {
            packages,
            issues: Vec::new(),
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

    /// `count` packages, and a text of `length` bytes.
    fn changeset(name: &str, count: usize, length: usize) -> ChangesetFile {
        let entries: String = (0..count).map(|n| format!("cargo/p{n}: minor\n")).collect();
        ChangesetFile {
            path: format!("{CHANGESETS_DIR}{name}.md"),
            content: format!("---\n{entries}---\n\n{}\n", "a".repeat(length)),
        }
    }

    #[test]
    fn a_long_comment_is_cut_before_it_is_written() {
        let check = ChangesetCheck::new(&[changeset("many", 2300, 30_000)], &[]);
        assert_eq!(check.packages.len(), 2300);
        let mut texts = check
            .packages
            .values()
            .flat_map(|package| package.changes_by_category.values().flatten());
        let first = texts.next().unwrap();
        assert!(texts.all(|text| Arc::ptr_eq(text, first)));

        let comment = check.comment(true);
        assert!(
            comment.capacity() < 2 * MAX_COMMENT,
            "{}",
            comment.capacity()
        );
        assert!(comment.len() <= MAX_COMMENT, "{}", comment.len());
        assert_eq!(comment.matches(" (Cargo): minor\n").count(), 2300);
        let end = "\n\nThis comment is too long to show everything. Left out: the changes of 2300 packages.\n";
        assert!(
            comment.ends_with(end),
            "{}",
            &comment[comment.len() - 200..]
        );

        let check = ChangesetCheck::new(&[changeset("more", 9000, 30_000)], &[]);
        let comment = check.comment(true);
        assert!(comment.len() <= MAX_COMMENT, "{}", comment.len());
        let named = comment.matches(" (Cargo): minor\n").count();
        let end = format!(
            "Left out: the changes of {named} packages, {} more packages.\n",
            9000 - named
        );
        assert!(named > 2000 && comment.ends_with(&end), "{named}");
    }

    #[test]
    fn a_package_whose_changes_do_not_fit_is_still_named() {
        let comment = ChangesetCheck::new(&[changeset("one", 1, 70_000)], &[]).comment(true);
        assert_eq!(
            comment,
            "## 🧭 Changeset detected\n\n\
             Merging this PR will release the following updates:\n\n\
             - p0 (Cargo): minor\n\n\
             This comment is too long to show everything. Left out: the changes of 1 package.\n"
        );

        let comment = ChangesetCheck::new(&[changeset("fifty", 50, 40_000)], &[]).comment(true);
        assert!(comment.len() <= MAX_COMMENT);
        assert_eq!(
            comment
                .matches("## p0 (Cargo) — minor version bump")
                .count(),
            1
        );
        assert_eq!(comment.matches(&"a".repeat(40_000)).count(), 1);
        let (_, names) = comment
            .split_once("\n\n## Other packages\n\n- p1 (")
            .unwrap();
        assert_eq!(names.matches("\n- p").count(), 48);
        assert!(
            names.ends_with("Left out: the changes of 49 packages.\n"),
            "{names}"
        );
    }

    #[test]
    fn a_comment_that_just_fits_is_not_cut() {
        let length = |text| {
            ChangesetCheck::new(&[changeset("one", 1, text)], &[])
                .comment(true)
                .len()
        };
        let fits = 1000 + MAX_COMMENT - length(1000);
        assert_eq!(length(fits), MAX_COMMENT);
        let comment = ChangesetCheck::new(&[changeset("one", 1, fits + 1)], &[]).comment(true);
        assert!(
            comment.ends_with("Left out: the changes of 1 package.\n"),
            "{comment}"
        );
    }

    #[test]
    fn a_cut_comment_keeps_room_for_its_issues() {
        let mut check = ChangesetCheck::new(&[changeset("many", 2300, 100)], &[]);
        let issue = |n: usize, length| ChangesetIssue {
            path: format!("{CHANGESETS_DIR}{n}.md"),
            reason: "é".repeat(length),
        };
        check.issues = vec![issue(1, 10)];
        let comment = check.comment(true);
        assert!(comment.len() <= MAX_COMMENT);
        assert!(comment.contains("\n\nDetected issues with these files:\n- `"));
        assert!(comment.ends_with(" packages.\n"));

        check.issues = (0..2000).map(|n| issue(n, 100)).collect();
        let comment = check.comment(true);
        assert!(comment.len() <= MAX_COMMENT);
        let (_, left_out) = comment.rsplit_once("\n\nThis comment").unwrap();
        assert!(
            left_out.contains(" more packages, ") && left_out.ends_with(" issues.\n"),
            "{left_out}"
        );

        check.packages.clear();
        let comment = check.comment(true);
        assert!(comment.len() <= MAX_COMMENT);
        assert!(comment.contains("No changeset detected"));
    }

    #[test]
    fn a_tag_needs_the_configuration_that_allows_it() {
        let file = ChangesetFile {
            path: ".sampo/changesets/example.md".into(),
            content: "---\ncargo/example: minor (Added)\n---\n\nA flag.\n".into(),
        };
        let without = ChangesetCheck::new(std::slice::from_ref(&file), &[]);
        assert!(!without.has_changeset());
        assert_eq!(without.issues[0].path, file.path);
        assert!(without.issues[0].reason.contains("changesets.tags"));

        let with = ChangesetCheck::new(&[file], &["Added".into()]);
        assert!(with.has_changeset() && with.issues.is_empty());
        assert!(with.comment(true).contains("### Added\n\n- A flag.\n"));
    }

    #[test]
    fn a_release_request_is_known_by_its_signature_or_its_branch() {
        let cli = Signature::Cli.link();
        let action = Signature::GitHubAction.link();
        for (branch, body, expected) in [
            (
                "next",
                format!("This PR was generated by {action}. When"),
                true,
            ),
            (
                "next",
                format!("This PR was generated by {cli}. When"),
                true,
            ),
            // What the action has written since its first release.
            (
                "next",
                "This PR was generated by [Sampo GitHub Action](https://github.com/bruits/sampo/blob/main/crates/sampo-github-action/README.md). When you're ready".into(),
                true,
            ),
            ("release/main", String::new(), true),
            ("docs", format!("Explains {cli} better"), false),
            ("docs", format!("Explains {action} better"), false),
            ("docs", "Runs the Sampo GitHub Action on tags".into(), false),
            ("feature/release/x", "Releases Sampo".into(), false),
        ] {
            assert_eq!(
                is_release_request(branch, &body),
                expected,
                "{branch}: {body}"
            );
        }
    }

    #[test]
    fn summarize_packages_deduplicates_messages() {
        let spec = PackageSpecifier {
            kind: Some(PackageKind::Cargo),
            name: "example".to_string(),
        };
        let info = ChangesetInfo {
            path: Path::new(".sampo/changesets/example.md").to_path_buf(),
            entries: vec![(spec.clone(), Bump::Minor, None)],
            message: "feat: add new feature".to_string(),
        };
        let packages = summarize_packages(&[info.clone(), info]);
        let preview = packages
            .get(&spec.to_canonical_string())
            .expect("preview present");
        assert_eq!(preview.highest_bump, Bump::Minor);
        let minor_changes = preview
            .changes_by_category
            .get(&ChangelogCategory::Bump(Bump::Minor))
            .expect("minor category present");
        assert_eq!(minor_changes.len(), 1);
    }

    #[test]
    fn append_package_preview_includes_kind() {
        let mut out = String::new();
        let mut package =
            PackagePreview::new(PackageSpecifier::parse("cargo/example").expect("valid specifier"));
        package.register_change(Bump::Patch, None, &"fix: bug".into());
        append_package_preview(&mut out, &package, MAX_COMMENT);
        assert!(out.contains("example (Cargo)"));
        assert!(out.contains("patch version bump"));
        assert!(out.contains("- fix: bug"));
    }

    #[test]
    fn missing_changeset_comment_includes_instructions() {
        let comment = ChangesetCheck::default().comment(true);
        assert!(comment.contains("No changeset detected"));
        assert!(comment.contains("run `sampo add`"));
        assert!(comment.contains("commit the generated file to this pull request"));
        let required = ChangesetCheck::default().comment(false);
        assert_eq!(format!("{required}{IGNORE_IT}"), comment);
    }

    #[test]
    fn present_changeset_comment_lists_packages() {
        let info = ChangesetInfo {
            path: Path::new(".sampo/changesets/example.md").to_path_buf(),
            entries: vec![(
                PackageSpecifier::parse("cargo/example").expect("valid specifier"),
                Bump::Minor,
                None,
            )],
            message: "feat: add new capability".to_string(),
        };
        let packages = summarize_packages(&[info]);
        let comment = with_packages(packages).comment(true);

        assert!(comment.contains("Changeset detected"));
        assert!(comment.contains("## example (Cargo) — minor version bump"));
        assert!(comment.contains("### Minor changes"));
        assert!(comment.contains("- feat: add new capability"));
    }

    #[test]
    fn issue_section_mentions_problematic_files() {
        let issues = vec![ChangesetIssue {
            path: ".sampo/changesets/broken.md".to_string(),
            reason: "invalid frontmatter".to_string(),
        }];
        let comment = ChangesetCheck {
            issues,
            ..ChangesetCheck::default()
        }
        .comment(true);
        assert!(comment.contains("issues with these files"));
        assert!(comment.contains("`.sampo/changesets/broken.md`"));
        assert!(comment.contains("invalid frontmatter"));
    }

    #[test]
    fn present_changeset_comment_with_tags() {
        let info = ChangesetInfo {
            path: Path::new(".sampo/changesets/example.md").to_path_buf(),
            entries: vec![(
                PackageSpecifier::parse("cargo/example").expect("valid specifier"),
                Bump::Minor,
                Some("Added".to_string()),
            )],
            message: "feat: add new capability".to_string(),
        };
        let packages = summarize_packages(&[info]);
        let comment = with_packages(packages).comment(true);

        assert!(comment.contains("Changeset detected"));
        assert!(comment.contains("## example (Cargo) — minor version bump"));
        // Should display tag heading instead of bump-based heading
        assert!(comment.contains("### Added"));
        assert!(!comment.contains("### Minor changes"));
        assert!(comment.contains("- feat: add new capability"));
    }

    #[test]
    fn present_changeset_comment_mixed_tags_and_bumps() {
        let info1 = ChangesetInfo {
            path: Path::new(".sampo/changesets/one.md").to_path_buf(),
            entries: vec![(
                PackageSpecifier::parse("cargo/example").expect("valid specifier"),
                Bump::Minor,
                Some("Added".to_string()),
            )],
            message: "feat: new feature".to_string(),
        };
        let info2 = ChangesetInfo {
            path: Path::new(".sampo/changesets/two.md").to_path_buf(),
            entries: vec![(
                PackageSpecifier::parse("cargo/example").expect("valid specifier"),
                Bump::Patch,
                None,
            )],
            message: "fix: bug fix".to_string(),
        };
        let packages = summarize_packages(&[info1, info2]);
        let comment = with_packages(packages).comment(true);

        // Should have both tag-based and bump-based sections
        assert!(comment.contains("### Added"));
        assert!(comment.contains("- feat: new feature"));
        assert!(comment.contains("### Patch changes"));
        assert!(comment.contains("- fix: bug fix"));
    }
}
