---
cargo/sampo-github-action: minor
---

Added the `commit-via-api` input, so GitHub signs the commits of release and stabilize PRs as the token's identity, such as a GitHub App. It does not work on Forgejo or Gitea.
