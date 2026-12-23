use crate::{Result, check_relative_path};
use caseless::Caseless;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::Path,
};
use unicode_normalization::UnicodeNormalization;

/// File bytes keyed by relative output path.
pub type NoticeFiles = BTreeMap<String, Vec<u8>>;

/// Verify portable relative file paths, including Unicode, case and file/directory collisions.
pub fn validate_output_paths<'a>(paths: impl IntoIterator<Item = &'a str>) -> Result<()> {
    directories(paths).map(drop)
}

fn path_keys(path: &str) -> [String; 2] {
    // Canonical case folding accounts for decomposed filenames on macOS.
    // Track Windows uppercase comparisons separately to cover their case pairs.
    [
        path.nfd().default_case_fold().nfd().collect(),
        path.to_uppercase(),
    ]
}

fn parent_paths(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/')
        .map(|(position, _)| &path[..position])
}

fn directories<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<BTreeSet<&'a str>> {
    let mut aliases = [BTreeMap::new(), BTreeMap::new()];
    let mut directories = BTreeSet::new();
    for relative in names {
        check_portable_path(relative)
            .map_err(|error| format!("Unsafe notice output path: {relative:?}: {error}"))?;
        for (path, is_directory) in parent_paths(relative)
            .map(|path| (path, true))
            .chain([(relative, false)])
        {
            if is_directory && !directories.insert(path) {
                continue;
            }
            for (paths, key) in aliases.iter_mut().zip(path_keys(path)) {
                if let Some(previous) = paths.insert(key, path) {
                    return Err(
                        format!("Notice output paths conflict: {previous:?} and {path:?}").into(),
                    );
                }
            }
        }
    }
    Ok(directories)
}

/// Publish original files into a new directory atomically after path validation.
pub fn write_files(output: &Path, notices: &NoticeFiles) -> Result<()> {
    let directories = directories(notices.keys().map(String::as_str))?;
    let output = std::path::absolute(output)?;
    let name = output
        .file_name()
        .ok_or("Select a new notice output directory")?;
    let parent = output.parent().ok_or("Missing notice output parent")?;
    fs::create_dir_all(parent).map_err(|error| {
        format!(
            "Cannot create notice output parent {}: {error}",
            parent.display()
        )
    })?;
    let parent = parent.canonicalize()?;
    let output = parent.join(name);
    match output.symlink_metadata() {
        Ok(_) => {
            return Err(format!(
                "Notice output directory already exists: {}",
                output.display()
            )
            .into());
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let stage = tempfile::Builder::new()
        .prefix(".license-notices-")
        .tempdir_in(parent)?;
    for directory in directories {
        fs::create_dir(stage.path().join(directory))?;
    }
    for (relative, bytes) in notices {
        fs::File::create_new(stage.path().join(relative))?.write_all(bytes)?;
    }
    rename_new_directory(stage.path(), &output)?;
    let _ = stage.keep();
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_new_directory(source: &Path, destination: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};

    renameat_with(CWD, source, CWD, destination, RenameFlags::NOREPLACE)?;
    Ok(())
}

#[cfg(windows)]
fn rename_new_directory(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    let source: Vec<_> = source.as_os_str().encode_wide().chain([0]).collect();
    let destination: Vec<_> = destination.as_os_str().encode_wide().chain([0]).collect();
    // Both paths are NUL-terminated. No flags permit replacement or copying.
    if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), 0) } != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn rename_new_directory(_source: &Path, _destination: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Atomic notice output is unavailable on this host",
    ))
}

fn check_portable_path(path: &str) -> Result<()> {
    check_relative_path(path)?;
    for part in path.split('/') {
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end_matches(' ')
            .to_ascii_uppercase();
        let port = stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"));
        if part.len() > 255
            || part.ends_with(['.', ' '])
            || part.contains(['<', '>', '"', '|', '?', '*'])
            || matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            )
            || matches!(
                port,
                Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
            )
        {
            return Err("Unsafe portable notice path".into());
        }
    }
    Ok(())
}
