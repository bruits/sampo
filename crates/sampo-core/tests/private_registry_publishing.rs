//! Its own test binary: it overrides `PATH` process-wide.
#![cfg(unix)]

mod common;

use common::{private_gem, pushes};
use sampo_core::publish::PublishExtraArgs;

#[test]
fn a_tagged_version_on_a_private_registry_is_not_pushed_again() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let _guard = private_gem(root);

    let first = sampo_core::run_publish(root, false, &PublishExtraArgs::default()).unwrap();
    assert_eq!(first.tags, ["private-v1.0.0"]);
    assert_eq!(pushes(root), 1);

    let second = sampo_core::run_publish(root, false, &PublishExtraArgs::default()).unwrap();
    assert!(second.tags.is_empty(), "{:?}", second.tags);
    assert_eq!(pushes(root), 1);
}

#[test]
fn an_untagged_version_on_a_private_registry_is_pushed_again() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let _guard = private_gem(root);

    sampo_core::run_publish(root, false, &PublishExtraArgs::default()).unwrap();
    common::git(root, &["tag", "-d", "private-v1.0.0"]);

    let second = sampo_core::run_publish(root, false, &PublishExtraArgs::default()).unwrap();
    assert_eq!(second.tags, ["private-v1.0.0"]);
    assert_eq!(pushes(root), 2);
}
