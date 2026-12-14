---
cargo/sampo: patch
cargo/sampo-core: patch
cargo/sampo-github-action: patch
---

In Rust (Cargo) projects, fixed `sampo release` and `sampo publish` skipping the root crate when `workspace.members` omits `.`, although Cargo counts it as a member. It is now released like any other member, unless `packages.ignore` lists it, and conflicting inherited versions that involve it are refused before any file is written.
