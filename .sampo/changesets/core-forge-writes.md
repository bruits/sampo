---
cargo/sampo-core: minor
---

Added methods to `ForgeClient` that write to the forge. `ensure_change_request` opens or updates a pull request or a merge request, and `ensure_release` publishes a release with its assets. For GitHub alone, `announce_release` opens a discussion, and `create_blob`, `create_commit`, and `force_branch` commit through the API. `Forge::of_ci_run` gives the forge a CI job writes to.
