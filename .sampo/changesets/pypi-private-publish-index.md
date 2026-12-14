---
cargo/sampo: patch
cargo/sampo-core: patch
cargo/sampo-github-action: patch
---

In Python (PyPI) projects, fixed `sampo publish` skipping a package with a `Private :: Do Not Upload` classifier, and `ignore_unpublished` dropping it, when its `pyproject.toml` sets a uv `publish-url`. The package now goes to that index, and Sampo no longer checks public PyPI for its versions.
