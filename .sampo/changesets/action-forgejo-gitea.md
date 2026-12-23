---
cargo/sampo-github-action: minor
---

Added support for Forgejo Actions and Gitea Actions. On the instance the job runs on, the action opens release PRs, creates releases with their assets, thanks authors by their accounts, and distributes binaries. `open-discussion` is ignored there with a warning, and `commit-via-api` stops the run with an error.
