---
cargo/sampo: minor
---

Added `sampo ci`, which runs the release flow of the GitHub Action in any CI. `sampo ci auto` opens or updates the release PR while changesets are pending, then publishes the packages and pushes their tags once it is merged. With `--create-release`, it also creates a release for each tag. The `release`, `publish`, and `distribute` subcommands run one step each.
