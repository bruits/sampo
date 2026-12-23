---
cargo/sampo: minor
---

**⚠️ breaking change:** Fixed `sampo publish --cargo-args --allow-dirty --dry-run` publishing the packages of other ecosystems for real. The values of the `--<ecosystem>-args` options now end at Sampo's next option or at `--`, so `--cargo-args --dry-run` is refused. To simulate the packages of one ecosystem only, attach the option with `=`, as in `--cargo-args=--dry-run`.
