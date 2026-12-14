---
cargo/sampo: patch
cargo/sampo-core: patch
cargo/sampo-github-action: patch
---

In Rust (Cargo) projects, fixed Sampo ignoring the root crate when `workspace.members` omits `.`. It is now released like any other member, `packages.ignore` can leave it out, and a plan that gives it a conflicting inherited version is refused before any file is written.
