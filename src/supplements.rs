use crate::{
    NoticeFiles, NoticeOrigin, NoticeRecord, PackageIdentity, Result, check_relative_path,
    read_regular, sha256_hex,
    source::{hex_digest, is_git_revision},
};
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::Path,
};

const MAX_CATALOG_BYTES: u64 = 16 * 1024 * 1024;
const MAX_NOTICE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    schema_version: u32,
    packages: Vec<SupplementalPackage>,
    #[serde(default, deserialize_with = "deserialize_originals")]
    files: BTreeMap<String, UpstreamFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SupplementalPackage {
    name: String,
    version: String,
    source: String,
    checksum: String,
    #[serde(default)]
    files: Vec<String>,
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

fn deserialize_originals<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, UpstreamFile>, D::Error> {
    struct Originals;

    impl<'de> Visitor<'de> for Originals {
        type Value = BTreeMap<String, UpstreamFile>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object with distinct keys")
        }

        fn visit_map<A: MapAccess<'de>>(
            self,
            mut access: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut entries = BTreeMap::new();
            while let Some((key, value)) = access.next_entry()? {
                if entries.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom("Duplicate provenance field"));
                }
            }
            Ok(entries)
        }
    }

    deserializer.deserialize_map(Originals)
}

pub(crate) struct Supplements {
    packages: BTreeMap<PackageIdentity, SupplementalPackage>,
    originals: BTreeMap<String, (UpstreamFile, Vec<u8>)>,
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
                "Invalid registry supplement catalog {} at line {} column {}",
                path.display(),
                error.line(),
                error.column()
            )
        })?;
        if catalog.schema_version != 1 {
            return Err("Unsupported registry supplement catalog schema".into());
        }
        let mut packages = BTreeMap::new();
        let mut owned = BTreeSet::new();
        for package in catalog.packages {
            if !(package.source.starts_with("registry+") || package.source.starts_with("sparse+"))
                || (package.files.is_empty() && package.archive_notices.is_empty())
                || !hex_digest(&package.checksum, 64)
            {
                return Err("Invalid registry supplement package".into());
            }
            let mut outputs = BTreeSet::new();
            for selection in &package.archive_notices {
                selection.validate()?;
                if !outputs.insert(selection.output_path()) {
                    return Err("Duplicate supplemental archive notice path".into());
                }
            }
            let mut references = BTreeSet::new();
            for path in &package.files {
                if !catalog.files.contains_key(path) || !references.insert(path) {
                    return Err("Invalid registry supplement file reference".into());
                }
                owned.insert(path.clone());
            }
            let identity = PackageIdentity {
                name: package.name.clone(),
                version: package.version.clone(),
                source: package.source.clone(),
            };
            if locked.get(&identity).and_then(Option::as_deref) != Some(package.checksum.as_str()) {
                return Err(format!(
                    "Registry supplement does not match Cargo.lock: {} {}",
                    identity.name, identity.version
                )
                .into());
            }
            if packages.insert(identity, package).is_some() {
                return Err("Duplicate registry supplement package identity".into());
            }
        }
        if owned.len() != catalog.files.len() {
            return Err("Unreferenced registry supplement file".into());
        }
        let mut originals = BTreeMap::new();
        for (path, file) in catalog.files {
            check_relative_path(&path)?;
            check_relative_path(&file.path)?;
            crate::source::check_source_url(&file.repository)?;
            if !is_git_revision(&file.revision) || !hex_digest(&file.sha256, 64) {
                return Err(format!("Invalid upstream source for {path}").into());
            }
            let contents =
                read_regular(&directory.join("originals").join(&path), MAX_NOTICE_BYTES)?;
            if contents.is_empty() || sha256_hex(&contents) != file.sha256 {
                return Err(format!("Registry supplement hash mismatch: {path}").into());
            }
            originals.insert(path, (file, contents));
        }
        Ok(Self {
            packages,
            originals,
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
        for path in &package.files {
            let (source, contents) = &self.originals[path];
            let path = format!("supplements/{path}");
            files
                .entry(path.clone())
                .or_insert_with(|| contents.clone());
            notices.push(NoticeRecord {
                path,
                origin: NoticeOrigin::UpstreamGit {
                    repository: source.repository.clone(),
                    revision: source.revision.clone(),
                    path: source.path.clone(),
                },
            });
        }
        notices
    }
}
