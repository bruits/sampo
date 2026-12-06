---
cargo/sampo: minor
cargo/sampo-core: minor
cargo/sampo-github-action: minor
---

Added `packages.mirrored`, for packages that always carry a parent's exact version, such as the per-platform npm packages of a binary. A mirror is released with its parent and repeats its changelog section, and it stays out of the `sampo add` and `sampo pre` prompts, the release PR, and GitHub releases.
