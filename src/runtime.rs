//! Retained Rust originals and the selected compiler's standard-library notice.

use crate::{
    FileRecord, NoticeFiles, Result, read_regular,
    source::{check_source_url, is_hex_digest, strip_output_newline},
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// File name of the standard library's copyright notice in the compiler's sysroot.
pub const LIBRARY_NOTICE_NAME: &str = "COPYRIGHT-library.html";
const PROVENANCE: &str = "provenance.json";
const ORIGINALS: [&str; 3] = ["COPYRIGHT", "LICENSE-APACHE", "LICENSE-MIT"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Provenance {
    version: String,
    revision: String,
    files: RuntimeFileRecords,
    source: Source,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeFileRecords {
    #[serde(rename = "COPYRIGHT")]
    copyright: FileRecord,
    #[serde(rename = "LICENSE-APACHE")]
    apache: FileRecord,
    #[serde(rename = "LICENSE-MIT")]
    mit: FileRecord,
    #[serde(rename = "COPYRIGHT-library.html")]
    library: FileRecord,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    repository: String,
    archive_url: Option<String>,
    archive_sha256: Option<String>,
}

/// Three verified retained originals, their provenance, and the expected HTML digest.
#[derive(Debug)]
pub struct RetainedRuntimeNotices {
    version: String,
    revision: String,
    files: NoticeFiles,
    library: FileRecord,
}

impl RetainedRuntimeNotices {
    /// Rust release recorded in the provenance.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Full commit ID of the release.
    pub fn revision(&self) -> &str {
        &self.revision
    }

    /// The three retained originals and `provenance.json`, by file name.
    pub fn files(&self) -> &NoticeFiles {
        &self.files
    }
}

fn verify_record(name: &str, record: &FileRecord, bytes: &[u8]) -> Result<()> {
    if !record.matches_contents(bytes) {
        return Err(format!("Rust runtime notice {name} differs from retained provenance").into());
    }
    Ok(())
}

/// Read `provenance.json` and the three originals retained beside it.
///
/// The caller authenticates the provenance. Other files in the directory are
/// ignored.
///
/// # Errors
///
/// Returns an error if the provenance is invalid or an original differs from it.
pub fn read_retained(directory: &Path) -> Result<RetainedRuntimeNotices> {
    let path = directory.join(PROVENANCE);
    let raw = read_regular(&path, 1024 * 1024)?;
    let provenance: Provenance = serde_json::from_slice(&raw).map_err(|error| {
        format!(
            "Invalid Rust runtime provenance {} at line {} column {}",
            path.display(),
            error.line(),
            error.column()
        )
    })?;
    if !is_hex_digest(&provenance.revision, 40) {
        return Err("Rust runtime provenance requires a full commit ID".into());
    }
    check_source_url(&provenance.source.repository)?;
    match (
        provenance.source.archive_url.as_deref(),
        provenance.source.archive_sha256.as_deref(),
    ) {
        (None, None) => (),
        (Some(url), Some(digest)) if url.starts_with("https://") && is_hex_digest(digest, 64) => {
            check_source_url(url)?;
        }
        _ => return Err("Invalid Rust runtime source archive provenance".into()),
    }

    let records = provenance.files;
    let mut files = BTreeMap::from([(PROVENANCE.into(), raw)]);
    for (name, record) in
        ORIGINALS
            .into_iter()
            .zip([records.copyright, records.apache, records.mit])
    {
        let bytes = read_regular(&directory.join(name), record.bytes)?;
        verify_record(name, &record, &bytes)?;
        if bytes.is_empty() {
            return Err(format!("Empty Rust runtime notice: {name}").into());
        }
        files.insert(name.into(), bytes);
    }
    if records.library.bytes == 0 || !is_hex_digest(&records.library.sha256, 64) {
        return Err("Invalid Rust library notice provenance".into());
    }
    Ok(RetainedRuntimeNotices {
        version: provenance.version,
        revision: provenance.revision,
        files,
        library: records.library,
    })
}

/// Identity of the compiler whose runtime notice was verified.
#[derive(Debug)]
pub struct Compiler {
    version: String,
    revision: String,
    sysroot: PathBuf,
    banner: String,
}

impl Compiler {
    /// Rust release reported by the compiler.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Full commit ID of the release.
    pub fn revision(&self) -> &str {
        &self.revision
    }

    /// First line of the version report.
    pub fn banner(&self) -> &str {
        &self.banner
    }

    /// Absolute sysroot that supplied the standard library notice.
    pub fn sysroot(&self) -> &Path {
        &self.sysroot
    }
}

/// Verified Rust runtime notices and the compiler they belong to.
///
/// Add them with [`NoticeSnapshot::with_runtime`](crate::NoticeSnapshot::with_runtime).
#[derive(Debug)]
pub struct RuntimeNotices {
    compiler: Compiler,
    files: NoticeFiles,
}

impl RuntimeNotices {
    /// Compiler that supplied the standard library notice.
    pub fn compiler(&self) -> &Compiler {
        &self.compiler
    }

    /// The four notices and `provenance.json`, by file name.
    pub fn files(&self) -> &NoticeFiles {
        &self.files
    }

    /// Take the files by name.
    pub fn into_files(self) -> NoticeFiles {
        self.files
    }
}

fn compiler_text(
    working_directory: &Path,
    rustc: &Path,
    args: [&str; 2],
    environment: Option<&BTreeMap<OsString, OsString>>,
) -> Result<String> {
    let mut command = Command::new(rustc);
    if let Some(environment) = environment {
        command.env_clear().envs(environment);
    }
    let output = command
        .current_dir(working_directory)
        .args(args)
        .env("RUSTUP_AUTO_INSTALL", "0")
        .env("CARGO_NET_OFFLINE", "true")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|error| format!("Cannot run Rust compiler {}: {error}", rustc.display()))?;
    if !output.status.success() {
        return Err(format!(
            "Rust compiler {} {} failed: {}",
            rustc.display(),
            args.join(" "),
            output.status
        )
        .into());
    }
    String::from_utf8(output.stdout).map_err(|error| {
        format!(
            "Rust compiler {} returned invalid UTF-8: {error}",
            args.join(" ")
        )
        .into()
    })
}

fn compiler_field<'a>(report: &'a str, field: &str) -> Result<&'a str> {
    report
        .lines()
        .find_map(|line| line.strip_prefix(field))
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("Rust compiler did not report {field}").into())
}

/// Collect notices from the trusted Rust compiler and consume the retained originals.
///
/// Explicit compiler paths such as `./bin/rustc` are joined to `working_directory`,
/// the directory of the build.
/// Bare names use the platform's executable search rules. `None` for `environment`
/// inherits the current environment. Prefer an absolute compiler path when supplying
/// an environment for a separate build directory, especially on Windows, where
/// relative `PATH` entries and fallback searches can use the calling process's
/// working directory and `PATH`.
///
/// # Errors
///
/// Returns an error if the compiler cannot be run, or if its release, commit or
/// installed standard library notice differs from the retained provenance.
pub fn collect(
    working_directory: &Path,
    rustc: &OsStr,
    retained: RetainedRuntimeNotices,
    environment: Option<&BTreeMap<OsString, OsString>>,
) -> Result<RuntimeNotices> {
    let working_directory = working_directory.canonicalize().map_err(|error| {
        format!(
            "Cannot resolve Rust compiler working directory {}: {error}",
            working_directory.display()
        )
    })?;
    let rustc = Path::new(rustc);
    // Resolve explicit relative executable paths before changing the child directory.
    let rustc = if rustc.file_name() != Some(rustc.as_os_str()) {
        working_directory.join(rustc)
    } else {
        rustc.to_owned()
    };

    let report = compiler_text(
        &working_directory,
        &rustc,
        ["--version", "--verbose"],
        environment,
    )?;
    let version = compiler_field(&report, "release: ")?;
    let revision = compiler_field(&report, "commit-hash: ")?;
    if version != retained.version() || revision != retained.revision() {
        return Err(format!(
            "Rust compiler {version} ({revision}) differs from the retained notices for {} ({})",
            retained.version(),
            retained.revision()
        )
        .into());
    }
    let sysroot_text = compiler_text(
        &working_directory,
        &rustc,
        ["--print", "sysroot"],
        environment,
    )?;
    let sysroot = PathBuf::from(strip_output_newline(&sysroot_text));
    if !sysroot.is_absolute() {
        return Err("Rust compiler did not report an installed absolute sysroot".into());
    }
    let path = sysroot.join("share/doc/rust").join(LIBRARY_NOTICE_NAME);
    // Toolchain installations can link to shared documentation. Verify the
    // resolved original against the caller's exact retained digest.
    let path = path.canonicalize().map_err(|error| {
        format!(
            "Cannot resolve Rust library notice {}: {error}",
            path.display()
        )
    })?;
    let notice = read_regular(&path, retained.library.bytes)?;
    verify_record(LIBRARY_NOTICE_NAME, &retained.library, &notice)?;
    let mut files = retained.files;
    files.insert(LIBRARY_NOTICE_NAME.into(), notice);

    Ok(RuntimeNotices {
        compiler: Compiler {
            version: version.into(),
            revision: revision.into(),
            sysroot,
            banner: report.lines().next().unwrap_or_default().into(),
        },
        files,
    })
}
