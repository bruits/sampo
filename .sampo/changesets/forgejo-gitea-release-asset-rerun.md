---
cargo/sampo-github-action: patch
---

Fixed rerunning the GitHub Action's `publish` on Forgejo and Gitea when the release already has assets: it failed with `Failed to parse release response`, and now uploads only the missing assets.
