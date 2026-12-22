---
cargo/sampo: patch
cargo/sampo-core: patch
cargo/sampo-github-action: patch
---

Fixed commit links in changelogs and release PRs for repositories off `github.com`. They were missing on GitLab and Codeberg, and pointed at `github.com` in Forgejo Actions, Gitea Actions, and GitHub Enterprise Server jobs. Those jobs also no longer send their token to `api.github.com` to look up commit authors.
