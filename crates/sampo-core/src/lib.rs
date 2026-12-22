pub mod adapters;
pub mod changeset;
pub mod check;
pub mod ci;
pub mod config;
pub mod distribute;
pub mod enrichment;
pub mod errors;
pub mod filters;
pub mod forge;
pub mod git;
pub mod markdown;
pub mod mirror;
pub mod prerelease;
pub mod process;
pub mod publish;
pub mod release;
pub mod tag_template;
pub mod types;
pub mod workspace;

/// Common User-Agent header for all HTTP requests.
pub const USER_AGENT: &str = concat!("sampo-core/", env!("CARGO_PKG_VERSION"));

// Re-export commonly used items
pub use changeset::{
    ChangesetInfo, load_changesets, parse_changeset, render_changeset_markdown,
    render_changeset_markdown_with_tags,
};
pub use config::{
    AurPackage, AutomaticEntries, BumpDependents, Config, ForgeConfig, HomebrewTap,
    PackageSelection, S3Bucket,
};
pub use distribute::{DistributeOutput, check_distribute_config, run_distribute};
pub use enrichment::{
    AcknowledgmentStyle, Acknowledgments, CommitInfo, enrich_changeset_message,
    get_commit_hash_for_path,
};
pub use errors::{Result, SampoError, WorkspaceError};
pub use filters::{
    filter_members, list_visible_packages, should_ignore_package, should_tag_unpublished,
    wildcard_match,
};
pub use forge::{
    Approval, Asset, ChangeRequest, ChangeRequestDetails, CommentOutcome, Download, FileText,
    Forge, ForgeClient, ForgeKind, Release, ReleaseAsset, ReleaseOutcome, ReleaseRequest,
    ReleaseState, Repository, Token, TreeEntry, TreeSource,
};
pub use git::current_branch;
pub use markdown::format_markdown_list_item;
pub use mirror::{mirror_parents, refuse_mirror_changesets, validate_mirrors};
pub use prerelease::{
    VersionChange, enter_prerelease, exit_prerelease, restore_preserved_changesets,
    validate_prerelease_entry,
};
pub use publish::{PublishExtraArgs, run_publish, tag_published_crate, topo_order};
pub use release::{
    build_dependency_updates, bump_version, create_dependency_update_entry,
    create_fixed_dependency_policy_entry, create_linked_dependency_policy_entry,
    create_structural_version_coupling_entry, detect_all_dependency_explanations,
    detect_fixed_dependency_policy_packages, filter_prerelease_entries,
    format_dependency_updates_message, header_matches_release_version, infer_bump_from_versions,
    run_release, run_stabilize_release,
};
pub use types::{
    Bump, ChangelogCategory, ConstraintCheckResult, ConstraintViolation, DependencyUpdate,
    PackageInfo, PackageKind, ParsedChangeType, PublishOutput, ReleaseOutput, ReleasedPackage,
    Workspace,
};
pub use workspace::{discover_packages_at, discover_workspace, find_sampo_root};

#[cfg(test)]
mod release_tests;
