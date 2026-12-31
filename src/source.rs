use crate::Result;
use percent_encoding::percent_decode_str;
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    fs::{File, Metadata},
    io::Read,
    path::Path,
};
use url::{Position, Url};

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Strip a command's line terminator without changing a reported path.
pub(crate) fn strip_output_newline(output: &str) -> &str {
    #[cfg(windows)]
    if let Some(line) = output.strip_suffix("\r\n") {
        return line;
    }
    output.strip_suffix('\n').unwrap_or(output)
}

pub(crate) fn is_hex_digest(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn is_git_revision(value: &str) -> bool {
    is_hex_digest(value, 40) || is_hex_digest(value, 64)
}

pub(crate) fn check_relative_path(path: &str) -> Result<()> {
    if path.split('/').any(|part| {
        part.is_empty()
            || matches!(part, "." | "..")
            || part.contains(['\\', ':'])
            || part.chars().any(char::is_control)
    }) {
        return Err(format!("Unsafe relative notice path: {path:?}").into());
    }
    Ok(())
}

fn source_url(source: &str) -> (&str, &str) {
    ["registry+", "sparse+", "git+"]
        .into_iter()
        .find_map(|prefix| source.strip_prefix(prefix).map(|url| (prefix, url)))
        .unwrap_or(("", source))
}

fn parse_url(source: &str) -> Result<Url> {
    Url::parse(source)
        .ok()
        .filter(|url| !url.cannot_be_a_base())
        .ok_or_else(|| "Expected a URL source".into())
}

/// Require a credential-free source URL without a reference or revision.
pub(crate) fn check_source_url(source: &str) -> Result<()> {
    let (prefix, source) = source_url(source);
    let url = parse_url(source)?;
    let scheme = url.scheme();
    let ssh = matches!(scheme, "ssh" | "git+ssh" | "ssh+git");
    let valid_scheme = if prefix == "sparse+" {
        matches!(scheme, "https" | "http")
    } else {
        ssh || matches!(scheme, "https" | "http" | "file" | "git")
    };
    let username = percent_decode_str(url.username()).decode_utf8()?;
    let valid = source.contains("://")
        && valid_scheme
        && (url.has_host() || scheme == "file")
        && !source
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '\\')
        && url.password().is_none()
        && (username.is_empty()
            || (ssh
                && !username
                    .chars()
                    .any(|ch| ch.is_whitespace() || ch.is_control() || matches!(ch, ':' | '\\'))))
        && url.query().is_none()
        && url.fragment().is_none();
    if !valid {
        return Err("Notice sources require credential-free URLs".into());
    }
    Ok(())
}

struct GitSource<'a> {
    url: &'a str,
    reference: Option<(&'a str, Cow<'a, str>)>,
    revision: &'a str,
}

fn git_source_parts(source: &str, version: u32) -> Result<GitSource<'_>> {
    let (url, revision) = source
        .rsplit_once('#')
        .ok_or("Missing locked Git revision")?;
    let Some((base, query)) = url.split_once('?') else {
        return Ok(GitSource {
            url,
            reference: None,
            revision,
        });
    };
    let (kind, value) = query
        .split_once('=')
        .filter(|(kind, value)| {
            matches!(*kind, "rev" | "tag" | "branch" | "ref") && !value.is_empty()
        })
        .ok_or("Invalid locked Git reference")?;
    // Cargo accepts the older reference spelling as a branch.
    let kind = if kind == "ref" { "branch" } else { kind };
    // V3 uses the literal reference value, which may include URL delimiters.
    // V4 encodes that value as a single URL query field.
    let value = if version == 4 {
        if value.contains(['&', '#', '\\']) || value.chars().any(char::is_whitespace) {
            return Err("Invalid locked Git reference".into());
        }
        let encoded = value.replace('+', " ");
        Cow::Owned(percent_decode_str(&encoded).decode_utf8()?.into_owned())
    } else {
        Cow::Borrowed(value)
    };
    if value.chars().any(char::is_control) {
        return Err("Invalid locked Git reference".into());
    }
    Ok(GitSource {
        url: base,
        reference: Some((kind, value)),
        revision,
    })
}

/// Validate the source URL separately from the reference display and commit ID.
pub(crate) fn check_locked_source_url(source: &str, version: u32) -> Result<()> {
    let base = if source.starts_with("git+") {
        git_source_parts(source, version)?.url
    } else {
        source
    };
    check_source_url(base)
}

/// Match Cargo's CanonicalUrl rules for Git repositories and Git index URLs.
/// Sparse registry identities are handled separately without normalization.
fn canonical_git_url(source: &str) -> Result<Url> {
    let mut url = parse_url(source)?;
    if url.path().ends_with('/') {
        url.path_segments_mut()
            .map_err(|_| "Invalid Git source URL")?
            .pop_if_empty();
    }
    if !url.scheme().contains('+') {
        if url.host_str() == Some("github.com") {
            url = parse_url(&format!("https{}", &url[Position::AfterScheme..]))?;
            let path = url.path().to_lowercase();
            url.set_path(&path);
        }
        if url.path().ends_with(".git") {
            let last = url
                .path_segments()
                .and_then(|mut segments| segments.next_back())
                .and_then(|segment| segment.strip_suffix(".git"))
                .ok_or("Invalid Git source URL")?
                .to_owned();
            url.path_segments_mut()
                .map_err(|_| "Invalid Git source URL")?
                .pop()
                .push(&last);
        }
    }
    Ok(url)
}

/// Compare Cargo sources by their repository, reference and revision. Keep the
/// lockfile source spelling for inventory and supplement identities.
pub(crate) fn comparison_source(source: &str, version: u32) -> Result<String> {
    let (prefix, url) = source_url(source);
    match prefix {
        "git+" => {
            let GitSource {
                url,
                reference,
                revision,
            } = git_source_parts(url, version)?;
            let url = canonical_git_url(url)?;
            Ok(match reference {
                Some((kind, value)) => format!("git+{url}?{kind}={value}#{revision}"),
                None => format!("git+{url}#{revision}"),
            })
        }
        "registry+" => Ok(format!("registry+{}", canonical_git_url(url)?)),
        _ => Ok(source.to_owned()),
    }
}

pub(crate) fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_type().is_symlink() || metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

pub(crate) fn read_regular(path: &Path, maximum: u64) -> Result<Vec<u8>> {
    let read_error = |error| format!("Cannot read notice file {}: {error}", path.display());
    let metadata = path.symlink_metadata().map_err(read_error)?;
    if !metadata.is_file() || is_link(&metadata) {
        return Err(format!("Expected a regular file: {}", path.display()).into());
    }
    if metadata.len() > maximum {
        return Err(format!(
            "File exceeds the expected {maximum} bytes: {}",
            path.display()
        )
        .into());
    }
    let file = File::open(path).map_err(read_error)?;
    let opened = file.metadata().map_err(read_error)?;
    if !opened.is_file() || is_link(&opened) || opened.len() != metadata.len() {
        return Err(format!("File changed during read: {}", path.display()).into());
    }
    let mut contents = Vec::new();
    file.take(metadata.len().saturating_add(1))
        .read_to_end(&mut contents)
        .map_err(read_error)?;
    if contents.len() as u64 != metadata.len() {
        return Err(format!("File changed during read: {}", path.display()).into());
    }
    Ok(contents)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_cargos_git_reference_display() {
        for (reference, display) in [
            ("branch=topic%2Ffix%2Bq", "branch=topic/fix+q"),
            ("branch=topic%252Ffix%2Bq", "branch=topic%2Ffix+q"),
            ("tag=release%2Fv1%23b", "tag=release/v1#b"),
            (
                "rev=refs%2Fheads%2F%26foo%3D%E3%83%90%E3%83%BC",
                "rev=refs/heads/&foo=バー",
            ),
            ("rev=%3A%2Fcommit+message", "rev=:/commit message"),
        ] {
            let locked = format!("git+git://example.invalid/repo?{reference}#commit");
            let expected = format!("git+git://example.invalid/repo?{display}#commit");
            assert_eq!(comparison_source(&locked, 4).unwrap(), expected);
            check_locked_source_url(&locked, 4).unwrap();
            assert_eq!(comparison_source(&expected, 3).unwrap(), expected);
            check_locked_source_url(&expected, 3).unwrap();
        }
    }

    #[test]
    fn compares_canonical_repository_urls() {
        for (left, right) in [
            (
                "git+https://github.com/OWNER/DEP.git?branch=topic%2Ffix#commit",
                "git+https://github.com/owner/dep?branch=topic/fix#commit",
            ),
            (
                "git+ssh://github.com:443/OWNER/DEP.git#commit",
                "git+https://github.com/owner/dep#commit",
            ),
            (
                "git+https://example.invalid:443/owner/dep/#commit",
                "git+https://example.invalid/owner/dep.git#commit",
            ),
            (
                "registry+git://example.invalid/index.git",
                "registry+git://example.invalid/index/",
            ),
        ] {
            assert_eq!(
                comparison_source(left, 4).unwrap(),
                comparison_source(right, 3).unwrap()
            );
        }
        for (left, right) in [
            (
                "git+https://example.invalid/owner/dep#commit",
                "git+https://example.invalid/other/dep#commit",
            ),
            (
                "git+https://github.com/owner/dep?branch=main#commit",
                "git+https://github.com/owner/dep?branch=other#commit",
            ),
            (
                "git+https://github.com/owner/dep#commit",
                "git+https://github.com/owner/dep#other",
            ),
            (
                "sparse+https://example.invalid/index",
                "sparse+https://example.invalid/index/",
            ),
        ] {
            assert_ne!(
                comparison_source(left, 4).unwrap(),
                comparison_source(right, 4).unwrap()
            );
        }
    }

    #[test]
    fn requires_credential_free_sources() {
        for source in [
            "git+ssh://git%2Bbot@example.invalid/dep#commit",
            "git+ssh://git%2Dbot@example.invalid/dep#commit",
            "registry+git://example.invalid/index",
            "sparse+https://example.invalid/index/",
        ] {
            check_locked_source_url(source, 4).unwrap();
        }
        for source in [
            "git+https://user:secret@example.invalid/repo#commit",
            "git+git://user@example.invalid/repo#commit",
            "git+ssh://git:secret@example.invalid/dep#commit",
            "git+ssh://git%3Asecret@example.invalid/dep#commit",
            "git+ssh://git%00@example.invalid/dep#commit",
            "git+https://example.invalid/repo?branch=foo&tag=bar#commit",
            "registry+https://example.invalid/index?secret=token",
            "sparse+git://example.invalid/index/",
        ] {
            assert!(check_locked_source_url(source, 4).is_err());
        }
    }

    #[test]
    fn accepts_native_ssh_transport_aliases() {
        let revision = "1234567890123456789012345678901234567890";
        for scheme in ["git+ssh", "ssh+git"] {
            let url = format!("git+{scheme}://git%2Bbot@example.invalid/Owner/dep.git");
            let locked = format!("{url}?branch=topic%2Ffix#{revision}");
            let display = format!("{url}?branch=topic/fix#{revision}");
            check_locked_source_url(&locked, 4).unwrap();
            check_locked_source_url(&display, 3).unwrap();
            assert_eq!(comparison_source(&locked, 4).unwrap(), display);
            assert_eq!(comparison_source(&display, 3).unwrap(), display);

            for credentials in ["git:secret", "git%3Asecret", "git%00", "git%20bot"] {
                let source = format!("git+{scheme}://{credentials}@example.invalid/dep#{revision}");
                assert!(check_locked_source_url(&source, 4).is_err());
            }
            let source = format!("{url}?branch=main&tag=other#{revision}");
            assert!(check_locked_source_url(&source, 4).is_err());
            let source = format!("sparse+{scheme}://example.invalid/index/");
            assert!(check_locked_source_url(&source, 4).is_err());
        }
    }
}
