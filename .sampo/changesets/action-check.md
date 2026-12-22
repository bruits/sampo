---
cargo/sampo-github-action: minor
---

Added `command: check`, which comments on a pull request with what its changesets would release, on GitHub, Forgejo, or Gitea. Set the new `require-changeset` input to `true` to fail when there is no changeset.
