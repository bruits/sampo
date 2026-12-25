---
cargo/sampo-core: minor
---

**⚠️ breaking change:** Added the `ci` and `check` modules, which run the release flow and the pull request check of `sampo ci`, and the methods of `ForgeClient` that read a pull request and comment on it. `SampoError` gains a `ReleaseIncomplete` variant, which an exhaustive `match` has to handle.
