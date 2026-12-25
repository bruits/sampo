---
cargo/sampo: patch
cargo/sampo-core: patch
cargo/sampo-github-action: patch
---

Fixed changelogs linking to `github.com`, and the job's token being sent to `api.github.com`, in jobs on GitHub Enterprise Server, Forgejo Actions, and Gitea Actions. On GitHub Enterprise Server, the action's `open-discussion` now opens the discussion on the instance.
