---
cargo/sampo: patch
---

Fixed `sampo publish --cargo-args --allow-dirty --dry-run` publishing the packages of other ecosystems for real: the values of the `--<ecosystem>-args` options now end at Sampo's next option or at `--`. To simulate the packages of one ecosystem only, attach the option with `=`, as in `--cargo-args=--dry-run`, since `--cargo-args --dry-run` is now refused.
