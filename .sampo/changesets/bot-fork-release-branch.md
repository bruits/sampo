---
cargo/sampo-github-bot: patch
---

Fixed a way for a fork to skip the check, by naming its branch like that of a release PR. A pull request that only mentions the Sampo GitHub Action in its description is now checked too.
