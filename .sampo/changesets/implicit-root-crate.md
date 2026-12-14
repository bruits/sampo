---
cargo/sampo: patch
cargo/sampo-core: patch
cargo/sampo-github-action: patch
---

In Rust (Cargo) projects, fixed Sampo ignoring the root crate when `workspace.members` omits `.`. It is now released like any other member, so `packages.ignore` can leave it out, and conflicting inherited versions that involve it are refused before any file is written.
