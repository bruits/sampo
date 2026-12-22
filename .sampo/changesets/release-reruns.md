---
cargo/sampo-github-action: patch
---

Fixed reruns of a publish that already created a release. On Forgejo and Gitea, they failed when the release had assets, or a tag with a slash (e.g. `@scope/name-v1.0.0`). On GitHub, an asset whose upload was cut off is now uploaded again. On every forge, a draft left for the tag is published even when there are no assets to attach.
