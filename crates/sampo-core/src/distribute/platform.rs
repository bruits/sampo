use super::downloads::Downloads;
use crate::errors::{Result, SampoError};
use crate::forge::Asset;
use std::collections::BTreeMap;
use std::fmt;

const ARCHIVE_EXTENSIONS: [&str; 6] =
    [".tar.gz", ".tgz", ".tar.xz", ".tar.bz2", ".tar.zst", ".zip"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Os {
    MacOs,
    Linux,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Arch {
    Arm64,
    X86_64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Platform {
    pub os: Os,
    pub arch: Arch,
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let os = match self.os {
            Os::MacOs => "macOS",
            Os::Linux => "Linux",
        };
        let arch = match self.arch {
            Arch::Arm64 => "arm64",
            Arch::X86_64 => "x86_64",
        };
        write!(f, "{os} {arch}")
    }
}

/// Reads Rust target triples and Go-style names. Names are compared token by token, since
/// `darwin` holds `win`, and `arm64` holds `arm`.
fn classify(asset_name: &str, package_name: &str) -> Option<(Platform, bool)> {
    let name = asset_name.to_ascii_lowercase();
    let stem = name.strip_suffix(archive_extension(&name)?)?;
    // A package named after a platform must not pass for one.
    let stem = stem
        .strip_prefix(&package_name.to_ascii_lowercase())
        .unwrap_or(stem);
    let tokens: Vec<&str> = stem.split(['-', '_', '.']).collect();
    let has = |token: &str| tokens.contains(&token);

    let os = match (
        has("darwin") || has("macos") || has("osx"),
        has("linux") && !has("android"),
    ) {
        (true, false) => Os::MacOs,
        (false, true) => Os::Linux,
        _ => return None,
    };
    let arch = match (
        has("aarch64") || has("arm64"),
        has("amd64") || has("x64") || tokens.windows(2).any(|pair| pair == ["x86", "64"]),
    ) {
        (true, false) => Arch::Arm64,
        (false, true) => Arch::X86_64,
        _ => return None,
    };

    Some((Platform { os, arch }, has("musl")))
}

pub(super) struct Archive<'a> {
    pub platform: Platform,
    pub name: &'a str,
    pub url: &'a str,
    pub sha256: String,
}

/// One archive per platform the release serves, sorted by platform. With `os`, the archives
/// of the other systems are left out before anything is asked of them.
pub(super) fn archives<'a>(
    assets: &'a [Asset],
    package_name: &str,
    os: Option<Os>,
    downloads: &Downloads,
) -> Result<Vec<Archive<'a>>> {
    archives_by_platform(assets, package_name, os)?
        .into_iter()
        .map(|(platform, asset)| {
            Ok(Archive {
                platform,
                name: &asset.name,
                url: &asset.url,
                sha256: downloads.sha256(asset)?,
            })
        })
        .collect()
}

pub(super) fn archive_extension(asset_name: &str) -> Option<&'static str> {
    let name = asset_name.to_ascii_lowercase();
    ARCHIVE_EXTENSIONS
        .into_iter()
        .find(|extension| name.ends_with(extension))
}

/// A musl build loses to another build of its platform. Any other tie is an error.
fn archives_by_platform<'a>(
    assets: &'a [Asset],
    package_name: &str,
    os: Option<Os>,
) -> Result<BTreeMap<Platform, &'a Asset>> {
    let mut candidates: BTreeMap<Platform, Vec<(&Asset, bool)>> = BTreeMap::new();
    for asset in assets {
        if let Some((platform, musl)) = classify(&asset.name, package_name)
            && os.is_none_or(|os| platform.os == os)
        {
            candidates.entry(platform).or_default().push((asset, musl));
        }
    }

    candidates
        .into_iter()
        .map(|(platform, mut found)| {
            if found.len() > 1 && found.iter().any(|(_, musl)| !musl) {
                found.retain(|(_, musl)| !musl);
            }
            match found.as_slice() {
                [(asset, _)] => Ok((platform, *asset)),
                _ => Err(SampoError::Distribute(format!(
                    "the release holds several archives for {platform} ({}), and Sampo cannot choose between them",
                    found
                        .iter()
                        .map(|(asset, _)| asset.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> Asset {
        let url = format!("https://example.com/{name}");
        Asset {
            name: name.to_string(),
            url: url.clone(),
            sha256: None,
            download_url: url,
        }
    }

    fn platform(os: Os, arch: Arch) -> Platform {
        Platform { os, arch }
    }

    #[test]
    fn reads_rust_triples_and_go_style_names() {
        let cases = [
            (
                "sampo-0.25.0-aarch64-apple-darwin.tar.gz",
                Os::MacOs,
                Arch::Arm64,
            ),
            (
                "sampo-0.25.0-x86_64-apple-darwin.tar.gz",
                Os::MacOs,
                Arch::X86_64,
            ),
            (
                "sampo-0.25.0-aarch64-unknown-linux-gnu.tar.gz",
                Os::Linux,
                Arch::Arm64,
            ),
            (
                "sampo-0.25.0-x86_64-unknown-linux-gnu.tar.gz",
                Os::Linux,
                Arch::X86_64,
            ),
            (
                "jjpwrgem-x86_64-unknown-linux-musl.tar.xz",
                Os::Linux,
                Arch::X86_64,
            ),
            ("tool_1.2.3_linux_amd64.tar.gz", Os::Linux, Arch::X86_64),
            ("tool_1.2.3_darwin_arm64.zip", Os::MacOs, Arch::Arm64),
            ("Tool-macOS-x64.tgz", Os::MacOs, Arch::X86_64),
        ];
        for (name, os, arch) in cases {
            assert_eq!(
                classify(name, "sampo").map(|(found, _)| found),
                Some(platform(os, arch)),
                "{name}"
            );
        }
    }

    #[test]
    fn leaves_out_what_is_not_a_macos_or_linux_archive() {
        for name in [
            // `darwin` holds `win`, and this one is a Windows build in a `.tar.gz`.
            "sampo-0.25.0-x86_64-pc-windows-msvc.tar.gz",
            "sampo-0.25.0-x86_64-pc-windows-msvc.zip",
            "tool_1.2.3_windows_arm64.zip",
            "tool-aarch64-linux-android.tar.gz",
            "tool-aarch64-apple-ios.tar.gz",
            "tool-armv7-unknown-linux-gnueabihf.tar.gz",
            "tool-i686-unknown-linux-gnu.tar.gz",
            "tool_1.2.3_linux_arm.tar.gz",
            "tool_1.2.3_linux_386.tar.gz",
            "tool-x86_64-unknown-freebsd.tar.gz",
            "sampo-0.25.0-x86_64-apple-darwin.tar.gz.sha256",
            "sampo_0.25.0_amd64.deb",
            "source.tar.gz",
        ] {
            assert_eq!(classify(name, "tool"), None, "{name}");
        }
    }

    #[test]
    fn a_package_named_after_a_platform_does_not_pass_for_one() {
        assert_eq!(
            classify(
                "linux-tools-1.0.0-aarch64-apple-darwin.tar.gz",
                "linux-tools"
            )
            .map(|(found, _)| found),
            Some(platform(Os::MacOs, Arch::Arm64))
        );
    }

    #[test]
    fn keeps_one_archive_per_platform_from_a_real_release() {
        // The assets of `cargo-sampo-github-action-v0.23.0`.
        let assets = [
            asset("sampo-github-action-0.23.0-x86_64-apple-darwin.tar.gz"),
            asset("sampo-github-action-0.23.0-x86_64-pc-windows-msvc.tar.gz"),
            asset("sampo-github-action-0.23.0-x86_64-unknown-linux-gnu.tar.gz"),
        ];

        let archives = archives_by_platform(&assets, "sampo-github-action", None).unwrap();

        let names: Vec<(Platform, &str)> = archives
            .iter()
            .map(|(platform, asset)| (*platform, asset.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                (
                    platform(Os::MacOs, Arch::X86_64),
                    "sampo-github-action-0.23.0-x86_64-apple-darwin.tar.gz"
                ),
                (
                    platform(Os::Linux, Arch::X86_64),
                    "sampo-github-action-0.23.0-x86_64-unknown-linux-gnu.tar.gz"
                ),
            ]
        );
    }

    #[test]
    fn prefers_the_gnu_build_over_the_musl_one() {
        let assets = [
            asset("tool-x86_64-unknown-linux-musl.tar.gz"),
            asset("tool-x86_64-unknown-linux-gnu.tar.gz"),
        ];

        let archives = archives_by_platform(&assets, "tool", None).unwrap();

        assert_eq!(
            archives[&platform(Os::Linux, Arch::X86_64)].name,
            "tool-x86_64-unknown-linux-gnu.tar.gz"
        );
    }

    #[test]
    fn refuses_to_choose_between_two_archives_of_one_platform() {
        let assets = [
            asset("tool-x86_64-unknown-linux-gnu.tar.gz"),
            asset("tool-x86_64-unknown-linux-gnu.zip"),
        ];

        let error = archives_by_platform(&assets, "tool", None)
            .unwrap_err()
            .to_string();

        assert!(
            error.contains("several archives for Linux x86_64")
                && error.contains("tool-x86_64-unknown-linux-gnu.zip"),
            "{error}"
        );
    }

    #[test]
    fn a_tie_on_another_system_does_not_stop_the_one_asked_for() {
        let assets = [
            asset("tool-x86_64-unknown-linux-gnu.tar.gz"),
            asset("tool-aarch64-apple-darwin.tar.gz"),
            asset("tool-aarch64-apple-darwin.zip"),
        ];

        assert!(archives_by_platform(&assets, "tool", None).is_err());
        let linux = archives_by_platform(&assets, "tool", Some(Os::Linux)).unwrap();

        assert_eq!(
            linux.keys().collect::<Vec<_>>(),
            [&platform(Os::Linux, Arch::X86_64)]
        );
    }
}
