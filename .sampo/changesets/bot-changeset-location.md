---
cargo/sampo-github-bot: patch
---

Fixed which files the bot counts as changesets, to match what a release reads. A file in a subdirectory of `.sampo/changesets/` no longer counts, and one moved into that directory now does.
