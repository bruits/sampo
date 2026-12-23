---
cargo/sampo-github-bot: patch
---

Fixed the comment on pull requests whose changesets name many packages, which could be too long for GitHub to accept. It now shortens what does not fit, and says so.
