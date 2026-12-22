//! The forge of a repository: which one it is, where it lives, and how to reach its API.
//!
//! Each fact comes from `.sampo/config.toml`, then the environment of the CI when it runs on this
//! very instance, then the `origin` remote. An `origin` on github.com goes before the CI of
//! another forge.

mod client;
mod github;
mod gitlab;
mod rest;

use crate::{Config, ForgeConfig};
use reqwest::Url;
use std::fmt;
use std::path::Path;
use std::process::Command;
use std::str::FromStr;
use std::sync::Once;

pub use client::{
    Approval, Asset, ChangeRequest, ChangeRequestDetails, CommentOutcome, Download, FileText,
    ForgeClient, Release, ReleaseAsset, ReleaseOutcome, ReleaseRequest, ReleaseState, Repository,
};
pub use github::{TreeEntry, TreeSource};
pub(crate) use rest::is_agit_branch;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForgeKind {
    GitHub,
    GitLab,
    Forgejo,
    Gitea,
}

impl FromStr for ForgeKind {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            "github" => Ok(Self::GitHub),
            "gitlab" => Ok(Self::GitLab),
            "forgejo" => Ok(Self::Forgejo),
            "gitea" => Ok(Self::Gitea),
            _ => Err(format!(
                "kind '{name}' is not supported (expected one of: {})",
                Self::NAMES
            )),
        }
    }
}

impl fmt::Display for ForgeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::GitHub => "GitHub",
            Self::GitLab => "GitLab",
            Self::Forgejo => "Forgejo",
            Self::Gitea => "Gitea",
        })
    }
}

impl ForgeKind {
    pub(crate) const NAMES: &'static str = "github, gitlab, forgejo, gitea";

    /// A self-hosted instance is named by the configuration or its CI, never guessed from its
    /// domain.
    fn of_domain(domain: &str) -> Option<Self> {
        match domain {
            "github.com" => Some(Self::GitHub),
            "gitlab.com" => Some(Self::GitLab),
            "codeberg.org" => Some(Self::Forgejo),
            "gitea.com" => Some(Self::Gitea),
            _ => None,
        }
    }

    /// The public instance `url` leads to, if any: what it runs, and its one address.
    fn of_public_url(url: &str) -> Option<(Self, String)> {
        let url = Url::parse(url).ok()?;
        let domain = url.host_str()?;
        Some((Self::of_domain(domain)?, format!("https://{domain}")))
    }

    /// Forgejo and Gitea runners also set `GITHUB_ACTIONS`, so they are checked first.
    fn of_ci(env: &dyn Fn(&str) -> Option<String>) -> Option<Self> {
        let set = |name: &str| env(name).is_some_and(|value| value == "true");
        if set("FORGEJO_ACTIONS") {
            Some(Self::Forgejo)
        } else if set("GITEA_ACTIONS") {
            Some(Self::Gitea)
        } else if set("GITLAB_CI") {
            Some(Self::GitLab)
        } else if set("GITHUB_ACTIONS") {
            // A runner that predates its own flag, as Forgejo's did before 7.0, sets the GitHub
            // variables alone. Its API root gives it away: GitHub's is `api.github.com`, or ends
            // in `/api/v3` on Enterprise Server.
            let forgejo_api = env("GITHUB_API_URL")
                .is_some_and(|url| url.trim_end_matches('/').ends_with("/api/v1"));
            Some(if forgejo_api {
                Self::Forgejo
            } else {
                Self::GitHub
            })
        } else {
            None
        }
    }

    fn public_url(self) -> Option<&'static str> {
        match self {
            Self::GitHub => Some("https://github.com"),
            Self::GitLab => Some("https://gitlab.com"),
            Self::Forgejo | Self::Gitea => None,
        }
    }

    fn api_url(self, web_url: &str) -> String {
        match self {
            Self::GitHub => match web_url.strip_prefix("https://") {
                // GitHub.com, and GitHub Enterprise Cloud with data residency.
                Some(domain) if domain == "github.com" || domain.ends_with(".ghe.com") => {
                    format!("https://api.{domain}")
                }
                _ => format!("{web_url}/api/v3"),
            },
            Self::GitLab => format!("{web_url}/api/v4"),
            Self::Forgejo | Self::Gitea => format!("{web_url}/api/v1"),
        }
    }

    /// Whether the two may be one instance: a runner without a flag of its own reads as
    /// Forgejo's on Gitea too.
    fn is_like(self, other: Self) -> bool {
        let family = |kind| matches!(kind, Self::Forgejo | Self::Gitea);
        self == other || (family(self) && family(other))
    }

    /// Whether the CI of this forge, taken to be running, serves the instance on `domain`.
    fn runs_on(self, domain: &str, env: &dyn Fn(&str) -> Option<String>) -> bool {
        let [web_var, ..] = self.ci_variables();
        env(web_var)
            .and_then(|url| Url::parse(&url).ok())
            .is_some_and(|url| url.host_str() == Some(domain))
    }

    /// The variables a token for this forge goes by, the first one set wins.
    pub(crate) fn token_variables(self) -> &'static [&'static str] {
        match self {
            Self::GitHub => &["GITHUB_TOKEN", "GH_TOKEN"],
            Self::GitLab => &["GITLAB_TOKEN"],
            Self::Forgejo => &["FORGEJO_TOKEN"],
            Self::Gitea => &["GITEA_TOKEN"],
        }
    }

    /// The variables that hold the token this CI gives its job. Forgejo's runner exports it under
    /// both names. Gitea's exports none: `GITHUB_TOKEN` is where a workflow passes it, and
    /// `GITEA_TOKEN` is the user's.
    fn job_token_variables(self) -> &'static [&'static str] {
        match self {
            Self::GitLab => &["CI_JOB_TOKEN"],
            Self::Forgejo => &["GITHUB_TOKEN", "FORGEJO_TOKEN"],
            Self::GitHub | Self::Gitea => &["GITHUB_TOKEN"],
        }
    }

    /// The variables a CI of this forge exports: its web URL, its API URL, and the repository.
    fn ci_variables(self) -> [&'static str; 3] {
        match self {
            Self::GitLab => ["CI_SERVER_URL", "CI_API_V4_URL", "CI_PROJECT_PATH"],
            Self::GitHub | Self::Forgejo | Self::Gitea => {
                ["GITHUB_SERVER_URL", "GITHUB_API_URL", "GITHUB_REPOSITORY"]
            }
        }
    }
}

/// The user name GitLab reserves for the token of a job.
pub(crate) const GITLAB_JOB_USER: &str = "gitlab-ci-token";

/// What authenticates against a forge's API.
#[derive(Clone, PartialEq, Eq)]
pub enum Token {
    /// A token someone made, or the one a GitHub, Forgejo, or Gitea runner gives its job.
    Access(String),
    /// GitLab's `CI_JOB_TOKEN`, which goes in a header of its own and has fewer rights.
    GitLabJob(String),
}

impl Token {
    pub(crate) fn secret(&self) -> &str {
        match self {
            Self::Access(token) | Self::GitLabJob(token) => token,
        }
    }

    /// The user name that goes with this token when git sends it as a password.
    pub(crate) fn git_user(&self, kind: ForgeKind) -> &'static str {
        match (self, kind) {
            (Self::GitLabJob(_), _) => GITLAB_JOB_USER,
            (Self::Access(_), ForgeKind::GitLab) => "oauth2",
            // Forgejo and Gitea take any name.
            (Self::Access(_), _) => "x-access-token",
        }
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Access(_) => "Access(..)",
            Self::GitLabJob(_) => "GitLabJob(..)",
        })
    }
}

/// A repository on a forge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forge {
    pub kind: ForgeKind,
    /// Web address of the instance, without a trailing slash.
    pub web_url: String,
    /// REST API root, without a trailing slash.
    pub api_url: String,
    /// `owner/repo`, or a GitLab path such as `group/subgroup/project`.
    pub repository: String,
}

impl Forge {
    /// A repository of the instance at `web_url`, which [`check_instance`] gives, or `None` when
    /// `repository` is not a path on a forge.
    pub fn new(kind: ForgeKind, web_url: &str, repository: &str) -> Option<Self> {
        is_repository_path(repository).then(|| Self {
            kind,
            web_url: web_url.to_string(),
            api_url: kind.api_url(web_url),
            repository: repository.to_string(),
        })
    }

    /// The forge of the repository checked out at `root`, or `None` when nothing names one. Warns
    /// on stderr, once per process, when a deprecated setting names it.
    pub fn resolve(root: &Path, config: &Config) -> Option<Self> {
        Self::resolve_from(config, &env_var, origin_url(root).as_deref()).map(warned)
    }

    /// The forge a CI run writes to. In a CI Sampo recognises, it is the job's own, whatever
    /// `config`, `GITHUB_REPOSITORY` set by hand, or the `origin` remote say: those name the forge
    /// changelogs link to, which can be the upstream of a fork, or the origin of a mirror. Any
    /// other CI says nothing of its forge, so it is the one [`Self::resolve`] gives.
    pub(crate) fn of_ci_run(root: &Path, config: &Config) -> Option<Self> {
        Self::of_ci_run_from(config, &env_var, origin_url(root).as_deref()).map(warned)
    }

    fn of_ci_run_from(
        config: &Config,
        env: &dyn Fn(&str) -> Option<String>,
        remote: Option<&str>,
    ) -> Option<(Self, Option<Deprecation>)> {
        if ForgeKind::of_ci(env).is_none() {
            return Self::resolve_from(config, env, remote);
        }
        Self::detect(&ForgeConfig::default(), env, remote).map(|forge| (forge, None))
    }

    /// What [`Self::detect`] finds, unless the checkout names GitHub in a way Sampo has always
    /// followed: `[github] repository`, `GITHUB_REPOSITORY` set by hand, or an `origin` on
    /// github.com. The first two are deprecated.
    fn resolve_from(
        config: &Config,
        env: &dyn Fn(&str) -> Option<String>,
        remote: Option<&str>,
    ) -> Option<(Self, Option<Deprecation>)> {
        let detected = Self::detect(&config.forge, env, remote);
        let off_github = detected
            .as_ref()
            .is_none_or(|forge| forge.kind != ForgeKind::GitHub);
        let ci = ForgeKind::of_ci(env);
        // Forgejo and Gitea runners set the variable themselves, for their own instance.
        let set_by_hand = off_github
            && config.forge == ForgeConfig::default()
            && matches!(ci, None | Some(ForgeKind::GitLab));
        let origin = remote.and_then(Remote::parse).map(|remote| remote.domain);

        let (setting, repository) = if let Some(repository) = &config.github_repository {
            (DeprecatedSetting::GitHubSection, repository.clone())
        } else if let Some(repository) = env("GITHUB_REPOSITORY").filter(|_| set_by_hand) {
            (DeprecatedSetting::GitHubVariable, repository)
        } else {
            let on_github = if off_github
                && config.forge.kind.is_none()
                && origin.as_deref() == Some("github.com")
            {
                let github = ForgeConfig {
                    kind: Some(ForgeKind::GitHub),
                    ..config.forge.clone()
                };
                Self::detect(&github, env, remote)
            } else {
                None
            };
            return Some((on_github.or(detected)?, None));
        };

        // On GitHub Enterprise Server, the runner's instance stands for GitHub.
        let web_url = env("GITHUB_SERVER_URL")
            .filter(|_| ci == Some(ForgeKind::GitHub))
            .and_then(|url| normalize_url(&url))
            .unwrap_or_else(|| "https://github.com".to_string());
        let named = ForgeConfig {
            kind: Some(ForgeKind::GitHub),
            url: Some(web_url),
            repository: Some(repository),
        };
        let forge = Self::detect(&named, env, remote)?;

        let without = |env: &dyn Fn(&str) -> Option<String>| {
            let unset = |name: &str| {
                env(name).filter(|_| {
                    setting != DeprecatedSetting::GitHubVariable || name != "GITHUB_REPOSITORY"
                })
            };
            match Self::resolve_from(&Config::default(), &unset, remote) {
                Some((forge, None)) => Some(forge),
                _ => None,
            }
        };
        // The same checkout has to find it outside the CI too.
        let needed = without(env).as_ref() != Some(&forge)
            || without(&|_| None).is_none_or(|local| {
                (&local.web_url, &local.repository) != (&forge.web_url, &forge.repository)
            });
        let deprecation = Deprecation {
            setting,
            needed,
            web_url: forge.web_url.clone(),
            repository: forge.repository.clone(),
            server_url: server_url_set_by_hand(env)
                .and_then(|url| normalize_url(&url))
                .filter(|url| {
                    ForgeKind::of_public_url(url).is_none_or(|(kind, _)| kind != ForgeKind::GitHub)
                }),
            unknown_domain: origin
                .filter(|domain| ci.is_none() && ForgeKind::of_domain(domain).is_none()),
        };
        Some((forge, Some(deprecation)))
    }

    /// The forge `section`, the CI, and the `origin` remote give, in that order.
    fn detect(
        section: &ForgeConfig,
        env: &dyn Fn(&str) -> Option<String>,
        remote: Option<&str>,
    ) -> Option<Self> {
        let remote = remote.and_then(Remote::parse);
        let ci = ForgeKind::of_ci(env);
        let kind = section
            .kind
            .or(ci)
            .or_else(|| ForgeKind::of_domain(&remote.as_ref()?.domain))
            // Outside any CI, `GITHUB_REPOSITORY` alone has always meant GitHub.
            .or_else(|| env("GITHUB_REPOSITORY").map(|_| ForgeKind::GitHub))?;

        let [web_var, api_var, repository_var] = kind.ci_variables();
        // Outside a GitHub runner, `GITHUB_SERVER_URL` is set by hand, and only says where the taps
        // are.
        let ci_web_url = env(web_var)
            .filter(|_| ci == Some(kind))
            .and_then(|url| normalize_url(&url));
        let trusted = match kind {
            // A Forgejo or Gitea runner fills `GITHUB_*` for its own instance. Anywhere else,
            // they are GitHub's, even set by hand.
            ForgeKind::GitHub => !matches!(ci, Some(ForgeKind::Forgejo | ForgeKind::Gitea)),
            _ => ci == Some(kind),
        } && section.url.as_deref().is_none_or(|url| {
            // The CI of another instance describes a mirror.
            ci_web_url.as_deref().or(kind.public_url()) == Some(url)
        });
        let ci_var = |name: &str| {
            env(name)
                .filter(|_| trusted)
                .map(|value| value.trim_end_matches('/').to_string())
        };

        let web_url = section
            .url
            .clone()
            .or_else(|| ci_web_url.clone().filter(|_| trusted))
            .or_else(|| {
                let remote = remote.as_ref()?;
                match ForgeKind::of_domain(&remote.domain) {
                    Some(known) => known == kind,
                    // `kind` says what the instance runs, unless the remote is on the instance of
                    // a CI that runs something else.
                    None => {
                        section.kind.is_some()
                            && !ci.is_some_and(|ci| {
                                !ci.is_like(kind) && ci.runs_on(&remote.domain, env)
                            })
                    }
                }
                .then(|| remote.web_url.clone())
            })
            .or_else(|| kind.public_url().map(str::to_string))?;
        let repository = section
            .repository
            .clone()
            .or_else(|| ci_var(repository_var))
            .or_else(|| remote.as_ref()?.repository_on(&web_url))?;
        let api_url = ci_var(api_var).unwrap_or_else(|| kind.api_url(&web_url));

        Some(Self {
            kind,
            web_url,
            api_url,
            repository,
        })
    }

    /// The token for this forge, from the environment.
    pub fn token(&self) -> Option<Token> {
        self.token_from(&env_var)
    }

    /// What the variables of a CI's job token hold stays on the instance the job runs on, whatever
    /// the value and under any name that repeats it. Nothing marks a job's token left under
    /// another name alone, so it passes for one made for this forge.
    fn token_from(&self, env: &dyn Fn(&str) -> Option<String>) -> Option<Token> {
        let ci = ForgeKind::of_ci(env);
        let job_tokens: Vec<String> = ci
            .map_or(&[][..], ForgeKind::job_token_variables)
            .iter()
            .filter_map(|name| env(name))
            .collect();
        let at_home = self.is_home_of(ci, env);

        let named = self
            .kind
            .token_variables()
            .iter()
            .filter_map(|name| env(name))
            .find(|token| at_home || !job_tokens.contains(token));
        let token = named.or_else(|| job_tokens.first().cloned().filter(|_| at_home))?;
        Some(
            if self.kind == ForgeKind::GitLab && job_tokens.contains(&token) {
                Token::GitLabJob(token)
            } else {
                Token::Access(token)
            },
        )
    }

    /// Whether a job of `ci` runs on this very instance.
    fn is_home_of(&self, ci: Option<ForgeKind>, env: &dyn Fn(&str) -> Option<String>) -> bool {
        ci.is_some_and(|ci| {
            let [web_var, ..] = ci.ci_variables();
            let instance = env(web_var).and_then(|url| normalize_url(&url));
            ci.is_like(self.kind) && instance.as_deref().or(ci.public_url()) == Some(&self.web_url)
        })
    }

    /// The variable to set by hand where [`Self::token`] finds none: the first one, or away from
    /// the instance of the CI, the first one it does not keep for that instance, if any.
    pub(crate) fn token_variable(&self) -> Option<&'static str> {
        self.token_variable_from(&env_var)
    }

    fn token_variable_from(&self, env: &dyn Fn(&str) -> Option<String>) -> Option<&'static str> {
        let ci = ForgeKind::of_ci(env);
        let kept = match self.kind {
            _ if self.is_home_of(ci, env) => &[][..],
            // Usually the token of a job, `GH_TOKEN` never is.
            ForgeKind::GitHub => &["GITHUB_TOKEN"][..],
            _ => ci.map_or(&[][..], ForgeKind::job_token_variables),
        };
        let mut variables = self.kind.token_variables().iter().copied();
        variables.find(|name| !kept.contains(name))
    }

    /// The web address under which `owner/repo` names a Homebrew tap: this instance, or the one a
    /// `GITHUB_SERVER_URL` set by hand names when `section`, the `[forge]` one, is empty.
    pub(crate) fn taps_url(&self, section: &ForgeConfig) -> String {
        self.taps_url_from(section, &env_var)
    }

    fn taps_url_from(&self, section: &ForgeConfig, env: &dyn Fn(&str) -> Option<String>) -> String {
        server_url_set_by_hand(env)
            .filter(|_| self.kind == ForgeKind::GitHub && *section == ForgeConfig::default())
            .map_or_else(
                || self.web_url.clone(),
                |url| url.trim_end_matches('/').to_string(),
            )
    }

    /// `remote` without its user name and password, when it is an HTTP address on this instance.
    pub(crate) fn http_remote(&self, remote: &str) -> Option<Url> {
        let mut remote = Url::parse(remote).ok()?;
        let instance = Url::parse(&self.web_url).ok()?;
        let on_instance = matches!(remote.scheme(), "https" | "http")
            && remote.origin() == instance.origin()
            && remote
                .path()
                .strip_prefix(instance.path().trim_end_matches('/'))?
                .starts_with('/');
        if !on_instance {
            return None;
        }
        remote.set_username("").ok()?;
        remote.set_password(None).ok()?;
        Some(remote)
    }

    pub fn commit_url(&self, sha: &str) -> String {
        match self.kind {
            // GitLab keeps a project's pages under `/-/`, apart from its subgroups.
            ForgeKind::GitLab => format!("{}/{}/-/commit/{sha}", self.web_url, self.repository),
            _ => format!("{}/{}/commit/{sha}", self.web_url, self.repository),
        }
    }

    pub fn release_url(&self, tag: &str) -> String {
        let (instance, repository) = (&self.web_url, &self.repository);
        match self.kind {
            // The tag is one segment there, a slash included.
            ForgeKind::GitLab => {
                let tag = tag.replace('/', "%2F");
                format!("{instance}/{repository}/-/releases/{tag}")
            }
            _ => format!("{instance}/{repository}/releases/tag/{tag}"),
        }
    }

    pub fn user_url(&self, login: &str) -> String {
        format!("{}/{login}", self.web_url)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeprecatedSetting {
    /// `[github] repository`.
    GitHubSection,
    /// `GITHUB_REPOSITORY`, set by hand where the CI or the `origin` remote is another forge's.
    GitHubVariable,
}

/// A setting that names GitHub until the first major version, displayed as its warning.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Deprecation {
    setting: DeprecatedSetting,
    /// Whether Sampo finds another repository, or none, without the setting.
    needed: bool,
    web_url: String,
    repository: String,
    /// What a `GITHUB_SERVER_URL` set by hand names, when it is not github.com. Taps are there until
    /// `[forge]` is written.
    server_url: Option<String>,
    /// The domain of the `origin` remote, when nothing says which forge it runs.
    unknown_domain: Option<String>,
}

impl fmt::Display for Deprecation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (deprecated, remove, replace) = match self.setting {
            DeprecatedSetting::GitHubSection => (
                "[github] repository in .sampo/config.toml is deprecated and will stop working in Sampo 1.0.",
                "remove the [github] section.",
                "Replace the [github] section with:",
            ),
            DeprecatedSetting::GitHubVariable => (
                "GITHUB_REPOSITORY names a GitHub repository, but the CI or the origin remote is another forge's. This is deprecated and will stop working in Sampo 1.0.",
                "unset it.",
                "Set this in .sampo/config.toml instead:",
            ),
        };
        write!(f, "{deprecated} ")?;
        if !self.needed {
            return write!(f, "Sampo finds the same repository without it: {remove}");
        }
        let mut repository = self.repository.as_str();
        if !is_repository_path(repository) {
            write!(
                f,
                "Its value {repository:?} is not a repository path: write yours in place of owner/repo. "
            )?;
            repository = "owner/repo";
        }
        if let Some(url) = &self.server_url {
            write!(
                f,
                "GITHUB_SERVER_URL is {url}. If your repository is on that server, write this address as url. If only your Homebrew tap is, set tap to its full git URL. "
            )?;
        } else if let Some(domain) = &self.unknown_domain {
            write!(
                f,
                "If {domain} is a GitHub Enterprise Server, write its address as url. "
            )?;
        }
        write!(
            f,
            "{replace}\n\n[forge]\nkind = \"github\"\nurl = \"{}\"\nrepository = \"{repository}\"",
            self.web_url
        )
    }
}

/// The forge alone, once its warning is on stderr. A process prints one.
fn warned((forge, deprecation): (Forge, Option<Deprecation>)) -> Forge {
    static WARNING: Once = Once::new();
    if let Some(deprecation) = deprecation {
        WARNING.call_once(|| eprintln!("Warning: {deprecation}"));
    }
    forge
}

fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// `GITHUB_SERVER_URL`, unless an Actions runner sets it.
fn server_url_set_by_hand(env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    env("GITHUB_SERVER_URL")
        .filter(|_| matches!(ForgeKind::of_ci(env), None | Some(ForgeKind::GitLab)))
}

pub(crate) fn origin_url(root: &Path) -> Option<String> {
    let output = Command::new("git")
        .current_dir(root)
        .args(["remote", "get-url", "origin"])
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// The web address of an instance in one spelling, whatever the case, default port, or trailing
/// slash it is written with, so that two can be compared.
fn normalize_url(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    (matches!(url.scheme(), "https" | "http")
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
    .then(|| url.as_str().trim_end_matches('/').to_string())
}

/// What the instance at `url` runs, and its address in one spelling. `kind` is what the user says it
/// runs, which only the public instances do without. The error completes the name of the setting.
pub fn check_instance(url: &str, kind: Option<ForgeKind>) -> Result<(ForgeKind, String), String> {
    // The value may hold a password.
    let web_url = normalize_url(url)
        .ok_or("it is not the web address of an instance, such as https://git.example.com")?;
    match (ForgeKind::of_public_url(&web_url), kind) {
        (Some((_, address)), _) if address != web_url => {
            Err(format!("'{web_url}' must be {address}"))
        }
        (Some((public, _)), Some(named)) if public != named => {
            Err(format!("{web_url} runs {public}, not {named}"))
        }
        _ if ["/api/v1", "/api/v3", "/api/v4"]
            .iter()
            .any(|path| web_url.ends_with(path)) =>
        {
            Err(format!(
                "'{web_url}' is the address of the API. Give the one of the instance, without /api"
            ))
        }
        (Some((kind, _)), _) | (None, Some(kind)) => Ok((kind, web_url)),
        (None, None) => Err(format!(
            "'{web_url}' needs a kind (one of: {})",
            ForgeKind::NAMES
        )),
    }
}

/// Fails when the `url` of `section` is the page of the repository, from its `repository` or from
/// the `origin` remote. An instance can be served under a path, so nothing else tells them apart.
/// The error completes the name of the setting.
pub(crate) fn check_is_not_repository(
    section: &ForgeConfig,
    remote: Option<&str>,
) -> Result<(), String> {
    let Some((web_url, url)) = section
        .url
        .as_ref()
        .and_then(|web_url| Some((web_url, Url::parse(web_url).ok()?)))
    else {
        return Ok(());
    };
    let page = url.path().trim_end_matches('/');
    let page = page.strip_suffix(".git").unwrap_or(page);
    // Forges ignore the case of these paths.
    let root_of = |repository: &str| {
        let suffix = format!("/{repository}").to_ascii_lowercase();
        let root = page.to_ascii_lowercase().strip_suffix(&suffix)?.len();
        Some(format!(
            "{}{}",
            url.origin().ascii_serialization(),
            &page[..root]
        ))
    };
    let given = |instance: &str| {
        Err(format!(
            "'{web_url}' is the address of the repository. Give the one of the instance{instance}"
        ))
    };

    if let Some(root) = section.repository.as_deref().and_then(root_of) {
        return given(&format!(": {root}"));
    }
    let Some(remote) = remote.and_then(Remote::parse).filter(|remote| {
        url.host_str() == Some(&remote.domain) && is_repository_path(&remote.path)
    }) else {
        return Ok(());
    };
    if !remote.from_web_root {
        return root_of(&remote.path).map_or(Ok(()), |root| given(&format!(": {root}")));
    }
    if !page
        .trim_start_matches('/')
        .eq_ignore_ascii_case(&remote.path)
    {
        return Ok(());
    }
    // The path of the instance comes first there. A GitLab project can be in subgroups, so a long
    // path does not say where the instance ends.
    let names: Vec<&str> = remote.path.rsplitn(3, '/').collect();
    if section.kind == Some(ForgeKind::GitLab) && names.len() > 2 {
        return given(", without the path of the repository");
    }
    let root = root_of(&format!("{}/{}", names[1], names[0])).unwrap_or_default();
    given(&format!(": {root}"))
}

pub(crate) fn is_repository_path(path: &str) -> bool {
    path.contains('/')
        && path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
        })
}

struct Remote {
    /// Lowercase.
    domain: String,
    /// Where the instance is taken to answer: HTTPS on the default port, unless the remote is
    /// the HTTP address of a self-hosted one.
    web_url: String,
    path: String,
    /// Whether `path` starts with the path the instance is served under, which only an HTTP
    /// remote carries.
    from_web_root: bool,
}

impl Remote {
    fn parse(remote: &str) -> Option<Self> {
        let (domain, http_root, path) = if remote.contains("://") {
            let url = Url::parse(remote).ok()?;
            let domain = url.host_str()?.to_ascii_lowercase();
            let http_root = match url.scheme() {
                "https" | "http" => Some(url.origin().ascii_serialization()),
                "ssh" | "git" => None,
                _ => return None,
            };
            (domain, http_root, url.path().to_string())
        } else {
            // scp-like, as in `git@github.com:owner/repo.git`.
            let (authority, path) = remote.split_once(':')?;
            let domain = authority
                .rsplit_once('@')
                .map_or(authority, |(_, domain)| domain);
            (domain.to_ascii_lowercase(), None, path.to_string())
        };
        let path = path.trim_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        if domain.is_empty() || path.is_empty() {
            return None;
        }
        let from_web_root = http_root.is_some();
        let web_url = http_root
            .filter(|_| ForgeKind::of_domain(&domain).is_none())
            .unwrap_or_else(|| format!("https://{domain}"));
        Some(Self {
            domain,
            web_url,
            path: path.to_string(),
            from_web_root,
        })
    }

    /// The repository this remote names, when it sits on the instance at `web_url`.
    fn repository_on(&self, web_url: &str) -> Option<String> {
        let instance = Url::parse(web_url).ok()?;
        if instance.host_str()? != self.domain {
            return None;
        }
        let path = match instance.path().trim_matches('/') {
            root if self.from_web_root && !root.is_empty() => {
                self.path.strip_prefix(root)?.strip_prefix('/')?
            }
            _ => &self.path,
        };
        is_repository_path(path).then(|| path.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve_with_warning(
        config: &Config,
        env: &[(&str, &str)],
        remote: Option<&str>,
    ) -> Option<(Forge, Option<String>)> {
        let env = |name: &str| {
            env.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        };
        Forge::resolve_from(config, &env, remote)
            .map(|(forge, deprecation)| (forge, deprecation.map(|it| it.to_string())))
    }

    fn resolve(config: Config, env: &[(&str, &str)], remote: Option<&str>) -> Option<Forge> {
        resolve_with_warning(&config, env, remote).map(|(forge, _)| forge)
    }

    /// The configuration a user has once they write the lines a warning prints, or none when it
    /// prints none.
    fn replaced(warning: &str) -> Config {
        let lines = warning
            .split_once("\n\n")
            .map_or("", |(_, section)| section);
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir(temp.path().join(".sampo")).unwrap();
        std::fs::write(temp.path().join(".sampo/config.toml"), lines).unwrap();
        Config::load(temp.path()).unwrap()
    }

    fn detected() -> Config {
        Config::default()
    }

    fn github_section(repository: &str) -> Config {
        Config {
            github_repository: Some(repository.into()),
            ..Config::default()
        }
    }

    fn forge_section(kind: ForgeKind, url: Option<&str>, repository: Option<&str>) -> Config {
        Config {
            forge: ForgeConfig {
                kind: Some(kind),
                url: url.map(str::to_string),
                repository: repository.map(str::to_string),
            },
            ..Config::default()
        }
    }

    fn forge(kind: ForgeKind, web_url: &str, api_url: &str, repository: &str) -> Option<Forge> {
        Some(Forge {
            kind,
            web_url: web_url.into(),
            api_url: api_url.into(),
            repository: repository.into(),
        })
    }

    #[test]
    fn reads_public_instances_from_the_remote() {
        for (remote, expected) in [
            (
                "git@github.com:bruits/sampo.git",
                forge(
                    ForgeKind::GitHub,
                    "https://github.com",
                    "https://api.github.com",
                    "bruits/sampo",
                ),
            ),
            (
                "https://github.com/bruits/sampo",
                forge(
                    ForgeKind::GitHub,
                    "https://github.com",
                    "https://api.github.com",
                    "bruits/sampo",
                ),
            ),
            (
                "https://gitlab.com/group/subgroup/project.git",
                forge(
                    ForgeKind::GitLab,
                    "https://gitlab.com",
                    "https://gitlab.com/api/v4",
                    "group/subgroup/project",
                ),
            ),
            (
                "ssh://git@codeberg.org/forgejo/forgejo.git",
                forge(
                    ForgeKind::Forgejo,
                    "https://codeberg.org",
                    "https://codeberg.org/api/v1",
                    "forgejo/forgejo",
                ),
            ),
            (
                "https://token:secret@gitea.com/gitea/tea",
                forge(
                    ForgeKind::Gitea,
                    "https://gitea.com",
                    "https://gitea.com/api/v1",
                    "gitea/tea",
                ),
            ),
            (
                "http://github.com/bruits/sampo.git",
                forge(
                    ForgeKind::GitHub,
                    "https://github.com",
                    "https://api.github.com",
                    "bruits/sampo",
                ),
            ),
            (
                "git@GitHub.com:bruits/sampo.git",
                forge(
                    ForgeKind::GitHub,
                    "https://github.com",
                    "https://api.github.com",
                    "bruits/sampo",
                ),
            ),
            (
                "ssh://git@gitlab.com:2222/group/project.git",
                forge(
                    ForgeKind::GitLab,
                    "https://gitlab.com",
                    "https://gitlab.com/api/v4",
                    "group/project",
                ),
            ),
            // A self-hosted instance could be any of the four.
            ("https://git.example.com/owner/repo.git", None),
            ("file:///srv/git/owner/repo.git", None),
            ("https://github.com/owner", None),
            ("https://github.com/", None),
            ("git@github.com:", None),
            ("not-a-url", None),
            ("", None),
        ] {
            assert_eq!(resolve(detected(), &[], Some(remote)), expected, "{remote}");
        }
    }

    #[test]
    fn the_page_of_the_repository_is_not_an_instance() {
        let root = |address: &str| Some(format!(": {address}"));
        let https = "https://example.com/owner/repo.git";
        let under_a_path = "https://example.com/git/owner/repo.git";
        let ssh = "git@example.com:owner/repo.git";
        let subgroup = "https://example.com/group/sub/project.git";
        let unknown = Some(", without the path of the repository".to_string());
        use ForgeKind::{Forgejo, GitLab};
        for (kind, url, repository, remote, expected) in [
            // An instance, at the root or under a path.
            (
                Forgejo,
                "https://example.com",
                Some("owner/repo"),
                Some(https),
                None,
            ),
            (
                Forgejo,
                "https://example.com/git",
                Some("owner/repo"),
                Some(under_a_path),
                None,
            ),
            (
                Forgejo,
                "https://example.com/git",
                None,
                Some(under_a_path),
                None,
            ),
            (GitLab, "https://example.com/git/lab", None, Some(ssh), None),
            (
                Forgejo,
                "https://example.com/my-owner/repo",
                Some("owner/repo"),
                None,
                None,
            ),
            (
                Forgejo,
                "https://owner/repo",
                Some("owner/repo"),
                None,
                None,
            ),
            (
                Forgejo,
                "https://other.com/owner/repo",
                None,
                Some(https),
                None,
            ),
            // The page of the repository.
            (
                Forgejo,
                "https://example.com/owner/repo",
                Some("owner/repo"),
                None,
                root("https://example.com"),
            ),
            (
                Forgejo,
                "http://example.com:3000/git/Owner/repo.git",
                Some("owner/repo"),
                None,
                root("http://example.com:3000/git"),
            ),
            (
                GitLab,
                "https://example.com/git/group/sub/project",
                Some("group/sub/project"),
                None,
                root("https://example.com/git"),
            ),
            (
                Forgejo,
                "https://example.com/owner/repo",
                None,
                Some(https),
                root("https://example.com"),
            ),
            // A fork whose changelogs link to the upstream.
            (
                Forgejo,
                "https://example.com/owner/repo",
                Some("upstream/repo"),
                Some(https),
                root("https://example.com"),
            ),
            (
                Forgejo,
                "https://example.com/git/owner/repo",
                None,
                Some(under_a_path),
                root("https://example.com/git"),
            ),
            (
                Forgejo,
                "https://example.com/git/owner/repo",
                None,
                Some(ssh),
                root("https://example.com/git"),
            ),
            (
                GitLab,
                "https://example.com/owner/repo",
                None,
                Some(https),
                root("https://example.com"),
            ),
            (
                GitLab,
                "https://example.com/group/sub/project",
                None,
                Some(subgroup),
                unknown,
            ),
        ] {
            let section = ForgeConfig {
                kind: Some(kind),
                url: Some(url.into()),
                repository: repository.map(str::to_string),
            };
            let expected = expected.map_or(Ok(()), |instance| {
                Err(format!(
                    "'{url}' is the address of the repository. Give the one of the instance{instance}"
                ))
            });
            assert_eq!(check_is_not_repository(&section, remote), expected);
        }
    }

    #[test]
    fn a_repository_of_an_instance_is_a_path_on_it() {
        for (kind, web_url, repository, api_url) in [
            (
                ForgeKind::GitHub,
                "https://github.com",
                "owner/repo",
                "https://api.github.com",
            ),
            (
                ForgeKind::GitLab,
                "https://example.com/gitlab",
                "group/subgroup/project",
                "https://example.com/gitlab/api/v4",
            ),
            (
                ForgeKind::Forgejo,
                "https://codeberg.org",
                "owner/repo",
                "https://codeberg.org/api/v1",
            ),
        ] {
            assert_eq!(
                Forge::new(kind, web_url, repository),
                forge(kind, web_url, api_url, repository)
            );
        }
        for path in [
            "",
            "repo",
            "owner/",
            "/owner/repo",
            "owner/..",
            "./repo",
            "owner/repo?a=b",
            "https://example.com/owner/repo",
        ] {
            let forge = Forge::new(ForgeKind::Gitea, "https://gitea.com", path);
            assert_eq!(forge, None, "{path}");
        }
    }

    #[test]
    fn each_ci_names_its_forge_and_instance() {
        let github = [
            ("GITHUB_ACTIONS", "true"),
            ("GITHUB_SERVER_URL", "https://ghe.example.com"),
            ("GITHUB_API_URL", "https://ghe.example.com/api/v3"),
            ("GITHUB_REPOSITORY", "owner/repo"),
        ];
        assert_eq!(
            resolve(detected(), &github, None),
            forge(
                ForgeKind::GitHub,
                "https://ghe.example.com",
                "https://ghe.example.com/api/v3",
                "owner/repo"
            )
        );

        for (flag, kind) in [
            ("FORGEJO_ACTIONS", ForgeKind::Forgejo),
            ("GITEA_ACTIONS", ForgeKind::Gitea),
        ] {
            let env = [
                (flag, "true"),
                ("GITHUB_ACTIONS", "true"),
                ("GITHUB_SERVER_URL", "https://git.example.com"),
                ("GITHUB_API_URL", "https://git.example.com/api/v1"),
                ("GITHUB_REPOSITORY", "owner/repo"),
            ];
            assert_eq!(
                resolve(detected(), &env, None),
                forge(
                    kind,
                    "https://git.example.com",
                    "https://git.example.com/api/v1",
                    "owner/repo"
                )
            );
        }

        let old_forgejo_runner = [
            ("GITHUB_ACTIONS", "true"),
            ("GITHUB_SERVER_URL", "https://codeberg.org"),
            ("GITHUB_API_URL", "https://codeberg.org/api/v1"),
            ("GITHUB_REPOSITORY", "owner/repo"),
        ];
        assert_eq!(
            resolve(detected(), &old_forgejo_runner, None).map(|forge| forge.kind),
            Some(ForgeKind::Forgejo)
        );

        let gitlab = [
            ("GITLAB_CI", "true"),
            ("CI_SERVER_URL", "https://example.com/gitlab"),
            ("CI_API_V4_URL", "https://example.com/gitlab/api/v4"),
            ("CI_PROJECT_PATH", "group/project"),
        ];
        assert_eq!(
            resolve(
                detected(),
                &gitlab,
                Some("https://gitlab-ci-token:secret@example.com/gitlab/group/project.git")
            ),
            forge(
                ForgeKind::GitLab,
                "https://example.com/gitlab",
                "https://example.com/gitlab/api/v4",
                "group/project"
            )
        );
    }

    #[test]
    fn github_variables_inside_another_runner_are_not_githubs() {
        // A GitHub repository mirrored to Forgejo or Gitea and built there.
        for flag in ["FORGEJO_ACTIONS", "GITEA_ACTIONS"] {
            let env = [
                (flag, "true"),
                ("GITHUB_ACTIONS", "true"),
                ("GITHUB_SERVER_URL", "https://git.example.com"),
                ("GITHUB_API_URL", "https://git.example.com/api/v1"),
                ("GITHUB_REPOSITORY", "mirror/repo"),
            ];
            assert_eq!(
                resolve(github_section("owner/repo"), &env, None),
                forge(
                    ForgeKind::GitHub,
                    "https://github.com",
                    "https://api.github.com",
                    "owner/repo"
                )
            );
        }

        // GitLab CI has variables of its own: there, `GITHUB_*` is set by hand, and Sampo reads
        // the API it names for `sampo distribute`, but no web address.
        let env = [
            ("GITLAB_CI", "true"),
            ("CI_SERVER_URL", "https://gitlab.com"),
            ("CI_PROJECT_PATH", "mirror/project"),
            ("GITHUB_SERVER_URL", "https://ghe.example.com"),
            ("GITHUB_API_URL", "https://ghe.example.com/api/v3"),
        ];
        assert_eq!(
            resolve(github_section("owner/repo"), &env, None),
            forge(
                ForgeKind::GitHub,
                "https://github.com",
                "https://ghe.example.com/api/v3",
                "owner/repo"
            )
        );
    }

    #[test]
    fn keeps_what_github_detection_did_before() {
        let env = [
            ("GITHUB_REPOSITORY", "env/repo"),
            ("GITHUB_API_URL", "http://127.0.0.1:9/"),
        ];
        let remote = Some("https://github.com/remote/repo.git");
        let resolved = resolve(github_section("explicit/repo"), &env, remote).unwrap();
        assert_eq!(resolved.repository, "explicit/repo");
        assert_eq!(resolved.api_url, "http://127.0.0.1:9");

        let resolved = resolve(detected(), &env, remote).unwrap();
        assert_eq!(resolved.kind, ForgeKind::GitHub);
        assert_eq!(resolved.repository, "env/repo");
        assert_eq!(resolved.web_url, "https://github.com");

        let resolved = resolve(detected(), &[], remote).unwrap();
        assert_eq!(resolved.repository, "remote/repo");

        assert_eq!(
            resolve(github_section("explicit/repo"), &[], None),
            forge(
                ForgeKind::GitHub,
                "https://github.com",
                "https://api.github.com",
                "explicit/repo"
            )
        );
        assert_eq!(
            resolve(detected(), &[("GITHUB_REPOSITORY", "env/repo")], None)
                .map(|forge| forge.repository),
            Some("env/repo".to_string())
        );
        assert_eq!(resolve(detected(), &[], None), None);
    }

    const GITLAB_CI: [(&str, &str); 4] = [
        ("GITLAB_CI", "true"),
        ("CI_SERVER_URL", "https://git.example.com"),
        ("CI_API_V4_URL", "https://git.example.com/api/v4"),
        ("CI_PROJECT_PATH", "group/project"),
    ];
    const FORGEJO_CI: [(&str, &str); 5] = [
        ("FORGEJO_ACTIONS", "true"),
        ("GITHUB_ACTIONS", "true"),
        ("GITHUB_SERVER_URL", "https://git.example.com"),
        ("GITHUB_API_URL", "https://git.example.com/api/v1"),
        ("GITHUB_REPOSITORY", "owner/repo"),
    ];
    const GITHUB_CI: [(&str, &str); 4] = [
        ("GITHUB_ACTIONS", "true"),
        ("GITHUB_SERVER_URL", "https://github.com"),
        ("GITHUB_API_URL", "https://api.github.com"),
        ("GITHUB_REPOSITORY", "owner/repo"),
    ];
    const VARIABLE: (&str, &str) = ("GITHUB_REPOSITORY", "gh/slug");

    /// Each repository is the one Sampo 0.28.0 links to on github.com in the same case.
    #[test]
    fn deprecated_settings_keep_their_forge_and_name_their_replacement() {
        let section = || github_section("gh/slug");
        let gitlab_ci_with_variable = [&GITLAB_CI[..], &[VARIABLE]].concat();
        let lines = "\n\n[forge]\nkind = \"github\"\nurl = \"https://github.com\"\nrepository = \"gh/slug\"";
        let removal = "remove the [github] section.";
        for (config, env, remote, advice) in [
            (
                section(),
                &[][..],
                Some("git@github.com:gh/slug.git"),
                removal,
            ),
            (section(), &[], Some("git@github.com:owner/repo.git"), lines),
            (
                section(),
                &[],
                Some("https://gitlab.com/group/project.git"),
                lines,
            ),
            (section(), &[], None, lines),
            (section(), &[], Some("git@github-work:gh/slug.git"), lines),
            (
                section(),
                &[],
                Some("https://git.example.com/gh/slug.git"),
                lines,
            ),
            (
                section(),
                &[VARIABLE],
                Some("git@codeberg.org:owner/repo.git"),
                lines,
            ),
            (
                section(),
                &GITHUB_CI,
                Some("https://github.com/owner/repo"),
                lines,
            ),
            (
                section(),
                &GITLAB_CI,
                Some("https://gitlab.com/group/project.git"),
                lines,
            ),
            (
                section(),
                &GITLAB_CI,
                Some("https://github.com/gh/slug.git"),
                removal,
            ),
            (
                section(),
                &GITLAB_CI,
                Some("https://git.example.com/group/project.git"),
                lines,
            ),
            (
                section(),
                &FORGEJO_CI,
                Some("https://git.example.com/owner/repo.git"),
                lines,
            ),
            (
                detected(),
                &gitlab_ci_with_variable,
                Some("https://git.example.com/group/project.git"),
                lines,
            ),
            (
                detected(),
                &gitlab_ci_with_variable,
                Some("https://github.com/owner/repo.git"),
                lines,
            ),
            (detected(), &gitlab_ci_with_variable, None, lines),
            (
                detected(),
                &[VARIABLE],
                Some("https://gitlab.com/group/project.git"),
                lines,
            ),
            (
                detected(),
                &[VARIABLE],
                Some("git@codeberg.org:owner/repo.git"),
                lines,
            ),
            (
                detected(),
                &[VARIABLE],
                Some("https://gitea.com/owner/repo.git"),
                lines,
            ),
        ] {
            let case = format!("{:?} {env:?} {remote:?}", config.github_repository);
            let (forge, warning) = resolve_with_warning(&config, env, remote).unwrap();
            let warning = warning.unwrap_or_else(|| panic!("no warning for {case}"));
            assert_eq!(
                forge.commit_url("abc"),
                "https://github.com/gh/slug/commit/abc",
                "{case}"
            );
            assert_eq!(forge.api_url, "https://api.github.com", "{case}");
            assert!(warning.ends_with(advice), "{case} gave: {warning}");

            let after = resolve_with_warning(&replaced(&warning), env, remote);
            assert_eq!(after, Some((forge, None)), "{case}");
        }
    }

    #[test]
    fn a_warning_only_prints_lines_that_help() {
        let warning = |config: Config, env: &[(&str, &str)], remote| {
            resolve_with_warning(&config, env, Some(remote))
                .unwrap()
                .1
                .unwrap()
        };

        let unneeded = [&GITLAB_CI[..], &[("GITHUB_REPOSITORY", "owner/repo")]].concat();
        let unneeded = warning(detected(), &unneeded, "git@github.com:owner/repo.git");
        assert!(unneeded.ends_with("without it: unset it."), "{unneeded}");

        // Sampo never checked the value, and refuses it in `[forge]`.
        for value in ["", "https://github.com/owner/repo", "repo"] {
            let invalid = warning(
                github_section(value),
                &[],
                "git@codeberg.org:owner/repo.git",
            );
            assert!(invalid.contains("is not a repository path"), "{invalid}");
            let repository = replaced(&invalid).forge.repository;
            assert_eq!(repository.as_deref(), Some("owner/repo"));
        }

        let enterprise = "If ghe.example.com is a GitHub Enterprise Server";
        let ghe = "git@ghe.example.com:owner/repo.git";
        assert!(warning(github_section("owner/repo"), &[], ghe).contains(enterprise));
        assert!(!warning(github_section("owner/repo"), &GITLAB_CI, ghe).contains(enterprise));
    }

    #[test]
    fn a_github_section_on_enterprise_server_keeps_its_instance_once_replaced() {
        let env = [
            ("GITHUB_ACTIONS", "true"),
            ("GITHUB_SERVER_URL", "https://ghe.example.com"),
            ("GITHUB_API_URL", "https://ghe.example.com/api/v3"),
            ("GITHUB_REPOSITORY", "owner/repo"),
        ];
        let remote = Some("https://ghe.example.com/owner/repo");
        let (forge, warning) =
            resolve_with_warning(&github_section("owner/repo"), &env, remote).unwrap();
        assert_eq!(forge.web_url, "https://ghe.example.com");
        let config = replaced(&warning.unwrap());
        assert_eq!(config.forge.kind, Some(ForgeKind::GitHub));
        assert_eq!(
            resolve_with_warning(&config, &env, remote),
            Some((forge, None))
        );
    }

    #[test]
    fn settings_that_are_not_deprecated_give_no_warning() {
        let gitlab_ci_with_variable = [&GITLAB_CI[..], &[VARIABLE]].concat();
        let gitlab = || forge_section(ForgeKind::GitLab, None, Some("group/project"));
        let codeberg = Some("https://codeberg.org/owner/repo.git");
        for (config, env, remote, kind) in [
            // The runner's own variable.
            (detected(), &FORGEJO_CI[..], codeberg, ForgeKind::Forgejo),
            (
                detected(),
                &GITHUB_CI,
                Some("https://github.com/owner/repo"),
                ForgeKind::GitHub,
            ),
            (detected(), &GITHUB_CI, codeberg, ForgeKind::GitHub),
            // Set by hand where nothing names another forge.
            (
                detected(),
                &[VARIABLE],
                Some("git@github.com:owner/repo.git"),
                ForgeKind::GitHub,
            ),
            (
                detected(),
                &[VARIABLE],
                Some("https://git.example.com/o/r"),
                ForgeKind::GitHub,
            ),
            (detected(), &[VARIABLE], None, ForgeKind::GitHub),
            // `[forge]` wins over it.
            (gitlab(), &gitlab_ci_with_variable, None, ForgeKind::GitLab),
            (
                gitlab(),
                &[VARIABLE],
                Some("https://gitlab.com/o/r"),
                ForgeKind::GitLab,
            ),
        ] {
            let (forge, warning) = resolve_with_warning(&config, env, remote).unwrap();
            assert_eq!((forge.kind, warning), (kind, None), "{env:?} {remote:?}");
        }
    }

    #[test]
    fn an_origin_on_github_goes_before_the_ci_of_another_forge() {
        for env in [&GITLAB_CI[..], &FORGEJO_CI] {
            assert_eq!(
                resolve(
                    detected(),
                    env,
                    Some("https://github.com/upstream/repo.git")
                ),
                forge(
                    ForgeKind::GitHub,
                    "https://github.com",
                    "https://api.github.com",
                    "upstream/repo"
                )
            );
            let section = Config {
                forge: ForgeConfig {
                    repository: Some("owner/repo".into()),
                    ..ForgeConfig::default()
                },
                ..Config::default()
            };
            let forge = resolve(section, env, Some("https://github.com/upstream/repo.git"));
            assert_eq!(
                forge.unwrap().commit_url("abc"),
                "https://github.com/owner/repo/commit/abc"
            );
        }
    }

    #[test]
    fn a_ci_run_writes_to_its_jobs_forge() {
        let configs = [
            detected(),
            github_section("upstream/repo"),
            forge_section(
                ForgeKind::GitLab,
                Some("https://gitlab.example.com"),
                Some("upstream/repo"),
            ),
        ];
        let written = |config: &Config, env: &[(&str, &str)], remote| {
            let env = |name: &str| {
                env.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_string())
            };
            Forge::of_ci_run_from(config, &env, remote)
                .map(|(forge, deprecation)| (forge, deprecation.map(|it| it.to_string())))
        };
        let instance = "https://git.example.com";
        for (flag, kind) in [
            ("GITHUB_ACTIONS", ForgeKind::GitHub),
            ("FORGEJO_ACTIONS", ForgeKind::Forgejo),
            ("GITEA_ACTIONS", ForgeKind::Gitea),
            ("GITLAB_CI", ForgeKind::GitLab),
        ] {
            let [web_var, _, repository_var] = kind.ci_variables();
            let mut job = vec![
                (flag, "true"),
                (web_var, instance),
                (repository_var, "fork/repo"),
            ];
            if kind == ForgeKind::GitLab {
                job.push(("GITHUB_REPOSITORY", "upstream/repo"));
            }
            for config in &configs {
                for remote in [None, Some("git@github.com:upstream/repo.git")] {
                    let (forge, deprecation) = written(config, &job, remote).unwrap();
                    assert_eq!(
                        (forge.kind, &*forge.web_url, &*forge.repository),
                        (kind, instance, "fork/repo"),
                        "{flag} {remote:?}"
                    );
                    assert_eq!(deprecation, None);
                }
            }
        }

        // Any other CI, or a shell on a server.
        let remote = Some("git@codeberg.org:fork/repo.git");
        for env in [&[][..], &[("GITHUB_REPOSITORY", "upstream/repo")]] {
            for config in &configs {
                assert_eq!(
                    written(config, env, remote),
                    resolve_with_warning(config, env, remote)
                );
            }
        }
    }

    #[test]
    fn the_forge_section_names_a_self_hosted_instance() {
        for (config, remote, expected) in [
            (
                forge_section(ForgeKind::Forgejo, None, None),
                Some("git@git.example.com:owner/repo.git"),
                forge(
                    ForgeKind::Forgejo,
                    "https://git.example.com",
                    "https://git.example.com/api/v1",
                    "owner/repo",
                ),
            ),
            (
                forge_section(ForgeKind::Gitea, None, None),
                Some("http://user:secret@localhost:3000/owner/repo.git"),
                forge(
                    ForgeKind::Gitea,
                    "http://localhost:3000",
                    "http://localhost:3000/api/v1",
                    "owner/repo",
                ),
            ),
            (
                forge_section(ForgeKind::GitHub, None, None),
                Some("git@ghe.example.com:owner/repo.git"),
                forge(
                    ForgeKind::GitHub,
                    "https://ghe.example.com",
                    "https://ghe.example.com/api/v3",
                    "owner/repo",
                ),
            ),
            (
                forge_section(ForgeKind::GitHub, Some("https://acme.ghe.com"), None),
                Some("git@acme.ghe.com:owner/repo.git"),
                forge(
                    ForgeKind::GitHub,
                    "https://acme.ghe.com",
                    "https://api.acme.ghe.com",
                    "owner/repo",
                ),
            ),
            // The path an instance is served under is in its HTTP remotes, not its SSH ones.
            (
                forge_section(ForgeKind::GitLab, Some("https://example.com/gitlab"), None),
                Some("https://example.com/gitlab/group/subgroup/project.git"),
                forge(
                    ForgeKind::GitLab,
                    "https://example.com/gitlab",
                    "https://example.com/gitlab/api/v4",
                    "group/subgroup/project",
                ),
            ),
            (
                forge_section(ForgeKind::GitLab, Some("https://example.com/gitlab"), None),
                Some("ssh://git@example.com:2222/group/subgroup/project.git"),
                forge(
                    ForgeKind::GitLab,
                    "https://example.com/gitlab",
                    "https://example.com/gitlab/api/v4",
                    "group/subgroup/project",
                ),
            ),
            (
                forge_section(
                    ForgeKind::Forgejo,
                    Some("https://git.example.com"),
                    Some("owner/repo"),
                ),
                Some("git@github.com:mirror/repo.git"),
                forge(
                    ForgeKind::Forgejo,
                    "https://git.example.com",
                    "https://git.example.com/api/v1",
                    "owner/repo",
                ),
            ),
            // A remote elsewhere says nothing of the repository.
            (
                forge_section(ForgeKind::Forgejo, Some("https://git.example.com"), None),
                Some("git@github.com:mirror/repo.git"),
                None,
            ),
        ] {
            assert_eq!(resolve(config, &[], remote), expected, "{remote:?}");
        }
    }

    #[test]
    fn a_remote_on_the_instance_of_another_ci_is_a_mirror() {
        let gitlab_ci = [
            ("GITLAB_CI", "true"),
            ("CI_SERVER_URL", "https://git.example.com:8443"),
            ("CI_PROJECT_PATH", "mirror/repo"),
        ];
        let forgejo_ci = [
            ("FORGEJO_ACTIONS", "true"),
            ("GITHUB_SERVER_URL", "https://git.example.com"),
            ("GITHUB_REPOSITORY", "mirror/repo"),
        ];
        let remote = "git@git.example.com:mirror/repo.git";
        let web_url = |kind, env: &[(&str, &str)], remote| {
            resolve(
                forge_section(kind, None, Some("owner/repo")),
                env,
                Some(remote),
            )
            .map(|forge| forge.web_url)
        };
        for (kind, env, expected) in [
            (ForgeKind::GitHub, &gitlab_ci, "https://github.com"),
            (ForgeKind::GitHub, &forgejo_ci, "https://github.com"),
            (ForgeKind::GitLab, &forgejo_ci, "https://gitlab.com"),
            (ForgeKind::Gitea, &forgejo_ci, "https://git.example.com"),
        ] {
            assert_eq!(
                web_url(kind, env, remote).as_deref(),
                Some(expected),
                "{kind}"
            );
        }
        assert_eq!(web_url(ForgeKind::Forgejo, &gitlab_ci, remote), None);
        assert_eq!(
            web_url(
                ForgeKind::GitHub,
                &gitlab_ci,
                "git@ghe.example.com:owner/repo.git"
            )
            .as_deref(),
            Some("https://ghe.example.com")
        );
    }

    #[test]
    fn the_ci_of_another_instance_is_ignored() {
        let gitlab_ci = [
            ("GITLAB_CI", "true"),
            ("CI_SERVER_URL", "https://gitlab.com"),
            ("CI_API_V4_URL", "https://gitlab.com/api/v4"),
            ("CI_PROJECT_PATH", "mirror/project"),
        ];
        let home = || forge_section(ForgeKind::GitLab, Some("https://gitlab.example.com"), None);
        assert_eq!(
            resolve(
                home(),
                &gitlab_ci,
                Some("git@gitlab.example.com:group/project.git")
            ),
            forge(
                ForgeKind::GitLab,
                "https://gitlab.example.com",
                "https://gitlab.example.com/api/v4",
                "group/project"
            )
        );

        let github_actions = [
            ("GITHUB_ACTIONS", "true"),
            ("GITHUB_SERVER_URL", "https://github.com"),
            ("GITHUB_API_URL", "https://api.github.com"),
            ("GITHUB_REPOSITORY", "mirror/project"),
        ];
        assert_eq!(
            resolve(
                forge_section(
                    ForgeKind::GitLab,
                    Some("https://gitlab.com"),
                    Some("group/project")
                ),
                &github_actions,
                None
            ),
            forge(
                ForgeKind::GitLab,
                "https://gitlab.com",
                "https://gitlab.com/api/v4",
                "group/project"
            )
        );

        let own_ci = [
            ("GITLAB_CI", "true"),
            ("CI_SERVER_URL", "https://GitLab.example.com/"),
            (
                "CI_API_V4_URL",
                "https://gitlab.example.com/internal/api/v4",
            ),
            ("CI_PROJECT_PATH", "group/project"),
        ];
        assert_eq!(
            resolve(home(), &own_ci, None),
            forge(
                ForgeKind::GitLab,
                "https://gitlab.example.com",
                "https://gitlab.example.com/internal/api/v4",
                "group/project"
            )
        );
        assert_eq!(
            resolve(
                forge_section(ForgeKind::GitHub, Some("https://github.com"), None),
                &[("GITHUB_REPOSITORY", "owner/repo")],
                None
            )
            .map(|forge| forge.repository),
            Some("owner/repo".to_string())
        );
    }

    #[test]
    fn links_follow_the_forge() {
        let github = forge(ForgeKind::GitHub, "https://github.com", "", "o/r").unwrap();
        assert_eq!(
            github.commit_url("abc"),
            "https://github.com/o/r/commit/abc"
        );
        assert_eq!(github.user_url("octocat"), "https://github.com/octocat");

        let forgejo = forge(ForgeKind::Forgejo, "https://codeberg.org", "", "o/r").unwrap();
        assert_eq!(
            forgejo.commit_url("abc"),
            "https://codeberg.org/o/r/commit/abc"
        );

        let gitea = forge(ForgeKind::Gitea, "https://gitea.com", "", "o/r").unwrap();
        assert_eq!(gitea.commit_url("abc"), "https://gitea.com/o/r/commit/abc");

        let gitlab = forge(ForgeKind::GitLab, "https://gitlab.com", "", "g/s/p").unwrap();
        assert_eq!(
            gitlab.commit_url("abc"),
            "https://gitlab.com/g/s/p/-/commit/abc"
        );
    }

    #[test]
    fn a_remote_on_the_instance_loses_its_credentials() {
        let gitlab = forge(ForgeKind::GitLab, "https://example.com/gitlab", "", "g/p").unwrap();
        for (remote, expected) in [
            (
                "https://gitlab-ci-token:job@example.com/gitlab/g/p.git",
                Some("https://example.com/gitlab/g/p.git"),
            ),
            (
                "https://example.com:443/gitlab/g/p.git",
                Some("https://example.com/gitlab/g/p.git"),
            ),
            ("https://example.com/gitlab-other/g/p.git", None),
            ("https://example.com/g/p.git", None),
            ("https://example.com:8443/gitlab/g/p.git", None),
            // A token must not travel in clear.
            ("http://example.com/gitlab/g/p.git", None),
            ("https://example.com.evil.org/gitlab/g/p.git", None),
            ("git@example.com:g/p.git", None),
            ("ssh://git@example.com/gitlab/g/p.git", None),
            ("/srv/git/p.git", None),
        ] {
            assert_eq!(
                gitlab.http_remote(remote).as_ref().map(Url::as_str),
                expected,
                "{remote}"
            );
        }
    }

    fn token(kind: ForgeKind, web_url: &str, env: &[(&str, &str)]) -> Option<Token> {
        let env = |name: &str| {
            env.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        };
        forge(kind, web_url, "", "o/r").unwrap().token_from(&env)
    }

    #[test]
    fn a_jobs_token_stays_on_the_instance_it_runs_on() {
        let access = |value: &str| Some(Token::Access(value.into()));
        let github = |env: &[(&str, &str)]| token(ForgeKind::GitHub, "https://github.com", env);
        let enterprise =
            |env: &[(&str, &str)]| token(ForgeKind::GitHub, "https://ghe.example.com", env);

        let both = [("GH_TOKEN", "cli"), ("GITHUB_TOKEN", "own")];
        assert_eq!(github(&both), access("own"));
        assert_eq!(github(&both[..1]), access("cli"));
        assert_eq!(enterprise(&both), access("own"));
        // Set by hand in GitLab CI, `GITHUB_TOKEN` is still GitHub's.
        assert_eq!(
            github(&[("GITLAB_CI", "true"), ("GITHUB_TOKEN", "own")]),
            access("own")
        );

        let job = |flag, server, gh_token| {
            [
                (flag, "true"),
                ("GITHUB_SERVER_URL", server),
                ("GITHUB_TOKEN", "job"),
                ("GH_TOKEN", gh_token),
            ]
        };
        let on_github = |gh_token| job("GITHUB_ACTIONS", "https://github.com", gh_token);
        let on_enterprise = |gh_token| job("GITHUB_ACTIONS", "https://ghe.example.com/", gh_token);
        assert_eq!(github(&on_github("cli")), access("job"));
        assert_eq!(enterprise(&on_enterprise("cli")), access("job"));

        // Elsewhere, only a token of another value goes.
        assert_eq!(enterprise(&on_github("job")), None);
        assert_eq!(enterprise(&on_github("cli")), access("cli"));
        assert_eq!(github(&on_enterprise("job")), None);
        assert_eq!(github(&on_enterprise("cli")), access("cli"));
        for flag in ["FORGEJO_ACTIONS", "GITEA_ACTIONS"] {
            let runner = |gh_token| job(flag, "https://git.example.com", gh_token);
            assert_eq!(github(&runner("job")), None);
            assert_eq!(github(&runner("cli")), access("cli"));
        }

        for kind in [ForgeKind::Forgejo, ForgeKind::Gitea, ForgeKind::GitLab] {
            assert_eq!(token(kind, "https://github.com", &on_github("cli")), None);
        }
    }

    #[test]
    fn a_token_goes_to_the_kind_of_forge_its_variable_names() {
        const KINDS: [(ForgeKind, &str); 5] = [
            (ForgeKind::GitHub, "GITHUB_TOKEN"),
            (ForgeKind::GitHub, "GH_TOKEN"),
            (ForgeKind::GitLab, "GITLAB_TOKEN"),
            (ForgeKind::Forgejo, "FORGEJO_TOKEN"),
            (ForgeKind::Gitea, "GITEA_TOKEN"),
        ];
        for (named, variable) in KINDS {
            for (kind, _) in KINDS {
                let expected = (kind == named).then(|| Token::Access("own".into()));
                assert_eq!(
                    token(kind, "https://git.example.com", &[(variable, "own")]),
                    expected,
                    "{variable} on {kind}"
                );
            }
        }
        for (kind, _) in KINDS {
            let stray = [("CI_JOB_TOKEN", "job")];
            assert_eq!(token(kind, "https://git.example.com", &stray), None);
        }
    }

    #[test]
    fn a_forgejo_or_gitea_runners_token_stays_on_its_instance() {
        let access = |value: &str| Some(Token::Access(value.into()));
        let (home, other) = ("https://git.example.com", "https://other.example.com");
        for (kind, flag, own) in [
            (ForgeKind::Forgejo, "FORGEJO_ACTIONS", "FORGEJO_TOKEN"),
            (ForgeKind::Gitea, "GITEA_ACTIONS", "GITEA_TOKEN"),
            // A runner without a flag of its own, known by its API root.
            (ForgeKind::Forgejo, "GITHUB_ACTIONS", "FORGEJO_TOKEN"),
            (ForgeKind::Gitea, "GITHUB_ACTIONS", "GITEA_TOKEN"),
        ] {
            let runner = [
                (flag, "true"),
                ("GITHUB_SERVER_URL", "https://Git.example.com:443/"),
                ("GITHUB_API_URL", "https://git.example.com/api/v1"),
            ];
            let with = |tokens: &[(&'static str, &'static str)]| [&runner[..], tokens].concat();

            // Forgejo's runner exports the same token twice, Gitea's leaves it to the workflow.
            let twice = with(&[("GITHUB_TOKEN", "job"), (own, "job")]);
            assert_eq!(token(kind, home, &twice), access("job"));
            assert_eq!(token(kind, other, &twice), None);
            let once = with(&[("GITHUB_TOKEN", "job")]);
            assert_eq!(token(kind, home, &once), access("job"));
            assert_eq!(token(kind, other, &once), None);
            assert_eq!(token(kind, home, &with(&[])), None);

            let made = with(&[("GITHUB_TOKEN", "job"), (own, "own")]);
            assert_eq!(token(kind, home, &made), access("own"));
            // `FORGEJO_TOKEN` is the runner's whatever it holds, `GITEA_TOKEN` is the user's.
            let away = (kind == ForgeKind::Gitea).then(|| Token::Access("own".into()));
            assert_eq!(token(kind, other, &made), away);

            let elsewhere = with(&[
                ("GITHUB_TOKEN", "job"),
                ("GH_TOKEN", "job"),
                ("GITLAB_TOKEN", "job"),
            ]);
            for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
                assert_eq!(token(kind, home, &elsewhere), None);
            }
        }
    }

    #[test]
    fn a_forgejo_runners_token_stays_home_when_a_step_sets_its_own_github_token() {
        let access = |value: &str| Some(Token::Access(value.into()));
        let (home, other) = ("https://git.example.com", "https://other.example.com");
        // Its own, an empty one, which reads as unset, and the untouched one.
        for github_token in [
            &[("GITHUB_TOKEN", "own")][..],
            &[],
            &[("GITHUB_TOKEN", "job")],
        ] {
            let job = [
                &[
                    ("FORGEJO_ACTIONS", "true"),
                    ("GITHUB_SERVER_URL", home),
                    ("FORGEJO_TOKEN", "job"),
                ][..],
                github_token,
            ]
            .concat();
            assert_eq!(token(ForgeKind::Forgejo, home, &job), access("job"));
            assert_eq!(token(ForgeKind::Forgejo, other, &job), None);

            for (kind, variable) in [
                (ForgeKind::GitHub, "GH_TOKEN"),
                (ForgeKind::GitLab, "GITLAB_TOKEN"),
                (ForgeKind::Gitea, "GITEA_TOKEN"),
            ] {
                let with = |value| [&job[..], &[(variable, value)]].concat();
                assert_eq!(token(kind, other, &with("made")), access("made"));
                assert_eq!(token(kind, other, &with("job")), None);
            }
        }
    }

    #[test]
    fn the_variable_to_set_is_one_that_is_read() {
        let variable = |kind, ci: &'static str| {
            forge(kind, "https://other.example.com", "", "o/r")
                .unwrap()
                .token_variable_from(&|name| (name == ci).then(|| "true".into()))
        };
        for ci in [
            "",
            "GITHUB_ACTIONS",
            "GITLAB_CI",
            "FORGEJO_ACTIONS",
            "GITEA_ACTIONS",
        ] {
            assert_eq!(variable(ForgeKind::GitHub, ci), Some("GH_TOKEN"), "{ci}");
            assert_eq!(
                variable(ForgeKind::GitLab, ci),
                Some("GITLAB_TOKEN"),
                "{ci}"
            );
            assert_eq!(variable(ForgeKind::Gitea, ci), Some("GITEA_TOKEN"), "{ci}");
            let forgejo = (ci != "FORGEJO_ACTIONS").then_some("FORGEJO_TOKEN");
            assert_eq!(variable(ForgeKind::Forgejo, ci), forgejo, "{ci}");
        }
    }

    #[test]
    fn the_variable_to_set_fits_the_job() {
        const GITHUB: (ForgeKind, &str) = (ForgeKind::GitHub, "https://github.com");
        const FORGEJO: (ForgeKind, &str) = (ForgeKind::Forgejo, "https://git.example.com");
        const GITEA: (ForgeKind, &str) = (ForgeKind::Gitea, "https://git.example.com");
        const GITLAB: (ForgeKind, &str) = (ForgeKind::GitLab, "https://gitlab.example.com");
        let forgejo_job = [
            ("FORGEJO_ACTIONS", "true"),
            ("GITHUB_SERVER_URL", FORGEJO.1),
        ];
        let gitea_job = [("GITEA_ACTIONS", "true"), ("GITHUB_SERVER_URL", GITEA.1)];
        let github_job = [("GITHUB_ACTIONS", "true"), ("GITHUB_SERVER_URL", GITHUB.1)];
        let gitlab_job = [
            ("GITLAB_CI", "true"),
            ("CI_SERVER_URL", GITLAB.1),
            ("CI_JOB_TOKEN", "job"),
        ];
        for (job, (kind, web_url), expected) in [
            (&[][..], GITHUB, "GH_TOKEN"),
            (&[], FORGEJO, "FORGEJO_TOKEN"),
            (&[], GITEA, "GITEA_TOKEN"),
            (&[], GITLAB, "GITLAB_TOKEN"),
            (&github_job, GITHUB, "GITHUB_TOKEN"),
            (&forgejo_job, FORGEJO, "FORGEJO_TOKEN"),
            (&forgejo_job, GITHUB, "GH_TOKEN"),
            (&gitea_job, GITEA, "GITEA_TOKEN"),
            (&gitea_job, GITHUB, "GH_TOKEN"),
            (&gitlab_job, GITLAB, "GITLAB_TOKEN"),
            (&gitlab_job[..2], GITLAB, "GITLAB_TOKEN"),
            (&gitlab_job, GITHUB, "GH_TOKEN"),
        ] {
            let env = |name: &str| {
                let found = job.iter().find(|(key, _)| *key == name);
                found.map(|(_, value)| value.to_string())
            };
            let forge = forge(kind, web_url, "", "o/r").unwrap();
            assert_eq!(forge.token_variable_from(&env), Some(expected), "{job:?}");
            // It is read there.
            let set = [job, &[(expected, "own")]].concat();
            let own = Some(Token::Access("own".into()));
            assert_eq!(token(kind, web_url, &set), own, "{set:?}");
        }
    }

    #[test]
    fn a_gitlab_job_token_is_told_apart_and_stays_on_its_instance() {
        let access = |value: &str| Some(Token::Access(value.into()));
        let job = Some(Token::GitLabJob("job".into()));
        let (home, other) = ("https://gitlab.example.com", "https://gitlab.com");
        let pipeline = |tokens: &[(&'static str, &'static str)]| {
            let ci = [
                ("GITLAB_CI", "true"),
                ("CI_SERVER_URL", "https://gitlab.example.com"),
                ("CI_JOB_TOKEN", "job"),
            ];
            [&ci[..], tokens].concat()
        };
        let gitlab = |web_url, tokens: &[_]| token(ForgeKind::GitLab, web_url, &pipeline(tokens));

        assert_eq!(gitlab(home, &[]), job);
        assert_eq!(gitlab(other, &[]), None);
        // The same token under the other name is still the job's.
        assert_eq!(gitlab(home, &[("GITLAB_TOKEN", "job")]), job);
        assert_eq!(gitlab(other, &[("GITLAB_TOKEN", "job")]), None);
        for web_url in [home, other] {
            assert_eq!(gitlab(web_url, &[("GITLAB_TOKEN", "own")]), access("own"));
        }

        let everywhere = pipeline(&[
            ("GITHUB_TOKEN", "job"),
            ("GH_TOKEN", "job"),
            ("FORGEJO_TOKEN", "job"),
            ("GITEA_TOKEN", "job"),
        ]);
        for kind in [ForgeKind::GitHub, ForgeKind::Forgejo, ForgeKind::Gitea] {
            assert_eq!(token(kind, home, &everywhere), None);
        }
    }

    #[test]
    fn github_named_by_a_deprecated_setting_gets_a_github_token_only() {
        let token_sent = |config: &Config, env: &[(&str, &str)], remote| {
            let (github, warning) = resolve_with_warning(config, env, remote).unwrap();
            assert_eq!(github.api_url, "https://api.github.com", "{env:?}");
            assert!(warning.is_some(), "{env:?}");
            token(github.kind, &github.web_url, env)
        };
        let section = github_section("owner/repo");
        let by_hand = [("GITHUB_REPOSITORY", "owner/repo")];
        let gitlab_job = [
            ("GITLAB_CI", "true"),
            ("CI_SERVER_URL", "https://gitlab.com"),
            ("CI_PROJECT_PATH", "group/project"),
        ];
        let foreign = [
            ("CI_JOB_TOKEN", "job"),
            ("GITLAB_TOKEN", "gitlab"),
            ("FORGEJO_TOKEN", "forgejo"),
            ("GITEA_TOKEN", "gitea"),
        ];
        let gitlab_remote = "https://gitlab.com/group/project.git";
        for (ci, remote) in [
            (&gitlab_job[..], gitlab_remote),
            (&[], gitlab_remote),
            (&[], "https://codeberg.org/owner/project.git"),
            (&[], "https://gitea.com/owner/project.git"),
        ] {
            for (config, variable) in [(&section, &[][..]), (&detected(), &by_hand)] {
                let sent = |tokens: &[_]| {
                    let env = [ci, variable, &foreign, tokens].concat();
                    token_sent(config, &env, Some(remote))
                };
                assert_eq!(sent(&[]), None, "{remote}");
                for name in ["GITHUB_TOKEN", "GH_TOKEN"] {
                    let own = Some(Token::Access("own".into()));
                    assert_eq!(sent(&[(name, "own")]), own, "{name}, {remote}");
                    if !ci.is_empty() {
                        assert_eq!(sent(&[(name, "job")]), None, "{name}, {remote}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_warning_names_the_server_a_hand_set_variable_places_the_taps_on() {
        const SERVER: &str = "https://ghe.example.com";
        let hint = "GITHUB_SERVER_URL is https://ghe.example.com. If your repository is on that server, write this address as url. If only your Homebrew tap is, set tap to its full git URL.";
        let taps_url = |config: &Config, env: &[(&str, &str)], remote| {
            let (forge, warning) = resolve_with_warning(config, env, remote).unwrap();
            let read = |name: &str| {
                env.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_string())
            };
            (forge.taps_url_from(&config.forge, &read), warning)
        };
        let section = github_section("owner/repo");
        let by_hand = [("GITHUB_REPOSITORY", "owner/repo")];
        for (config, variable, remote) in [
            (&section, &[][..], None),
            // The variable says more than the domain of the remote.
            (&section, &[], Some("git@ghe.example.com:owner/repo.git")),
            (&section, &[("GITLAB_CI", "true")], None),
            (
                &detected(),
                &by_hand,
                Some("https://gitlab.com/group/project.git"),
            ),
        ] {
            let with = |url| [variable, &[("GITHUB_SERVER_URL", url)]].concat();
            let env = with("https://ghe.example.com/");
            let (before, warning) = taps_url(config, &env, remote);
            assert_eq!(before, SERVER);
            let warning = warning.unwrap();
            assert!(warning.contains(hint), "{warning}");
            assert!(!warning.contains("GitHub Enterprise Server"), "{warning}");

            let followed = forge_section(ForgeKind::GitHub, Some(SERVER), Some("owner/repo"));
            assert_eq!(taps_url(&followed, &env, remote), (SERVER.into(), None));
            // `[forge]` wins over the variable.
            let public = "https://github.com";
            let followed = forge_section(ForgeKind::GitHub, Some(public), Some("owner/repo"));
            assert_eq!(taps_url(&followed, &env, remote), (public.into(), None));

            for url in ["https://github.com/", "https://user:secret@ghe.example.com"] {
                let (_, warning) = taps_url(config, &with(url), remote);
                let warning = warning.unwrap();
                assert!(!warning.contains("GITHUB_SERVER_URL"), "{warning}");
                assert!(!warning.contains("secret"), "{warning}");
            }
        }

        // Another forge has its own taps.
        let stray = [("GITHUB_SERVER_URL", SERVER)];
        let gitlab = Some("https://gitlab.com/group/project.git");
        assert_eq!(
            taps_url(&detected(), &stray, gitlab),
            ("https://gitlab.com".into(), None)
        );
    }

    #[test]
    fn a_token_is_never_printed() {
        for token in [
            Token::Access("secret".into()),
            Token::GitLabJob("secret".into()),
        ] {
            assert!(!format!("{token:?}").contains("secret"));
        }
    }
}
