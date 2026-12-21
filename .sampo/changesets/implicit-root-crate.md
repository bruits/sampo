---
cargo/sampo: minor
cargo/sampo-core: minor
cargo/sampo-github-action: minor
---

**⚠️ breaking change:** In Rust (Cargo) projects, changed Sampo to treat the root crate as a package when `workspace.members` leaves it out, as Cargo does. It is now versioned, changelogged, and tagged like any member, and published even with no changeset unless it sets `publish = false`. Add it to `packages.ignore` to leave it out.
