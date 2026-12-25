use std::io;
use std::path::Path;

/// Canonical result type for Sampo code
pub type Result<T> = std::result::Result<T, SampoError>;

/// Common error type for Sampo operations
#[derive(Debug, thiserror::Error)]
pub enum SampoError {
    #[error("IO error: {0}")]
    Io(#[from] io::Error),

    #[error("Workspace error: {0}")]
    Workspace(#[from] WorkspaceError),

    #[error("Configuration error: {0}")]
    Config(String),

    #[error("Changeset error: {0}")]
    Changeset(String),

    #[error("Git error: {0}")]
    Git(String),

    /// A forge's API refused or failed a request.
    #[error("Forge error: {0}")]
    Forge(String),

    #[error("Publish error: {0}")]
    Publish(String),

    /// A publish failed, possibly after earlier packages were published and tagged locally.
    #[error("{source}")]
    PartialPublish {
        /// The tags created before the failure, which still need pushing.
        tags: Vec<String>,
        source: Box<SampoError>,
    },

    /// Tags or forge releases that did not land, after trying all of them.
    #[error("Failed to finish the release:\n  - {}", .failures.join("\n  - "))]
    ReleaseIncomplete { failures: Vec<String> },

    #[error("Release error: {0}")]
    Release(String),

    #[error("Distribution error: {0}")]
    Distribute(String),

    #[error("Pre-release error: {0}")]
    Prerelease(String),

    #[error("Constraint violation: {0}")]
    ConstraintViolation(String),

    #[error("Invalid data: {0}")]
    InvalidData(String),

    #[error("Not found: {0}")]
    NotFound(String),
}

/// Errors that can occur when working with workspaces
#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    #[error("IO error: {0}")]
    Io(#[from] io::Error),
    #[error("Sampo not initialized. Run `sampo init` first.")]
    NotInitialized,
    #[error(
        "No supported package manifest found (Sampo looks for Cargo.toml, package.json, \
         pnpm-workspace.yaml, mix.exs, gleam.toml, src/*.app.src, pyproject.toml, \
         composer.json, or pom.xml)"
    )]
    NotFound,
    #[error("Expected manifest '{manifest}' not found in {path}")]
    ManifestNotFound {
        manifest: &'static str,
        path: std::path::PathBuf,
    },
    #[error("No packages found. Check that `.sampo/` is at the workspace root.")]
    NoPackagesFound,
    #[error("Invalid manifest: {0}")]
    InvalidManifest(String),
    #[error("Invalid workspace: {0}")]
    InvalidWorkspace(String),
}

/// Helper to create an IO error with file path context
pub fn io_error_with_path<P: AsRef<Path>>(error: io::Error, path: P) -> io::Error {
    io::Error::new(
        error.kind(),
        format!("{}: {}", path.as_ref().display(), error),
    )
}
