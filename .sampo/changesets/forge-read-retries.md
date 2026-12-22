---
cargo/sampo: patch
cargo/sampo-core: patch
cargo/sampo-github-action: patch
---

Improved how Sampo copes with an unstable forge: a read that fails with a server or connection error is tried up to three times.
