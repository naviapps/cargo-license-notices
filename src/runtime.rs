//! Retained Rust originals and the selected compiler's standard-library notice.

use crate::{
    FileRecord, NoticeFiles, Result, read_regular,
    source::{check_source_url, hex_digest, strip_output_newline},
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub const LIBRARY_NOTICE: &str = "COPYRIGHT-library.html";
const PROVENANCE: &str = "provenance.json";
const ORIGINALS: [&str; 3] = ["COPYRIGHT", "LICENSE-APACHE", "LICENSE-MIT"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Provenance {
    version: String,
    revision: String,
    files: NoticeRecords,
    source: Source,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoticeRecords {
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
    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub fn files(&self) -> &NoticeFiles {
        &self.files
    }

    pub fn library_notice_size(&self) -> u64 {
        self.library.bytes
    }

    pub fn verify_library_notice(&self, bytes: &[u8]) -> Result<()> {
        verify_record(LIBRARY_NOTICE, &self.library, bytes)
    }
}

fn verify_record(name: &str, record: &FileRecord, bytes: &[u8]) -> Result<()> {
    if !record.matches_contents(bytes) {
        return Err(format!("Rust runtime notice {name} differs from retained provenance").into());
    }
    Ok(())
}

/// Read a caller-authenticated provenance file and the exact retained originals.
/// The inventory consists of the four named files in the supplied directory.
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
    if !semver::Version::parse(&provenance.version).is_ok_and(|version| version.build.is_empty())
        || !hex_digest(&provenance.revision, 40)
    {
        return Err("Rust runtime provenance requires an exact Rust release and commit".into());
    }
    check_source_url(&provenance.source.repository)?;
    match (
        provenance.source.archive_url.as_deref(),
        provenance.source.archive_sha256.as_deref(),
    ) {
        (None, None) => (),
        (Some(url), Some(digest)) if url.starts_with("https://") && hex_digest(digest, 64) => {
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
    if records.library.bytes == 0 || !hex_digest(&records.library.sha256, 64) {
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
pub struct CompilerEvidence {
    version: String,
    revision: String,
    sysroot: PathBuf,
    report: String,
}

impl CompilerEvidence {
    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub fn banner(&self) -> &str {
        self.report
            .lines()
            .next()
            .expect("verified compiler banner")
    }

    pub fn sysroot(&self) -> &Path {
        &self.sysroot
    }

    pub fn report(&self) -> &str {
        &self.report
    }
}

#[derive(Debug)]
pub struct RuntimeNotices {
    compiler: CompilerEvidence,
    files: NoticeFiles,
}

impl RuntimeNotices {
    pub fn compiler(&self) -> &CompilerEvidence {
        &self.compiler
    }

    pub fn files(&self) -> &NoticeFiles {
        &self.files
    }

    pub fn into_files(self) -> NoticeFiles {
        self.files
    }
}

fn compiler_text(
    root: &Path,
    rustc: &Path,
    args: [&str; 2],
    environment: Option<&BTreeMap<OsString, OsString>>,
) -> Result<String> {
    let mut command = Command::new(rustc);
    if let Some(environment) = environment {
        command.env_clear().envs(environment);
    }
    let output = command
        .current_dir(root)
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
    let mut values = report.lines().filter_map(|line| line.strip_prefix(field));
    let value = values
        .next()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("Rust compiler did not report {field}"))?;
    if values.next().is_some() {
        return Err(format!("Rust compiler reported duplicate {field}").into());
    }
    Ok(value)
}

/// Capture notices from the trusted Rust compiler and consume the retained originals.
///
/// Explicit compiler paths such as `./bin/rustc` are joined to the build directory `root`.
/// Bare names use the platform's executable search rules. `None` for `environment`
/// inherits the current environment. Prefer an absolute compiler path when supplying
/// an environment for a separate build directory, especially on Windows, where
/// relative `PATH` entries and fallback searches can use the calling process's
/// working directory and `PATH`.
pub fn capture_runtime(
    root: &Path,
    rustc: &OsStr,
    retained: RetainedRuntimeNotices,
    environment: Option<&BTreeMap<OsString, OsString>>,
) -> Result<RuntimeNotices> {
    let root = root.canonicalize().map_err(|error| {
        format!(
            "Cannot resolve Rust compiler working directory {}: {error}",
            root.display()
        )
    })?;
    let rustc = Path::new(rustc);
    // Resolve explicit relative executable paths before changing the child directory.
    let rustc = if rustc.file_name() != Some(rustc.as_os_str()) {
        root.join(rustc)
    } else {
        rustc.to_owned()
    };

    let report = compiler_text(&root, &rustc, ["--version", "--verbose"], environment)?
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let version = compiler_field(&report, "release: ")?;
    let revision = compiler_field(&report, "commit-hash: ")?;
    compiler_field(&report, "host: ")?;
    if version != retained.version() || revision != retained.revision() {
        return Err("Rust compiler differs from the retained notice release and commit".into());
    }
    let banner = report
        .lines()
        .next()
        .ok_or("Rust compiler did not report its identity")?;
    if !banner.starts_with(&format!("rustc {version} ")) {
        return Err("Rust compiler banner differs from the detected release".into());
    }
    let sysroot_text = compiler_text(&root, &rustc, ["--print", "sysroot"], environment)?;
    let sysroot = PathBuf::from(strip_output_newline(&sysroot_text));
    if !sysroot.is_absolute() {
        return Err("Rust compiler did not report an installed absolute sysroot".into());
    }
    let path = sysroot.join("share/doc/rust").join(LIBRARY_NOTICE);
    // Toolchain installations can link to shared documentation. Verify the
    // resolved original against the caller's exact retained digest.
    let path = path.canonicalize().map_err(|error| {
        format!(
            "Cannot resolve Rust library notice {}: {error}",
            path.display()
        )
    })?;
    let notice = read_regular(&path, retained.library_notice_size())?;
    retained.verify_library_notice(&notice)?;
    let mut files = retained.files;
    files.insert(LIBRARY_NOTICE.into(), notice);

    Ok(RuntimeNotices {
        compiler: CompilerEvidence {
            version: version.into(),
            revision: revision.into(),
            sysroot,
            report,
        },
        files,
    })
}
