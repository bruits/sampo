---
cargo/sampo: minor
cargo/sampo-core: minor
cargo/sampo-github-action: minor
---

Added support for repositories on GitLab, Forgejo (e.g. Codeberg), and Gitea. Changelogs link to their commits and thank the authors by their accounts, and `sampo distribute` reads their releases. Sampo takes the token from `GITLAB_TOKEN`, `FORGEJO_TOKEN`, or `GITEA_TOKEN`.
