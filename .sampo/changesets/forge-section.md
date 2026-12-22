---
cargo/sampo: minor
cargo/sampo-core: minor
cargo/sampo-github-action: minor
---

Added the `[forge]` section, which names the forge of a repository when Sampo cannot detect it, such as a self-hosted GitHub, GitLab, Forgejo, or Gitea instance. It replaces `repository` in the `[github]` section, which is deprecated: it still works until Sampo 1.0, with a warning that gives the lines to write instead.

```toml
[forge]
kind = "gitlab"
url = "https://gitlab.example.com"
```
