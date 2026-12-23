---
cargo/sampo-github-action: minor
---

Added support for Forgejo Actions and Gitea Actions. The action opens release PRs, and creates releases with their assets, on the instance the job runs on. Its changelogs thank authors by their Forgejo or Gitea accounts, and `command: distribute` reads Forgejo and Gitea releases. `open-discussion` is ignored there with a warning, and `commit-via-api` stops the run with an error.
