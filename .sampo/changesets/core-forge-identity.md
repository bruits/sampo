---
cargo/sampo-core: minor
---

**⚠️ breaking change:** Removed `detect_github_repo_slug` and `detect_github_repo_slug_with_config`, replaced by `Forge::resolve`, which returns the forge of a repository (GitHub, GitLab, Forgejo, or Gitea) with its URLs. `enrich_changeset_message` now takes that `Forge` in place of a repository slug.
