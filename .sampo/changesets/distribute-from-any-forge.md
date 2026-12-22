---
cargo/sampo: minor
cargo/sampo-core: minor
cargo/sampo-github-action: minor
---

Added GitLab, Forgejo, and Gitea to `sampo distribute`, with the token in `GITLAB_TOKEN`, `FORGEJO_TOKEN`, or `GITEA_TOKEN` and Homebrew taps written as `owner/repo` on the repository's forge. When the forge gives no sha256 for an archive, as on Forgejo, Gitea, and older GitHub Enterprise Server versions, Sampo downloads the archive to compute it.
