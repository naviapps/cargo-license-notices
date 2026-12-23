#![doc = include_str!("../README.md")]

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

pub use collection::{artifact_packages, collect, read_build_artifacts};
pub use manifest::{
    FileRecord, Manifest, NoticeOrigin, NoticeRecord, PackageIdentity, PackageRecord, RuntimeRecord,
};
pub use output::{NoticeFiles, validate_output_paths, write_files};
pub use snapshot::NoticeSnapshot;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub(crate) use source::{check_relative_path, is_link, read_regular, sha256_hex};
