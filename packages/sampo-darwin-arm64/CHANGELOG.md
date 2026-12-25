# @bruits/sampo-darwin-arm64

## 0.29.0 — 2026-12-25

### Minor changes

- [9d7b007](https://github.com/bruits/sampo/commit/9d7b0071be439a64be1815a7f3c9a8812589a011) **⚠️ breaking change:** Fixed `sampo publish --cargo-args --allow-dirty --dry-run` publishing the packages of other ecosystems for real. The values of the `--<ecosystem>-args` options now end at Sampo's next option or at `--`, so `--cargo-args --dry-run` is refused. To simulate the packages of one ecosystem only, attach the option with `=`, as in `--cargo-args=--dry-run`. — Thanks @goulvenclech!

### Patch changes

- [a361222](https://github.com/bruits/sampo/commit/a361222a0de29627c6b77c14cc64e26c4ed2c8c1) Fixed Sampo failing to start on Debian 12, Ubuntu 22.04, and RHEL 9 when installed from npm or a GitHub release. The prebuilt Linux binaries now need glibc 2.28 or later, instead of 2.39. — Thanks @goulvenclech!

## 0.28.0 — 2026-12-21

### Minor changes

- [627ba77](https://github.com/bruits/sampo/commit/627ba7772bf54ffc7556f53b07b6a2ec68494ac9) **⚠️ breaking change:** In Rust (Cargo) projects, changed Sampo to treat the root crate as a package when `workspace.members` leaves it out, as Cargo does. It is now versioned, changelogged, and tagged like any member, and published even with no changeset unless it sets `publish = false`. Add it to `packages.ignore` to leave it out. — Thanks @jrandolf!

### Patch changes

- [b854501](https://github.com/bruits/sampo/commit/b8545014004325e319e47b50e857a76ea47fbaca) In Python (PyPI) projects, fixed `sampo publish` skipping a package with a `Private :: Do Not Upload` classifier, and `ignore_unpublished` dropping it, when its `pyproject.toml` sets a uv `publish-url`. The package now goes to that index, and Sampo no longer checks public PyPI for its versions. — Thanks @jrandolf!
- [627ba77](https://github.com/bruits/sampo/commit/627ba7772bf54ffc7556f53b07b6a2ec68494ac9) Fixed `sampo release` with `bump_dependents = "out-of-range"` requiring `cargo` when a workspace holds Rust crates but the release touches none of them. — Thanks @jrandolf!

## 0.27.0 — 2026-12-11

### Minor changes

- [3ae8f59](https://github.com/bruits/sampo/commit/3ae8f59ad7e2ec4ea40938dcbd366ec18ff6c03c) Added `sampo distribute`, which sends the binaries of each GitHub Release to the channels of the new `[distribute]` section: Homebrew taps, the AUR (beta), and S3-compatible buckets (beta). The GitHub Action runs it after `auto` and `publish`, or on its own with `command: distribute`.
  
  ```toml
  [[distribute.homebrew]]
  package = "cargo/my-cli"
  tap = "owner/homebrew-tap"
  ```
   — Thanks @goulvenclech!
- [a3ab008](https://github.com/bruits/sampo/commit/a3ab008cad5d7ab652520f048258ccc2a55ad4cd) Added `packages.mirrored`, for packages that always carry a parent's exact version, such as the per-platform npm packages of a binary. A mirror is released with its parent and repeats its changelog section, and it stays out of the `sampo add` and `sampo pre` prompts, the release PR, and GitHub releases. — Thanks @goulvenclech!
- [fb27b17](https://github.com/bruits/sampo/commit/fb27b1706a1c6be061e80c95d8a2fae6350ca68c) **⚠️ breaking change:** A `fixed` group no longer takes the bump level of a package outside it. A member released only because such a package changed now gets a patch, like any dependent. A package can also belong to several `fixed` and `linked` groups, and its changelog says when a group raised it above its own changesets. — Thanks @goulvenclech!

## 0.23.0 ... 0.26.0 — 2026-12-06

Version bump only, to follow other packages.

## 0.22.0 — 2026-10-09

### Minor changes

- Bumped due to fixed dependency group policy

