//! `sampo publish` against stubbed package managers.
#![cfg(unix)]

#[path = "../../sampo-core/tests/common/mod.rs"]
mod common;

use common::{private_gem, pushes};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// A home whose fresh cache keeps the update check off the network.
fn write_home(home: &Path) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    for cache in ["Library/Caches", ".cache"] {
        let cache = home.join(cache).join("sampo");
        fs::create_dir_all(&cache).unwrap();
        fs::write(
            cache.join("version_check"),
            format!("0.0.1\n{}", now.as_secs()),
        )
        .unwrap();
    }
}

fn publish(root: &Path, home: &Path, args: &[&str]) {
    let output = Command::new(env!("CARGO_BIN_EXE_sampo"))
        .arg("publish")
        .args(args)
        .current_dir(root)
        .env("HOME", home)
        .env_remove("XDG_CACHE_HOME")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

fn tags(root: &Path) -> String {
    let output = Command::new("git")
        .args(["tag", "--list"])
        .current_dir(root)
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn a_dry_run_after_forwarded_arguments_publishes_and_tags_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let home = tempfile::tempdir().unwrap();
    write_home(home.path());
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "").unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"unpublished\"\nversion = \"0.1.0\"\npublish = false\n",
    )
    .unwrap();
    let _guard = private_gem(root);

    publish(
        root,
        home.path(),
        &["--cargo-args", "--allow-dirty", "--dry-run"],
    );
    assert_eq!(pushes(root), 0);
    assert_eq!(tags(root), "");

    publish(root, home.path(), &["--cargo-args", "--allow-dirty"]);
    assert_eq!(pushes(root), 1);
    assert_eq!(tags(root), "private-v1.0.0\nunpublished-v0.1.0\n");
}
