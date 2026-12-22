# Sampo

Automate changelogs, versioning, and publishing—even for monorepos across multiple package registries.

Currently supported ecosystems: Rust ([Crates](https://crates.io)), JavaScript/TypeScript ([npm](https://www.npmjs.com)), Elixir/Gleam/Erlang ([Hex](https://hex.pm)), Python ([PyPI](https://pypi.org)), PHP ([Packagist](https://packagist.org)), Java ([Maven Central](https://central.sonatype.com)), Ruby ([RubyGems](https://rubygems.org))... And more [coming soon](https://github.com/bruits/sampo/issues/104)!

Sampo can also distribute your binaries to [Homebrew](https://brew.sh) taps, the [AUR](https://aur.archlinux.org), S3-compatible buckets... And more [coming soon](https://github.com/bruits/sampo/issues/404)!

**In a nutshell,** Sampo is a CLI, a GitHub App, and a GitHub Action, that automatically detects packages in your repository, and uses changesets (markdown files describing changes explicitly) to bump versions (in SemVer format), generate changelogs (human-readable files listing changes), and publish packages (to their respective registries). It's designed to be easy to opt-in and opt-out, with minimal configuration required, sensible defaults, and no assumptions/constraints on your workflow (except using SemVer).

If you've ever struggled with keeping user-facing changelogs updated, coordinating version bumps across dependent packages, or automating your publishing process... Sampo might be the tool you were looking for!

## Getting Started

Install Sampo using Cargo:

```bash
cargo install sampo
```

Or from npm:

```bash
pnpm add -D sampo   && pnpm sampo --help    # or:
npm  i   -D sampo   && npx  sampo --help    # or:
yarn add -D sampo   && yarn sampo --help    # or:
bun  add -D sampo   && bunx sampo --help
```

Initialize Sampo in your repository:

```bash
sampo init
```

This command creates a `.sampo` directory at your repository root:

```
.sampo/
├─ changesets/ <- Individual changeset files describing pending changes
├─ prerelease/ <- Changesets preserved while shipping pre-release builds (optional)
├─ config.toml <- Sampo configuration (package settings, registry options)
└─ README.md <- Quick links to the online documentation
```

### Main concepts

#### Versioning

Sampo enforces [Semantic Versioning](https://semver.org/) (SemVer) to indicate the nature of changes in each release. Versions follow the `MAJOR.MINOR.PATCH` format with three bump levels:

- **patch**: Bug fixes and backwards-compatible changes
- **minor**: New features that are backwards-compatible
- **major**: Breaking changes that are not backwards-compatible

For example, a user can safely update from version `1.2.3` to `1.2.4` (patch) or `1.3.0` (minor), but should review changes before updating to `2.0.0` (major).

Pre-release versions are supported using [SemVer §9](https://semver.org/#spec-item-9) conventions (e.g., `1.0.0-alpha`, `2.1.0-beta.2`, `3.0.0-rc.5`, etc). For the first pre-release after entering pre mode, Sampo advances the base version according to the pending changeset bump so pre-releases stay ahead of the latest stable version (for example, `1.2.3-alpha` + patch → `1.2.4-alpha`). After that, while a pre-release stays within its implied level (patch for `x.y.z-prerelease`, minor for `x.y.0-prerelease`, major for `x.0.0-prerelease`), we only bump the numeric suffix (`alpha` → `alpha.1` → `alpha.2` → etc). If a higher bump is required, the base version advances and the numeric suffix is reset (`1.8.0-alpha.2` + major → `2.0.0-alpha`).

#### Changesets

A markdown file describing what changed, which packages are affected, and the type of version bump required:

```
---
cargo/example: minor
npm/web-app: patch
---

A helpful description of the change, to be read by your users.
```

Packages are referenced by their canonical identifier (`<ecosystem>/<name>`). Pending changesets are stored in the `.sampo/changesets` directory.

> [!TIP]
> For best results, document your changeset conventions in your `CONTRIBUTING.md`. See Sampo's own [Writing Changesets](https://github.com/bruits/sampo/blob/main/CONTRIBUTING.md#writing-changesets) section as an example.
> For AI agents, Sampo ships a [`SKILL.md`](https://github.com/bruits/sampo/blob/main/.github/skills/sampo-changeset/SKILL.md) that teaches coding agents to create and update changesets non-interactively. Copy or adapt it for your own repo.

#### Changelog

At the root of each published package, a human-readable file listing all changes for each released version. Example:

```
# Example

## 0.2.0 — 2024-06-20

### Minor changes

- [abcdefg](link/to/commit) A helpful description of the changes. — Thanks @user!

## 0.1.1 — 2024-05-12

### Patch changes

- [hijklmn](link/to/commit) A brief description of the fix. — Thanks @first-time-contributor for their first contribution!

... previous entries ...
```

Sampo generates changelog entries from consumed changesets and enriches them with commit hash links and author acknowledgments (can be disabled in config).

Sampo adds each release above the first `##` heading holding a digit, such as a version in any format (`## 2`, `## v1.2.0`, `## [1.2.0] - 2024-06-20`) or a date, or at the end of the file if none does. Anything above it, such as an intro, `## About`, or `## [Unreleased]`, is preserved. You can also manually edit the previously released entries, and Sampo will keep them intact.

### Usage

#### 1. Add changesets

Use `sampo add` to create a new changeset file. The command guides you through selecting packages and describing changes. Use [Sampo GitHub bot](https://github.com/bruits/sampo/tree/main/crates/sampo-github-bot) to get reminders on each PR without a changeset, or [`sampo ci check`](#checking-pull-requests) in your own CI.

#### 2. Prepare a release

Run `sampo release` to process all pending changesets, bump package versions, and update changelogs. This can be automated in CI/CD pipelines using [Sampo GitHub Action](../sampo-github-action), or [`sampo ci`](#any-ci).

As long as the release is not finalized, you can continue to add changesets and re-run the `sampo release` command. Sampo will update package versions and pending changelogs accordingly.

#### 3. Publish packages

Finally, run `sampo publish` to publish updated packages to their respective registries, skipping versions already published, and tag the current versions. This step can also be automated in CI/CD pipelines using [Sampo GitHub Action](../sampo-github-action), or [`sampo ci`](#any-ci).

> [!IMPORTANT]
> Always run `sampo release` before `sampo publish` to ensure versions are properly updated.

> [!WARNING]
> Sampo calls the native tooling (`cargo`, `npm`, `mix`, `gleam`, `rebar3`, `pip`/`twine`, `composer`, `mvn`, `gem`/`bundle`, …) to publish, and to refresh committed lockfiles on release, so it must be on your `PATH`. In CI, also fetch the git tags, which tell Sampo what already reached a private registry.

> [!TIP]
> Use `--cargo-args`, `--npm-args`, `--hex-args`, `--pypi-args`, `--packagist-args`, `--maven-args`, or `--rubygems-args` to forward extra arguments to a specific ecosystem. Arguments after `--` are forwarded to all ecosystems. A package that gets `--dry-run` this way is neither published nor tagged.

#### 4. Distribute binaries

If your packages ship binaries, run `sampo distribute` to send each release to the channels listed in the [`[distribute]` section](#distribute-section), such as a Homebrew tap. Sampo reads the release of each version tag on the current commit, on GitHub, GitLab, Forgejo, or Gitea. A tap or an AUR package that already holds the release is left as it is, so the command can run again after a failure. This step can also be automated in CI/CD pipelines using [Sampo GitHub Action](../sampo-github-action#distributing-binaries), or [`sampo ci`](#any-ci).

> [!IMPORTANT]
> Build the archives in your own workflow, and attach them to the release first, for example with the action's [`release-assets`](../sampo-github-action#uploading-release-assets-in-github-releases) input on GitHub, Forgejo, or Gitea, or that of the [GitLab CI template](#gitlab-ci). If you create a GitLab release yourself, attach them as release links, each named after its file (e.g. `my-cli_linux_amd64.tar.gz`). A link can point to a file of the project's generic package registry.

> [!TIP]
> Use `--dry-run` to see what each channel would receive. Use `--tag <tag>` to distribute the release of a given tag, for example the latest release right after you add a channel.

#### Any CI

`sampo ci auto` runs the same release flow as [Sampo GitHub Action](../sampo-github-action), for any CI that cannot run a GitHub Action. While changesets are pending, it opens or updates a release PR (a merge request on GitLab). Once that PR is merged, it publishes the packages, pushes their tags, and, with `--create-release`, creates a release for each tag. `sampo ci release`, `sampo ci publish`, and `sampo ci distribute` run one step each.

For example, with [Woodpecker](https://woodpecker-ci.org) on a Forgejo repository, in `.woodpecker/release.yaml`:

```yaml
when:
  - event: push
    branch: main

clone:
  - name: git
    image: woodpeckerci/plugin-git
    settings:
      depth: 0 # Changelogs need the whole history
      partial: false
      tags: true

steps:
  - name: release
    image: rust:1
    environment:
      FORGEJO_TOKEN:
        from_secret: forgejo_token
      CARGO_REGISTRY_TOKEN:
        from_secret: cargo_registry_token
    commands:
      - cargo install sampo
      - sampo ci auto --create-release
```

On a self-hosted instance, also name it in the [`[forge]` section](#forge-section). On GitLab, use the [job template](#gitlab-ci).

In GitHub Actions, GitLab CI, Forgejo Actions, and Gitea Actions, `sampo ci` writes to the repository the job runs on. There, `[forge]` and the [deprecated settings](#github-section) it replaces choose where changelogs link, and never where the run writes. In any other CI, `sampo ci` writes to the repository they name, or to the one of the `origin` remote. The `[distribute]` channels get the releases of that same repository, while a Homebrew tap written as `owner/repo` stays on the forge where changelogs link.

The token of the forge comes from the same [variable](#forge-section) as for the other commands, but it must be able to push branches and tags, open pull requests, and create releases:

| Forge            | Rights of the token                                                                         |
| ---------------- | ------------------------------------------------------------------------------------------- |
| GitHub           | `contents: write`, `pull-requests: write`, and `discussions: write` for `--open-discussion` |
| GitLab           | An access token with the `api` and `write_repository` scopes, as `GITLAB_TOKEN`             |
| Forgejo or Gitea | An access token with the `write:repository` scope, or the token of the job in Actions       |

In Forgejo Actions, the token of the job cannot open a pull request on a private repository. There, set an access token as `FORGEJO_TOKEN` in the `env` of the step, because the runner overwrites one set on the workflow or the job.

Git uses the credentials the checkout left first, and the token when there are none. In GitLab CI, `GITLAB_TOKEN` replaces the job token of the checkout, which cannot push by default. An `origin` remote over SSH keeps its own key.

Except for [`sampo ci check`](#checking-pull-requests), run it on pushes to a release branch only. Sampo reads the branch from `SAMPO_RELEASE_BRANCH`, `GITHUB_REF_NAME`, or `CI_COMMIT_BRANCH`, then asks git. Set `SAMPO_RELEASE_BRANCH` if your CI checks out a detached commit and sets none of them. `sampo ci` stops on a shallow clone, except to distribute, so fetch the whole history with its tags. Its release PRs leave out files that were already untracked before it ran.

`--output <file>` appends two `key=value` lines to a file, for the steps that follow: `released` is `true` when a release PR was prepared or `sampo ci release` ran, and `published` when a tag or a release was published. Without it, they go to the file `GITHUB_OUTPUT` names, if any. `sampo ci distribute` and `sampo ci check` write neither.

#### GitLab CI

Include the job template in `.gitlab-ci.yml`. It needs GitLab 17.0 or later, on gitlab.com or self-hosted:

```yaml
include:
  - remote: https://raw.githubusercontent.com/bruits/sampo/main/ci/gitlab/sampo.yml
    inputs:
      image: rust:1 # Any image with git, your publishing tools, and npm or Cargo
```

On a self-hosted instance, only the commands you run outside its CI need a [`[forge]` section](#forge-section).

Then add these variables under **Settings > CI/CD > Variables**, masked and protected:

- `GITLAB_TOKEN`: A project or group access token with the Developer role and the `api` and `write_repository` scopes. Where your plan has none, use the personal access token of an account with that role. GitLab tokens expire, so plan to renew it.
- The tokens of your registries, such as `CARGO_REGISTRY_TOKEN`.

GitLab gives protected variables only to pipelines on protected branches and tags, so protect every branch you release from. The default branch is protected unless you changed it.

The `sampo` job runs `sampo ci auto` in every pipeline of the default branch, scheduled and manual ones included. It opens or updates the release merge request, then publishes once that is merged. The branches and tags it pushes start pipelines too, but the job takes no part in them.

| Input            | Default  | Description                                                                                          |
| ---------------- | -------- | ---------------------------------------------------------------------------------------------------- |
| `command`        | `auto`   | `auto`, or `publish` to never open a merge request                                                   |
| `check`          | `none`   | `inform` or `require` to [check merge requests](#checking-pull-requests)                             |
| `create-release` | `"true"` | Packages that get a GitLab release: `"true"`, `"false"`, or a comma-separated list                   |
| `release-assets` | None     | Files to attach to the releases, as [in the action](../sampo-github-action#uploading-release-assets-in-github-releases) |
| `args`           | None     | Other options of `sampo ci`, such as `--pr-title "Next release"`                                     |
| `stage`          | `deploy` | Stage of the jobs                                                                                    |
| `image`          | `rust:1` | Image of the jobs                                                                                    |
| `version`        | Latest   | Version of Sampo to install. For reproducible pipelines, set it (e.g. `0.29.0`), and put a release tag (e.g. `cargo-sampo-v0.29.0`) in place of `main` in the URL |

When the image has npm, the job installs Sampo from there, which takes Node.js 22 or later and glibc 2.39 or later, as in `node:24-trixie`. The plain `node:24`, on Debian 12, and Alpine images do not have it. Otherwise, it compiles Sampo with Cargo every time. An image that already has `sampo` skips the install. To change anything else, such as `tags`, `before_script`, or `rules` to release from other branches, add a `sampo` job with these keys to your `.gitlab-ci.yml`. The jobs of later stages get the outputs of `sampo ci` as the variables `released` and `published`.

GitLab releases hold links, so Sampo stores the files of `release-assets` in the generic package registry of the project and links them from the release. `sampo distribute` reads their sha256 there.

> [!IMPORTANT]
> If your project protects tags, allow the account of `GITLAB_TOKEN` to create them. Otherwise the job only fails at the tag, after your packages are published. Fix the setting and retry that job. For the first release of a package, or one on a private registry, push the tag yourself before you retry. If your project protects `release/*`, `pre-release/*`, or `stabilize/*` branches, allow that account to force push there.

> [!WARNING]
> GitLab can cancel a pipeline when a newer one starts on the same branch. If that happens after you merge the release and before the `sampo` job starts, retry the cancelled job, or the version may never be published. To turn it off for all your pipelines, add this to `.gitlab-ci.yml`:
>
> ```yaml
> workflow:
>   auto_cancel:
>     on_new_commit: none
> ```

> [!NOTE]
> The release merge request leaves out the artifacts of earlier jobs. Two kinds of files still belong in `.gitignore`:
>
> - Artifacts inside a crate's directory, which is the whole project when it has a single crate at its root. Otherwise `cargo publish` refuses the crate.
> - A package manager's cache inside the project, such as `CARGO_HOME`. Otherwise the merge request commits what the release downloads into it.

Without `GITLAB_TOKEN`, Sampo falls back to the job's own `CI_JOB_TOKEN`, which can create releases but never open a merge request. From GitLab 18.4, it can publish with `command: publish` if you allow Git push requests in the job token permissions of the project. Sampo checks that before it publishes anything. It cannot read the details of a private project, which Homebrew and the AUR show: to [distribute](#distribute-section) there, set `GITLAB_TOKEN`, or `description`, `homepage`, and `license` on the channel.

#### Checking pull requests

`sampo ci check` looks for new changesets in a pull request, or a merge request on GitLab. It shows what they would release in the log of the job, and in one comment that it keeps up to date. With `--require`, it fails when there is no changeset. A changeset with an invalid front matter, bump, or tag, or without a message, always fails. The check does not look for the packages, so it accepts a changeset for one that does not exist, which stops the next release. Release PRs pass, unless they come from a fork. In a CI other than those of GitHub, GitLab, Forgejo, and Gitea, Sampo needs a token to tell a fork.

In GitHub Actions, use [Sampo GitHub Action](../sampo-github-action):

```yaml
name: Changesets
on: pull_request_target

permissions:
  contents: read
  pull-requests: write # Comment on the pull request

jobs:
  check:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4 # Without `ref`, see below
      - uses: bruits/sampo/crates/sampo-github-action@main
        with:
          command: check
          require-changeset: true
        env:
          GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}
```

In Forgejo Actions and Gitea Actions, the same workflow works without `permissions`, once the action has its full URL:

```yaml
      - uses: https://github.com/bruits/sampo/crates/sampo-github-action@main
```

On Gitea, the token of the job cannot read a fork's pull request to a private repository, and the check fails. There, pass an access token in the action's `github-token` input.

> [!WARNING]
> `pull_request_target` gives the job a token that can comment on pull requests from forks. It is safe in this workflow because the job checks out your own branch, and Sampo only reads the changesets of the pull request as text. Never check out, build, or run the code of a pull request in a job with this trigger.

In GitLab CI, set the `check` input of the [job template](#gitlab-ci) to `inform`, or to `require` to fail without a changeset. It adds a `sampo-check` job to merge request pipelines:

```yaml
include:
  - remote: https://raw.githubusercontent.com/bruits/sampo/main/ci/gitlab/sampo.yml
    inputs:
      check: require
```

> [!WARNING]
> GitLab only looks at the merge request pipeline to decide whether a merge request can be merged. Jobs without `rules` do not run in it by default, so a merge request whose tests fail could be merged. If you have such jobs, add this to `.gitlab-ci.yml`, with any other key you already have under `workflow`:
>
> ```yaml
> workflow:
>   rules:
>     - if: $CI_PIPELINE_SOURCE == "merge_request_event"
>     - if: $CI_COMMIT_TAG
>     - if: $CI_COMMIT_BRANCH == $CI_DEFAULT_BRANCH
>     - if: $CI_COMMIT_BRANCH && $CI_OPEN_MERGE_REQUESTS
>       when: never
>     - if: $CI_COMMIT_BRANCH
> ```

GitLab keeps a protected `GITLAB_TOKEN` from most merge requests, and the job's own token cannot comment. Without another token, the job shows its result in the log and in its status only. To also get the comment, create a second access token with the Reporter role and the `api` scope, and add it as `SAMPO_COMMENT_TOKEN`, masked but not protected. Anyone who can push a branch to the project can read that token, so keep `GITLAB_TOKEN` protected. A pipeline that runs in a fork gets neither. One that a maintainer starts in your project for a fork's merge request does get `SAMPO_COMMENT_TOKEN`, so read the changes first.

Any other CI can run `sampo ci check` too. Woodpecker names the pull request itself. Elsewhere, pass its number with `--pr` (or `--mr`), which needs a token. Without a number, or without a token in the pipeline of the pull request, Sampo compares the commit with the target branch in git and leaves no comment, so fetch the history of both. An access token needs the `read:repository`, `write:issue`, and `read:user` scopes on Forgejo and Gitea.

#### Pre-release versions

Run `sampo pre` to manage pre-release versions for one or more packages.

While in pre-release mode, you can continue to add changesets and run `sampo release` and `sampo publish` as usual. Sampo preserves the consumed changesets in `.sampo/prerelease/`. Switching to a different label (for example, from `alpha` to `beta`) or merging the stabilize PR of the GitHub Action or `sampo ci` restores them all back to `.sampo/changesets/`, and after `sampo pre exit` the next `sampo release` restores those of the exited packages and ships them at the version their pre-release reached (`1.1.0` after `1.1.0-alpha.1`), unless a changeset asks for more.

> [!NOTE]
> In Java (Maven) projects, `SNAPSHOT` is not a valid label. Sampo only manages static release versions, and has no snapshot cycle. Use `alpha`, `beta`, `rc` or a milestone like `M1` instead.

> [!NOTE]
> In JavaScript/TypeScript (npm) projects, `sampo publish` publishes a pre-release under a dist-tag named after its first pre-release identifier (`alpha` for `1.2.0-alpha.1`). A `publishConfig.tag` in `package.json` or a `--tag` passed through `--npm-args` takes precedence.

> [!NOTE]
> In Ruby (RubyGems) projects, Sampo writes pre-releases in RubyGems' dotted form (`1.2.0.rc.1` for `1.2.0-rc.1`), unless the version is already written with a hyphen.

## Configuration

> [!NOTE]
> Since Sampo automatically detects packages in your workspace (based on ecosystem conventions) and infers sensible defaults for most settings, you can often skip this section and use Sampo out-of-the-box.

The `.sampo/config.toml` file allows you to customize Sampo's behavior. Example configuration:

```toml
[git]
default_branch = "main"
release_branches = ["3.x"]

[forge]
kind = "github"
url = "https://github.com"
repository = "owner/repo"

[changesets]
tags = ["Added", "Changed", "Deprecated", "Removed", "Fixed", "Security"]

[changelog]
show_commit_hash = true
show_acknowledgments = true

[packages]
ignore_unpublished = false
ignore = [
  "cargo/package-a",
  "internal-*",
  "examples/*"
]
fixed = [["cargo/pkg-a", "cargo/pkg-b"], ["cargo/pkg-c", "cargo/pkg-d"]]
linked = [["cargo/pkg-e", "cargo/pkg-f"], ["cargo/pkg-g", "cargo/pkg-h"]]
mirrored = [["cargo/my-cli", "npm/my-cli-linux-x64", "npm/my-cli-darwin-arm64"]]
npm_stage = false

[[distribute.homebrew]]
package = "cargo/my-cli"
tap = "owner/homebrew-tap"

[[distribute.aur]]
package = "cargo/my-cli"

[[distribute.s3]]
package = "cargo/my-cli"
bucket = "my-releases"
```

### `[git]` section

`default_branch`: Name of the primary release branch (default: `"main"`).

`release_branches`: Additional branch names that should behave like long-lived release lines. The default branch is always included automatically, so this list only needs the extra branches (e.g. `"3.x"`, `"4.0"`).

> [!TIP]
> At runtime you can override the detected branch with the `SAMPO_RELEASE_BRANCH` environment variable, which is useful for local testing or custom CI setups.

`tag_format`: Template used for git tags created by `sampo publish` (default: `"{package_name}-v{version}"`). Supported placeholders:

- `{ecosystem}` — `cargo`, `npm`, `hex`, `pypi`, `packagist`, `maven`, or `rubygems`.
- `{package_name}` — the package's local name.
- `{version}` — the released version (required).

> [!IMPORTANT]
> If your workspace ships packages with the same name across multiple ecosystems (e.g. a Cargo crate and an npm package both called `foo`), `sampo publish` warns you that the default template will eventually collide and suggests `tag_format = "{ecosystem}-{package_name}-v{version}"`. If two packages would already produce the same tag for the release in flight, the publish errors out with the same hint.

`short_tags`: Optional package name that should use the short tag format (see `short_tags_format`) instead of `tag_format`.

> [!IMPORTANT]
> In PHP (Packagist) projects, `short_tags` is required for the publishable package, as Packagist only detects short version tags. Sadly, since short tags cannot distinguish between packages, monorepos with multiple publishable PHP packages are not supported.

`short_tags_format`: Template applied to the package selected by `short_tags` (default: `"v{version}"`). Same placeholders as `tag_format`.

`tag_unpublished`: Which unpublishable packages `sampo publish` tags (default: `true`, all of them). Set it to `false` to tag none, or to a list of patterns, matched like `packages.ignore`, to tag only those matching one.

### `[forge]` section

The forge that hosts the repository, where changelogs link commits and Sampo looks up their authors. You can often leave it out: Sampo recognises GitHub, GitLab, Forgejo, and Gitea from their own CI, and from an `origin` remote on github.com, gitlab.com, codeberg.org, or gitea.com. In the CI of another forge, an `origin` remote on github.com still means GitHub. Outside its CI, a self-hosted instance has to be named:

```toml
[forge]
kind = "gitlab"
url = "https://gitlab.example.com"
```

`kind`: What the instance runs, `"github"`, `"gitlab"`, `"forgejo"`, or `"gitea"`. Required for a self-hosted instance.

`url`: The web address of the instance, with its path if it has one (e.g. `https://example.com/gitlab`). If not set, Sampo takes it from the CI or the `origin` remote.

`repository`: The path of the repository on the instance, such as "owner/repo" or "group/subgroup/project". If not set, Sampo takes it from the CI or the `origin` remote. For a GitHub repository, a `GITHUB_REPOSITORY` environment variable you set yourself is read before `origin`.

If the `origin` remote is on another domain than the web address, as in `git@ssh.gitlab.example.com:group/project.git`, set both `url` and `repository`, even when the instance is `https://github.com`.

To look up commit authors and read releases, Sampo takes the token of the forge from the environment. Public repositories can be read without one. [`sampo ci`](#any-ci) also writes with it.

| Forge   | Variable                     | In the forge's own CI                                        |
| ------- | ---------------------------- | ------------------------------------------------------------ |
| GitHub  | `GITHUB_TOKEN` or `GH_TOKEN` | Pass `secrets.GITHUB_TOKEN` as `GITHUB_TOKEN`                |
| GitLab  | `GITLAB_TOKEN`               | Nothing to set, Sampo falls back to the job's `CI_JOB_TOKEN` |
| Forgejo | `FORGEJO_TOKEN`              | Nothing to set, the runner exports it                        |
| Gitea   | `GITEA_TOKEN`                | Pass `secrets.GITHUB_TOKEN` as `GITHUB_TOKEN`                |

> [!NOTE]
> The token a CI gives to a job is only sent to the instance the job runs on. To reach another instance from there, set the variable of its forge (`GH_TOKEN` for GitHub) to a token of that instance, and never to the job's own. A Forgejo job cannot authenticate to another Forgejo instance, because its runner fills `FORGEJO_TOKEN` itself.
>
> The token Forgejo gives to a job cannot download the release assets of a private repository. There, give `sampo distribute` an access token that can read the repository, as `FORGEJO_TOKEN` in the `env` of its step, or as the action's `github-token` input.
>
> Before GitLab 18.4, `CI_JOB_TOKEN` cannot look up the commit authors of a private project. Set `GITLAB_TOKEN` there to credit accounts.

### `[github]` section

> [!WARNING]
> This section is deprecated and will stop working in Sampo 1.0. When it is used, Sampo prints the `[forge]` lines to write instead, or tells you to remove it when Sampo finds the same repository without it. Setting both sections is an error.

`repository`: The GitHub repository slug in the format "owner/repo".

The `GITHUB_REPOSITORY` environment variable is deprecated in the same way when you set it yourself in GitLab CI, or when the `origin` remote is on gitlab.com, codeberg.org, or gitea.com. A `[forge]` section that sets `kind` and `repository` takes precedence over it.

### `[changesets]` section

`tags`: An optional array of custom changelog section names (default: `[]`). When configured, changesets can use the `bump (Tag)` format to categorize entries under custom headings instead of the default bump-based sections. For example, `tags = ["Added", "Changed", "Deprecated", "Removed", "Fixed", "Security"]` enables [Keep a Changelog](https://keepachangelog.com/) style formatting where `cargo/my-crate: minor (Added)` appears under `### Added` while still applying a minor version bump.

### `[changelog]` section

> [!WARNING]
> Commit hash links and author acknowledgments won't work in shallow clones or CI environments where the full git history is not available.

`show_commit_hash`: Whether to include commit hash links in changelog entries (default: `true`). When enabled, changelog entries include clickable commit hash links that point to the commit on the repository's forge (see [`[forge]`](#forge-section)).

`show_acknowledgments`: Whether to include author acknowledgments in changelog entries (default: `true`). When enabled, changelog entries thank the author by the name of their account on the repository's forge, or by their Git author name when the forge knows no account. On GitLab, the account is the author of the merge request that brought the commit. On GitHub, first-time contributors get a special message when a token is set.

`exclude_acknowledgments`: Usernames on the repository's forge or Git author names to leave out of acknowledgments, matched case-insensitively (default: `[]`). Sampo thanks the Git author name when it can't resolve the username, so list both, e.g. `exclude_acknowledgments = ["octocat", "The Octocat"]`.

`show_release_date`: Whether to append a release date to each changelog heading (default: `true`).

`release_date_format`: [`chrono` strftime](https://docs.rs/chrono/latest/chrono/format/strftime/index.html) pattern used for the heading date (default: `%Y-%m-%d`).

`release_date_timezone`: Optional timezone for the stamp. Accepts `local`, `UTC`, numeric offsets such as `+02:00`, or any IANA name (for example, `Europe/Paris`).

`automatic_entries`: How to render the entries Sampo writes for packages bumped by other packages, such as "Updated dependencies" (default: `"list"`). With `"collapse"`, releases keep only their changeset entries, plus the entry explaining a group raise above them (see `fixed` and `linked` below), and consecutive releases with nothing else share one section, headed by their version range (for example, `## 1.0.1 ... 1.1.0`) and the latest release date.

### `[packages]` section

You can ignore certain packages, so they do not appear in the CLI commands, changesets, releases, or publishing steps. This is useful for packages that are not meant to be published or versioned, such as internal tools, examples, or documentation packages. Changesets targeting only ignored packages are left unconsumed.

`ignore_unpublished`: If `true` (default: `false`), ignore every package configured as not publishable. For example, `publish = false` in `Cargo.toml` for Rust crates, `"private": true` in a workspace `package.json` for npm packages, or a `Private :: Do Not Upload` classifier in `pyproject.toml` for Python packages (unless that file also sets a uv `publish-url`). By default, Sampo still tracks versioning and changelogs for those packages, and tags their releases, but will not attempt to publish them to their registries. To keep their versions and changelogs without tagging them, leave this option off and set `git.tag_unpublished` instead.

> [!NOTE]
> This tracking still requires a declared `version`. A package that is both not publishable **and** has no `version` (typically a workspace root or an app) is skipped entirely, so it never gets a version tag or release.

`ignore`: A list of glob-like patterns to ignore packages by canonical identifier, plain name, or relative path. `*` matches any sequence. Examples:

- `cargo/internal-*`: ignores Cargo packages with names like `internal-tool`.
- `npm/web-*`: ignores npm packages whose names start with `web-`.
- `examples/*`: ignores any package whose relative path starts with `examples/`.
- `package-a`: ignores a package named exactly `package-a` (only if the name is unique across ecosystems).

> [!NOTE]
> Canonical identifiers follow the `<ecosystem>/<name>` format (e.g., `cargo/my-crate` for a Rust package, `npm/web-app` for a JavaScript package, `packagist/vendor/package` for a PHP package). Sampo continues to accept plain names, but you'll be prompted to disambiguate if a name appears in multiple ecosystems.

Sampo detects packages within the same monorepo (even one mixing ecosystems) that depend on each other, and automatically manages their versions. By default, dependent packages are automatically patched when a workspace dependency is updated. The cascade is transitive, so indirect dependents are bumped too. For example: if `a@0.1.0` depends on `b@0.1.0` and `b` is updated to `0.2.0`, then `a` will be automatically bumped to `0.1.1` (patch). If `a` needs a major or minor change due to `b`'s update, it should be explicitly specified in a changeset. Some options allow customizing this behavior:

`bump_dependents`: Which dependents the cascade bumps. With `"always"` (default), every dependent gets at least a patch bump. With `"out-of-range"`, a dependent is only bumped when its requirement no longer covers the new version, so one requiring `b` through `^1.0` is left as is when `b` is released as `1.1.0`, and the cascade stops there. Pinned versions (including a bare Cargo version such as `1.0.0`), which Sampo rewrites, and requirements it cannot check (such as `workspace:*` or pre-releases) are still bumped.

`fixed`: An array of package groups (default: `[]`) whose packages are always released together, with the same bump level. Each group is an array of packages and can mix ecosystems. When any package in a group is released, every other package in the group is released with the same bump level, regardless of actual dependencies. For example: if `fixed = [["cargo/a", "cargo/b"], ["cargo/c", "cargo/d"]]`, `cargo/a` is at `1.2.0`, `cargo/b` is at `0.3.0`, and `cargo/a` gets a minor bump, both are released, as `1.3.0` and `0.4.0` respectively, while `cargo/c` and `cargo/d` remain unchanged.

`linked`: An array of package groups (default: `[]`) whose packages released together share the highest bump level among them. Each group is an array of packages and can mix ecosystems. Unlike in `fixed`, a package of the group that is not released stays unchanged. For example: if `linked = [["cargo/a", "cargo/b"]]` where `cargo/a` depends on `cargo/b`, when `cargo/b` gets a major bump, the dependency cascade patches `cargo/a`, which the group then raises to a major bump. If only `cargo/a` gets a minor bump, `cargo/b` stays unchanged.

`mirrored`: An array of groups (default: `[]`). Each group lists a parent package, then its mirrors. A mirror always carries the parent's exact version, like the per-platform npm packages of a binary. For example: with `mirrored = [["cargo/my-cli", "npm/my-cli-linux-x64", "npm/my-cli-darwin-arm64"]]`, both npm packages are released whenever `cargo/my-cli` is, with its version, and their changelogs repeat its section. Mirrors do not appear in the `sampo add` and `sampo pre` prompts or in the release PR. They get tags but no GitHub release. `sampo release` refuses a changeset that names a mirror. `sampo add`, `sampo pre`, `sampo release`, and `sampo publish` refuse a group where a mirror's version differs from its parent's, a mirror has two parents or mirrors of its own, no mirror is listed, or a member is ignored.

A package, including a mirror's parent, can belong to several `fixed` and `linked` groups. Overlapping `fixed` groups merge into one. `linked` groups stay separate, but a member two of them share ties their levels when it is released. A group shares bump levels only among its own members, so a package bumped only through a dependency outside the group gets a patch.

> [!NOTE]
> Sampo supports range constraints (e.g., `^1.0`, `~1.2`) for internal dependencies. In this case, when a package is released, Sampo validates that the updated version still satisfies the specified range constraints. If not, you'll get an error for packages in `fixed` or `linked` groups, or a warning otherwise.

`npm_stage`: Which npm packages `sampo publish` stages through [npm staged publishing](https://docs.npmjs.com/staged-publishing) (default: `false`), `true` for all of them or a list of patterns matched like `ignore`. A staged version goes live once a maintainer approves it, on npmjs.com or with `npm stage approve`. Sampo tags it when staging and skips it on later runs, so after a rejection, release a new version or delete the tag. A version staged by a run that then failed has no tag, and npm refuses to stage it again until it is approved or rejected. Staging needs npm 11.15.0, pnpm 11.3.0, or Yarn 4.16.0 or later, and Bun packages are staged through npm, with npm's credentials.

### `[distribute]` section

Lists the channels `sampo distribute` sends each release to. Add one `[[distribute.<channel>]]` entry per package and destination.

Homebrew and the AUR need the sha256 of each archive. Sampo takes it from the forge when it has one, as GitHub does for release assets and GitLab for the files of a project's package registry. Otherwise, as on Forgejo and Gitea, Sampo downloads the archive to compute it.

`package`: The package to distribute, by canonical identifier. Optional in a workspace of one package.

Homebrew and AUR entries also take the following keys:

`binaries`: The executables to install, which must sit at the root of the archive or in its only top-level directory (default: one, named after the package).

`description`, `homepage`, `license`: What Homebrew and the AUR show for the package (default: those of the repository on its forge). `license` takes an [SPDX identifier](https://spdx.org/licenses/), and has no default on GitLab and Forgejo.

> [!IMPORTANT]
> For Homebrew and the AUR, Sampo finds the archive of each platform by its file name, which must contain a Rust target triple or a Go-style system and architecture pair, as in `my-cli-aarch64-apple-darwin.tar.gz` or `my-cli_linux_amd64.tar.gz`. Both download it without credentials, so the releases of a private repository can only go to a bucket.

#### `[[distribute.homebrew]]`

Writes a formula from the macOS and Linux archives of the release, and pushes it to a [Homebrew tap](https://docs.brew.sh/Taps). With the tap `owner/homebrew-tap`, your users install the package with `brew install owner/tap/<name>`. Pre-releases are skipped.

`tap`: The repository of the tap, as `owner/repo` on the same forge as the package's repository, or as any git URL. Outside GitHub, your users first run `brew tap owner/tap <url>`. To push over HTTPS, Sampo uses the token in the `HOMEBREW_TAP_TOKEN` environment variable, or git's own credentials when that variable is not set.

`name`: The name of the formula (default: the package name).

#### `[[distribute.aur]]` (beta)

Writes the `PKGBUILD` and `.SRCINFO` of a `-bin` package from the Linux archives of the release, and pushes them to the [AUR](https://aur.archlinux.org/), which creates the package at the first push. Sampo pushes over SSH with the private key in the `AUR_SSH_PRIVATE_KEY` environment variable, or with the keys `ssh` already has when that variable is not set. Pre-releases are skipped.

`name`: The name of the AUR package (default: the package name followed by `-bin`).

`repository`: The git URL of the package repository (default: `ssh://aur@aur.archlinux.org/<name>.git`).

#### `[[distribute.s3]]` (beta)

Uploads every asset of the release to `s3://<bucket>/<prefix>/<tag>/`. Pre-releases are uploaded too. On GitLab, a release link typed `runbook` or `image` is left out, so give the `runbook` type to a link that is not a file. Sampo runs the [AWS CLI](https://aws.amazon.com/cli/), which reads its credentials and region from its usual environment variables, such as `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`.

`bucket`: The name of the bucket.

`prefix`: The path the tags go under (default: the root of the bucket).

`endpoint`: The URL of an S3-compatible store, such as Cloudflare R2 (default: the AWS CLI's own endpoint). For a store that rejects the checksums recent AWS CLI versions add to uploads, set `AWS_REQUEST_CHECKSUM_CALCULATION=when_required`.

## Commands

All commands should be run from the root of the repository:

| Command            | Description                                                                                    |
| ------------------ | ---------------------------------------------------------------------------------------------- |
| `sampo help`       | Show commands or the help of the given subcommand(s)                                           |
| `sampo init`       | Initialize Sampo in the current repository                                                     |
| `sampo add`        | Create a new changeset                                                                         |
| `sampo pre`        | Manage pre-release versions (enter or exit pre-release mode)                                   |
| `sampo release`    | Consume changesets, and prepare release(s) (bump versions and changelogs)                      |
| `sampo publish`    | Publish packages to registries and tag current versions                                        |
| `sampo distribute` | Send the binaries of released packages to the `[distribute]` channels, such as a Homebrew tap  |
| `sampo ci`         | Run the release flow in any CI: release PR, publishing, tags, and releases. Check pull requests |
| `sampo update`     | Update Sampo CLI to the latest version. Optional: can be disabled with `--no-default-features` |

For detailed command options, use `sampo help <command>` or `sampo <command> --help`.

### Exit codes

Sampo uses standard exit codes to indicate command outcomes, making it easy to integrate with CI/CD pipelines and shell scripts:

| Exit Code | Meaning                                                         |
| --------- | --------------------------------------------------------------- |
| `0`       | Success — changes were made (or would be made with `--dry-run`) |
| `1`       | Error — command failed                                          |
| `2`       | No changes — command succeeded but no action was needed         |

`sampo ci` returns `0` in that last case too, since most CIs take any other code for a failure.

## Alternatives

Sampo is deeply inspired by [Changesets](https://github.com/changesets/changesets) and [Lerna](https://github.com/lerna/lerna), from which we borrow the changeset format and monorepo release workflows. But our project goes beyond the JavaScript/TypeScript ecosystem, as it is made with Rust, and designed to support multiple mixed ecosystems. Other <abbr title="Node Package Manager">npm</abbr>-limited tools include [Rush](https://github.com/microsoft/rushstack), [Ship.js](https://github.com/algolia/shipjs), [Release It!](https://github.com/release-it/release-it), and [beachball](https://github.com/microsoft/beachball).

Google's [Release Please](https://github.com/googleapis/release-please) is ecosystem-agnostic, but lacks publishing capabilities, and is not monorepo-focused. Also, it uses [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/) messages to infer changes instead of explicit changesets, which confuses the technical history (used and written by contributors) with the <abbr title="Application Programming Interface">API</abbr> changelog (used by users, can be written/reviewed by product/docs owner). Other commit-based tools include [semantic-release](https://github.com/semantic-release/semantic-release) and [auto](https://github.com/intuit/auto).

[Knope](https://github.com/knope-dev/knope) is an ecosystem-agnostic tool inspired by Changesets, but lacks publishing capabilities, and is more config-heavy. But we are thankful for their open-source [changeset parser](https://github.com/knope-dev/changesets) that we reused in Sampo!

To our knowledge, no other tool automates versioning, changelogs, and publishing, with explicit changesets, and multi-ecosystem support. That's the gap Sampo aims to fill!

## Development

The CLI wires its commands with [`clap`](https://docs.rs/clap/latest/clap/) and its prompts with [`dialoguer`](https://docs.rs/dialoguer/latest/dialoguer/), so a change to a prompt's choices or flow needs a try by hand. Building it with `cargo build -p sampo`, then running `<repository>/target/debug/sampo init` in a scratch repository, is the quickest check of the `.sampo` layout, the release flow, and any text users read.

Refer to [CONTRIBUTING.md](https://github.com/bruits/sampo/blob/main/CONTRIBUTING.md#getting-started) for development setup and workflow details.
