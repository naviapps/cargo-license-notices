use crate::{Result, check_relative_path};
use std::borrow::Cow;

/// Interpret native path separators in a Cargo manifest reference.
pub(crate) fn manifest_reference(path: &str) -> Cow<'_, str> {
    #[cfg(windows)]
    if path.contains('\\') {
        return Cow::Owned(path.replace('\\', "/"));
    }
    Cow::Borrowed(path)
}

/// Words that mark a notice at the start or end of a file name.
const NOTICE_WORDS: &[&str] = &[
    "license",
    "licenses",
    "licence",
    "licences",
    "unlicense",
    "copying",
    "copyright",
    "copyrights",
    "notice",
    "notices",
    "patent",
    "patents",
    "legal",
    "author",
    "authors",
    "credits",
    "attribution",
    "attributions",
    "acknowledgment",
    "acknowledgments",
    "acknowledgement",
    "acknowledgements",
    "thirdparty",
    "thirdpartynotice",
    "thirdpartynotices",
    "thirdpartylicense",
    "thirdpartylicenses",
    "thirdpartylicence",
    "thirdpartylicences",
];

/// Licenses whose texts are often named after them, such as `OFL.txt` or `GPLv2`.
const LICENSE_NAMES: &[&str] = &[
    "agpl", "apache", "bsd", "bsl", "cc0", "cddl", "edl", "epl", "ftl", "gpl", "isc", "lgpl",
    "mit", "mpl", "ofl", "ufl", "zlib",
];

const TEXT_EXTENSIONS: &[&str] = &[
    "", "adoc", "asciidoc", "htm", "html", "markdown", "md", "org", "pdf", "rst", "rtf", "text",
    "txt",
];

/// Code, data and backups that can share a notice's name. Any other extension
/// counts as a document, since missing a notice is worse than an extra file.
const OTHER_EXTENSIONS: &[&str] = &[
    "backup", "bak", "bash", "bat", "bin", "c", "cc", "cfg", "class", "cmake", "conf", "config",
    "cpp", "cs", "css", "csv", "diff", "dll", "dylib", "fish", "go", "gradle", "h", "hpp", "ini",
    "java", "jpeg", "jpg", "js", "json", "json5", "jsx", "kt", "lock", "lua", "m", "mjs", "orig",
    "patch", "php", "pl", "plist", "pm", "png", "ps1", "py", "rb", "rs", "s", "scala", "sh", "so",
    "sql", "svg", "swift", "t", "temp", "tmp", "toml", "ts", "tsx", "wasm", "webp", "xml", "yaml",
    "yml", "zig",
];

pub(crate) fn is_notice_path(path: &str, include_nested: bool) -> bool {
    let (directory, name) = path.rsplit_once('/').unwrap_or(("", path));
    let name = name.to_ascii_lowercase();
    ((directory.is_empty() || include_nested) && is_notice_name(&name))
        || (is_licenses_directory(directory, include_nested) && document_extension(&name).is_some())
}

/// Whether every document directly under a directory is a notice, as in `LICENSES`.
pub(crate) fn is_licenses_directory(path: &str, include_nested: bool) -> bool {
    let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
    let name = name.to_ascii_lowercase();
    let is_license = |word| matches!(word, "license" | "licenses" | "licence" | "licences");
    (parent.is_empty() || include_nested)
        && (name.split(is_separator).next().is_some_and(is_license)
            || name.rsplit(is_separator).next().is_some_and(is_license))
}

/// Expects a lowercase name.
fn is_notice_name(name: &str) -> bool {
    let Some(extension) = document_extension(name) else {
        return false;
    };
    let stem = name
        .strip_suffix(extension)
        .and_then(|stem| stem.strip_suffix('.'))
        .unwrap_or(name);
    let words: Vec<_> = stem
        .split(is_separator)
        .map(without_version)
        .filter(|word| !word.is_empty())
        .collect();
    let at_edge = |marks: &[&str]| {
        [words.first(), words.last()]
            .into_iter()
            .flatten()
            .any(|word| marks.contains(word))
    };
    at_edge(NOTICE_WORDS)
        || extension
            .rsplit(is_separator)
            .next()
            .is_some_and(|word| NOTICE_WORDS.contains(&without_version(word)))
        || words.starts_with(&["third", "party"])
        || (at_edge(LICENSE_NAMES)
            && (TEXT_EXTENSIONS.contains(&extension)
                || extension.starts_with(|character: char| character.is_ascii_digit())))
}

/// The extension of a visible document, which is empty for a name without one.
fn document_extension(name: &str) -> Option<&str> {
    if name.is_empty() || name.starts_with('.') || name.ends_with(is_separator) {
        return None;
    }
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    (!OTHER_EXTENSIONS.contains(&extension)).then_some(extension)
}

fn is_separator(character: char) -> bool {
    matches!(character, '-' | '_' | '.' | ' ')
}

/// Remove a version from names such as `copying3` and `gplv2`.
fn without_version(word: &str) -> &str {
    let name = word.trim_end_matches(|character: char| character.is_ascii_digit());
    if name.len() < word.len() {
        name.strip_suffix('v').unwrap_or(name)
    } else {
        word
    }
}

/// Resolve a manifest path relative to a directory within a source tree.
pub(crate) fn resolve_path(directory: &str, path: &str) -> Result<String> {
    if path.is_empty() || path.starts_with('/') || path.contains(['\\', ':']) {
        return Err(format!("Invalid license-file path: {path:?}").into());
    }
    let mut parts: Vec<_> = directory
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    for part in path.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                parts
                    .pop()
                    .ok_or("License-file is outside its source tree")?;
            }
            _ => parts.push(part),
        }
    }
    let path = parts.join("/");
    check_relative_path(&path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_conventional_notice_files_and_reuse_texts() {
        for name in [
            "LICENSE",
            "LICENCE",
            "UNLICENSE",
            "COPYING2",
            "COPYING3",
            "COPYING3.LIB",
            "COPYING.LESSER",
            "COPYING.LIB",
            "LICENSE.BSD-3-Clause",
            "LICENSE.BSL",
            "licence.bsl",
            "license.bsl-1",
            "LICENSE.BSL-1.0",
            "LICENSE.EPL",
            "LICENSE.CDDL",
            "LICENSE.leveldb",
            "LICENSE.unicode",
            "license.unicode",
            "License.Unicode-DFS-2016",
            "LICENCE.example-vendor",
            "LICENCE.OFL",
            "LICENSE.EPL-2.0",
            "LICENSE-MIT",
            "license_apache.txt",
            "license.mit",
            "license-apache-2.0",
            "LICENSE-Apache-2.0_WITH_LLVM-exception",
            "NoTiCe.md",
            "NOTICES.md",
            "COPYRIGHT-2025",
            "THIRD_PARTY",
            "THIRD-PARTY-NOTICES.txt",
            "Third Party Licenses.md",
            "THIRDPARTY.txt",
            "ThirdPartyNotices.txt",
            "ThirdPartyLicenses.txt",
            "ThirdPartyLicence.md",
            "ThirdPartyNotice",
            "AUTHORS",
            "AUTHORS.md",
            "Attribution.txt",
            "ATTRIBUTIONS",
            "PATENTS",
            "Patent.txt",
            "ACKNOWLEDGEMENTS.md",
            "Acknowledgments.txt",
            "FiraSans-LICENSE.txt",
            "font-LICENSE",
            "font.LICENSE",
            "SourceCodePro-LICENSE.txt",
            "SourceSerif4-LICENSE.md",
            "noto-sans-kr-v13-korean-regular-LICENSE.txt",
            "libfoo-COPYRIGHT",
            "libfoo-NOTICE.md",
            "LICENSES/Apache-2.0.txt",
            "LICENSES/MIT",
            "LICENSES/BSL-1.0",
            "LICENSES/GPL-2.0-or-later",
            "COPYINGv3",
            "Roboto-2.138-LICENSE",
            "GPL-2.0-or-later",
            "font-LICENSE.BSD-3-Clause",
            "COPYING.GPLv2",
            "COPYING.LESSERv3",
            "license.leveldb",
            "LEGAL.md",
            "CREDITS",
            "OFL.txt",
            "RedHatMono-OFL.txt",
            "GPLv2.TXT",
            "MPL-2.0.txt",
            "LGPL-3.0-or-later.txt",
            "Apache-2.0",
            "epl-v20",
            "MIT",
            "LICENSE-THIRD-PARTY/fast-hex",
        ] {
            assert!(is_notice_path(name, false), "{name}");
            assert!(is_notice_path(name, true), "{name}");
            let nested = format!("vendor/{name}");
            assert!(!is_notice_path(&nested, false), "{nested}");
            assert!(is_notice_path(&nested, true), "{nested}");
        }
    }

    #[test]
    fn rejects_source_names_and_arbitrary_prefix_matches() {
        for path in [
            "src/copying.rs",
            "src/tests/copying.rs",
            "src/copying3.rs",
            "license_checker.rs",
            "notices.py",
            "COPYRIGHT.c",
            "copyingtests",
            "licensee.txt",
            "noticesomething.md",
            "THIRD_PARTY.rs",
            "THIRD-PARTY-NOTICES.js",
            "ThirdPartyNotices.rs",
            "ThirdPartyLicenses.js",
            "ThirdPartyNoticesGenerator.md",
            "ThirdPartyLicensee.txt",
            "third_partying.md",
            "src/third_party.rs",
            "authors.py",
            "authorslist.md",
            "attribution.c",
            "attributional.md",
            "src/patents.rs",
            "acknowledgements.py",
            "src/custom-license.rs",
            "license_classifier.c",
            "src/LICENSE.rs",
            "src/LICENSE.swift",
            "LICENSE.JSON",
            "LICENCE.toml",
            "LICENSE.lock",
            "LICENSE.dylib",
            "LICENSE.wasm",
            "LICENSE.tmp",
            "LICENSE.backup",
            "LICENSE.leveldb.swift",
            "license.bsl.rs",
            "LICENSE.unicode.json",
            "LICENSE.vendor_",
            "LICENSE.EPL.rs",
            "LICENSE.CDDL.py",
            "LICENSE.OFL.c",
            "font-licensee.txt",
            "font-LICENSE.tmp",
            "font.LICENSE.rs",
            ".font.LICENSE",
            "font-license-check.md",
            "licensee-guide.txt",
            "LICENSES/code.rs",
            "LICENSES/.DS_Store",
            "LICENSES/nested/example.txt",
            "src/mit.rs",
            "mit.dat",
            "bsd_socket.txt.c",
        ] {
            assert!(!is_notice_path(path, true), "{path}");
            assert!(!is_notice_path(path, false), "{path}");
        }
    }
}
