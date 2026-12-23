use crate::{
    NoticeFiles, NoticeOrigin, NoticeRecord, PackageIdentity, Result, check_relative_path,
    names::{is_notice_path, manifest_reference, resolve_path},
    read_regular, sha256_hex,
    supplements::{ArchiveSelection, Supplements},
};
use cargo_metadata::Package;
use cargo_util_schemas::manifest::{InheritableField, TomlManifest};
use flate2::read::GzDecoder;
use std::{
    borrow::Cow,
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
};

const MAX_ARCHIVE_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_SELECTED_BYTES: u64 = 128 * 1024 * 1024;

struct ArchiveOriginal {
    archive_path: String,
    contents: Vec<u8>,
}

/// Original notices come from the compressed archive authenticated by Cargo.lock.
pub(crate) fn collect(
    package: &Package,
    identity: &PackageIdentity,
    checksum: &str,
    supplements: Option<&Supplements>,
    files: &mut NoticeFiles,
) -> Result<Vec<NoticeRecord>> {
    let root = format!("{}-{}", identity.name, identity.version);
    let archive_path = archive_path(package.manifest_path.as_std_path(), &root)?;
    let archive = read_regular(&archive_path, MAX_ARCHIVE_BYTES)?;
    if sha256_hex(&archive) != checksum {
        return Err(format!(
            "Registry archive checksum mismatch: {}",
            archive_path.display()
        )
        .into());
    }
    let supplemental = supplements.and_then(|supplements| supplements.package(identity));
    let selections = supplemental.map_or(&[][..], |package| &package.archive_notices[..]);
    let mut originals = read_selected(&archive, &root, |path| {
        path == "Cargo.toml"
            || is_notice_path(path, true)
            || selections
                .iter()
                .any(|selection| selection.source_path() == path)
    })?;
    let manifest = originals
        .get("Cargo.toml")
        .ok_or("Registry archive has no Cargo.toml")?;
    let manifest: TomlManifest =
        toml::from_slice(&manifest.contents).map_err(|_| "Invalid registry archive manifest")?;
    let package = manifest
        .package()
        .ok_or("Registry archive has no package manifest")?;
    let workspace_package = manifest
        .workspace
        .as_ref()
        .and_then(|workspace| workspace.package.as_ref());
    let version = inherited_value(
        package.version.as_ref(),
        workspace_package.and_then(|package| package.version.as_ref()),
        "Missing inherited registry version",
    )?
    .map(ToString::to_string)
    .unwrap_or_else(|| "0.0.0".to_owned());
    if package.name.as_ref().map(|name| name.as_str()) != Some(identity.name.as_str())
        || version != identity.version
    {
        return Err("Registry archive does not contain the locked package".into());
    }
    let license = inherited_value(
        package.license_file.as_ref(),
        workspace_package.and_then(|package| package.license_file.as_ref()),
        "Missing inherited registry license-file",
    )?
    .map(|path| resolve_path("", &manifest_reference(path)))
    .transpose()?;
    if let Some(path) = &license {
        if !originals.contains_key(path) {
            originals.extend(read_selected(&archive, &root, |candidate| {
                candidate == path
            })?);
        }
        require_original(&originals, path)?;
    }
    let output_directory = format!("registry/{}", package_directory(identity));
    let mut notices = Vec::new();
    for selection in selections {
        let path = selection.source_path();
        let original = require_original(&originals, path)?;
        if let ArchiveSelection::Span {
            offset,
            length,
            output,
            ..
        } = selection
        {
            let start = usize::try_from(*offset)?;
            let end = usize::try_from(offset.checked_add(*length).ok_or("Invalid archive span")?)?;
            let span = original
                .contents
                .get(start..end)
                .ok_or_else(|| format!("Archive notice span is outside {path}"))?;
            notices.push(insert_notice(
                files,
                format!("{output_directory}/{output}"),
                span.to_vec(),
                NoticeOrigin::RegistrySpan {
                    archive_path: original.archive_path.clone(),
                    offset: *offset,
                    length: *length,
                },
            )?);
        }
    }
    for (path, original) in originals {
        let explicit = selections.iter().any(|selection| matches!(selection, ArchiveSelection::File { path: selected } if selected == &path));
        if original.contents.is_empty()
            || !(explicit || license.as_deref() == Some(&path) || is_notice_path(&path, true))
        {
            continue;
        }
        notices.push(insert_notice(
            files,
            format!("{output_directory}/{path}"),
            original.contents,
            NoticeOrigin::RegistryFile {
                archive_path: original.archive_path,
            },
        )?);
    }
    if let (Some(supplements), Some(package)) = (supplements, supplemental) {
        notices.extend(supplements.collect(package, files));
    }
    Ok(notices)
}

fn inherited_value<'a, T>(
    field: Option<&'a InheritableField<T>>,
    workspace_value: Option<&'a T>,
    missing: &'static str,
) -> Result<Option<&'a T>> {
    match field {
        None => Ok(None),
        Some(InheritableField::Value(value)) => Ok(Some(value)),
        Some(InheritableField::Inherit(_)) => {
            workspace_value.map(Some).ok_or_else(|| missing.into())
        }
    }
}

fn archive_path(manifest: &Path, root: &str) -> Result<PathBuf> {
    let [package, bucket, src, registry] =
        [1, 2, 3, 4].map(|depth| manifest.ancestors().nth(depth));
    if manifest
        .file_name()
        .is_some_and(|name| name == "Cargo.toml")
        && let (Some(package), Some(bucket), Some(src), Some(registry)) =
            (package, bucket, src, registry)
        && package.file_name().is_some_and(|name| name == root)
        && src.file_name().is_some_and(|name| name == "src")
        && registry.file_name().is_some_and(|name| name == "registry")
        && let Some(bucket_name) = bucket.file_name()
    {
        return Ok(registry
            .join("cache")
            .join(bucket_name)
            .join(format!("{root}.crate")));
    }
    Err(format!(
        "Expected a Cargo registry source path: {}",
        manifest.display()
    )
    .into())
}

fn read_selected(
    archive: &[u8],
    root: &str,
    select: impl Fn(&str) -> bool,
) -> Result<BTreeMap<String, ArchiveOriginal>> {
    let prefix = format!("{root}/");
    let mut archive = tar::Archive::new(GzDecoder::new(archive));
    let mut selected = BTreeMap::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path_bytes();
        let Ok(path) = std::str::from_utf8(&path) else {
            continue;
        };
        let Some(archive_path) = path.strip_prefix(&prefix) else {
            continue;
        };
        if entry.header().entry_type().is_dir() || archive_path.ends_with('/') {
            continue;
        }
        // Cargo extracts redundant separators and "." components as a single
        // logical path. Keep the original archive spelling for the inventory.
        let path = if archive_path.split('/').any(|part| matches!(part, "" | ".")) {
            Cow::Owned(
                archive_path
                    .split('/')
                    .filter(|part| !matches!(*part, "" | "."))
                    .collect::<Vec<_>>()
                    .join("/"),
            )
        } else {
            Cow::Borrowed(archive_path)
        };
        if !select(&path) {
            continue;
        }
        check_relative_path(&path)?;
        if !entry.header().entry_type().is_file() || entry.size() > MAX_SELECTED_BYTES {
            return Err(format!("Expected an ordinary archive notice file: {path}").into());
        }
        let mut original = ArchiveOriginal {
            archive_path: archive_path.to_owned(),
            contents: Vec::new(),
        };
        let path = path.into_owned();
        entry.read_to_end(&mut original.contents)?;
        if selected.insert(path.clone(), original).is_some() {
            return Err(format!("Duplicate archive file: {path}").into());
        }
    }
    Ok(selected)
}

fn require_original<'a>(
    files: &'a BTreeMap<String, ArchiveOriginal>,
    path: &str,
) -> Result<&'a ArchiveOriginal> {
    files
        .get(path)
        .filter(|original| !original.contents.is_empty())
        .ok_or_else(|| format!("Missing or empty required archive notice: {path}").into())
}

fn insert_notice(
    files: &mut NoticeFiles,
    path: String,
    contents: Vec<u8>,
    origin: NoticeOrigin,
) -> Result<NoticeRecord> {
    if files.insert(path.clone(), contents).is_some() {
        return Err(format!("Conflicting archive notice output: {path}").into());
    }
    Ok(NoticeRecord { path, origin })
}

fn package_directory(identity: &PackageIdentity) -> String {
    let digest = sha256_hex(
        format!(
            "{}\0{}\0{}",
            identity.name, identity.version, identity.source
        )
        .as_bytes(),
    );
    let mut label = format!("{}-{}", identity.name, identity.version);
    label.truncate(label.floor_char_boundary(255 - digest.len() - 1));
    format!("{label}-{digest}")
}
