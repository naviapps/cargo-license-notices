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

pub(crate) fn is_notice_path(path: &str, include_nested: bool) -> bool {
    let (directory, name) = path.rsplit_once('/').unwrap_or(("", path));
    if (directory.is_empty() || include_nested) && is_notice_basename(name) {
        return true;
    }
    // REUSE keeps individual license texts under LICENSES/ by SPDX identifier.
    is_licenses_directory(directory, include_nested) && is_document_name(&name.to_ascii_lowercase())
}

pub(crate) fn is_licenses_directory(path: &str, include_nested: bool) -> bool {
    let name = if include_nested {
        path.rsplit('/').next().unwrap_or_default()
    } else {
        path
    };
    name.eq_ignore_ascii_case("LICENSES")
}

fn is_notice_basename(name: &str) -> bool {
    if is_vendor_license(name) {
        return true;
    }
    let name = name.to_ascii_lowercase();
    let word = name.split(['-', '_', '.', ' ']).next().unwrap_or(&name);
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name.as_str(), ""));
    let suffix = stem.rsplit(['-', '_', '.', ' ']).next().unwrap_or(stem);
    let third_party = ["third-party", "third_party", "third party"]
        .into_iter()
        .any(|prefix| {
            name.strip_prefix(prefix)
                .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with(['-', '_', '.', ' ']))
        });
    let legal_marker = |word| {
        matches!(
            word,
            "license"
                | "licenses"
                | "licence"
                | "licences"
                | "unlicense"
                | "copying"
                | "copying2"
                | "copying3"
                | "notice"
                | "notices"
                | "copyright"
                | "copyrights"
                | "patent"
                | "patents"
        )
    };
    let dotted_marker = legal_marker(extension)
        && !stem.is_empty()
        && !stem.starts_with('.')
        && !stem.ends_with(['.', ' ', '-', '_']);
    dotted_marker
        || (legal_marker(word)
            || legal_marker(suffix)
            || third_party
            || matches!(
                word,
                "author"
                    | "authors"
                    | "attribution"
                    | "attributions"
                    | "thirdparty"
                    | "thirdpartynotice"
                    | "thirdpartynotices"
                    | "thirdpartylicense"
                    | "thirdpartylicenses"
                    | "thirdpartylicence"
                    | "thirdpartylicences"
                    | "acknowledgment"
                    | "acknowledgments"
                    | "acknowledgement"
                    | "acknowledgements"
            ))
            && is_document_name(&name)
}

fn is_vendor_license(name: &str) -> bool {
    let Some((marker, vendor)) = name.split_once('.') else {
        return false;
    };
    // A single vendor identifier after an uppercase license marker can be a
    // notice without a conventional document extension.
    matches!(marker, "LICENSE" | "LICENCE")
        && vendor.len() >= 4
        && vendor.starts_with(|c: char| c.is_ascii_alphanumeric())
        && vendor.ends_with(|c: char| c.is_ascii_alphanumeric())
        && vendor
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && ![
            "backup", "bash", "binary", "cache", "class", "cmake", "conf", "config", "csproj",
            "diff", "dylib", "fish", "gradle", "groovy", "java", "jpeg", "json", "json5", "kotlin",
            "lock", "luau", "ninja", "orig", "patch", "perl", "plist", "psm1", "scala", "swift",
            "temp", "tiff", "toml", "wasm", "webp", "yaml",
        ]
        .contains(&vendor.to_ascii_lowercase().as_str())
}

fn is_document_name(name: &str) -> bool {
    if name.is_empty() || name.starts_with('.') || name.ends_with(['.', ' ', '-', '_']) {
        return false;
    }
    name.rsplit_once('.').is_none_or(|(_, extension)| {
        matches!(
            extension,
            "txt"
                | "text"
                | "md"
                | "markdown"
                | "rst"
                | "adoc"
                | "asciidoc"
                | "html"
                | "htm"
                | "rtf"
                | "pdf"
                | "org"
        ) || matches!(
            extension.split(['-', '_']).next().unwrap_or(extension),
            "mit"
                | "apache"
                | "bsd"
                | "bsl"
                | "gpl"
                | "lgpl"
                | "agpl"
                | "mpl"
                | "epl"
                | "cddl"
                | "ofl"
                | "isc"
                | "zlib"
                | "unicode"
                | "cc0"
                | "lesser"
                | "lib"
                | "runtime"
        ) || (extension.starts_with(|c: char| c.is_ascii_digit())
            && extension
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
    })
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
            "COPYING33.txt",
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
            "license.leveldb",
            "license.bsl.rs",
            "LICENSE.unicode.json",
            "LICENSE._vendor",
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
            "LICENSES/nested/MIT.txt",
        ] {
            assert!(!is_notice_path(path, true), "{path}");
            assert!(!is_notice_path(path, false), "{path}");
        }
    }
}
