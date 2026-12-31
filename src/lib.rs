#![doc = include_str!("../README.md")]
#![warn(missing_docs)]

mod collection;
mod git;
mod manifest;
mod names;
mod output;
mod registry;
pub mod runtime;
mod snapshot;
mod source;
mod supplements;

/// The version of `cargo_metadata` whose types this crate accepts and returns.
pub use cargo_metadata;
pub use collection::{artifact_packages, collect, read_build_artifacts};
pub use manifest::{
    FileRecord, NoticeOrigin, NoticeRecord, PackageIdentity, PackageRecord, RuntimeRecord,
    SnapshotManifest,
};
pub use output::NoticeFiles;
pub use snapshot::NoticeSnapshot;

/// A result whose error describes the failure for people.
///
/// Error text omits dependency URLs, which can contain credentials. Its wording
/// is not stable, so do not match on it.
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub(crate) use source::{check_relative_path, is_link, read_regular, sha256_hex};
