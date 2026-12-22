use serde_json::Value;
use std::fs;
use std::path::Path;

/// npm 10 links no `sampo` command when a platform package declares it too.
#[test]
fn only_the_npm_shim_declares_the_sampo_command() {
    let packages = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages");
    // The published crate ships without the npm packages.
    if !packages.exists() {
        return;
    }
    let manifest = |dir: &str| -> Value {
        let path = packages.join(dir).join("package.json");
        let content = fs::read_to_string(&path).expect("a readable package.json");
        serde_json::from_str(&content).expect("a valid package.json")
    };

    let shim = manifest("sampo");
    assert_eq!(shim["bin"]["sampo"], "bin/sampo.js");

    let platforms = shim["optionalDependencies"]
        .as_object()
        .expect("the shim's platform packages");
    assert!(!platforms.is_empty());
    for name in platforms.keys() {
        let dir = name.trim_start_matches("@bruits/");
        assert!(manifest(dir).get("bin").is_none(), "{name} declares a bin");
    }
}
