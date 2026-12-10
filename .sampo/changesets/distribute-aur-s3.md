---
cargo/sampo: minor
cargo/sampo-core: minor
cargo/sampo-github-action: minor
---

`sampo distribute` now reaches the AUR and S3-compatible buckets (beta). `[[distribute.aur]]` pushes a `-bin` package built from the Linux archives of each GitHub Release, with the SSH key in `AUR_SSH_PRIVATE_KEY`. `[[distribute.s3]]` uploads every asset of the release with the AWS CLI.

```toml
[[distribute.aur]]
package = "cargo/my-cli"

[[distribute.s3]]
package = "cargo/my-cli"
bucket = "my-releases"
```
