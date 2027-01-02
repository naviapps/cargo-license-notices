//! Typed content of a snapshot's `manifest.json`.

use crate::sha256_hex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The exact name, version and source of a package in `Cargo.lock`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct PackageIdentity {
    /// Package name.
    pub name: String,
    /// Locked version.
    pub version: String,
    /// Locked source, spelled as in `Cargo.lock`.
    pub source: String,
}

/// Where the bytes of a notice came from.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "kebab-case")]
#[non_exhaustive]
pub enum NoticeOrigin {
    /// A whole file in the registry archive.
    RegistryFile {
        /// Raw entry path after the package prefix in the archive.
        archive_path: String,
    },
    /// A byte range of a file in the registry archive.
    RegistrySpan {
        /// Raw entry path after the package prefix in the archive.
        archive_path: String,
        /// Zero-based position of the first byte.
        offset: u64,
        /// Number of bytes.
        length: u64,
    },
    /// A reviewed upstream file from the supplemental catalog.
    UpstreamFile {
        /// Credential-free URL of the upstream repository.
        repository: String,
        /// Full upstream commit ID.
        revision: String,
        /// Path in the upstream repository.
        path: String,
    },
    /// A file in the pinned commit of a Git dependency.
    GitFile {
        /// Resolved path in the pinned source tree.
        path: String,
    },
}

/// One notice file of a package.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct NoticeRecord {
    /// Relative output path, a key of [`SnapshotManifest::files`].
    pub path: String,
    /// Source of the bytes.
    pub origin: NoticeOrigin,
}

/// A selected remote package and its notices.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[non_exhaustive]
pub struct PackageRecord {
    /// Locked package.
    #[serde(flatten)]
    pub identity: PackageIdentity,
    /// Locked SHA-256 of the registry archive, absent for Git packages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checksum: Option<String>,
    /// Notices of the package, sorted by path and never empty.
    pub notices: Vec<NoticeRecord>,
}

/// The Rust release whose runtime notices are included.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[non_exhaustive]
pub struct RuntimeRecord {
    /// Rust release.
    pub version: String,
    /// Full commit ID of the release.
    pub revision: String,
}

/// Size and digest of a file.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FileRecord {
    /// Size in bytes.
    pub bytes: u64,
    /// Lowercase hexadecimal SHA-256.
    pub sha256: String,
}

impl FileRecord {
    pub(crate) fn new(contents: &[u8]) -> Self {
        Self {
            bytes: contents.len() as u64,
            sha256: sha256_hex(contents),
        }
    }

    pub(crate) fn matches_contents(&self, contents: &[u8]) -> bool {
        self.bytes == contents.len() as u64 && self.sha256 == sha256_hex(contents)
    }
}

/// The inventory that a snapshot stores as `manifest.json`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[non_exhaustive]
pub struct SnapshotManifest {
    /// Format version, currently 2.
    pub schema_version: u32,
    /// SHA-256 of the exact `Cargo.lock` bytes.
    pub lock_sha256: String,
    /// Selected remote packages, sorted by identity.
    pub packages: Vec<PackageRecord>,
    /// Compiler whose runtime notices are included.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime: Option<RuntimeRecord>,
    /// Every snapshot file except `manifest.json`, by relative output path.
    pub files: BTreeMap<String, FileRecord>,
}
