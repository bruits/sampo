use super::{Channel, Delivery, run};
use crate::config::S3Bucket;
use crate::errors::{Result, SampoError};
use crate::types::PackageInfo;
use std::fs;
use std::process::Command;

/// Mirrors every asset of a release under `<prefix>/<tag>/`, the layout of GitHub's download
/// URLs. The AWS CLI finds its credentials in its own environment variables and files.
pub(super) struct Bucket<'a> {
    package: &'a PackageInfo,
    entry: &'a S3Bucket,
}

impl<'a> Bucket<'a> {
    pub fn new(entry: &'a S3Bucket, package: &'a PackageInfo, context: &str) -> Result<Self> {
        let bucket = entry.bucket.as_bytes();
        let edge = |byte: Option<&u8>| byte.is_some_and(u8::is_ascii_alphanumeric);
        if !(edge(bucket.first())
            && edge(bucket.last())
            && bucket
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(byte)))
        {
            return Err(SampoError::Config(format!(
                "{context}: '{}' is not a valid bucket name: set bucket to the name alone, without s3:// or a path, which goes in prefix",
                entry.bucket
            )));
        }
        Ok(Self { package, entry })
    }

    fn destination(&self, tag: &str) -> String {
        let prefix = self.entry.prefix.as_deref().unwrap_or_default();
        let prefix = prefix.trim_matches('/');
        let separator = if prefix.is_empty() { "" } else { "/" };
        format!("s3://{}/{prefix}{separator}{tag}/", self.entry.bucket)
    }
}

impl Channel for Bucket<'_> {
    fn package(&self) -> &PackageInfo {
        self.package
    }

    fn label(&self) -> String {
        format!("S3 bucket {}", self.entry.bucket)
    }

    fn receives(&self) -> String {
        "the assets of the release".to_string()
    }

    fn feed(&self, delivery: &Delivery) -> Result<(bool, String)> {
        let assets = &delivery.release.assets;
        if assets.is_empty() {
            return Err(SampoError::Distribute(format!(
                "the release {} holds no asset",
                delivery.tag
            )));
        }
        // Before the first upload, and in a dry run too.
        for asset in assets {
            asset.downloadable()?;
        }
        let destination = self.destination(delivery.tag);
        let count = match assets.len() {
            1 => "1 asset".to_string(),
            count => format!("{count} assets"),
        };
        if delivery.dry_run {
            return Ok((true, format!("would upload {count} to {destination}")));
        }

        let downloads = tempfile::tempdir()?;
        for asset in assets {
            let file = delivery.github.download(asset, downloads.path())?;
            let mut upload = Command::new("aws");
            upload.args(["s3", "cp", "--only-show-errors"]);
            if let Some(endpoint) = &self.entry.endpoint {
                upload.args(["--endpoint-url", endpoint]);
            }
            upload
                .arg(&file)
                .arg(format!("{destination}{}", asset.name));
            run(
                &mut upload,
                &format!("aws s3 cp of {} to {destination}", asset.name),
            )?;
            fs::remove_file(file)?;
        }
        Ok((true, format!("uploaded {count} to {destination}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn puts_a_release_under_its_tag_and_the_prefix() {
        let package = PackageInfo {
            name: "tool".to_string(),
            identifier: "npm/tool".to_string(),
            version: "1.0.0".to_string(),
            path: Default::default(),
            internal_deps: Default::default(),
            internal_dev_deps: Default::default(),
            kind: crate::types::PackageKind::Npm,
        };
        let entry = |bucket: &str, prefix: Option<&str>| S3Bucket {
            package: None,
            bucket: bucket.to_string(),
            prefix: prefix.map(str::to_string),
            endpoint: None,
        };

        let plain = entry("releases", None);
        assert_eq!(
            Bucket::new(&plain, &package, "entry")
                .unwrap()
                .destination("tool-v1.0.0"),
            "s3://releases/tool-v1.0.0/"
        );
        let nested = entry("My_bucket.1-a", Some("/downloads/tool/"));
        assert_eq!(
            Bucket::new(&nested, &package, "entry")
                .unwrap()
                .destination("tool-v1.0.0"),
            "s3://My_bucket.1-a/downloads/tool/tool-v1.0.0/"
        );

        for bucket in [
            "s3://releases",
            "releases/tool",
            "-releases",
            "my releases",
            "",
        ] {
            let error = Bucket::new(&entry(bucket, None), &package, "distribute.s3 entry 1")
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default();
            assert!(
                error.contains("distribute.s3 entry 1")
                    && error.contains("not a valid bucket name"),
                "{bucket}: {error}"
            );
        }
    }
}
