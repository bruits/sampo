---
cargo/sampo: patch
cargo/sampo-core: patch
cargo/sampo-github-action: patch
---

Fixed `sampo release` printing each dependency constraint warning twice when it also picks up changesets preserved from a pre-release.
