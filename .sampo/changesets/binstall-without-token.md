---
cargo/sampo-github-action: patch
---

Fixed the job's token reaching cargo-binstall on GitHub Enterprise Server. While it installs the action, cargo-binstall can send that token to `api.github.com`.
