---
cargo/sampo: patch
cargo/sampo-core: patch
cargo/sampo-github-action: patch
---

Fixed `sampo release` with `bump_dependents = "out-of-range"` requiring `cargo` for a release that affects no Rust crate, in a workspace that also holds one.
