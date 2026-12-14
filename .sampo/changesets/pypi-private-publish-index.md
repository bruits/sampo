---
cargo/sampo: patch
cargo/sampo-core: patch
cargo/sampo-github-action: patch
---

In Python (PyPI) projects, fixed a package with a `Private :: Do Not Upload` classifier being treated as unpublishable although its `pyproject.toml` sets a uv `publish-url`, in `[tool.uv]` or on a `[[tool.uv.index]]` entry. `sampo publish` also no longer checks public PyPI for the versions of a package that sets `publish-url` in `[tool.uv]`.
