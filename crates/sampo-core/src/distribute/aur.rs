use super::git_repo::{Credential, Manifest};
use super::platform::{self, Arch, Os};
use super::{Channel, Delivery, entry_binaries, metadata};
use crate::config::AurPackage;
use crate::errors::{Result, SampoError};
use crate::types::PackageInfo;
use std::fmt::Write;

const SSH_PRIVATE_KEY: &str = "AUR_SSH_PRIVATE_KEY";

/// The AUR creates a package at its first push.
pub(super) struct Package<'a> {
    package: &'a PackageInfo,
    entry: &'a AurPackage,
    name: String,
    binaries: Vec<String>,
}

impl<'a> Package<'a> {
    pub fn new(entry: &'a AurPackage, package: &'a PackageInfo, context: &str) -> Result<Self> {
        let name = entry
            .name
            .clone()
            .unwrap_or_else(|| format!("{}-bin", package.name));
        if !is_package_name(&name) {
            return Err(SampoError::Config(format!(
                "{context}: '{name}' is not a valid AUR package name: set name to lowercase letters, digits, '.', '_', '+' and '-', starting with a letter or a digit"
            )));
        }
        Ok(Self {
            package,
            entry,
            name,
            binaries: entry_binaries(&entry.binaries, package, context)?,
        })
    }
}

impl Channel for Package<'_> {
    fn package(&self) -> &PackageInfo {
        self.package
    }

    fn label(&self) -> String {
        format!("AUR package {}", self.name)
    }

    fn single_version(&self) -> Option<&'static str> {
        Some("a PKGBUILD")
    }

    fn receives(&self) -> String {
        "PKGBUILD and .SRCINFO".to_string()
    }

    fn feed(&self, delivery: &Delivery) -> Result<(bool, String)> {
        let archives = platform::archives(
            &delivery.release.assets,
            &self.package.name,
            Some(Os::Linux),
            delivery.downloads,
        )?;
        if archives.is_empty() {
            return Err(SampoError::Distribute(format!(
                "the release {} holds no Linux archive. Sampo reads the platform from the asset name, as in {}-x86_64-unknown-linux-gnu.tar.gz",
                delivery.tag, self.package.name
            )));
        }
        let version = pkgver(delivery.version)?;
        let sources: Vec<Source> = archives
            .iter()
            .map(|archive| {
                let arch = match archive.platform.arch {
                    Arch::Arm64 => "aarch64",
                    Arch::X86_64 => "x86_64",
                };
                Source {
                    arch,
                    // Named after the version, so that makepkg never takes the archive of
                    // another release from its cache.
                    file: format!(
                        "{}-{version}-{arch}{}",
                        self.name,
                        platform::archive_extension(archive.name).unwrap_or_default()
                    ),
                    url: archive.url,
                    sha256: &archive.sha256,
                }
            })
            .collect();
        let entry = self.entry;
        let metadata = metadata(
            &entry.description,
            &entry.homepage,
            &entry.license,
            delivery.client,
        )?;
        let build = Build {
            name: &self.name,
            version: &version,
            description: metadata.description.as_deref(),
            homepage: &metadata.homepage,
            license: metadata.license.as_deref(),
            sources: &sources,
            binaries: &self.binaries,
        };
        let (pkgbuild, srcinfo) = (build.pkgbuild(), build.srcinfo());

        if delivery.dry_run {
            return Ok((
                true,
                format!(
                    "would push PKGBUILD and .SRCINFO unless the AUR already holds them\n\n{pkgbuild}"
                ),
            ));
        }
        let url = entry
            .repository
            .clone()
            .unwrap_or_else(|| format!("ssh://aur@aur.archlinux.org/{}.git", self.name));
        Manifest {
            url: &url,
            credential: Credential::SshKey(SSH_PRIVATE_KEY),
            // The only branch the AUR accepts.
            branch: Some("master"),
            files: &[("PKGBUILD", &pkgbuild), (".SRCINFO", &srcinfo)],
            declared_version,
            version: delivery.version,
            message: &format!("{} {}", self.name, delivery.version),
        }
        .push(delivery.identity)
    }
}

struct Source<'a> {
    arch: &'static str,
    file: String,
    url: &'a str,
    sha256: &'a str,
}

struct Build<'a> {
    name: &'a str,
    version: &'a str,
    description: Option<&'a str>,
    homepage: &'a str,
    license: Option<&'a str>,
    /// Sorted by architecture.
    sources: &'a [Source<'a>],
    binaries: &'a [String],
}

impl Build<'_> {
    fn provides(&self) -> Option<&str> {
        self.name.strip_suffix("-bin")
    }

    fn pkgbuild(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "pkgname={}", shell_string(self.name));
        let _ = writeln!(out, "pkgver={}", shell_string(self.version));
        let _ = writeln!(out, "pkgrel=1");
        if let Some(description) = self.description {
            let _ = writeln!(out, "pkgdesc={}", shell_string(description));
        }
        let arches: Vec<String> = self
            .sources
            .iter()
            .map(|source| shell_string(source.arch))
            .collect();
        let _ = writeln!(out, "arch=({})", arches.join(" "));
        let _ = writeln!(out, "url={}", shell_string(self.homepage));
        if let Some(license) = self.license {
            let _ = writeln!(out, "license=({})", shell_string(license));
        }
        if let Some(provides) = self.provides() {
            // With its version, for the packages that depend on one.
            let versioned = format!("{provides}={}", self.version);
            let _ = writeln!(out, "provides=({})", shell_string(&versioned));
            let _ = writeln!(out, "conflicts=({})", shell_string(provides));
        }
        for source in self.sources {
            let _ = writeln!(
                out,
                "source_{}=({})",
                source.arch,
                shell_string(&format!("{}::{}", source.file, source.url))
            );
            let _ = writeln!(
                out,
                "sha256sums_{}=({})",
                source.arch,
                shell_string(source.sha256)
            );
        }

        let binaries: Vec<String> = self
            .binaries
            .iter()
            .map(|name| shell_string(name))
            .collect();
        let _ = writeln!(out, "\npackage() {{");
        let _ = writeln!(out, "  local binary path");
        let _ = writeln!(out, "  for binary in {}; do", binaries.join(" "));
        // makepkg extracts an archive as it is, where Homebrew enters a lone top-level directory.
        let _ = writeln!(
            out,
            "    for path in \"$srcdir/$binary\" \"$srcdir\"/*/\"$binary\"; do"
        );
        let _ = writeln!(out, "      [[ -f $path ]] && break");
        let _ = writeln!(out, "    done");
        let _ = writeln!(
            out,
            "    install -Dm755 \"$path\" \"$pkgdir/usr/bin/$binary\""
        );
        let _ = writeln!(out, "  done");
        let _ = writeln!(out, "}}");
        out
    }

    /// The fields in the order `makepkg --printsrcinfo` gives them. The AUR reads this file
    /// and never runs the PKGBUILD.
    fn srcinfo(&self) -> String {
        let mut out = format!("pkgbase = {}\n", self.name);
        let mut field = |key: &str, value: &str| {
            let _ = writeln!(out, "\t{key} = {}", one_line(value));
        };
        if let Some(description) = self.description {
            field("pkgdesc", description);
        }
        field("pkgver", self.version);
        field("pkgrel", "1");
        field("url", self.homepage);
        for source in self.sources {
            field("arch", source.arch);
        }
        if let Some(license) = self.license {
            field("license", license);
        }
        if let Some(provides) = self.provides() {
            field("provides", &format!("{provides}={}", self.version));
            field("conflicts", provides);
        }
        for source in self.sources {
            field(
                &format!("source_{}", source.arch),
                &format!("{}::{}", source.file, source.url),
            );
            field(&format!("sha256sums_{}", source.arch), source.sha256);
        }
        let _ = write!(out, "\npkgname = {}\n", self.name);
        out
    }
}

/// What the AUR takes as a repository name, which is narrower than a `pkgname`.
fn is_package_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_lowercase() || first.is_ascii_digit())
        && name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._+-".contains(&byte)
        })
}

/// A `pkgver` takes no hyphen, which the Arch guidelines replace with an underscore.
fn pkgver(version: &str) -> Result<String> {
    let pkgver = version.replace('-', "_");
    if pkgver.is_empty()
        || !pkgver
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._+".contains(&byte))
    {
        return Err(SampoError::Distribute(format!(
            "the version {version} cannot be a pkgver, which takes letters, digits, '.', '_' and '+'"
        )));
    }
    Ok(pkgver)
}

fn declared_version(pkgbuild: &str) -> Option<&str> {
    pkgbuild.lines().find_map(|line| {
        let value = line.trim().strip_prefix("pkgver=")?;
        Some(value.trim_matches(['\'', '"']))
    })
}

fn one_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn shell_string(value: &str) -> String {
    format!("'{}'", one_line(value).replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA_ARM: &str = "a8232aa7fc2a23b76e85dc999684929178b261f34ff85cfc577adea04eba22b0";
    const SHA_INTEL: &str = "d570a13daa69660fdb9f29acecc0deeefaf65c47a1b635755319236048415a16";

    fn sources() -> [Source<'static>; 2] {
        [
            Source {
                arch: "aarch64",
                file: "sampo-bin-0.25.0-aarch64.tar.gz".to_string(),
                url: "https://github.com/bruits/sampo/releases/download/cargo-sampo-v0.25.0/sampo-0.25.0-aarch64-unknown-linux-gnu.tar.gz",
                sha256: SHA_ARM,
            },
            Source {
                arch: "x86_64",
                file: "sampo-bin-0.25.0-x86_64.tar.gz".to_string(),
                url: "https://github.com/bruits/sampo/releases/download/cargo-sampo-v0.25.0/sampo-0.25.0-x86_64-unknown-linux-gnu.tar.gz",
                sha256: SHA_INTEL,
            },
        ]
    }

    #[test]
    fn renders_the_package_of_a_real_release() {
        let sources = sources();
        let build = Build {
            name: "sampo-bin",
            version: "0.25.0",
            description: Some("Automate changelogs, versioning, and publishing"),
            homepage: "https://github.com/bruits/sampo",
            license: Some("MIT"),
            sources: &sources,
            binaries: &["sampo".to_string()],
        };

        assert_eq!(
            build.pkgbuild(),
            format!(
                r#"pkgname='sampo-bin'
pkgver='0.25.0'
pkgrel=1
pkgdesc='Automate changelogs, versioning, and publishing'
arch=('aarch64' 'x86_64')
url='https://github.com/bruits/sampo'
license=('MIT')
provides=('sampo=0.25.0')
conflicts=('sampo')
source_aarch64=('sampo-bin-0.25.0-aarch64.tar.gz::https://github.com/bruits/sampo/releases/download/cargo-sampo-v0.25.0/sampo-0.25.0-aarch64-unknown-linux-gnu.tar.gz')
sha256sums_aarch64=('{SHA_ARM}')
source_x86_64=('sampo-bin-0.25.0-x86_64.tar.gz::https://github.com/bruits/sampo/releases/download/cargo-sampo-v0.25.0/sampo-0.25.0-x86_64-unknown-linux-gnu.tar.gz')
sha256sums_x86_64=('{SHA_INTEL}')

package() {{
  local binary path
  for binary in 'sampo'; do
    for path in "$srcdir/$binary" "$srcdir"/*/"$binary"; do
      [[ -f $path ]] && break
    done
    install -Dm755 "$path" "$pkgdir/usr/bin/$binary"
  done
}}
"#
            )
        );
        assert_eq!(
            build.srcinfo(),
            format!(
                "pkgbase = sampo-bin
\tpkgdesc = Automate changelogs, versioning, and publishing
\tpkgver = 0.25.0
\tpkgrel = 1
\turl = https://github.com/bruits/sampo
\tarch = aarch64
\tarch = x86_64
\tlicense = MIT
\tprovides = sampo=0.25.0
\tconflicts = sampo
\tsource_aarch64 = sampo-bin-0.25.0-aarch64.tar.gz::https://github.com/bruits/sampo/releases/download/cargo-sampo-v0.25.0/sampo-0.25.0-aarch64-unknown-linux-gnu.tar.gz
\tsha256sums_aarch64 = {SHA_ARM}
\tsource_x86_64 = sampo-bin-0.25.0-x86_64.tar.gz::https://github.com/bruits/sampo/releases/download/cargo-sampo-v0.25.0/sampo-0.25.0-x86_64-unknown-linux-gnu.tar.gz
\tsha256sums_x86_64 = {SHA_INTEL}

pkgname = sampo-bin
"
            )
        );
    }

    /// Runs `package()` with a fake `install` (BSD `install` has no `-D`) that records its source.
    #[cfg(unix)]
    #[test]
    fn picks_each_binary_from_the_archive_root_or_its_one_directory() {
        use std::os::unix::fs::PermissionsExt;
        let sources = sources();
        let binaries = ["a".to_string(), "b".to_string()];
        let build = Build {
            name: "tool-bin",
            version: "1.0",
            description: None,
            homepage: "https://example.com",
            license: None,
            sources: &sources,
            binaries: &binaries,
        };
        let dir = tempfile::tempdir().unwrap();
        let (fake, srcdir, pkgdir) = (dir.path().join("fake"), dir.path().join("src"), dir.path());
        std::fs::create_dir_all(srcdir.join("tool-1.0")).unwrap();
        std::fs::create_dir_all(&fake).unwrap();
        std::fs::write(
            fake.join("install"),
            "#!/bin/sh\n[ -f \"$2\" ] || exit 1\necho \"$2\" >> \"$pkgdir/picked\"\n",
        )
        .unwrap();
        std::fs::set_permissions(fake.join("install"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        std::fs::write(dir.path().join("PKGBUILD"), build.pkgbuild()).unwrap();
        let run = || {
            let path = format!("{}:{}", fake.display(), std::env::var("PATH").unwrap());
            std::process::Command::new("bash")
                .args(["-c", "set -eE; source ./PKGBUILD; package"])
                .current_dir(dir.path())
                .env("PATH", path)
                .env("srcdir", &srcdir)
                .env("pkgdir", pkgdir)
                .status()
                .unwrap()
        };
        std::fs::write(srcdir.join("a"), "").unwrap();
        std::fs::write(srcdir.join("tool-1.0/b"), "").unwrap();
        assert!(run().success());
        let picked = std::fs::read_to_string(pkgdir.join("picked")).unwrap();
        assert_eq!(picked, format!("{0}/a\n{0}/tool-1.0/b\n", srcdir.display()));

        std::fs::remove_file(srcdir.join("tool-1.0/b")).unwrap();
        assert!(!run().success(), "a missing binary must fail the package");
    }

    #[test]
    fn leaves_out_what_is_unknown_and_what_a_plain_name_does_not_stand_for() {
        let sources = sources();
        let build = Build {
            name: "sampo",
            version: "0.25.0",
            description: None,
            homepage: "https://example.com",
            license: None,
            sources: &sources[1..],
            binaries: &["a".to_string(), "b".to_string()],
        };

        let pkgbuild = build.pkgbuild();
        assert!(
            pkgbuild.starts_with(
                "pkgname='sampo'\npkgver='0.25.0'\npkgrel=1\narch=('x86_64')\nurl='https://example.com'\nsource_x86_64="
            ),
            "{pkgbuild}"
        );
        assert!(
            pkgbuild.contains("  for binary in 'a' 'b'; do\n"),
            "{pkgbuild}"
        );
        let srcinfo = build.srcinfo();
        assert!(
            srcinfo.starts_with(
                "pkgbase = sampo\n\tpkgver = 0.25.0\n\tpkgrel = 1\n\turl = https://example.com\n\tarch = x86_64\n\tsource_x86_64 = "
            ),
            "{srcinfo}"
        );
    }

    #[test]
    fn writes_any_value_as_an_inert_shell_string_on_one_line() {
        assert_eq!(
            shell_string("it's $(id) `id` \\"),
            r"'it'\''s $(id) `id` \'"
        );
        assert_eq!(
            shell_string("two\nlines\tand a tab"),
            "'two lines and a tab'"
        );

        let sources = sources();
        let srcinfo = Build {
            name: "sampo-bin",
            version: "0.25.0",
            description: Some("first\n\tpkgver = 9"),
            homepage: "https://example.com",
            license: None,
            sources: &sources,
            binaries: &["sampo".to_string()],
        }
        .srcinfo();
        assert!(
            srcinfo.contains("\tpkgdesc = first pkgver = 9\n"),
            "{srcinfo}"
        );
    }

    #[test]
    fn accepts_only_names_and_versions_the_aur_takes() {
        for name in ["sampo-bin", "7zip", "lib32-tool", "g++_x.y"] {
            assert!(is_package_name(name), "{name}");
        }
        for name in [
            "",
            "-tool",
            ".tool",
            "Tool-bin",
            "tool@1.2",
            "@scope/tool-bin",
            "a b",
            "$(id)",
        ] {
            assert!(!is_package_name(name), "{name}");
        }

        assert_eq!(pkgver("1.2.3").unwrap(), "1.2.3");
        assert_eq!(pkgver("1.2.3+build-7").unwrap(), "1.2.3+build_7");
        for version in ["", "1:2.0", "1.0/2", "1.0 2", "1.0'$(id)"] {
            assert!(pkgver(version).is_err(), "{version}");
        }
    }

    #[test]
    fn reads_the_version_of_a_pkgbuild() {
        assert_eq!(
            declared_version("pkgname='a-bin'\npkgver='1.2.3'\npkgrel=1\n"),
            Some("1.2.3")
        );
        assert_eq!(declared_version("pkgname=a\npkgver=1.2.3\n"), Some("1.2.3"));
        assert_eq!(declared_version("pkgname=a\n"), None);
    }
}
