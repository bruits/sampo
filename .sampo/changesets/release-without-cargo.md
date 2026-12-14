---
cargo/sampo: patch
cargo/sampo-core: patch
cargo/sampo-github-action: patch
---

Fixed `sampo release` with `bump_dependents = "out-of-range"` requiring `cargo` when a workspace holds Rust crates but the release touches none of them.
