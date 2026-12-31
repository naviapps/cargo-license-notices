use crate::{
    NoticeFiles, NoticeRecord, NoticeSnapshot, PackageIdentity, PackageRecord, Result, git,
    registry,
    source::{check_locked_source_url, comparison_source},
    supplements::Supplements,
};
use cargo_metadata::{Artifact, BuildFinished, Metadata, Package, PackageId};
use cargo_util_schemas::lockfile::TomlLockfile;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::BufRead,
    path::Path,
};

#[derive(Deserialize)]
struct BuildMessageHeader {
    reason: BuildMessageReason,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum BuildMessageReason {
    CompilerArtifact,
    BuildFinished,
    /// Cargo adds reasons over time, such as `build-started`.
    #[serde(other)]
    Other,
}

/// Read the compiler artifacts from the JSON messages of one successful Cargo build.
///
/// Lines that do not start with `{` are skipped, as is an initial byte order mark.
///
/// # Errors
///
/// Returns an error if the messages are incomplete or malformed, contain no
/// artifacts or belong to a failed build.
pub fn read_build_artifacts(reader: impl BufRead) -> Result<Vec<Artifact>> {
    let mut artifacts = Vec::new();
    let mut finished = false;
    for (index, line) in reader.lines().enumerate() {
        let line_number = index + 1;
        let line = line.map_err(|error| {
            format!(
                "Cannot read Cargo build message at line {line_number}: {}",
                error.kind()
            )
        })?;
        let line = if index == 0 {
            line.strip_prefix('\u{feff}').unwrap_or(&line)
        } else {
            &line
        };
        if !line.trim_start().starts_with('{') {
            continue;
        }
        let invalid = |_| format!("Invalid Cargo JSON build message at line {line_number}");
        let unexpected =
            || format!("Unexpected or unsuccessful Cargo build messages at line {line_number}");
        // Validate the entire JSON line while skipping unused diagnostic payloads.
        let header: BuildMessageHeader = serde_json::from_str(line).map_err(invalid)?;
        match header.reason {
            BuildMessageReason::CompilerArtifact if !finished => {
                artifacts.push(serde_json::from_str(line).map_err(invalid)?);
            }
            BuildMessageReason::BuildFinished if !finished => {
                let result: BuildFinished = serde_json::from_str(line).map_err(invalid)?;
                if !result.success {
                    return Err(unexpected().into());
                }
                finished = true;
            }
            BuildMessageReason::CompilerArtifact | BuildMessageReason::BuildFinished => {
                return Err(unexpected().into());
            }
            BuildMessageReason::Other => {}
        }
    }
    if !finished || artifacts.is_empty() {
        return Err("Expected successful Cargo build messages with artifacts".into());
    }
    Ok(artifacts)
}

/// Select the packages in Cargo metadata that produced the build artifacts.
///
/// # Errors
///
/// Returns an error if `artifacts` is empty or a package is absent from `metadata`.
pub fn artifact_packages<'a>(
    metadata: &'a Metadata,
    artifacts: &[Artifact],
) -> Result<Vec<&'a Package>> {
    let packages: BTreeMap<&PackageId, &Package> = metadata
        .packages
        .iter()
        .map(|package| (&package.id, package))
        .collect();
    let mut selected = BTreeSet::new();
    for artifact in artifacts {
        let package = packages.get(&artifact.package_id).ok_or_else(|| {
            format!(
                "Build artifact package is absent from Cargo metadata: {} (target {:?}). \
                     Use the same workspace path spelling (--manifest-path) and include the \
                     features used by every build (--features or --all-features). \
                     Include every build platform when filtering metadata (--target).",
                artifact.manifest_path, artifact.target.name
            )
        })?;
        if !same_manifest(
            artifact.manifest_path.as_std_path(),
            package.manifest_path.as_std_path(),
        ) {
            return Err(format!("Build artifact manifest differs for {}", package.name).into());
        }
        selected.insert(&package.id);
    }
    if selected.is_empty() {
        return Err("No Cargo build artifacts selected".into());
    }
    Ok(selected.into_iter().map(|id| packages[id]).collect())
}

fn same_manifest(left: &Path, right: &Path) -> bool {
    left == right
        || left
            .canonicalize()
            .is_ok_and(|left| right.canonicalize().is_ok_and(|right| left == right))
}

/// Collect original notices for packages already selected by Cargo.
///
/// Supply the exact lockfile, selected package metadata (including effective
/// inherited fields) and workspace member IDs from the same build. The collector
/// omits local workspace members and rejects external path dependencies. Callers
/// must supply their own workspace notices.
/// A supplemental catalog must match the full lockfile, even for packages not
/// selected by the build.
///
/// # Errors
///
/// Returns an error that names every package without original notices, or an
/// error if an input is invalid, unsupported or differs from `lock`.
pub fn collect<'a>(
    lock: &[u8],
    packages: impl IntoIterator<Item = &'a Package>,
    workspace_members: &[PackageId],
    supplements: Option<&Path>,
) -> Result<NoticeSnapshot> {
    let parsed: TomlLockfile = toml::from_slice(lock).map_err(|_| "Invalid Cargo.lock")?;
    let lock_version = parsed
        .version
        .filter(|version| matches!(version, 3 | 4))
        .ok_or("Expected Cargo.lock version 3 or 4")?;
    let mut locked = BTreeMap::new();
    for package in parsed.package.ok_or("Missing packages in Cargo.lock")? {
        let Some(source) = package.source else {
            continue;
        };
        let identity = PackageIdentity {
            name: package.name,
            version: package.version,
            source: source.source_str().clone(),
        };
        if locked.insert(identity, package.checksum).is_some() {
            return Err("Duplicate locked package identity".into());
        }
    }
    let supplements = supplements
        .map(|directory| Supplements::load(directory, &locked))
        .transpose()?;
    let mut by_source = BTreeMap::new();
    for identity in locked.keys() {
        let source = comparison_source(&identity.source, lock_version)?;
        let key = (identity.name.as_str(), identity.version.as_str(), source);
        if by_source.insert(key, identity).is_some() {
            return Err("Ambiguous locked package source in Cargo metadata".into());
        }
    }
    let mut selected = BTreeMap::new();
    for package in packages {
        let Some(source) = package.source.as_ref() else {
            if !workspace_members.contains(&package.id) {
                return Err(format!(
                    "External path dependency requires separate notices: {}",
                    package.name
                )
                .into());
            }
            continue;
        };
        let version = package.version.to_string();
        let key = (
            package.name.as_str(),
            version.as_str(),
            // Cargo metadata spells references literally, as lockfile version 3 does.
            comparison_source(&source.repr, 3)?,
        );
        let identity = *by_source.get(&key).ok_or_else(|| {
            format!(
                "Selected package is absent from Cargo.lock: {} {}",
                package.name, package.version
            )
        })?;
        selected.insert(identity, package);
    }
    let mut files = NoticeFiles::new();
    let mut records = Vec::new();
    for (identity, package) in selected {
        let checksum = &locked[identity];
        let notices = check_locked_source_url(&identity.source, lock_version)
            .and_then(|()| {
                collect_package(
                    package,
                    identity,
                    checksum.as_deref(),
                    supplements.as_ref(),
                    &mut files,
                )
            })
            .map_err(|error| format!("{} {}: {error}", identity.name, identity.version))?;
        records.push(PackageRecord {
            identity: identity.clone(),
            checksum: checksum.clone(),
            notices,
        });
    }
    NoticeSnapshot::new(lock, records, files)
}

/// Collect the notices of a remote package, or none if it lacks its own.
fn collect_package(
    package: &Package,
    identity: &PackageIdentity,
    checksum: Option<&str>,
    supplements: Option<&Supplements>,
    files: &mut NoticeFiles,
) -> Result<Vec<NoticeRecord>> {
    if identity.source.starts_with("git+") {
        git::collect(package, identity, files)
    } else if identity.source.starts_with("registry+") || identity.source.starts_with("sparse+") {
        let checksum = checksum.ok_or("Registry package requires a locked archive checksum")?;
        registry::collect(package, identity, checksum, supplements, files)
    } else {
        Err("Unsupported Cargo source".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_lock_source_is_not_disclosed() {
        let lock = b"version = 4\n\
            [[package]]\nname = 'sample'\nversion = '1.0.0'\n\
            source = 'git+https://user:example-secret@[invalid-host'\n";
        let error = collect(lock, [], &[], None).unwrap_err();
        assert_eq!(error.to_string(), "Invalid Cargo.lock");
    }

    #[test]
    fn rejects_ambiguous_lock_sources() {
        let lock = b"version = 4\n\
            [[package]]\nname = 'sample'\nversion = '1.0.0'\n\
            source = 'git+https://example.invalid/repo?branch=topic%2Ffix#1111111111111111111111111111111111111111'\n\
            [[package]]\nname = 'sample'\nversion = '1.0.0'\n\
            source = 'git+https://example.invalid/repo/?branch=topic%2ffix#1111111111111111111111111111111111111111'\n";
        let error = collect(lock, [], &[], None).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Ambiguous locked package source")
        );
    }
}
