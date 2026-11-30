---
cargo/sampo: patch
cargo/sampo-core: patch
cargo/sampo-github-action: patch
---

Fixed `sampo release` and `sampo pre` for packages of different ecosystems that share a name: one could get the version of the other, and a release of one ecosystem could require the tools of another, such as `cargo` for an npm-only release.
