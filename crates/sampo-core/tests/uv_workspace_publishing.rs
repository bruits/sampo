//! Its own test binary: it overrides `PATH` process-wide.
#![cfg(unix)]

mod common;

use sampo_core::publish::PublishExtraArgs;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// A private index keeps the publish away from the public PyPI registry check.
const MEMBER_MANIFEST: &str = "[project]\nname = \"pkg-a\"\nversion = \"1.0.0\"\n\n\
     [[tool.uv.index]]\nname = \"internal\"\nurl = \"https://pypi.example.com/simple/\"\n\
     publish-url = \"https://pypi.example.com/upload/\"\n";

/// A uv workspace with one member, and a `uv` stub that, like uv, builds into the workspace
/// root's `dist/` unless told otherwise and publishes only what the current `dist/` holds.
fn uv_workspace(root: &Path) -> std::sync::MutexGuard<'static, ()> {
    let bin = root.join("fake-bin");
    fs::create_dir_all(&bin).unwrap();
    let uv = bin.join("uv");
    fs::write(
        &uv,
        format!(
            "#!/bin/sh\n\
             PATH=/usr/bin:/bin\n\
             case \"$1\" in\n\
             build)\n\
             out='{}/dist'\n\
             [ \"$2\" = \"--out-dir\" ] && out=\"$3\"\n\
             mkdir -p \"$out\" && : > \"$out/pkg_a-1.0.0.tar.gz\"\n\
             ;;\n\
             publish)\n\
             ls dist/* >/dev/null 2>&1 || {{ echo 'error: No files found to publish' >&2; exit 2; }}\n\
             ;;\n\
             esac\n",
            root.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&uv, fs::Permissions::from_mode(0o755)).unwrap();

    fs::write(
        root.join("pyproject.toml"),
        "[tool.uv.workspace]\nmembers = [\"pkgs/*\"]\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("pkgs/a")).unwrap();
    fs::write(root.join("pkgs/a/pyproject.toml"), MEMBER_MANIFEST).unwrap();

    let guard = common::use_only(&bin);
    common::commit_repo(root, "");
    guard
}

#[test]
fn a_uv_workspace_member_is_published_from_its_own_dist() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let _guard = uv_workspace(root);

    let output = sampo_core::run_publish(root, false, &PublishExtraArgs::default()).unwrap();

    assert_eq!(output.tags, ["pkg-a-v1.0.0"]);
    assert!(root.join("pkgs/a/dist/pkg_a-1.0.0.tar.gz").exists());
    assert!(!root.join("dist").exists());
}
