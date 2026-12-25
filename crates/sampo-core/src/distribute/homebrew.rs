use super::git_repo::{Credential, Manifest};
use super::platform::{self, Arch, Archive, Os};
use super::{Channel, Delivery, entry_binaries, metadata};
use crate::config::HomebrewTap;
use crate::errors::{Result, SampoError};
use crate::types::PackageInfo;
use std::fmt::Write;

const TAP_TOKEN: &str = "HOMEBREW_TAP_TOKEN";

pub(super) struct Tap<'a> {
    package: &'a PackageInfo,
    entry: &'a HomebrewTap,
    formula: String,
    binaries: Vec<String>,
}

impl<'a> Tap<'a> {
    pub fn new(entry: &'a HomebrewTap, package: &'a PackageInfo, context: &str) -> Result<Self> {
        let formula = entry.name.clone().unwrap_or_else(|| package.name.clone());
        if !is_formula_name(&formula) {
            return Err(SampoError::Config(format!(
                "{context}: '{formula}' is not a valid formula name: set name to lowercase letters and digits, in words joined by '-' or '_'"
            )));
        }
        Ok(Self {
            package,
            entry,
            formula,
            binaries: entry_binaries(&entry.binaries, package, context)?,
        })
    }
}

impl Channel for Tap<'_> {
    fn package(&self) -> &PackageInfo {
        self.package
    }

    fn label(&self) -> String {
        format!("Homebrew tap {}", self.entry.tap)
    }

    fn single_version(&self) -> Option<&'static str> {
        Some("a formula")
    }

    fn receives(&self) -> String {
        format!("Formula/{}.rb", self.formula)
    }

    fn feed(&self, delivery: &Delivery) -> Result<(bool, String)> {
        let archives = platform::archives(
            &delivery.release.assets,
            &self.package.name,
            None,
            delivery.downloads,
        )?;
        if archives.is_empty() {
            return Err(SampoError::Distribute(format!(
                "the release {} holds no macOS or Linux archive. Sampo reads the platform from the asset name, as in {}-x86_64-apple-darwin.tar.gz",
                delivery.tag, self.package.name
            )));
        }
        let entry = self.entry;
        let metadata = metadata(
            &entry.description,
            &entry.homepage,
            &entry.license,
            delivery.client,
        )?;
        let formula = Formula {
            name: &self.formula,
            description: metadata.description.as_deref(),
            homepage: &metadata.homepage,
            version: delivery.version,
            license: metadata.license.as_deref(),
            archives: &archives,
            binaries: &self.binaries,
        }
        .render();

        let path = self.receives();
        if delivery.dry_run {
            return Ok((
                true,
                format!("would push {path} unless the tap already holds it\n\n{formula}"),
            ));
        }
        Manifest {
            url: &tap_url(&entry.tap, delivery.taps_url),
            credential: Credential::Token(TAP_TOKEN),
            branch: None,
            files: &[(&path, &formula)],
            declared_version,
            version: delivery.version,
            message: &format!("{} {}", self.formula, delivery.version),
        }
        .push(delivery.identity)
    }
}

/// Expands `owner/repo` under `taps_url`. Anything else is a git URL already.
fn tap_url(tap: &str, taps_url: &str) -> String {
    let is_part = |part: &str| {
        !part.is_empty()
            && !part.starts_with('.')
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    };
    match tap.split_once('/') {
        Some((owner, repo)) if is_part(owner) && is_part(repo) => {
            format!("{taps_url}/{owner}/{repo}.git")
        }
        _ => tap.to_string(),
    }
}

struct Formula<'a> {
    name: &'a str,
    description: Option<&'a str>,
    homepage: &'a str,
    version: &'a str,
    license: Option<&'a str>,
    /// Sorted by platform.
    archives: &'a [Archive<'a>],
    binaries: &'a [String],
}

impl Formula<'_> {
    fn render(&self) -> String {
        let mut out = format!("class {} < Formula\n", class_name(self.name));
        if let Some(description) = self.description.map(tidy_description) {
            let _ = writeln!(out, "  desc {}", ruby_string(&description));
        }
        let _ = writeln!(out, "  homepage {}", ruby_string(self.homepage));
        let _ = writeln!(out, "  version {}", ruby_string(self.version));
        if let Some(license) = self.license {
            let _ = writeln!(out, "  license {}", ruby_string(license));
        }

        for (os, block) in [(Os::MacOs, "on_macos"), (Os::Linux, "on_linux")] {
            let mut archives = self
                .archives
                .iter()
                .filter(|archive| archive.platform.os == os)
                .peekable();
            if archives.peek().is_none() {
                continue;
            }
            let _ = writeln!(out, "\n  {block} do");
            for archive in archives {
                let cpu = match archive.platform.arch {
                    Arch::Arm64 => "on_arm",
                    Arch::X86_64 => "on_intel",
                };
                let _ = writeln!(out, "    {cpu} do");
                let _ = writeln!(out, "      url {}", ruby_string(archive.url));
                let _ = writeln!(out, "      sha256 {}", ruby_string(&archive.sha256));
                let _ = writeln!(out, "    end");
            }
            let _ = writeln!(out, "  end");
        }

        let binaries: Vec<String> = self.binaries.iter().map(|name| ruby_string(name)).collect();
        let _ = writeln!(out, "\n  def install");
        let _ = writeln!(out, "    bin.install {}", binaries.join(", "));
        let _ = writeln!(out, "  end");
        let _ = writeln!(out, "\n  test do");
        for binary in &binaries {
            let _ = writeln!(out, "    assert_predicate bin/{binary}, :executable?");
        }
        let _ = writeln!(out, "  end");
        out.push_str("end\n");
        out
    }
}

/// A subset of what Homebrew allows, which always gives a valid class name.
fn is_formula_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_lowercase())
        && name.split(['-', '_']).all(|word| {
            !word.is_empty()
                && word
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

fn declared_version(formula: &str) -> Option<&str> {
    formula
        .lines()
        .find_map(|line| line.trim().strip_prefix("version \"")?.strip_suffix('"'))
}

fn class_name(name: &str) -> String {
    name.split(['-', '_'])
        .flat_map(|word| {
            let mut letters = word.chars();
            letters
                .next()
                .map(|first| first.to_ascii_uppercase())
                .into_iter()
                .chain(letters)
        })
        .collect()
}

/// The shape `brew style` wants: one line, a capital, no article, no full stop.
fn tidy_description(raw: &str) -> String {
    let line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text = line.trim_end_matches('.');
    for article in ["A ", "An ", "The "] {
        if let Some(rest) = text.strip_prefix(article) {
            text = rest;
            break;
        }
    }
    let mut letters = text.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

fn ruby_string(value: &str) -> String {
    let mut literal = String::with_capacity(value.len() + 2);
    literal.push('"');
    let mut characters = value.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '"' | '\\' => literal.extend(['\\', character]),
            // `#{`, `#$` and `#@` interpolate.
            '#' if matches!(characters.peek(), Some('{' | '$' | '@')) => literal.push_str("\\#"),
            character if character.is_control() => literal.push(' '),
            character => literal.push(character),
        }
    }
    literal.push('"');
    literal
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distribute::platform::Platform;

    fn archive(os: Os, arch: Arch, target: &'static str, sha256: &'static str) -> Archive<'static> {
        Archive {
            platform: Platform { os, arch },
            name: "",
            url: Box::leak(
                format!(
                    "https://github.com/bruits/sampo/releases/download/cargo-sampo-v0.25.0/sampo-0.25.0-{target}.tar.gz"
                )
                .into_boxed_str(),
            ),
            sha256: sha256.to_string(),
        }
    }

    #[test]
    fn renders_the_formula_of_a_real_release() {
        // The archives and digests of `cargo-sampo-v0.25.0`.
        let archives = [
            archive(
                Os::MacOs,
                Arch::Arm64,
                "aarch64-apple-darwin",
                "e062264a502ada4a747585b322023572b0b8812e0a4127ac6f1f030481ee986a",
            ),
            archive(
                Os::MacOs,
                Arch::X86_64,
                "x86_64-apple-darwin",
                "184be9e8ad722b03b44cf753753c7f67b492bd739e199689852a0f33be75e49d",
            ),
            archive(
                Os::Linux,
                Arch::Arm64,
                "aarch64-unknown-linux-gnu",
                "a8232aa7fc2a23b76e85dc999684929178b261f34ff85cfc577adea04eba22b0",
            ),
            archive(
                Os::Linux,
                Arch::X86_64,
                "x86_64-unknown-linux-gnu",
                "d570a13daa69660fdb9f29acecc0deeefaf65c47a1b635755319236048415a16",
            ),
        ];
        let formula = Formula {
            name: "sampo",
            description: Some("Automate changelogs, versioning, and publishing"),
            homepage: "https://github.com/bruits/sampo",
            version: "0.25.0",
            license: Some("MIT"),
            archives: &archives,
            binaries: &["sampo".to_string()],
        };

        assert_eq!(
            formula.render(),
            r#"class Sampo < Formula
  desc "Automate changelogs, versioning, and publishing"
  homepage "https://github.com/bruits/sampo"
  version "0.25.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/bruits/sampo/releases/download/cargo-sampo-v0.25.0/sampo-0.25.0-aarch64-apple-darwin.tar.gz"
      sha256 "e062264a502ada4a747585b322023572b0b8812e0a4127ac6f1f030481ee986a"
    end
    on_intel do
      url "https://github.com/bruits/sampo/releases/download/cargo-sampo-v0.25.0/sampo-0.25.0-x86_64-apple-darwin.tar.gz"
      sha256 "184be9e8ad722b03b44cf753753c7f67b492bd739e199689852a0f33be75e49d"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/bruits/sampo/releases/download/cargo-sampo-v0.25.0/sampo-0.25.0-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "a8232aa7fc2a23b76e85dc999684929178b261f34ff85cfc577adea04eba22b0"
    end
    on_intel do
      url "https://github.com/bruits/sampo/releases/download/cargo-sampo-v0.25.0/sampo-0.25.0-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "d570a13daa69660fdb9f29acecc0deeefaf65c47a1b635755319236048415a16"
    end
  end

  def install
    bin.install "sampo"
  end

  test do
    assert_predicate bin/"sampo", :executable?
  end
end
"#
        );
    }

    #[test]
    fn leaves_out_what_the_release_does_not_have() {
        let archives = [archive(
            Os::Linux,
            Arch::X86_64,
            "x86_64-unknown-linux-gnu",
            "00",
        )];
        let formula = Formula {
            name: "sampo-github-action",
            description: None,
            homepage: "https://example.com",
            version: "0.23.0",
            license: None,
            archives: &archives,
            binaries: &["a".to_string(), "b".to_string()],
        }
        .render();

        assert!(
            formula.starts_with("class SampoGithubAction < Formula\n  homepage"),
            "{formula}"
        );
        assert!(
            !formula.contains("on_macos") && !formula.contains("on_arm"),
            "{formula}"
        );
        assert!(
            formula.contains("    bin.install \"a\", \"b\"\n"),
            "{formula}"
        );
        assert!(
            formula.contains("    assert_predicate bin/\"b\", :executable?\n"),
            "{formula}"
        );
    }

    #[test]
    fn writes_any_value_as_an_inert_ruby_string() {
        assert_eq!(ruby_string(r#"say "hi" \o/"#), r#""say \"hi\" \\o/""#);
        assert_eq!(ruby_string("#{`id`} #$x #@y"), r##""\#{`id`} \#$x \#@y""##);
        assert_eq!(
            ruby_string("the #1 tool\nfor you"),
            r#""the #1 tool for you""#
        );
    }

    #[test]
    fn tidies_a_description_for_brew_style() {
        assert_eq!(
            tidy_description("A tool that\n ships   binaries."),
            "Tool that ships binaries"
        );
        assert_eq!(tidy_description("automate releases"), "Automate releases");
        assert_eq!(tidy_description("Another tool"), "Another tool");
    }

    #[test]
    fn accepts_only_names_that_give_a_valid_formula() {
        for name in ["sampo", "sampo-github-action", "jq_2", "b3sum"] {
            assert!(is_formula_name(name), "{name}");
        }
        for name in [
            "",
            "Sampo",
            "@scope/name",
            "3proxy",
            "a--b",
            "a-",
            "a.b",
            "a b",
            "é",
        ] {
            assert!(!is_formula_name(name), "{name}");
        }
        assert_eq!(class_name("sampo-github-action"), "SampoGithubAction");
        assert_eq!(class_name("jq_2"), "Jq2");
    }

    #[test]
    fn expands_only_an_owner_and_repository_pair() {
        let github = "https://github.com";
        assert_eq!(
            tap_url("bruits/homebrew-tap", github),
            "https://github.com/bruits/homebrew-tap.git"
        );
        assert_eq!(
            tap_url("bruits/homebrew-tap", "https://example.com/git"),
            "https://example.com/git/bruits/homebrew-tap.git"
        );
        for url in [
            "https://gitlab.com/bruits/homebrew-tap.git",
            "git@github.com:bruits/homebrew-tap.git",
            "file:///srv/taps/bruits.git",
            "/srv/tap",
            "./tap",
            "../taps/bruits",
        ] {
            assert_eq!(tap_url(url, github), url);
        }
    }

    #[test]
    fn reads_the_version_of_a_formula() {
        assert_eq!(
            declared_version("class A < Formula\n  version \"1.2.3\"\nend\n"),
            Some("1.2.3")
        );
        assert_eq!(declared_version("class A < Formula\nend\n"), None);
    }
}
