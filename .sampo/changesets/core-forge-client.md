---
cargo/sampo-core: minor
---

**⚠️ breaking change:** Added `ForgeClient`, which reads commit authors, releases, and repository metadata from GitHub, GitLab, Forgejo, and Gitea. `enrich_changeset_message` takes it in place of a repository and a token, `SampoError::Forge` replaces `SampoError::GitHub`, and `GitHubUserInfo` is removed.
