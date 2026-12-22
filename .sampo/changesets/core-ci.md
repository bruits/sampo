---
cargo/sampo-core: minor
---

**⚠️ breaking change:** Added the `ci` module, whose `run` function carries out the release flow of the GitHub Action and `sampo ci`. `SampoError` gains a `ReleaseIncomplete` variant, for the tags and releases that did not land.
