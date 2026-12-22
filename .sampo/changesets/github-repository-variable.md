---
cargo/sampo: minor
cargo/sampo-core: minor
---

Deprecated setting the `GITHUB_REPOSITORY` environment variable by hand in GitLab CI, or when the `origin` remote is on gitlab.com, codeberg.org, or gitea.com. It still names a GitHub repository there until Sampo 1.0, with a warning that gives the `[forge]` lines to write instead.
