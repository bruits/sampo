---
cargo/sampo: minor
---

Added `sampo ci`, which runs the release flow of the GitHub Action in any CI. `sampo ci auto` opens or updates the release PR while changesets are pending. Once it is merged, it publishes the packages, pushes their tags, and, with `--create-release`, creates a release for each. For GitLab CI, include the job template:

```yaml
include:
  - remote: https://raw.githubusercontent.com/bruits/sampo/main/ci/gitlab/sampo.yml
```
