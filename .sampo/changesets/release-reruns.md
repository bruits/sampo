---
cargo/sampo-github-action: patch
---

Fixed reruns of a publish that already created a release. On Forgejo and Gitea, they failed when the release had assets, or a tag with a slash (e.g. `@scope/name-v1.0.0`). On GitHub, they now upload again an asset whose upload was cut off, and on every forge they publish a draft left without assets.
