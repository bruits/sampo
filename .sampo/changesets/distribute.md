---
cargo/sampo: minor
cargo/sampo-core: minor
cargo/sampo-github-action: minor
---

Added `sampo distribute`, which sends the binaries of each GitHub Release to the channels of the new `[distribute]` section: Homebrew taps, the AUR (beta), and S3-compatible buckets (beta). The GitHub Action runs it after `auto` and `publish`, or on its own with `command: distribute`.

```toml
[[distribute.homebrew]]
package = "cargo/my-cli"
tap = "owner/homebrew-tap"
```
