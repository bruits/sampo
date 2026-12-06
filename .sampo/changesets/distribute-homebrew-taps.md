---
cargo/sampo: minor
cargo/sampo-core: minor
cargo/sampo-github-action: minor
---

Added `sampo distribute`, which sends the binaries of each GitHub Release to the channels of the new `[distribute]` section, starting with Homebrew taps, where `HOMEBREW_TAP_TOKEN` authenticates the push. The GitHub Action runs it after `auto` and `publish` once the GitHub Releases are complete, and on its own with `command: distribute`.

```toml
[[distribute.homebrew]]
package = "cargo/my-cli"
tap = "owner/homebrew-tap"
```
