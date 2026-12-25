---
cargo/sampo: patch
cargo/sampo-core: patch
---

Fixed `sampo release` and `sampo publish` failing on the detached commit that GitLab CI and Woodpecker check out. They now read the branch from `CI_COMMIT_BRANCH`.
