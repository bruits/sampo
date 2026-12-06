---
cargo/sampo: minor
cargo/sampo-core: minor
cargo/sampo-github-action: minor
---

**⚠️ breaking change:** Changed `fixed` groups, and Maven modules that inherit their parent's version, so that a member released only because a package outside its group changed gets a patch, like any dependent, instead of that package's bump level. A package can now belong to several `fixed` and `linked` groups, and when a group raises a package above its own changesets, the package's changelog says which kind of group raised it, `automatic_entries = "collapse"` included.
