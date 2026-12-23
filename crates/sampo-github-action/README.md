# Sampo's GitHub Action

GitHub Action to run Sampo (release and/or publish) in GitHub, Forgejo, and Gitea Actions.

Not sure what Sampo is? Don't know where to start? Check out Sampo's [documentation](https://github.com/bruits/sampo/blob/main/crates/sampo/README.md).

## Usages

### Release and Publish

By default, the action runs in `auto` mode:

- When changesets exist on the current release branch (see the `[git]` configuration), it prepares or refreshes that branch's release PR.
- When the release plan targets pre-release versions, it also prepares a stabilize PR that exits pre-release mode and lines up the stable release for the same set of changesets.
- When that PR is merged, it publishes your packages, creates tags, and can open GitHub Releases/Discussions. Can also mark Github Releases as « pre-release » for pre-releases branches.
- When your configuration has a `[distribute]` section, it then sends the binaries of each GitHub Release to the channels the section lists, such as a Homebrew tap (see [Distributing binaries](#distributing-binaries)).

```yaml
name: Release & Publish
on:
  push:
    branches: [main]
  workflow_dispatch: {}

permissions:
  contents: write      # Create tags and releases
  pull-requests: write # Create and update release PRs
  discussions: write   # Open GitHub Discussions (optional)
  id-token: write      # Publish to npm or RubyGems through trusted publishing (optional)

jobs:
  release:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - name: Run Sampo Release/Publish Action
        id: sampo
        uses: bruits/sampo/crates/sampo-github-action@main
        with:
          # Options here, see below
        env:
          GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}
          CARGO_REGISTRY_TOKEN: ${{ secrets.CARGO_TOKEN }} # For Cargo packages (optional)
          NPM_TOKEN: ${{ secrets.NPM_TOKEN }}         # For npm packages (optional, not needed with trusted publishing)
          HEX_API_KEY: ${{ secrets.HEX_API_KEY }}     # For Hex packages (optional)
          UV_PUBLISH_TOKEN: ${{ secrets.PYPI_TOKEN }} # For PyPI packages via uv (optional)
          GEM_HOST_API_KEY: ${{ secrets.RUBYGEMS_API_KEY }} # For RubyGems packages (optional, remove with trusted publishing)
          # Maven packages read credentials from ~/.m2/settings.xml (see actions/setup-java)
```

> [!WARNING]
> If your repository commits a lockfile, install the matching package manager in the workflow before this step. Runners ship `npm` and `yarn`, but not `pnpm` or `bun`.

> [!NOTE]
> npm packages can publish without `NPM_TOKEN` through [npm trusted publishing](https://docs.npmjs.com/trusted-publishers). Grant `id-token: write`, add a trusted publisher on npmjs.com for each package, with this workflow's filename and `npm publish` allowed, and use npm 11.5.1 or later (Node 24 ships one). In Bun workspaces, Sampo packs with Bun and publishes with npm. With [`packages.npm_stage`](https://github.com/bruits/sampo/blob/main/crates/sampo/README.md#packages-section), allow `npm stage publish` instead, and approve each version on npmjs.com.

> [!NOTE]
> Gems can publish without `GEM_HOST_API_KEY` through [RubyGems trusted publishing](https://guides.rubygems.org/trusted-publishing/). Grant `id-token: write`, add a trusted publisher on rubygems.org for each gem, run `rubygems/configure-rubygems-credentials` before this step, and remove `GEM_HOST_API_KEY` from it, as even an empty value takes precedence. Skip the guide's `rubygems/release-gem` action, which pushes its own git tags.

### Creating GitHub Releases and Discussions

Set the `create-github-release` input to `true` to create a GitHub Release for each new tag, except a `packages.mirrored` mirror's, with notes generated from the changesets it includes. If a release fails, rerunning the job completes the missing tags, releases, and assets. To release only some packages, such as one app in a monorepo, set it to a comma-separated list of package names instead (e.g., `my-app`).

To also open a GitHub Discussion for each release, set `open-discussion` to `true` (all packages) or a comma-separated list of package names (e.g., `sampo,sampo-github-action`). Use `discussion-category` to specify the target category.

### Uploading release assets in GitHub Releases

Build binaries or archives in earlier workflow steps, then pass their paths or glob patterns through the `release-assets` input for upload. Patterns are resolved relative to `working-directory` unless absolute. A release with assets stays a draft until they are all uploaded, so the action works with GitHub's immutable releases.

- Separate multiple entries with commas or new lines.
- Use `=>` to rename matches (for example `dist/*.zip => my-tool.zip`).
- The placeholders `{{tag}}`, `{{crate}}`, and `{{version}}` expand from the tag being published.

Example:

```yaml
- run: cargo build --release
- uses: bruits/sampo/crates/sampo-github-action@main
  with:
    create-github-release: true
    release-assets: |
      target/release/my-cli => my-cli-{{tag}}
      dist/{{crate}}-v{{version}}-*.tar.gz
```

### Distributing binaries

With a [`[distribute]` section](https://github.com/bruits/sampo/blob/main/crates/sampo/README.md#distribute-section) in `.sampo/config.toml`, the `auto` and `publish` commands send each release to its channels once its GitHub Release is complete, so set `create-github-release` and `release-assets` too. Each channel reads its credentials from the environment:

```yaml
- uses: bruits/sampo/crates/sampo-github-action@main
  with:
    create-github-release: true
    release-assets: dist/{{crate}}-{{version}}-*.tar.gz
  env:
    GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}
    # Homebrew tap
    HOMEBREW_TAP_TOKEN: ${{ secrets.HOMEBREW_TAP_TOKEN }}
    # AUR
    AUR_SSH_PRIVATE_KEY: ${{ secrets.AUR_SSH_PRIVATE_KEY }}
    # S3-compatible bucket
    AWS_ACCESS_KEY_ID: ${{ secrets.AWS_ACCESS_KEY_ID }}
    AWS_SECRET_ACCESS_KEY: ${{ secrets.AWS_SECRET_ACCESS_KEY }}
    AWS_DEFAULT_REGION: us-east-1
```

> [!IMPORTANT]
> A Homebrew tap is another repository, where the workflow's `GITHUB_TOKEN` cannot push. Create a fine-grained personal access token limited to the tap, with write access to its contents, and pass it as `HOMEBREW_TAP_TOKEN`.

If another step or job creates the GitHub Releases, run the action again after it with `command: distribute`, on a checkout that has its tags (`fetch-depth: 0` or `fetch-tags: true`).

### Checking pull requests

With `command: check`, the action comments on a pull request with what its changesets would release, or says that it has none. Set `require-changeset` to `true` to also fail the job in that case. A malformed changeset always fails it.

It needs its own workflow, which runs on `pull_request_target` to comment on pull requests from forks too. Copy the one in [Sampo's documentation](https://github.com/bruits/sampo/blob/main/crates/sampo/README.md#checking-pull-requests), which also says how to keep it safe.

### On Forgejo and Gitea Actions

The action also runs on Forgejo (e.g. Codeberg) and Gitea, where it opens release PRs and creates releases on the instance the job runs on. Refer to it by its full URL:

```yaml
name: Release & Publish
on:
  push:
    branches: [main]

jobs:
  release:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - uses: https://github.com/bruits/sampo/crates/sampo-github-action@main
        with:
          create-github-release: true
        env:
          GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }} # The job's token (Forgejo's runner already sets it)
```

Forgejo's runner always gives the action the job's token, in place of any `GITHUB_TOKEN` set in `env`. To use another token, for instance to open the release PR of a private repository or read its release assets, pass it as `github-token`.

The inputs named after GitHub, such as `create-github-release` and `github-token`, apply to the instance. Two inputs need GitHub: `open-discussion` is ignored with a warning, and `commit-via-api` stops the run before it changes anything. Commits keep the Git identity set in the job, or carry the name `Sampo` when there is none.

### Using outputs to conditionally run steps

The action exposes two outputs:

- `released`: `"true"` when release automation ran (release PR prepared, stabilize PR prepared, or `sampo release` executed).
- `published`: `"true"` when the run pushed version tags or completed GitHub Releases, so `"false"` when every released package is left untagged by `git.tag_unpublished`. A run that fails after either still sets it.

These outputs can be used to gate subsequent steps, example:

```yaml
- name: Create release PR or publish packages
  id: sampo
  uses: bruits/sampo/crates/sampo-github-action@main
  with:
    command: auto
  env:
    GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}
- name: Notify on release PR creation
  if: steps.sampo.outputs.released == 'true'
  run: echo "Release PR created or updated"
- name: Notify on publish
  if: steps.sampo.outputs.published == 'true'
  run: echo "Packages were published"
```

## Configuration

The action supports the following inputs:

- `command`: `auto`, `release`, `publish`, `distribute`, or `check` (default: `auto`).
- `dry-run`: if `true`, simulates changes without writing or publishing (default: `false`).
- `working-directory`: path to workspace root (defaults to `GITHUB_WORKSPACE`).
- `cargo-token`: crates.io API token for Cargo packages; when set, exported as `CARGO_REGISTRY_TOKEN`.
- `args`: extra flags forwarded to **all** ecosystem publish commands via `sampo publish -- …`.
- `cargo-args`: extra arguments forwarded only to `cargo publish`.
- `npm-args`: extra arguments forwarded only to npm/pnpm/yarn/bun publish.
- `hex-args`: extra arguments forwarded only to `mix hex.publish`.
- `pypi-args`: extra arguments forwarded only to PyPI/twine upload.
- `packagist-args`: extra arguments forwarded only to Packagist/Composer.
- `maven-args`: extra arguments forwarded only to `mvn deploy`.
- `rubygems-args`: extra arguments forwarded only to `gem push`.
- `base-branch`: base branch used by the release PR that `auto` prepares (defaults to the detected git branch).
- `pr-branch`: working branch used for the release PR that `auto` prepares (defaults to `release/<current-branch>` with `/` replaced by `-`).
- `pr-title`: title of the release PR that `auto` prepares (defaults to `Release (<current-branch>)`).
- `stabilize-pr-branch`: working branch used for the stabilize PR that `auto` prepares (defaults to `stabilize/<current-branch>` with `/` replaced by `-`).
- `stabilize-pr-title`: title of the stabilize PR that `auto` prepares (defaults to `Release stable (<current-branch>)`).
- `create-github-release`: create GitHub Releases for new tags. Accepts `true` (all packages), `false` (none, default), or a comma-separated list of package names to filter (e.g., `my-app`).
- `open-discussion`: create a GitHub Discussion for released packages. Accepts `true` (all packages), `false` (none, default), or a comma-separated list of package names to filter (e.g., `sampo,sampo-github-action`). Only applies to the releases `create-github-release` creates. Not available on Forgejo or Gitea.
- `discussion-category`: preferred Discussions category slug when creating releases.
- `release-assets`: comma or newline separated list of paths or glob patterns for pre-built artifacts to upload when creating GitHub releases. Use `=>` to rename matches (e.g. `dist/*.zip => my-tool.zip`). Placeholders `{{tag}}`, `{{crate}}`, and `{{version}}` are available.
- `github-token`: GitHub token to create/update PRs (defaults to `GITHUB_TOKEN` env).
- `commit-via-api`: if `true`, commit release and stabilize PRs through the GitHub API with `github-token`, so GitHub signs the commits as that token's identity, such as `GITHUB_TOKEN` or a GitHub App. Not available on Forgejo or Gitea (default: `false`).
- `require-changeset`: if `true`, `check` fails when a pull request adds no changeset, except for the release PR (default: `false`).
- `use-local-build`: if `true`, compile the local `sampo-github-action` binary instead of installing it with `cargo-binstall`.

## Development

The composite action in `action.yml` runs this crate's binary, which shells out to git and calls the API of the repository's forge, so it needs credentials and a clean git workspace. Integration tests simulate a repository in temporary directories, but a full run expects GitHub Actions (its `GITHUB_TOKEN`, a checked-out repository, and sometimes `cargo-binstall`). Testing a change often means pushing a branch to a test repository and watching a real workflow run, and help to make this easier is welcome.

Refer to [CONTRIBUTING.md](https://github.com/bruits/sampo/blob/main/CONTRIBUTING.md#getting-started) for development setup and workflow details.
