---
cargo/sampo: minor
---

Added `sampo ci check`, which looks for new changesets in a pull request or merge request on GitHub, GitLab, Forgejo, or Gitea. It shows what they would release in the log and in a comment, and fails on a malformed changeset, or with `--require` when there is none. The GitLab CI template runs it with its new `check` input.
