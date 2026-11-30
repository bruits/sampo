---
cargo/sampo: patch
cargo/sampo-core: patch
cargo/sampo-github-action: patch
---

Fixed `sampo release` and `sampo pre` for a crate and an npm package that have the same name: one could get the version of the other. Exact pins, the Cargo workspace root, and lockfiles now follow the package of their own ecosystem.
