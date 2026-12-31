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

fn path_keys(path: &str) -> [String; 2] {
    // Canonical case folding accounts for decomposed filenames on macOS.
    // Track Windows uppercase comparisons separately to cover their case pairs.
    [
        path.nfd().default_case_fold().nfd().collect(),
        path.to_uppercase(),
    ]
}

pub(crate) fn parent_paths(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/')
        .map(|(position, _)| &path[..position])
}

/// Check that relative file paths are portable and do not collide by case, Unicode
/// normalization or by being both a file and a directory.
pub(crate) fn check_output_paths<'a>(paths: impl IntoIterator<Item = &'a str>) -> Result<()> {
    let mut aliases = [BTreeMap::new(), BTreeMap::new()];
    let mut directories = BTreeSet::new();
    for relative in paths {
        check_portable_path(relative)?;
        for (path, is_directory) in parent_paths(relative)
            .map(|path| (path, true))
            .chain([(relative, false)])
        {
            if is_directory && !directories.insert(path) {
                continue;
            }
            for (previous, key) in aliases.iter_mut().zip(path_keys(path)) {
                if let Some(previous) = previous.insert(key, path) {
                    return Err(
                        format!("Notice output paths conflict: {previous:?} and {path:?}").into(),
                    );
                }
            }
        }
    }
    Ok(())
}

/// Write files into a new directory that appears only when it is complete.
/// Expects paths that [`check_output_paths`] accepts.
pub(crate) fn write_files(output: &Path, notices: &NoticeFiles) -> Result<()> {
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
    let directories: BTreeSet<_> = notices.keys().flat_map(|path| parent_paths(path)).collect();
    for directory in directories {
        fs::create_dir(stage.path().join(directory))?;
    }
    for (relative, bytes) in notices {
        fs::File::create_new(stage.path().join(relative))?.write_all(bytes)?;
    }
    rename_new_directory(stage.path(), &output).map_err(|error| {
        format!(
            "Cannot publish notice output directory {}: {error}",
            output.display()
        )
    })?;
    let _ = stage.keep();
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_new_directory(source: &Path, destination: &Path) -> io::Result<()> {
    use rustix::{
        fs::{CWD, RenameFlags, renameat_with},
        io::Errno,
    };

    match renameat_with(CWD, source, CWD, destination, RenameFlags::NOREPLACE) {
        // Some network and FUSE file systems do not support rename flags.
        Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP) => {
            rename_over_reserved_directory(source, destination)
        }
        result => Ok(result?),
    }
}

/// Reserve the destination, then rename over it. POSIX replaces only an empty
/// directory, so this cannot discard files that appear in between.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_over_reserved_directory(source: &Path, destination: &Path) -> io::Result<()> {
    fs::create_dir(destination)?;
    fs::rename(source, destination).inspect_err(|_| {
        let _ = fs::remove_dir(destination);
    })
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
            return Err(format!("Notice output path is not portable: {path:?}").into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_is_portable_and_does_not_overwrite_existing_files() {
        assert!(check_output_paths(["a/b/NOTICE", "a/b/LICENSE"]).is_ok());
        let long = "a".repeat(256);
        for path in [
            "../LICENSE",
            "aux.txt/LICENSE",
            "a./LICENSE",
            "a?",
            "COM1",
            &long,
        ] {
            assert!(check_output_paths([path]).is_err(), "{path}");
        }
        for paths in [
            ["a/NOTICE", "A/license"],
            ["notice", "notice/file"],
            ["notice", "NOTICE/file"],
            ["LICENSE", "LICENSE"],
            ["café/LICENSE", "cafe\u{301}/NOTICE"],
            // Older normalization tables miss these combining mark reorderings.
            ["x\u{301}\u{8e3}", "x\u{8e3}\u{301}"],
            ["x\u{301}\u{1abf}", "x\u{1abf}\u{301}"],
            ["Straße", "STRAẞE"],
            ["i/NOTICE", "ı/terms"],
        ] {
            assert!(check_output_paths(paths).is_err(), "{paths:?}");
            assert!(
                check_output_paths(paths.into_iter().rev()).is_err(),
                "{paths:?}"
            );
        }
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("notices");
        let files = NoticeFiles::from([("LICENSE".into(), b"original".to_vec())]);
        write_files(&output, &files).unwrap();
        assert!(write_files(&output, &NoticeFiles::new()).is_err());
        assert_eq!(fs::read(output.join("LICENSE")).unwrap(), b"original");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn fallback_rename_never_replaces_existing_output() {
        let temp = tempfile::tempdir().unwrap();
        let [source, output] = ["stage", "notices"].map(|name| temp.path().join(name));
        fs::create_dir(&source).unwrap();
        fs::write(source.join("LICENSE"), b"original").unwrap();
        rename_over_reserved_directory(&source, &output).unwrap();
        assert_eq!(fs::read(output.join("LICENSE")).unwrap(), b"original");
        assert!(!source.exists());

        fs::create_dir(&source).unwrap();
        assert!(rename_over_reserved_directory(&source, &output).is_err());
        assert_eq!(fs::read(output.join("LICENSE")).unwrap(), b"original");
    }
}
