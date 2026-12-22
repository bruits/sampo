---
cargo/sampo: minor
---

Added a job template for GitLab CI, which runs `sampo ci` on the default branch. It opens or updates the release merge request, then publishes the packages with their tags and GitLab releases once it is merged.

```yaml
include:
  - remote: https://raw.githubusercontent.com/bruits/sampo/main/ci/gitlab/sampo.yml
```
