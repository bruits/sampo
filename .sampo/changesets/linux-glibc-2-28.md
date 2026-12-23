---
cargo/sampo: patch
cargo/sampo-github-action: patch
---

Fixed Sampo failing to start on Debian 12, Ubuntu 22.04, and RHEL 9 when installed from npm or a GitHub release. The prebuilt Linux binaries now need glibc 2.28 or later, instead of 2.39.
