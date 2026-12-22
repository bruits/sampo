---
cargo/sampo-github-action: minor
---

Added a fallback for checkouts without git credentials, such as those with `persist-credentials: false`: the action now pushes with `github-token`. Credentials left by the checkout still go first. On Forgejo and Gitea, commits keep the Git identity set in the job, and otherwise carry the name "Sampo".
