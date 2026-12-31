use crate::{
    NoticeFiles, NoticeOrigin, NoticeRecord, PackageIdentity, Result, check_relative_path,
    read_regular, sha256_hex, source::is_git_revision,
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const MAX_CATALOG_BYTES: u64 = 16 * 1024 * 1024;
const MAX_NOTICE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    schema_version: u32,
    packages: Vec<SupplementalPackage>,
    #[serde(default)]
    upstream_files: BTreeMap<String, UpstreamFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SupplementalPackage {
    name: String,
    version: String,
    source: String,
    checksum: String,
    #[serde(default)]
    upstream_notices: Vec<String>,
    #[serde(default)]
    pub(crate) archive_notices: Vec<ArchiveSelection>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) enum ArchiveSelection {
    File {
        path: String,
    },
    Span {
        path: String,
        offset: u64,
        length: u64,
        output: String,
    },
}

impl ArchiveSelection {
    pub(crate) fn source_path(&self) -> &str {
        match self {
            Self::File { path } | Self::Span { path, .. } => path,
        }
    }

    fn output_path(&self) -> &str {
        match self {
            Self::File { path } => path,
            Self::Span { output, .. } => output,
        }
    }

    fn validate(&self) -> Result<()> {
        check_relative_path(self.source_path())?;
        check_relative_path(self.output_path())?;
        if let Self::Span { offset, length, .. } = self
            && (*length == 0 || offset.checked_add(*length).is_none())
        {
            return Err("Invalid archive notice span".into());
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpstreamFile {
    repository: String,
    revision: String,
    path: String,
    sha256: String,
}

pub(crate) struct Supplements {
    packages: BTreeMap<PackageIdentity, SupplementalPackage>,
    upstream_files: BTreeMap<String, (UpstreamFile, Vec<u8>)>,
}

impl Supplements {
    pub(crate) fn load(
        directory: &Path,
        locked: &BTreeMap<PackageIdentity, Option<String>>,
    ) -> Result<Self> {
        let path = directory.join("catalog.json");
        let bytes = read_regular(&path, MAX_CATALOG_BYTES)?;
        let catalog: Catalog = serde_json::from_slice(&bytes).map_err(|error| {
            format!(
                "Invalid supplemental catalog {} at line {} column {}",
                path.display(),
                error.line(),
                error.column()
            )
        })?;
        if catalog.schema_version != 2 {
            return Err("Unsupported supplemental catalog schema".into());
        }
        let mut packages = BTreeMap::new();
        let mut used = BTreeSet::new();
        for package in catalog.packages {
            let invalid = |reason: &str| {
                format!(
                    "Invalid supplemental package {} {}: {reason}",
                    package.name, package.version
                )
            };
            if !(package.source.starts_with("registry+") || package.source.starts_with("sparse+")) {
                return Err(invalid("expected a registry source").into());
            }
            if package.upstream_notices.is_empty() && package.archive_notices.is_empty() {
                return Err(invalid("no notices listed").into());
            }
            let mut outputs = BTreeSet::new();
            for selection in &package.archive_notices {
                selection
                    .validate()
                    .map_err(|error| invalid(&error.to_string()))?;
                if !outputs.insert(selection.output_path()) {
                    return Err(invalid("duplicate archive notice path").into());
                }
            }
            let mut references = BTreeSet::new();
            for path in &package.upstream_notices {
                if !catalog.upstream_files.contains_key(path) || !references.insert(path) {
                    return Err(
                        invalid(&format!("unknown or duplicate upstream file {path:?}")).into(),
                    );
                }
                used.insert(path.clone());
            }
            let identity = PackageIdentity {
                name: package.name.clone(),
                version: package.version.clone(),
                source: package.source.clone(),
            };
            if locked.get(&identity).and_then(Option::as_deref) != Some(package.checksum.as_str()) {
                return Err(invalid("source or checksum differs from Cargo.lock").into());
            }
            if packages.contains_key(&identity) {
                return Err(invalid("listed more than once").into());
            }
            packages.insert(identity, package);
        }
        if let Some(path) = catalog
            .upstream_files
            .keys()
            .find(|path| !used.contains(*path))
        {
            return Err(format!("Unused upstream file: {path:?}").into());
        }
        let mut upstream_files = BTreeMap::new();
        for (path, file) in catalog.upstream_files {
            check_relative_path(&path)?;
            check_relative_path(&file.path)?;
            crate::source::check_source_url(&file.repository)?;
            if !is_git_revision(&file.revision) {
                return Err(format!("Expected a full upstream commit for {path}").into());
            }
            let contents = read_regular(&directory.join("upstream").join(&path), MAX_NOTICE_BYTES)?;
            if contents.is_empty() || sha256_hex(&contents) != file.sha256 {
                return Err(
                    format!("Upstream file is empty or differs from its digest: {path}").into(),
                );
            }
            upstream_files.insert(path, (file, contents));
        }
        Ok(Self {
            packages,
            upstream_files,
        })
    }

    pub(crate) fn package(&self, identity: &PackageIdentity) -> Option<&SupplementalPackage> {
        self.packages.get(identity)
    }

    pub(crate) fn collect(
        &self,
        package: &SupplementalPackage,
        files: &mut NoticeFiles,
    ) -> Vec<NoticeRecord> {
        let mut notices = Vec::new();
        for path in &package.upstream_notices {
            let (source, contents) = &self.upstream_files[path];
            let path = format!("upstream/{path}");
            files
                .entry(path.clone())
                .or_insert_with(|| contents.clone());
            notices.push(NoticeRecord {
                path,
                origin: NoticeOrigin::UpstreamFile {
                    repository: source.repository.clone(),
                    revision: source.revision.clone(),
                    path: source.path.clone(),
                },
            });
        }
        notices
    }
}
