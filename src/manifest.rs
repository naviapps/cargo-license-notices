//! Evidence for original notice files and their locked packages.

use crate::sha256_hex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct PackageIdentity {
    pub name: String,
    pub version: String,
    pub source: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum NoticeOrigin {
    RegistryFile {
        /// Raw entry path after the package prefix in the archive.
        archive_path: String,
    },
    RegistrySpan {
        /// Raw entry path after the package prefix in the archive.
        archive_path: String,
        offset: u64,
        length: u64,
    },
    UpstreamGit {
        repository: String,
        revision: String,
        path: String,
    },
    GitFile {
        path: String,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct NoticeRecord {
    pub path: String,
    pub origin: NoticeOrigin,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct PackageRecord {
    pub identity: PackageIdentity,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checksum: Option<String>,
    pub notices: Vec<NoticeRecord>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct RuntimeRecord {
    pub version: String,
    pub revision: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FileRecord {
    pub bytes: u64,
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

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Manifest {
    pub schema_version: u32,
    pub lock_sha256: String,
    pub packages: Vec<PackageRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime: Option<RuntimeRecord>,
    pub files: BTreeMap<String, FileRecord>,
}
