---
cargo/sampo-github-action: minor
---

Added the `commit-via-api` input. With it, the action commits the release and stabilize PRs through the GitHub API instead of pushing a local commit, so GitHub signs them as the token's identity, such as a GitHub App, and the PR branch moves in one update.
