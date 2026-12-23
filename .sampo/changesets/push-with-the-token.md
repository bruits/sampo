---
cargo/sampo-github-action: minor
---

Added a fallback for checkouts without git credentials, such as those with `persist-credentials: false`: the action now pushes with `github-token`.
