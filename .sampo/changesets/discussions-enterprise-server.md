---
cargo/sampo-github-action: patch
---

Fixed `open-discussion` on GitHub Enterprise Server. The action asked `api.github.com` with the job's token, and opened no discussion. The discussion now opens on the instance and links to the release there.
