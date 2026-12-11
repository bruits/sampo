---
cargo/sampo: minor
cargo/sampo-core: minor
cargo/sampo-github-action: minor
---

**⚠️ breaking change:** A `fixed` group no longer takes the bump level of a package outside it. A member released only because such a package changed now gets a patch, like any dependent. A package can also belong to several `fixed` and `linked` groups, and its changelog says when a group raised it above its own changesets.
