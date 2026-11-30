---
cargo/sampo: patch
cargo/sampo-core: patch
cargo/sampo-github-action: patch
---

In Rust (Cargo) projects, fixed `sampo release` when crates that inherit `workspace.package.version` get different versions: it wrote the changelogs and then failed. `sampo release` and `sampo release --dry-run` now refuse such a plan before they write a manifest or a changelog, and name the crates.
