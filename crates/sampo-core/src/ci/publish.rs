use super::assets::resolve_release_assets;
use super::git::Checkout;
use super::options::Options;
use super::tags::{
    is_mirror_tag, parse_tag_with_config, tag_is_prerelease_with_config, tag_owners,
};
use crate::errors::{Result, SampoError};
use crate::publish::publish_on;
use crate::{
    Config, ForgeClient, ForgeKind, ReleaseRequest, ReleaseState, discover_workspace,
    header_matches_release_version,
};
use std::path::Path;

/// Publishes the packages that need it with what follows, up to the channels of `[distribute]`.
pub(super) fn publish_and_distribute(
    checkout: &Checkout,
    options: &Options,
    config: &Config,
    branch: &str,
    published: &mut bool,
) -> Result<()> {
    let client = if options.create_release.is_enabled() {
        Some(checkout.client()?)
    } else {
        None
    };
    let new_tags = post_merge_publish(checkout, options, branch, client.as_ref(), published)?;
    if config.distributes() {
        distribute_releases(checkout, options, &new_tags)?;
    }
    Ok(())
}

/// Run `sampo publish` and handle the post-merge duties (tag push, forge releases), and
/// return the tags it created, or would create in a dry run.
/// Sets `published` only when a tag, release, or asset landed, so the workflow can tell if a
/// real publish happened, and fails at the end when one did not land. Combined with
/// `crate::run_publish` (which skips crates already published or marked
/// `publish = false`), this prevents accidental publishes on commits sans changesets.
fn post_merge_publish(
    checkout: &Checkout,
    options: &Options,
    branch: &str,
    client: Option<&ForgeClient>,
    published: &mut bool,
) -> Result<Vec<String>> {
    // Setup git identity for tag creation
    if !options.dry_run {
        checkout.check_push()?;
        checkout.set_identity(options.signature)?;
    }

    // Publish and get information about tags created/would-be-created
    let (new_tags, publish_error) = match publish_on(
        Some(branch),
        checkout.root,
        options.dry_run,
        &options.publish_args,
    ) {
        Ok(output) => (output.tags, None),
        Err(SampoError::PartialPublish { tags, source }) => (tags, Some(source)),
        Err(e) => return Err(e),
    };
    let failures = push_tags_and_create_releases(checkout, options, &new_tags, client, published);

    if let Some(source) = publish_error {
        for failure in &failures {
            eprintln!("Warning: {}", failure);
        }
        return Err(SampoError::PartialPublish {
            tags: new_tags,
            source,
        });
    }
    if !failures.is_empty() {
        return Err(SampoError::ReleaseIncomplete { failures });
    }
    if !*published && !options.dry_run {
        println!("No new tags were created during publish.");
    }

    Ok(new_tags)
}

/// Distribution reads the forge release of a tag, so it follows `create_release`: without it, a
/// later `distribute` run does the work. Tags found at HEAD are included, so that
/// a rerun retries a failed channel.
fn distribute_releases(checkout: &Checkout, options: &Options, new_tags: &[String]) -> Result<()> {
    let workspace = checkout.root;
    let mut tags = if options.dry_run {
        new_tags.to_vec()
    } else {
        crate::git::tags_at_head(workspace)?
    };
    // A commit that released nothing has nothing to distribute either.
    if tags.is_empty() {
        return Ok(());
    }
    if !options.create_release.is_enabled() {
        println!(
            "Skipping distribution: it reads the releases on the forge, which this run does not create. Run the `distribute` command once they exist."
        );
        return Ok(());
    }

    let config = Config::load(workspace).ok();
    tags.retain(|tag| options.create_release.matches_tag(tag, config.as_ref()));
    if tags.is_empty() {
        return Ok(());
    }
    checkout.distribute(options, &tags)
}

/// Completes the releases of the version tags already at HEAD too, which a rerun after a failure
/// finds there. Keeps going past failures and returns them.
fn push_tags_and_create_releases(
    checkout: &Checkout,
    options: &Options,
    new_tags: &[String],
    client: Option<&ForgeClient>,
    published: &mut bool,
) -> Vec<String> {
    let workspace = checkout.root;
    let mut failures = Vec::new();
    let config = Config::load(workspace).ok();
    let owners = config
        .as_ref()
        .map(|cfg| tag_owners(workspace, cfg))
        .unwrap_or_default();
    let gets_release = |tag: &String| {
        options.create_release.matches_tag(tag, config.as_ref())
            && !config
                .as_ref()
                .is_some_and(|cfg| is_mirror_tag(tag, cfg, &owners))
    };

    if options.dry_run {
        if !new_tags.is_empty() {
            println!(
                "Would push {} new tags (skipped in dry-run mode)",
                new_tags.len()
            );
            for tag in new_tags {
                println!("  - {}", tag);
            }
            let release_tags: Vec<&String> =
                new_tags.iter().filter(|tag| gets_release(tag)).collect();
            if let Some(client) = client.filter(|_| !release_tags.is_empty()) {
                println!(
                    "Would create {} {} releases (skipped in dry-run mode)",
                    release_tags.len(),
                    client.forge().kind
                );
                for tag in release_tags {
                    println!("  - {}", tag);
                }
            }
        }
        return failures;
    }

    let mut release_tags = Vec::new();
    if !new_tags.is_empty() {
        println!("Pushing {} new tags", new_tags.len());
    }
    for tag in new_tags {
        match checkout.push(tag, false) {
            Ok(()) => release_tags.push(tag.clone()),
            Err(e) => failures.push(format!("{}: {}", tag, e)),
        }
    }
    *published |= !release_tags.is_empty();

    let Some(client) = client.filter(|_| options.create_release.is_enabled()) else {
        return failures;
    };

    let forge = client.forge().kind;
    if forge != ForgeKind::GitHub && options.open_discussion.is_enabled() {
        eprintln!(
            "Warning: open-discussion is ignored, because {} has no discussions.",
            forge
        );
    }

    match crate::git::tags_at_head(workspace) {
        Ok(tags) => {
            let earlier_tags = tags.into_iter().filter(|tag| {
                !new_tags.contains(tag) && parse_tag_with_config(tag, config.as_ref()).is_some()
            });
            release_tags.splice(0..0, earlier_tags);
        }
        Err(e) => failures.push(format!("tags at HEAD: {}", e)),
    }
    release_tags.retain(gets_release);

    for tag in &release_tags {
        println!("Creating {} release for {}", forge, tag);
        if let Err(e) = create_release_for_tag(client, tag, workspace, options, published) {
            failures.push(format!("{} release for {}: {}", forge, tag, e));
        }
    }

    failures
}

fn create_release_for_tag(
    client: &ForgeClient,
    tag: &str,
    workspace: &Path,
    options: &Options,
    published: &mut bool,
) -> Result<()> {
    let config = Config::load(workspace).ok();

    let body = match build_release_body_from_changelog(workspace, tag) {
        Some(body) => body,
        None => format!("Automated release for tag {}", tag),
    };

    let assets = resolve_release_assets(workspace, tag, &options.release_assets)?;
    if assets.is_empty() && !options.release_assets.is_empty() {
        eprintln!(
            "Warning: No release assets matched the configured patterns for {}.",
            tag
        );
    }

    let parsed_tag = parse_tag_with_config(tag, config.as_ref());
    let (package, version) = parsed_tag
        .as_ref()
        .map_or((tag, tag), |(package, version)| (package, version));
    let outcome = client.ensure_release(&ReleaseRequest {
        tag,
        version,
        body: &body,
        prerelease: tag_is_prerelease_with_config(tag, config.as_ref()),
        assets: &assets,
    })?;

    let published_now = outcome.state == ReleaseState::Published;
    let completed = outcome.state == ReleaseState::AlreadyPublished && !outcome.added.is_empty();
    *published |= published_now || completed;

    for asset in &assets {
        if outcome.added.contains(&asset.name) {
            println!(
                "Uploaded release asset '{}' from {}",
                asset.name,
                asset.path.display()
            );
        } else if !outcome.failed.iter().any(|(name, _)| *name == asset.name) {
            println!("Release asset '{}' is already uploaded", asset.name);
        }
    }
    let forge = client.forge();
    match outcome.state {
        ReleaseState::Published => println!(
            "Published {} release for {}: {}",
            forge.kind,
            tag,
            forge.release_url(tag)
        ),
        ReleaseState::AlreadyPublished => println!(
            "Found existing {} release for {}: {}",
            forge.kind,
            tag,
            forge.release_url(tag)
        ),
        ReleaseState::Unpublished => {}
    }
    if !outcome.failed.is_empty() {
        let failed: Vec<String> = outcome
            .failed
            .iter()
            .map(|(name, error)| format!("'{}' ({})", name, error))
            .collect();
        return Err(SampoError::Forge(format!(
            "failed to upload {}",
            failed.join(", ")
        )));
    }

    // Optionally open a Discussion for this release (based on filter)
    if published_now
        && forge.kind == ForgeKind::GitHub
        && parsed_tag.is_some()
        && options.open_discussion.matches(package)
    {
        match client.announce_release(tag, &body, options.discussion_category.as_deref()) {
            Ok(()) => println!("Opened GitHub Discussion for {}", tag),
            Err(e) => eprintln!("Warning: Failed to create discussion for {}: {}", tag, e),
        }
    }

    Ok(())
}

/// Build a release body by extracting the matching section from the crate's CHANGELOG.md
fn build_release_body_from_changelog(workspace: &Path, tag: &str) -> Option<String> {
    let config = Config::load(workspace).ok();
    let (crate_name, version) = parse_tag_with_config(tag, config.as_ref())?;

    // Find crate directory by name using the workspace API
    let ws = discover_workspace(workspace).ok()?;
    let crate_dir = ws
        .members
        .iter()
        .find(|c| c.name == crate_name)
        .map(|c| c.path.clone())
        // Fallback to a conventional path if discovery failed to find it
        .unwrap_or_else(|| workspace.join("crates").join(&crate_name));

    let changelog = crate_dir.join("CHANGELOG.md");
    extract_changelog_section(&changelog, &version)
}

/// Extract the section that follows the `##` heading for `version` until the next `##` or EOF.
///
/// The leading heading itself is stripped because the GitHub release title already
/// conveys the version. A collapsed range heading (`1.0.0 ... 1.2.0`) matches every version
/// it spans. Returns `None` when no section matches, so another release's notes are not reused.
fn extract_changelog_section(path: &Path, version: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut collecting = false;
    let mut collected = Vec::new();

    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(heading) = trimmed.strip_prefix("## ") {
            if collecting {
                break;
            }
            collecting = header_matches_release_version(heading.trim(), version);
            continue;
        }

        if collecting {
            collected.push(line);
        }
    }

    let body = collected.join("\n").trim().to_string();
    if body.is_empty() { None } else { Some(body) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_changelog_section_with_timestamp() {
        use std::fs;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("CHANGELOG.md");
        let content = "# my-crate\n\n## 1.2.3 — 2024-06-17\n\n### Patch changes\n\n- Fix: foo\n\n## 1.2.2\n\n- Older";
        fs::write(&file, content).unwrap();

        let got = extract_changelog_section(&file, "1.2.3").unwrap();
        assert!(got.starts_with("### Patch changes"));
        assert!(!got.contains("## 1.2.3"));
        assert!(got.contains("Fix: foo"));
        assert!(!got.contains("1.2.2"));
    }

    #[test]
    fn test_extract_changelog_section_without_timestamp() {
        use std::fs;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("CHANGELOG.md");
        let content =
            "# my-crate\n\n## 2.0.0\n\n- New feature\n\n## 1.9.0 — 2023-12-01\n\n- Previous";
        fs::write(&file, content).unwrap();

        let got = extract_changelog_section(&file, "2.0.0").unwrap();
        assert!(got.starts_with("- New feature"));
        assert!(!got.contains("## 2.0.0"));
        assert!(!got.contains("1.9.0"));
    }

    #[test]
    fn test_extract_changelog_section_without_section_for_version() {
        use std::fs;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("CHANGELOG.md");
        fs::write(
            &file,
            "# my-crate\n\n## 1.0.0-rc.1 — 2023-12-02\n\n- Candidate\n\n## 0.9.0 — 2023-12-01\n\n- Previous",
        )
        .unwrap();

        assert_eq!(extract_changelog_section(&file, "1.0.0"), None);
    }

    #[test]
    fn test_extract_changelog_section_for_version_inside_collapsed_range() {
        use std::fs;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("CHANGELOG.md");
        let content = "# my-crate\n\n## 1.3.0 — 2024-06-20\n\n### Minor changes\n\n- New feature\n\n## 1.0.1 ... 1.2.0 — 2024-06-19\n\nVersion bump only, to follow other packages.\n\n## 1.0.0\n\n- Initial";
        fs::write(&file, content).unwrap();

        assert_eq!(
            extract_changelog_section(&file, "1.1.0").as_deref(),
            Some("Version bump only, to follow other packages.")
        );
        assert_eq!(
            extract_changelog_section(&file, "1.3.0").as_deref(),
            Some("### Minor changes\n\n- New feature")
        );
    }
}
