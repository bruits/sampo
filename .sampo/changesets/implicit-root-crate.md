---
cargo/sampo-core: patch
---

In Rust (Cargo) projects, fixed a case where `sampo release` and `sampo release --dry-run` missed conflicting inherited versions when `workspace.members` omitted the root crate. With `bump_dependents = "out-of-range"`, npm-only releases in mixed workspaces no longer require Cargo.
