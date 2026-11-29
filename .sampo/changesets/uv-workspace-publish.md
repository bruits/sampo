---
cargo/sampo: patch
cargo/sampo-core: patch
cargo/sampo-github-action: patch
---

In Python (PyPI) projects, fixed `sampo publish` finding no file to upload for a uv workspace member, whose build landed in the workspace root's `dist/`.
