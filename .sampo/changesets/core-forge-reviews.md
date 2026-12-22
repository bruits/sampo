---
cargo/sampo-core: minor
---

Added `own_approval`, `can_approve`, `approve`, and `withdraw_approval` to `ForgeClient`, for pull requests and merge requests. `ForgeClient::acting_as`, `Forge::new`, and `check::added_changesets` let a service check a pull request without a checkout.
