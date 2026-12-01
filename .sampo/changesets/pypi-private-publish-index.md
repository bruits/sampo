---
cargo/sampo: patch
cargo/sampo-core: patch
cargo/sampo-github-action: patch
---

In Python (PyPI) projects, fixed a package with a `Private ::` classifier that counted as unpublishable although its `pyproject.toml` sets a `publish-url`, in `[tool.uv]` or in a `[[tool.uv.index]]` entry. `sampo publish` also no longer checks public PyPI for the versions of a package with a `[tool.uv]` `publish-url`.
