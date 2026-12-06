use crate::changeset::ChangesetInfo;
use crate::config::Config;
use crate::errors::{Result, SampoError};
use crate::filters::should_ignore_package;
use crate::release::{resolve_config_groups, resolve_package_spec};
use crate::types::Workspace;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn mirrored_groups(workspace: &Workspace, config: &Config) -> Result<Vec<Vec<String>>> {
    resolve_config_groups(
        workspace,
        &config.mirrored_dependencies,
        "packages.mirrored",
    )
}

pub fn mirror_parents(workspace: &Workspace, config: &Config) -> Result<BTreeMap<String, String>> {
    let mut parents = BTreeMap::new();
    for group in mirrored_groups(workspace, config)? {
        if let Some((parent, mirrors)) = group.split_first() {
            for mirror in mirrors {
                parents.insert(mirror.clone(), parent.clone());
            }
        }
    }
    Ok(parents)
}

/// Refuses a config where a mirror has two parents or mirrors of its own, a member is
/// ignored, or a mirror's version differs from its parent's. Returns each mirror's parent.
pub fn validate_mirrors(
    workspace: &Workspace,
    config: &Config,
) -> Result<BTreeMap<String, String>> {
    let groups = mirrored_groups(workspace, config)?;
    let group_parents: BTreeSet<&String> =
        groups.iter().filter_map(|group| group.first()).collect();
    let mut parents: BTreeMap<&String, &String> = BTreeMap::new();
    for (idx, group) in groups.iter().enumerate() {
        let context = format!("packages.mirrored group {}", idx + 1);
        let (parent, mirrors) = match group.split_first() {
            Some((parent, mirrors)) if !mirrors.is_empty() => (parent, mirrors),
            _ => {
                return Err(SampoError::Config(format!(
                    "{context}: list a parent, then at least one mirror."
                )));
            }
        };
        let parent_info = member(workspace, parent);
        refuse_ignored(workspace, config, parent, &context)?;
        for mirror in mirrors {
            if mirror == parent {
                return Err(SampoError::Config(format!(
                    "{context}: '{parent}' cannot mirror itself."
                )));
            }
            if group_parents.contains(mirror) {
                return Err(SampoError::Config(format!(
                    "{context}: '{mirror}' is a parent, so it cannot mirror '{parent}'. A mirror cannot have mirrors of its own."
                )));
            }
            if let Some(other) = parents.insert(mirror, parent)
                && other != parent
            {
                return Err(SampoError::Config(format!(
                    "{context}: '{mirror}' already mirrors '{other}', so it cannot mirror '{parent}'."
                )));
            }
            refuse_ignored(workspace, config, mirror, &context)?;
            let mirror_info = member(workspace, mirror);
            if mirror_info.version != parent_info.version {
                return Err(SampoError::Config(format!(
                    "{context}: '{mirror}' is at {}, but it mirrors '{parent}' at {}. Set the version of '{mirror}' to {} first.",
                    mirror_info.version, parent_info.version, parent_info.version
                )));
            }
        }
    }
    Ok(parents
        .into_iter()
        .map(|(mirror, parent)| (mirror.clone(), parent.clone()))
        .collect())
}

pub fn refuse_mirror_changesets<'a>(
    workspace: &Workspace,
    config: &Config,
    changesets: impl IntoIterator<Item = &'a ChangesetInfo>,
) -> Result<()> {
    let parents = mirror_parents(workspace, config)?;
    if parents.is_empty() {
        return Ok(());
    }
    for changeset in changesets {
        for (spec, _, _) in &changeset.entries {
            let identifier = resolve_package_spec(workspace, spec)?.canonical_identifier();
            if let Some(parent) = parents.get(identifier) {
                return Err(SampoError::Changeset(format!(
                    "Changeset {} names '{identifier}', which mirrors '{parent}'. Name '{parent}' instead.",
                    changeset.path.display()
                )));
            }
        }
    }
    Ok(())
}

fn member<'a>(workspace: &'a Workspace, identifier: &str) -> &'a crate::types::PackageInfo {
    workspace
        .find_by_identifier(identifier)
        .expect("resolve_config_groups only returns workspace members")
}

fn refuse_ignored(
    workspace: &Workspace,
    config: &Config,
    identifier: &str,
    context: &str,
) -> Result<()> {
    if should_ignore_package(config, workspace, member(workspace, identifier))? {
        return Err(SampoError::Config(format!(
            "{context}: '{identifier}' is ignored (packages.ignore or ignore_unpublished), so it cannot be part of a mirrored group."
        )));
    }
    Ok(())
}
