# @bruits/sampo-darwin-arm64

## 0.27.1 — 2026-12-14

### Patch changes

- [b854501](https://github.com/bruits/sampo/commit/b8545014004325e319e47b50e857a76ea47fbaca) In Python (PyPI) projects, fixed `sampo publish` skipping a package with a `Private :: Do Not Upload` classifier, and `ignore_unpublished` dropping it, when its `pyproject.toml` sets a uv `publish-url`. The package now goes to that index, and Sampo no longer checks public PyPI for its versions. — Thanks @jrandolf!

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

