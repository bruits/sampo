use crate::{Config, PackageKind, discover_workspace, mirror_parents};
use semver::Version;
use std::path::Path;

pub(super) fn tag_owners(workspace: &Path, config: &Config) -> Vec<(PackageKind, String, bool)> {
    let Ok(ws) = discover_workspace(workspace) else {
        return Vec::new();
    };
    let Ok(parents) = mirror_parents(&ws, config) else {
        return Vec::new();
    };
    ws.members
        .iter()
        .map(|info| {
            let is_mirror = parents.contains_key(info.canonical_identifier());
            (info.kind, info.name.clone(), is_mirror)
        })
        .collect()
}

/// A tag template without the ecosystem can give a mirror its parent's tag, so a tag
/// counts as a mirror's only when every package building it is a mirror.
pub(super) fn is_mirror_tag(
    tag: &str,
    config: &Config,
    owners: &[(PackageKind, String, bool)],
) -> bool {
    config.parse_tag(tag).is_some_and(|(_, version)| {
        let mut builders = owners
            .iter()
            .filter(|(kind, name, _)| config.build_tag_name(*kind, name, &version) == tag)
            .peekable();
        builders.peek().is_some() && builders.all(|(_, _, is_mirror)| *is_mirror)
    })
}

/// Parse a tag through the configured templates (or the default templates
/// when no config is available).
pub(super) fn parse_tag_with_config(
    tag: &str,
    config: Option<&Config>,
) -> Option<(String, String)> {
    match config {
        Some(cfg) => cfg.parse_tag(tag),
        None => Config::default().parse_tag(tag),
    }
}

pub(super) fn tag_is_prerelease_with_config(tag: &str, config: Option<&Config>) -> bool {
    parse_tag_with_config(tag, config)
        .and_then(|(_name, version)| Version::parse(&version).ok())
        .map(|parsed| !parsed.pre.is_empty())
        .unwrap_or_else(|| {
            // Fallback: try to parse version directly from short tag format
            if tag.starts_with('v') {
                Version::parse(tag.trim_start_matches('v'))
                    .map(|v| !v.pre.is_empty())
                    .unwrap_or(false)
            } else {
                false
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_tags_are_told_apart_from_their_parent_tags() {
        let config = Config::default();
        let owners = [
            (PackageKind::Cargo, "cli".to_string(), false),
            (PackageKind::Npm, "@acme/cli-linux".to_string(), true),
            (PackageKind::Npm, "cli".to_string(), true),
        ];

        let mirror_tag = config.build_tag_name(PackageKind::Npm, "@acme/cli-linux", "1.2.0");
        let parent_tag = config.build_tag_name(PackageKind::Cargo, "cli", "1.2.0");
        assert!(is_mirror_tag(&mirror_tag, &config, &owners));
        assert!(!is_mirror_tag(&parent_tag, &config, &owners));
    }

    fn tag_is_prerelease(tag: &str) -> bool {
        tag_is_prerelease_with_config(tag, None)
    }

    #[test]
    fn tag_pre_release_detection() {
        assert!(tag_is_prerelease("sampo-v1.2.0-alpha.1"));
        assert!(!tag_is_prerelease("sampo-v1.2.0"));
        assert!(!tag_is_prerelease("invalid"));
    }

    #[test]
    fn parse_tag_with_default_template() {
        assert_eq!(
            parse_tag_with_config("my-crate-v1.2.3", None),
            Some(("my-crate".to_string(), "1.2.3".to_string()))
        );
        assert_eq!(
            parse_tag_with_config("sampo-v0.9.0", None),
            Some(("sampo".to_string(), "0.9.0".to_string()))
        );
        assert_eq!(
            parse_tag_with_config("sampo-github-action-v0.8.2", None),
            Some(("sampo-github-action".to_string(), "0.8.2".to_string()))
        );
        assert_eq!(parse_tag_with_config("nope", None), None);
        // Short tags require explicit `git.short_tags` config; under the
        // default template a bare `v…` doesn't match the `{package_name}` slot.
        assert_eq!(parse_tag_with_config("v1.2.3", None), None);
    }

    #[test]
    fn parse_tag_with_config_handles_short_format() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[git]\nshort_tags = \"my-package\"\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();

        assert_eq!(
            parse_tag_with_config("v1.2.3", Some(&config)),
            Some(("my-package".to_string(), "1.2.3".to_string()))
        );

        assert_eq!(
            parse_tag_with_config("v1.2.3-alpha.1", Some(&config)),
            Some(("my-package".to_string(), "1.2.3-alpha.1".to_string()))
        );

        assert_eq!(
            parse_tag_with_config("other-package-v2.0.0", Some(&config)),
            Some(("other-package".to_string(), "2.0.0".to_string()))
        );

        assert_eq!(parse_tag_with_config("v1.2", Some(&config)), None);
        assert_eq!(parse_tag_with_config("vfoo", Some(&config)), None);
    }

    #[test]
    fn parse_tag_honours_custom_tag_format() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[git]\ntag_format = \"{ecosystem}-{package_name}-v{version}\"\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();
        assert_eq!(
            parse_tag_with_config("cargo-my-crate-v1.2.3", Some(&config)),
            Some(("my-crate".to_string(), "1.2.3".to_string()))
        );
        // Default-shape tags no longer match once the user opts into the
        // disambiguating template.
        assert_eq!(
            parse_tag_with_config("my-crate-v1.2.3", Some(&config)),
            None
        );
    }

    #[test]
    fn tag_is_prerelease_with_config_detects_short_format_prereleases() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".sampo")).unwrap();
        fs::write(
            temp.path().join(".sampo/config.toml"),
            "[git]\nshort_tags = \"my-package\"\n",
        )
        .unwrap();

        let config = Config::load(temp.path()).unwrap();

        assert!(tag_is_prerelease_with_config(
            "v1.0.0-alpha.1",
            Some(&config)
        ));
        assert!(tag_is_prerelease_with_config("v2.0.0-beta", Some(&config)));
        assert!(tag_is_prerelease_with_config("v1.0.0-rc.1", Some(&config)));

        assert!(!tag_is_prerelease_with_config("v1.0.0", Some(&config)));
        assert!(!tag_is_prerelease_with_config("v2.3.4", Some(&config)));

        assert!(tag_is_prerelease_with_config(
            "other-v1.0.0-alpha.1",
            Some(&config)
        ));
        assert!(!tag_is_prerelease_with_config(
            "other-v1.0.0",
            Some(&config)
        ));
    }
}
