use crate::errors::Result;
use crate::forge::{Asset, Download, ForgeClient};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use tempfile::TempDir;

/// The assets of a release that had to be downloaded, each in a directory of its own.
pub(super) struct Downloads<'a> {
    client: &'a ForgeClient,
    /// By URL: two assets of a Forgejo or Gitea release can share a name.
    saved: RefCell<HashMap<String, (TempDir, Download)>>,
}

impl<'a> Downloads<'a> {
    pub fn new(client: &'a ForgeClient) -> Self {
        Self {
            client,
            saved: RefCell::default(),
        }
    }

    /// The digest the forge gives, or the one of the file.
    pub fn sha256(&self, asset: &Asset) -> Result<String> {
        if let Some(sha256) = &asset.sha256 {
            return Ok(sha256.clone());
        }
        let saved = self.saved(asset).map(|saved| saved.sha256);
        saved.map_or_else(|| Ok(self.save(asset)?.sha256), Ok)
    }

    /// The file of an asset. Deleting it frees its space, and asking again downloads it again.
    pub fn file(&self, asset: &Asset) -> Result<PathBuf> {
        let saved = self.saved(asset).map(|saved| saved.path);
        saved
            .filter(|path| path.exists())
            .map_or_else(|| Ok(self.save(asset)?.path), Ok)
    }

    fn saved(&self, asset: &Asset) -> Option<Download> {
        let saved = self.saved.borrow();
        saved.get(&asset.url).map(|(_, download)| download.clone())
    }

    fn save(&self, asset: &Asset) -> Result<Download> {
        let dir = tempfile::tempdir()?;
        let download = self.client.download(asset, dir.path())?;
        self.saved
            .borrow_mut()
            .insert(asset.url.clone(), (dir, download.clone()));
        Ok(download)
    }
}
