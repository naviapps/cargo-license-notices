use crate::{
    FileRecord, Manifest, NoticeFiles, PackageRecord, Result, RuntimeRecord, is_link, read_regular,
    runtime::RuntimeNotices, sha256_hex, validate_output_paths, write_files,
};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

const MANIFEST_NAME: &str = "manifest.json";

/// Deterministic original notice bytes and their package/source inventory.
#[derive(Debug)]
pub struct NoticeSnapshot {
    manifest: Manifest,
    files: NoticeFiles,
}

impl NoticeSnapshot {
    pub(crate) fn new(
        lock: &[u8],
        mut packages: Vec<PackageRecord>,
        files: NoticeFiles,
    ) -> Result<Self> {
        if files.contains_key(MANIFEST_NAME) {
            return Err("Notice files conflict with the snapshot manifest".into());
        }
        packages.sort_by(|a, b| a.identity.cmp(&b.identity));
        for package in &mut packages {
            package.notices.sort_by(|a, b| a.path.cmp(&b.path));
            if package.notices.is_empty() {
                return Err(format!(
                    "Missing original notices for {} {}",
                    package.identity.name, package.identity.version
                )
                .into());
            }
            if package
                .notices
                .iter()
                .any(|notice| !files.contains_key(&notice.path))
            {
                return Err("Notice record refers to an absent original".into());
            }
        }
        let manifest = Manifest {
            schema_version: 1,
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
        validate_output_paths(self.files.keys().map(String::as_str))?;
        Ok(self)
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn files(&self) -> &NoticeFiles {
        &self.files
    }

    pub fn into_files(self) -> NoticeFiles {
        self.files
    }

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
            if self.files.insert(path, bytes).is_some() {
                return Err("Runtime notice path conflicts with existing notice".into());
            }
        }
        self.finish()
    }

    pub fn write_to(&self, output: &Path) -> Result<()> {
        write_files(output, &self.files)
    }

    /// Compare files, bytes and directory topology against the expected snapshot.
    pub fn verify_directory(&self, root: &Path) -> Result<()> {
        let root: PathBuf = root.components().collect();
        let metadata = root.symlink_metadata()?;
        if !metadata.is_dir() || is_link(&metadata) {
            return Err("Expected an ordinary notice directory".into());
        }
        let root = root.canonicalize()?;
        let mut expected = BTreeSet::new();
        for path in self.files.keys() {
            expected.extend(
                path.match_indices('/')
                    .map(|(position, _)| &path[..position]),
            );
        }
        let mut pending = vec![(root, String::new())];
        let mut seen = BTreeSet::new();
        while let Some((directory, prefix)) = pending.pop() {
            for entry in fs::read_dir(directory)? {
                let entry = entry?;
                let name = entry
                    .file_name()
                    .into_string()
                    .map_err(|_| "Non-UTF-8 notice output path")?;
                let relative = format!("{prefix}{name}");
                let metadata = entry.path().symlink_metadata()?;
                if is_link(&metadata) {
                    return Err(format!("Linked notice output: {relative}").into());
                }
                if metadata.is_dir() && expected.contains(relative.as_str()) {
                    pending.push((entry.path(), format!("{relative}/")));
                } else if let Some(bytes) = self.files.get(&relative)
                    && metadata.is_file()
                    && read_regular(&entry.path(), bytes.len() as u64)? == *bytes
                {
                    seen.insert(relative);
                } else {
                    return Err(format!("Unexpected or changed notice output: {relative}").into());
                }
            }
        }
        if seen.len() != self.files.len() {
            return Err("Notice output is incomplete".into());
        }
        Ok(())
    }
}
