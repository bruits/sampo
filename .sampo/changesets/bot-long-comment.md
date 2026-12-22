---
cargo/sampo-github-bot: patch
---

Fixed the comment on pull requests whose changesets name many packages, which could be too long for GitHub to accept. When the changes of a package do not fit, the comment now gives its name and its bump, and says what it leaves out.
