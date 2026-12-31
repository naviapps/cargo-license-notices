use crate::{
    FileRecord, NoticeFiles, PackageRecord, Result, RuntimeRecord, SnapshotManifest, is_link,
    output::{check_output_paths, parent_paths, write_files},
    read_regular,
    runtime::RuntimeNotices,
    sha256_hex,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

const MANIFEST_NAME: &str = "manifest.json";

/// Original notice bytes and a deterministic inventory of their origins.
///
/// [`collect`](crate::collect) creates it in memory. Its files include the
/// encoded inventory as `manifest.json`.
#[derive(Debug)]
pub struct NoticeSnapshot {
    manifest: SnapshotManifest,
    files: NoticeFiles,
}

impl NoticeSnapshot {
    pub(crate) fn new(
        lock: &[u8],
        mut packages: Vec<PackageRecord>,
        files: NoticeFiles,
    ) -> Result<Self> {
        for package in &mut packages {
            package.notices.sort_by(|a, b| a.path.cmp(&b.path));
        }
        let missing: Vec<_> = packages
            .iter()
            .filter(|package| package.notices.is_empty())
            .map(|package| format!("\n  {} {}", package.identity.name, package.identity.version))
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "Missing original notices for these packages:{}\n\
                 Notices of bundled code in subdirectories do not count. For registry \
                 packages, select reviewed notices with --supplements. For Git packages, add the \
                 notice upstream or use a fork through [patch].",
                missing.concat()
            )
            .into());
        }
        let manifest = SnapshotManifest {
            schema_version: 2,
            lock_sha256: sha256_hex(lock),
            packages,
            runtime: None,
            files: files
                .iter()
                .map(|(path, bytes)| (path.clone(), FileRecord::new(bytes)))
                .collect(),
        };
        Self { manifest, files }.finish()
    }

    fn finish(mut self) -> Result<Self> {
        let mut encoded = serde_json::to_vec_pretty(&self.manifest)?;
        encoded.push(b'\n');
        self.files.insert(MANIFEST_NAME.into(), encoded);
        check_output_paths(self.files.keys().map(String::as_str))?;
        Ok(self)
    }

    /// The typed content of `manifest.json`.
    pub fn manifest(&self) -> &SnapshotManifest {
        &self.manifest
    }

    /// All files by relative output path, including `manifest.json`.
    pub fn files(&self) -> &NoticeFiles {
        &self.files
    }

    /// Take all files, including `manifest.json`, for another packaging format.
    pub fn into_files(self) -> NoticeFiles {
        self.files
    }

    /// Add verified Rust runtime notices under `runtime/`.
    ///
    /// # Errors
    ///
    /// Returns an error if the snapshot already contains runtime notices.
    pub fn with_runtime(mut self, runtime: RuntimeNotices) -> Result<Self> {
        if self.manifest.runtime.is_some() {
            return Err("Snapshot already contains Rust runtime notices".into());
        }
        let compiler = runtime.compiler();
        self.manifest.runtime = Some(RuntimeRecord {
            version: compiler.version().into(),
            revision: compiler.revision().into(),
        });
        for (name, bytes) in runtime.into_files() {
            let path = format!("runtime/{name}");
            self.manifest
                .files
                .insert(path.clone(), FileRecord::new(&bytes));
            self.files.insert(path, bytes);
        }
        self.finish()
    }

    /// Write the snapshot into a new directory that appears only when it is complete.
    ///
    /// Missing parent directories are created.
    ///
    /// # Errors
    ///
    /// Returns an error if `output` already exists or cannot be written.
    pub fn write_to(&self, output: &Path) -> Result<()> {
        write_files(output, &self.files)
    }

    /// Compare a directory with this snapshot, including `manifest.json`.
    ///
    /// Only the exact files and the directories that hold them may be present.
    ///
    /// # Errors
    ///
    /// Returns one error that names every missing, extra, changed or linked
    /// entry, or an error if the directory cannot be read.
    pub fn verify_directory(&self, directory: &Path) -> Result<()> {
        let root: PathBuf = directory.components().collect();
        let read_error = |error| {
            format!(
                "Cannot read snapshot directory {}: {error}",
                directory.display()
            )
        };
        let metadata = root.symlink_metadata().map_err(read_error)?;
        if !metadata.is_dir() || is_link(&metadata) {
            return Err(format!(
                "Expected an ordinary snapshot directory: {}",
                directory.display()
            )
            .into());
        }
        let expected: BTreeSet<_> = self
            .files
            .keys()
            .flat_map(|path| parent_paths(path))
            .collect();
        let mut differences = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut pending = vec![(root.canonicalize().map_err(read_error)?, String::new())];
        while let Some((directory, prefix)) = pending.pop() {
            for entry in fs::read_dir(directory).map_err(read_error)? {
                let entry = entry.map_err(read_error)?;
                let name = match entry.file_name().into_string() {
                    Ok(name) => name,
                    Err(name) => {
                        let name = format!("{prefix}{}", name.to_string_lossy());
                        differences.insert(name, "extra");
                        continue;
                    }
                };
                let relative = format!("{prefix}{name}");
                let metadata = entry.path().symlink_metadata().map_err(read_error)?;
                let difference = if is_link(&metadata) {
                    Some("linked")
                } else if metadata.is_dir() && expected.contains(relative.as_str()) {
                    pending.push((entry.path(), format!("{relative}/")));
                    None
                } else if let Some(bytes) = self.files.get(&relative) {
                    let matches = metadata.is_file()
                        && metadata.len() == bytes.len() as u64
                        && read_regular(&entry.path(), metadata.len())? == *bytes;
                    (!matches).then_some("changed")
                } else {
                    Some("extra")
                };
                if let Some(difference) = difference {
                    differences.insert(relative.clone(), difference);
                }
                seen.insert(relative);
            }
        }
        for path in self.files.keys().filter(|path| !seen.contains(*path)) {
            // An entry that replaces a directory already accounts for its files.
            if !parent_paths(path).any(|parent| differences.contains_key(parent)) {
                differences.insert(path.clone(), "missing");
            }
        }
        if differences.is_empty() {
            return Ok(());
        }
        let mut message = format!(
            "Snapshot {} differs from the selected notices:",
            directory.display()
        );
        for (path, difference) in differences {
            message.push_str(&format!("\n  {difference}: {path:?}"));
        }
        Err(message.into())
    }
}
