---
cargo/sampo-core: minor
---

Added methods to `ForgeClient` that read a pull request or merge request, and comment on it. `change_request`, `added_files`, and `file_at` read its branches and new files, and `upsert_comment` keeps one comment up to date.
