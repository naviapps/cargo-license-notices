mod common;

use cargo_license_notices::{NoticeOrigin, artifact_packages, collect, read_build_artifacts};
use cargo_metadata::{Metadata, Package};
use common::{cargo_command, git, successful, write_fixture};
use flate2::{Compression, write::GzEncoder};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fmt::Write,
    fs,
    io::Cursor,
    path::{Path, PathBuf},
};

const SOURCE: &str = "registry+git://example.invalid/index";

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn package(manifest: &Path, source: &str, version: &str) -> Package {
    serde_json::from_value(json!({
        "name": "sample", "version": version, "id": format!("{source}#sample@{version}"),
        "source": source, "manifest_path": manifest, "targets": [], "dependencies": [], "features": {},
        "edition": "2024"
    })).unwrap()
}

fn lock(source: &str, version: &str, checksum: Option<&str>) -> Vec<u8> {
    let mut text = format!(
        "version = 4\n[[package]]\nname = 'sample'\nversion = '{version}'\nsource = '{source}'\n"
    );
    if let Some(checksum) = checksum {
        text.push_str(&format!("checksum = '{checksum}'\n"));
    }
    text.into_bytes()
}

fn write_archive(path: &Path, files: &[(&str, &[u8])]) -> String {
    let mut archive = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let root = path.file_stem().unwrap().to_str().unwrap();
    for (path, contents) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o644);
        // Write the path verbatim so fixtures can represent Cargo-accepted
        // archive paths with redundant components.
        let name = format!("{root}/{path}");
        header.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
        header.set_cksum();
        archive.append(&header, *contents).unwrap();
    }
    let packed = archive.into_inner().unwrap().finish().unwrap();
    write_fixture(path, &packed);
    digest(&packed)
}

fn registry_fixture(root: &Path, version: &str) -> (PathBuf, PathBuf) {
    let manifest = root.join(format!("registry/src/index/sample-{version}/Cargo.toml"));
    let archive = root.join(format!("registry/cache/index/sample-{version}.crate"));
    write_fixture(&manifest, b"unpacked manifest is not a notice source");
    (manifest, archive)
}

#[test]
fn collects_locked_archive_originals_and_reviewed_supplements() {
    let temp = tempfile::tempdir().unwrap();
    let (manifest, path) = registry_fixture(temp.path(), "1.0.0");
    let checksum = write_archive(
        &path,
        &[
            (
                "Cargo.toml",
                b"\xef\xbb\xbf[project]\nname='sample'\nversion=' 1.0.0 '\nlicense-file='legal/Terms'",
            ),
            ("legal/Terms", b"Original terms\r\n"),
            ("vendor/library.h", b"copyright text\ncode"),
            ("LICENSE-MIT", b"MIT original\n"),
            ("COPYING3", b"GPLv3 original\r\n"),
            ("vendor/COPYING3.LIB", b"LGPLv3 original\r\n"),
            ("rocksdb/LICENSE.leveldb", b"LevelDB BSD original\r\n"),
            ("locales/LICENSE.unicode", b"Unicode original\n"),
        ],
    );
    let supplements = temp.path().join("supplements");
    let upstream = b"reviewed upstream original\r\n";
    let unused_upstream = b"unused upstream original\r\n";
    let upstream_revision = "a".repeat(64);
    write_fixture(supplements.join("upstream/NOTICE"), upstream);
    let unused_original = supplements.join("upstream/other/NOTICE");
    write_fixture(&unused_original, unused_upstream);
    let catalog_path = supplements.join("catalog.json");
    let catalog = json!({
        "schema_version": 2,
        "packages": [{"name":"sample","version":"1.0.0","source":SOURCE,"checksum":checksum,
            "upstream_notices":["NOTICE"],"archive_notices":[{"kind":"span","path":"vendor/library.h","offset":0,"length":14,"output":"vendor/NOTICE"}]},
            {"name":"other","version":"2.0.0","source":SOURCE,"checksum":"b".repeat(64),"upstream_notices":["NOTICE","other/NOTICE"]}],
        "upstream_files": {
            "NOTICE":{"repository":"https://example.invalid/source","revision":upstream_revision,"path":"NOTICE","sha256":digest(upstream)},
            "other/NOTICE":{"repository":"https://example.invalid/other","revision":upstream_revision,"path":"NOTICE","sha256":digest(unused_upstream)}
        }
    });
    write_fixture(&catalog_path, serde_json::to_vec(&catalog).unwrap());
    let package = package(&manifest, &format!("{SOURCE}/"), "1.0.0");
    let mut lock_bytes = lock(SOURCE, "1.0.0", Some(&checksum));
    assert!(collect(&lock_bytes, [&package], &[], Some(&supplements)).is_err());
    let locked_other = format!(
        "\n[[package]]\nname='other'\nversion='2.0.0'\nsource='{SOURCE}'\nchecksum='{}'\n",
        "b".repeat(64)
    );
    lock_bytes.extend(locked_other.as_bytes());
    write_fixture(&unused_original, b"changed unused original");
    let error = collect(&lock_bytes, [&package], &[], Some(&supplements)).unwrap_err();
    assert_eq!(
        error.to_string(),
        "Upstream file is empty or differs from its digest: other/NOTICE"
    );
    write_fixture(&unused_original, unused_upstream);
    let snapshot = collect(&lock_bytes, [&package], &[], Some(&supplements)).unwrap();
    assert_eq!(snapshot.manifest().packages.len(), 1);
    let record = &snapshot.manifest().packages[0];
    assert_eq!(record.identity.source, SOURCE);
    assert_eq!(record.notices.len(), 8);
    assert!(
        snapshot
            .files()
            .values()
            .any(|bytes| bytes == b"Original terms\r\n")
    );
    assert_eq!(snapshot.files()["upstream/NOTICE"], upstream);
    assert!(!snapshot.files().contains_key("upstream/other/NOTICE"));
    assert!(record.notices.iter().any(|notice| {
        notice.path == "upstream/NOTICE"
            && matches!(&notice.origin, NoticeOrigin::UpstreamFile { repository, revision, path }
                if repository == "https://example.invalid/source" && revision == &upstream_revision && path == "NOTICE")
    }));
    for (path, expected) in [
        ("COPYING3", b"GPLv3 original\r\n".as_slice()),
        ("vendor/COPYING3.LIB", b"LGPLv3 original\r\n".as_slice()),
        (
            "rocksdb/LICENSE.leveldb",
            b"LevelDB BSD original\r\n".as_slice(),
        ),
        ("locales/LICENSE.unicode", b"Unicode original\n".as_slice()),
    ] {
        let notice = record
            .notices
            .iter()
            .find(|notice| {
                matches!(
                    &notice.origin,
                    NoticeOrigin::RegistryFile { archive_path } if archive_path == path
                )
            })
            .unwrap();
        assert_eq!(snapshot.files()[&notice.path], expected);
    }
    let span = record
        .notices
        .iter()
        .find(|notice| matches!(notice.origin, NoticeOrigin::RegistrySpan { .. }))
        .unwrap();
    assert_eq!(snapshot.files()[&span.path], b"copyright text");
    let output = temp.path().join("snapshot");
    snapshot.write_to(&output).unwrap();
    snapshot.verify_directory(&output).unwrap();
    #[cfg(unix)]
    {
        let linked = temp.path().join("linked");
        std::os::unix::fs::symlink(&output, &linked).unwrap();
        assert!(snapshot.verify_directory(&linked.join(".")).is_err());
    }
    fs::write(output.join(&span.path), b"changed").unwrap();
    assert!(snapshot.verify_directory(&output).is_err());
    fs::write(
        &catalog_path,
        b"{\n  \"schema_version\": \"example-secret\",\n  \"packages\": []\n}",
    )
    .unwrap();
    let error = collect(&lock_bytes, [&package], &[], Some(&supplements))
        .unwrap_err()
        .to_string();
    assert!(error.contains(&format!(
        "Invalid supplemental catalog {} at line 2 column ",
        catalog_path.display()
    )));
    assert!(!error.contains("example-secret"));
    fs::write(&catalog_path, serde_json::to_vec(&catalog).unwrap()).unwrap();
    fs::write(&path, b"changed archive").unwrap();
    let error = collect(&lock_bytes, [&package], &[], Some(&supplements)).unwrap_err();
    assert!(error.to_string().contains("checksum mismatch"), "{error}");
}

#[test]
fn collects_normalized_registry_paths_with_exact_origins() {
    let temp = tempfile::tempdir().unwrap();
    let (manifest, archive_path) = registry_fixture(temp.path(), "1.0.0");
    let manifest_bytes =
        b"[package]\nname='sample'\nversion='1.0.0'\nlicense-file='legal/Terms'".as_slice();
    let checksum = write_archive(
        &archive_path,
        &[
            ("./Cargo.toml", manifest_bytes),
            ("legal//./Terms", b"Original terms\r\n"),
            ("/./NOTICE", b"Original notice\r\n"),
            ("extras/./credits", b"Original credits\r\n"),
            ("extras/empty", b""),
            ("vendor//./library.h", b"copyright text\ncode"),
            ("COPYING/", b"not a regular file"),
        ],
    );
    let supplements = temp.path().join("supplements");
    let mut catalog = json!({
        "schema_version": 2,
        "packages": [{
            "name": "sample", "version": "1.0.0", "source": SOURCE, "checksum": checksum,
            "archive_notices": [
                {"kind": "file", "path": "extras/credits"},
                {"kind": "span", "path": "vendor/library.h", "offset": 0, "length": 14, "output": "vendor/NOTICE"}
            ]
        }]
    });
    let package = package(&manifest, SOURCE, "1.0.0");
    let collect_catalog = |catalog: &serde_json::Value| {
        write_fixture(
            supplements.join("catalog.json"),
            serde_json::to_vec(catalog).unwrap(),
        );
        collect(
            &lock(SOURCE, "1.0.0", Some(&checksum)),
            [&package],
            &[],
            Some(&supplements),
        )
    };
    let snapshot = collect_catalog(&catalog).unwrap();
    let notices = &snapshot.manifest().packages[0].notices;
    assert_eq!(notices.len(), 4);
    for (path, output, expected) in [
        (
            "legal//./Terms",
            "legal/Terms",
            b"Original terms\r\n".as_slice(),
        ),
        ("/./NOTICE", "NOTICE", b"Original notice\r\n".as_slice()),
        (
            "extras/./credits",
            "extras/credits",
            b"Original credits\r\n".as_slice(),
        ),
    ] {
        let original = notices
            .iter()
            .find(|notice| matches!(&notice.origin, NoticeOrigin::RegistryFile { archive_path } if archive_path == path))
            .unwrap();
        assert!(original.path.ends_with(&format!("/{output}")));
        assert_eq!(snapshot.files()[&original.path], expected);
    }
    let span = notices
        .iter()
        .find(|notice| {
            matches!(
                &notice.origin,
                NoticeOrigin::RegistrySpan { archive_path, offset: 0, length: 14 }
                    if archive_path == "vendor//./library.h"
            )
        })
        .unwrap();
    assert!(span.path.ends_with("/vendor/NOTICE"));
    assert_eq!(snapshot.files()[&span.path], b"copyright text");

    for (selection, expected) in [
        (
            json!({"kind": "file", "path": "extras/missing"}),
            "Missing or empty required archive notice: extras/missing",
        ),
        (
            json!({"kind": "file", "path": "extras/empty"}),
            "Missing or empty required archive notice: extras/empty",
        ),
        (
            json!({"kind": "span", "path": "extras/missing", "offset": 0, "length": 1, "output": "extra.NOTICE"}),
            "Missing or empty required archive notice: extras/missing",
        ),
        (
            json!({"kind": "span", "path": "extras/empty", "offset": 0, "length": 1, "output": "extra.NOTICE"}),
            "Missing or empty required archive notice: extras/empty",
        ),
        (
            json!({"kind": "span", "path": "vendor/library.h", "offset": 0, "length": 0, "output": "extra.NOTICE"}),
            "Invalid archive notice span",
        ),
        (
            json!({"kind": "span", "path": "vendor/library.h", "offset": 18, "length": 2, "output": "extra.NOTICE"}),
            "Archive notice span is outside vendor/library.h",
        ),
        (
            json!({"kind": "span", "path": "vendor/library.h", "offset": 0, "length": 14, "output": "NOTICE"}),
            "Conflicting archive notice output:",
        ),
        (
            json!({"kind": "span", "path": "vendor/library.h", "offset": 0, "length": 14, "output": "notice"}),
            "Notice output paths conflict:",
        ),
    ] {
        let mut invalid = catalog.clone();
        invalid["packages"][0]["archive_notices"]
            .as_array_mut()
            .unwrap()
            .push(selection);
        let error = collect_catalog(&invalid).unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
    }

    catalog["packages"][0]["archive_notices"]
        .as_array_mut()
        .unwrap()
        .extend([
            json!({"kind": "file", "path": "legal/Terms"}),
            json!({"kind": "span", "path": "Cargo.toml", "offset": 0, "length": 9, "output": "manifest.NOTICE"}),
        ]);
    for include_manifest in [false, true] {
        if include_manifest {
            catalog["packages"][0]["archive_notices"]
                .as_array_mut()
                .unwrap()
                .push(json!({"kind": "file", "path": "Cargo.toml"}));
        }
        let snapshot = collect_catalog(&catalog).unwrap();
        let notices = &snapshot.manifest().packages[0].notices;
        assert_eq!(notices.len(), if include_manifest { 6 } else { 5 });
        let span = notices
            .iter()
            .find(|notice| matches!(&notice.origin, NoticeOrigin::RegistrySpan { archive_path, offset: 0, length: 9 } if archive_path == "./Cargo.toml"))
            .unwrap();
        assert!(span.path.ends_with("/manifest.NOTICE"));
        assert_eq!(snapshot.files()[&span.path], b"[package]");
        let original = notices.iter().find(|notice| matches!(&notice.origin, NoticeOrigin::RegistryFile { archive_path } if archive_path == "./Cargo.toml"));
        assert_eq!(
            original.map(|notice| snapshot.files()[&notice.path].as_slice()),
            include_manifest.then_some(manifest_bytes)
        );
    }
}

#[test]
fn collects_and_validates_explicit_registry_license_paths() {
    let temp = tempfile::tempdir().unwrap();
    let (manifest, archive_path) = registry_fixture(temp.path(), "1.0.0");
    let package = package(&manifest, SOURCE, "1.0.0");
    let collect_archive = |manifest_bytes: &[u8], entries: &[(&str, &[u8])]| {
        let mut files = entries.to_vec();
        files.extend_from_slice(&[
            ("./Cargo.toml", manifest_bytes),
            ("NOTICE", b"Other notice"),
        ]);
        let checksum = write_archive(&archive_path, &files);
        collect(
            &lock(SOURCE, "1.0.0", Some(&checksum)),
            [&package],
            &[],
            None,
        )
    };
    let portable_manifest =
        b"[package]\nname='sample'\nversion='1.0.0'\nlicense-file='legal/terms'";
    let snapshot =
        collect_archive(portable_manifest, &[("legal//./terms", b"Original\r\n")]).unwrap();
    let notices = &snapshot.manifest().packages[0].notices;
    assert_eq!(notices.len(), 2);
    let notice = notices.iter().find(|notice| matches!(&notice.origin, NoticeOrigin::RegistryFile { archive_path } if archive_path == "legal//./terms")).unwrap();
    assert!(notice.path.ends_with("/legal/terms"));
    assert_eq!(snapshot.files()[&notice.path], b"Original\r\n");
    assert!(
        !snapshot
            .files()
            .keys()
            .any(|path| path.ends_with("/Cargo.toml"))
    );
    for (entries, expected) in [
        (
            &[][..],
            "Missing or empty required archive notice: legal/terms",
        ),
        (
            &[("legal/terms", b"".as_slice())][..],
            "Missing or empty required archive notice: legal/terms",
        ),
        (
            &[
                ("legal/terms", b"First".as_slice()),
                ("legal//./terms", b"Second"),
            ][..],
            "Duplicate archive file: legal/terms",
        ),
    ] {
        let error = collect_archive(portable_manifest, entries).unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }

    for (fields, expected) in [
        (
            "version='1.0.0'\nlicense-file=''",
            "Invalid license-file path",
        ),
        ("version='2.0.0'", "does not contain the locked package"),
        ("version.workspace=true", "not resolved"),
    ] {
        let manifest = format!("[package]\nname='sample'\n{fields}");
        let error = collect_archive(manifest.as_bytes(), &[]).unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }

    let manifest_bytes = b"[package]\nname='sample'\nversion='1.0.0'\nlicense-file='Cargo.toml'";
    let snapshot = collect_archive(manifest_bytes, &[]).unwrap();
    let notices = &snapshot.manifest().packages[0].notices;
    assert_eq!(notices.len(), 2);
    let notice = notices.iter().find(|notice| matches!(&notice.origin, NoticeOrigin::RegistryFile { archive_path } if archive_path == "./Cargo.toml")).unwrap();
    assert!(notice.path.ends_with("/Cargo.toml"));
    assert_eq!(snapshot.files()[&notice.path], manifest_bytes);

    let native_manifest = b"[package]\nname='sample'\nversion='1.0.0'\nlicense-file='legal\\terms'";
    let result = collect_archive(native_manifest, &[("legal/terms", b"Original\r\n")]);
    #[cfg(windows)]
    {
        let snapshot = result.unwrap();
        let notice = snapshot.manifest().packages[0]
            .notices
            .iter()
            .find(|notice| matches!(&notice.origin, NoticeOrigin::RegistryFile { archive_path } if archive_path == "legal/terms"))
            .unwrap();
        assert!(notice.path.ends_with("/legal/terms"));
        assert_eq!(snapshot.files()[&notice.path], b"Original\r\n");
    }
    #[cfg(not(windows))]
    assert!(result.is_err());
    assert!(collect_archive(portable_manifest, &[("legal\\terms", b"Original\r\n")]).is_err());
}

#[test]
fn invalid_registry_manifest_does_not_disclose_credentials() {
    let temp = tempfile::tempdir().unwrap();
    let (manifest, archive_path) = registry_fixture(temp.path(), "1.0.0");
    let package = package(&manifest, SOURCE, "1.0.0");
    let checksum = write_archive(
        &archive_path,
        &[
            (
                "Cargo.toml",
                b"[package]\nname='sample'\nversion='1.0.0'\n[dependencies]\nother={git='https://fixture-user:fixture-password@example.invalid/repo',version=1}",
            ),
            ("LICENSE", b"Original"),
        ],
    );
    let error = collect(
        &lock(SOURCE, "1.0.0", Some(&checksum)),
        [&package],
        &[],
        None,
    )
    .unwrap_err()
    .to_string();
    assert_eq!(error, "sample 1.0.0: Invalid registry archive manifest");
}

#[test]
fn collects_registry_package_without_version() {
    let temp = tempfile::tempdir().unwrap();
    let (manifest, archive_path) = registry_fixture(temp.path(), "0.0.0");
    let checksum = write_archive(
        &archive_path,
        &[
            (
                "Cargo.toml",
                b"[package]\nname='sample'\nlicense-file='terms'",
            ),
            ("terms", b"Original terms\r\n"),
        ],
    );
    let package = package(&manifest, SOURCE, "0.0.0");
    let snapshot = collect(
        &lock(SOURCE, "0.0.0", Some(&checksum)),
        [&package],
        &[],
        None,
    )
    .unwrap();
    let notices = &snapshot.manifest().packages[0].notices;
    assert_eq!(notices.len(), 1);
    assert!(matches!(
        &notices[0].origin,
        NoticeOrigin::RegistryFile { archive_path } if archive_path == "terms"
    ));
    assert_eq!(snapshot.files()[&notices[0].path], b"Original terms\r\n");
}

#[test]
fn rejects_alias_collisions_and_unsafe_registry_paths() {
    let temp = tempfile::tempdir().unwrap();
    let (manifest, archive_path) = registry_fixture(temp.path(), "1.0.0");
    let package = package(&manifest, SOURCE, "1.0.0");
    let manifest_bytes =
        b"[package]\nname='sample'\nversion='1.0.0'\nlicense-file='LICENSE'".as_slice();
    for (entries, expected) in [
        (
            &[("./Cargo.toml", manifest_bytes), ("LICENSE", b"original")][..],
            "Duplicate archive file: Cargo.toml",
        ),
        (
            &[("LICENSE", b"first".as_slice()), ("./LICENSE", b"second")][..],
            "Duplicate archive file: LICENSE",
        ),
        (
            &[("LICENSE", b"first".as_slice()), ("/LICENSE", b"second")][..],
            "Duplicate archive file: LICENSE",
        ),
        (
            &[("vendor/../LICENSE", b"original".as_slice())][..],
            "Unsafe relative notice path",
        ),
        (
            &[("vendor:invalid/LICENSE", b"original".as_slice())][..],
            "Unsafe relative notice path",
        ),
        (
            &[("LICENSE/", b"original".as_slice())][..],
            "Missing or empty required archive notice: LICENSE",
        ),
    ] {
        let mut files = vec![("Cargo.toml", manifest_bytes)];
        files.extend_from_slice(entries);
        let checksum = write_archive(&archive_path, &files);
        let error = collect(
            &lock(SOURCE, "1.0.0", Some(&checksum)),
            [&package],
            &[],
            None,
        )
        .unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
}

#[test]
fn reads_original_git_commit_even_when_worktree_changes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    git(root, &["init", "-q", "--template="]);
    write_fixture(
        root.join("Cargo.toml"),
        "[workspace]\n[workspace.package]\nversion='1.0.0'\nlicense-file='LICENSE'\n[package]\nname='sample'\nversion.workspace=true\nlicense-file.workspace=true\n",
    );
    write_fixture(root.join("LICENSE"), b"Pinned original\r\n");
    git(root, &["add", "Cargo.toml", "LICENSE"]);
    git(root, &["commit", "-qm", "fixture"]);
    let revision = git(root, &["rev-parse", "HEAD"]);
    let source = format!("git+https://example.invalid/sample?rev={revision}#{revision}");
    let mut package = package(&root.join("Cargo.toml"), &source, "1.0.0");
    package.license_file = Some("LICENSE".into());
    fs::write(root.join("LICENSE"), b"Uncommitted change").unwrap();
    let snapshot = collect(&lock(&source, "1.0.0", None), [&package], &[], None).unwrap();
    let record = &snapshot.manifest().packages[0].notices[0];
    assert_eq!(snapshot.files()[&record.path], b"Pinned original\r\n");
    assert!(
        collect(
            &lock("git+https://example.invalid/foreign", "1.0.0", None),
            [&package],
            &[],
            None
        )
        .is_err()
    );
}

#[test]
fn actual_cargo_registry_build_retains_locked_archive_originals() {
    let temp = tempfile::tempdir().unwrap();
    let archive = temp.path().join("downloads/sample-1.0.0.crate");
    let checksum = write_archive(
        &archive,
        &[
            (
                "Cargo.toml",
                b"[package]\nname='sample'\nversion='1.0.0'\nedition='2024'\nlicense-file='legal/terms'\n",
            ),
            ("src/lib.rs", b"pub fn sample() {}\n"),
            ("legal/terms", b"Original terms\r\n"),
            ("vendor/LICENSE", b"Vendor license\r\n"),
            ("LICENSE.BSL", b"Boost original\r\n"),
            ("license.unicode", b"Unicode original\n"),
        ],
    );
    let index = temp.path().join("index");
    write_fixture(
        index.join("config.json"),
        serde_json::to_vec(&json!({
            "dl": format!("{}/{{crate}}-{{version}}.crate", common::file_url(archive.parent().unwrap()))
        }))
        .unwrap(),
    );
    write_fixture(
        index.join("sa/mp/sample"),
        format!(
            "{}\n",
            json!({
                "name": "sample", "vers": "1.0.0", "deps": [],
                "cksum": checksum, "features": {}, "yanked": false
            })
        ),
    );
    git(&index, &["init", "-q", "--template="]);
    git(&index, &["add", "config.json", "sa/mp/sample"]);
    git(&index, &["commit", "-qm", "fixture registry"]);

    let project = temp.path().join("project");
    write_fixture(
        project.join(".cargo/config.toml"),
        format!(
            "[registries.fixture]\nindex='{}'\n",
            common::file_url(&index)
        ),
    );
    write_fixture(
        project.join("Cargo.toml"),
        "[package]\nname='fixture'\nversion='1.0.0'\nedition='2024'\n[dependencies]\nsample={version='1',registry='fixture'}\n",
    );
    write_fixture(
        project.join("src/lib.rs"),
        "pub fn fixture() { sample::sample(); }\n",
    );
    let git_config = temp.path().join("gitconfig");
    write_fixture(&git_config, b"");
    let cargo = |arguments: &[&str]| {
        successful(
            cargo_command(&project, &temp.path().join("cargo-home"), &git_config)
                .args(arguments)
                .output()
                .unwrap(),
        )
    };
    cargo(&["fetch"]);
    let metadata: Metadata = serde_json::from_slice(&cargo(&[
        "metadata",
        "--locked",
        "--offline",
        "--format-version",
        "1",
    ]))
    .unwrap();
    let messages = cargo(&["build", "--locked", "--offline", "--message-format=json"]);
    let artifacts = read_build_artifacts(Cursor::new(messages)).unwrap();
    let selected = artifact_packages(&metadata, &artifacts).unwrap();
    let package = selected
        .iter()
        .find(|package| package.name.as_str() == "sample")
        .unwrap();
    // Collection must use the archive, even after an unpacked notice changes.
    fs::write(
        package.manifest_path.parent().unwrap().join("legal/terms"),
        b"Changed",
    )
    .unwrap();
    let lock = fs::read(project.join("Cargo.lock")).unwrap();
    let snapshot = collect(&lock, selected, &metadata.workspace_members, None).unwrap();
    assert_eq!(snapshot.manifest().packages.len(), 1);
    let record = &snapshot.manifest().packages[0];
    assert_eq!(record.identity.name, "sample");
    assert_eq!(
        record.identity.source,
        format!("registry+{}", common::file_url(&index))
    );
    assert_eq!(record.checksum.as_deref(), Some(checksum.as_str()));
    assert_eq!(record.notices.len(), 4);
    for (path, expected) in [
        ("legal/terms", b"Original terms\r\n".as_slice()),
        ("vendor/LICENSE", b"Vendor license\r\n"),
        ("LICENSE.BSL", b"Boost original\r\n"),
        ("license.unicode", b"Unicode original\n"),
    ] {
        let notice = record.notices.iter().find(|notice| matches!(&notice.origin, NoticeOrigin::RegistryFile { archive_path } if archive_path == path)).unwrap();
        assert!(notice.path.ends_with(&format!("/{path}")));
        assert_eq!(snapshot.files()[&notice.path], expected);
    }
    let output = temp.path().join("notices");
    snapshot.write_to(&output).unwrap();
    let metadata_snapshot =
        collect(&lock, &metadata.packages, &metadata.workspace_members, None).unwrap();
    metadata_snapshot.verify_directory(&output).unwrap();
}

#[test]
fn actual_cargo_metadata_and_build_messages_agree() {
    const EXPANSION_DEPTH: usize = 800;
    let temp = tempfile::tempdir().unwrap();
    write_fixture(
        temp.path().join("Cargo.toml"),
        "[package]\nname='fixture'\nversion='1.0.0'\nedition='2024'\n",
    );
    // A successful build can contain a deeply nested macro diagnostic.
    let mut source = String::from(
        "#![recursion_limit=\"1024\"]\n#![warn(deprecated)]\n#[deprecated] fn old() {}\n\
         macro_rules! warn_0 { () => { old() } }\n",
    );
    for depth in 1..EXPANSION_DEPTH {
        writeln!(
            source,
            "macro_rules! warn_{depth} {{ () => {{ warn_{}!() }} }}",
            depth - 1
        )
        .unwrap();
    }
    writeln!(
        source,
        "pub fn fixture() {{ warn_{}!(); }}",
        EXPANSION_DEPTH - 1
    )
    .unwrap();
    write_fixture(temp.path().join("src/lib.rs"), source);
    let cargo = |arguments: &[&str]| {
        let output = cargo_command(
            temp.path(),
            &temp.path().join("cargo-home"),
            &temp.path().join(".fixture-config"),
        )
        .args(arguments)
        .output()
        .unwrap();
        successful(output)
    };
    cargo(&["generate-lockfile", "--offline"]);
    let metadata: Metadata = serde_json::from_slice(&cargo(&[
        "metadata",
        "--locked",
        "--offline",
        "--format-version",
        "1",
    ]))
    .unwrap();
    let messages = cargo(&["build", "--locked", "--offline", "--message-format=json"]);
    let messages = std::str::from_utf8(&messages).unwrap();
    assert!(messages.matches("\"macro_decl_name\"").count() >= EXPANSION_DEPTH);
    let artifacts = read_build_artifacts(Cursor::new(messages)).unwrap();
    for suffix in ["garbage", r#"{"reason":"build-finished","success":false}"#] {
        let malformed = format!("{}{suffix}\n", messages.trim_end());
        assert!(read_build_artifacts(Cursor::new(malformed)).is_err());
    }
    for malformed in [
        r#"{"message":{}}"#,
        r#"{"reason":"compiler-message","reason":"compiler-message"}"#,
        r#"{"reason":"compiler-message","message":[0,]}"#,
        r#"{"reason":"compiler-artifact"}"#,
        r#"{"reason":"build-finished"}"#,
        r#"{"reason":"build-finished","success":true}"#,
    ] {
        let stream = format!("{malformed}\n{messages}");
        assert!(
            read_build_artifacts(Cursor::new(stream)).is_err(),
            "{malformed}"
        );
    }
    let started = r#"{"reason":"build-started","run_id":"1"}"#;
    assert_eq!(
        read_build_artifacts(Cursor::new(format!(
            "Wrapper text\n{started}\n{messages}Finished\n"
        )))
        .unwrap(),
        artifacts,
    );
    assert!(artifact_packages(&metadata, &[]).is_err());
    let selected = artifact_packages(&metadata, &artifacts).unwrap();
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].name.as_str(), "fixture");
    let lock = fs::read(temp.path().join("Cargo.lock")).unwrap();
    let snapshot = collect(
        &lock,
        selected.iter().copied(),
        &metadata.workspace_members,
        None,
    )
    .unwrap();
    assert!(snapshot.manifest().packages.is_empty());
    assert!(collect(&lock, selected, &[], None).is_err());
    assert!(
        read_build_artifacts(Cursor::new(
            b"{\"reason\":\"build-finished\",\"success\":false}\n"
        ))
        .is_err()
    );
    let mut changed = artifacts;
    changed[0].package_id.repr.push_str("-foreign");
    assert!(artifact_packages(&metadata, &changed).is_err());
}

#[test]
fn verification_names_every_difference_from_the_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let (manifest, path) = registry_fixture(temp.path(), "1.0.0");
    let checksum = write_archive(
        &path,
        &[
            ("Cargo.toml", b"[package]\nname='sample'\nversion='1.0.0'"),
            ("LICENSE-APACHE", b"Apache original"),
            ("LICENSE-MIT", b"MIT original"),
            ("NOTICE", b"Notice original"),
            ("vendor/LICENSE", b"Vendor original"),
        ],
    );
    let package = package(&manifest, SOURCE, "1.0.0");
    let lock = lock(SOURCE, "1.0.0", Some(&checksum));
    let snapshot = collect(&lock, [&package], &[], None).unwrap();
    let root = snapshot.manifest().packages[0].notices[0]
        .path
        .rsplit_once('/')
        .unwrap()
        .0
        .to_owned();
    let output = temp.path().join("notices");
    snapshot.write_to(&output).unwrap();
    snapshot.verify_directory(&output).unwrap();

    let directory = output.join(&root);
    // Same length, then longer than the original.
    fs::write(directory.join("LICENSE-MIT"), b"mit original").unwrap();
    fs::write(directory.join("NOTICE"), b"Notice original and more").unwrap();
    fs::remove_file(directory.join("LICENSE-APACHE")).unwrap();
    fs::remove_dir_all(directory.join("vendor")).unwrap();
    fs::create_dir(directory.join("empty")).unwrap();
    fs::write(output.join("extra"), b"").unwrap();
    let error = snapshot.verify_directory(&output).unwrap_err().to_string();
    let mut lines = error.lines();
    assert_eq!(
        lines.next().unwrap(),
        format!(
            "Snapshot {} differs from the selected notices:",
            output.display()
        )
    );
    assert_eq!(
        lines.collect::<Vec<_>>(),
        [
            "  extra: \"extra\"".to_owned(),
            format!("  missing: \"{root}/LICENSE-APACHE\""),
            format!("  changed: \"{root}/LICENSE-MIT\""),
            format!("  changed: \"{root}/NOTICE\""),
            format!("  extra: \"{root}/empty\""),
            format!("  missing: \"{root}/vendor/LICENSE\""),
        ]
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let output = temp.path().join("linked-notices");
        snapshot.write_to(&output).unwrap();
        let directory = output.join(&root);
        let original = temp.path().join("original");
        fs::rename(directory.join("NOTICE"), &original).unwrap();
        symlink(&original, directory.join("NOTICE")).unwrap();
        let vendor = temp.path().join("vendor");
        fs::rename(directory.join("vendor"), &vendor).unwrap();
        symlink(&vendor, directory.join("vendor")).unwrap();
        let error = snapshot.verify_directory(&output).unwrap_err().to_string();
        assert_eq!(
            error.lines().skip(1).collect::<Vec<_>>(),
            ["NOTICE", "vendor"].map(|name| format!("  linked: \"{root}/{name}\""))
        );
    }

    let absent = temp.path().join("absent");
    let error = snapshot.verify_directory(&absent).unwrap_err().to_string();
    assert!(error.contains(&absent.display().to_string()), "{error}");
}

#[test]
fn missing_notices_are_reported_for_every_package() {
    let temp = tempfile::tempdir().unwrap();
    let mut lock_bytes = b"version = 4\n".to_vec();
    let packages = ["1.0.0", "2.0.0", "3.0.0", "4.0.0"].map(|version| {
        let (manifest, path) = registry_fixture(temp.path(), version);
        let cargo_toml = format!("[package]\nname='sample'\nversion='{version}'\nlicense='MIT'");
        let mut files = vec![("Cargo.toml", cargo_toml.as_bytes())];
        if version == "1.0.0" {
            files.push(("LICENSE", b""));
        }
        if version == "2.0.0" {
            files.push(("LICENSE", b"Original"));
        }
        if version == "3.0.0" {
            files.push(("vendor/LICENSE", b"Bundled code"));
        }
        if version == "4.0.0" {
            files.push(("LICENSES/MIT.txt", b"Original"));
        }
        let checksum = write_archive(&path, &files);
        lock_bytes.extend(
            format!(
                "[[package]]\nname='sample'\nversion='{version}'\nsource='{SOURCE}'\nchecksum='{checksum}'\n"
            )
            .as_bytes(),
        );
        package(&manifest, SOURCE, version)
    });
    let error = collect(&lock_bytes, &packages, &[], None)
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with(
            "Missing original notices for these packages:\n  sample 1.0.0\n  sample 3.0.0\n"
        ),
        "{error}"
    );
    assert!(error.contains("--supplements"));
}

#[test]
fn supplements_cover_packages_without_their_own_notice() {
    let source = "sparse+https://example.invalid/index/";
    let temp = tempfile::tempdir().unwrap();
    let (manifest, path) = registry_fixture(temp.path(), "1.0.0");
    let checksum = write_archive(
        &path,
        &[("Cargo.toml", b"[package]\nname='sample'\nversion='1.0.0'")],
    );
    let supplements = temp.path().join("supplements");
    write_fixture(supplements.join("upstream/NOTICE"), b"Original");
    let mut catalog = json!({
        "schema_version": 2,
        "packages": [{"name": "sample", "version": "1.0.0", "source": source, "checksum": checksum, "upstream_notices": ["NOTICE"]}],
        "upstream_files": {"NOTICE": {"repository": "https://example.invalid/source", "revision": "a".repeat(40), "path": "NOTICE", "sha256": digest(b"Original")}}
    });
    let collect_catalog = |catalog: &serde_json::Value| {
        write_fixture(supplements.join("catalog.json"), catalog.to_string());
        collect(
            &lock(source, "1.0.0", Some(&checksum)),
            [&package(&manifest, source, "1.0.0")],
            &[],
            Some(&supplements),
        )
    };
    let snapshot = collect_catalog(&catalog).unwrap();
    assert_eq!(snapshot.manifest().files.len(), 1);
    for (field, value) in [
        ("/schema_version", json!(1)),
        ("/packages/0/checksum", json!("b".repeat(64))),
        (
            "/upstream_files/NOTICE/repository",
            json!("https://user:secret@example.invalid/source"),
        ),
        ("/upstream_files/NOTICE/revision", json!("a".repeat(39))),
        ("/upstream_files/NOTICE/path", json!("../NOTICE")),
    ] {
        let mut invalid = catalog.clone();
        *invalid.pointer_mut(field).unwrap() = value;
        let error = collect_catalog(&invalid).unwrap_err().to_string();
        assert!(!error.contains("secret"), "{error}");
    }
    catalog["upstream_files"]["unused"] = catalog["upstream_files"]["NOTICE"].clone();
    let error = collect_catalog(&catalog).unwrap_err();
    assert_eq!(error.to_string(), "Unused upstream file: \"unused\"");
}

#[test]
fn sources_with_credentials_are_rejected_without_disclosing_them() {
    let locked = "registry+https://user:secret@example.invalid/index";
    let package = package(Path::new("Cargo.toml"), locked, "1.0.0");
    let error = collect(&lock(locked, "1.0.0", Some("")), [&package], &[], None).unwrap_err();
    assert_eq!(
        error.to_string(),
        "sample 1.0.0: Notice sources require credential-free URLs"
    );
}
