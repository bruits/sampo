---
cargo/sampo: minor
cargo/sampo-github-action: minor
---

Added `sampo ci check`, and `command: check` in the GitHub Action, which comment on a pull request or merge request with what its changesets would release. The job fails on a malformed changeset, and with `--require` (`require-changeset: true` in the action) when there is none.
