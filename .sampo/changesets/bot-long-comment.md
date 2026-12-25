---
cargo/sampo-github-bot: patch
---

Fixed the comment on pull requests whose changesets name many packages, which could be too long for GitHub to accept. It now shortens what does not fit, and says so. The bot also reads at most 100 changesets and 64 KiB of them per pull request, and the comment says how many it did not count.
