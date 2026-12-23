---
cargo/sampo: patch
cargo/sampo-github-action: patch
---

Fixed the prebuilt Linux binaries failing to start on systems with a glibc older than 2.39, such as Debian 12, Ubuntu 22.04, and RHEL 9. They now need glibc 2.28 or later.
