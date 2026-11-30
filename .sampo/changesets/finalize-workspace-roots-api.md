---
cargo/sampo-core: minor
---

**⚠️ breaking change:** Removed the `new_version_by_name` parameter of `PackageAdapter::finalize_workspace_roots`, which now takes the planned versions keyed by canonical package identifier only.
