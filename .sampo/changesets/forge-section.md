---
cargo/sampo: minor
cargo/sampo-core: minor
cargo/sampo-github-action: minor
---

Added the `[forge]` section, which names the forge of a repository when Sampo cannot detect it, such as a self-hosted instance. It replaces `repository` in the `[github]` section, and a `GITHUB_REPOSITORY` variable set by hand in GitLab CI, or with an `origin` remote on gitlab.com, codeberg.org, or gitea.com. Both are deprecated: they still work until Sampo 1.0, with a warning that says what to write instead.

```toml
[forge]
kind = "gitlab"
url = "https://gitlab.example.com"
```
