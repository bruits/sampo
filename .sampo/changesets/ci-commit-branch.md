---
cargo/sampo: minor
cargo/sampo-core: minor
---

Added `CI_COMMIT_BRANCH` to the variables that name the current branch, after `SAMPO_RELEASE_BRANCH` and `GITHUB_REF_NAME`. `sampo release` and `sampo publish` no longer fail on the detached commit that GitLab CI and Woodpecker check out.
