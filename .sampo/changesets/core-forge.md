---
cargo/sampo-core: minor
---

**⚠️ breaking change:** Removed `detect_github_repo_slug`, `detect_github_repo_slug_with_config`, and `GitHubUserInfo`, replaced by `Forge::resolve`, which finds the forge of a repository, and `ForgeClient`, which reads and writes on GitHub, GitLab, Forgejo, and Gitea. `enrich_changeset_message` takes a `ForgeClient` in place of a repository and a token, and `SampoError::Forge` replaces `SampoError::GitHub`.
