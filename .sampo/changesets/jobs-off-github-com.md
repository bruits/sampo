---
cargo/sampo: patch
cargo/sampo-core: patch
cargo/sampo-github-action: patch
---

Fixed jobs on GitHub Enterprise Server, Forgejo Actions, and Gitea Actions reaching `github.com`. Changelogs now link to the instance, and the job's token is no longer sent to `api.github.com`. On GitHub Enterprise Server, the action's `open-discussion` now opens the discussion on the instance.
