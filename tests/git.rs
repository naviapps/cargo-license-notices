mod common;

use cargo_license_notices::{
    NoticeOrigin, NoticeSnapshot, Result, artifact_packages, collect, read_build_artifacts,
};
use cargo_metadata::{Metadata, Package};
use common::{cargo_command, git, successful, write_fixture};
use std::{fs, path::Path};

fn repository(root: &Path, manifest: &str, terms: &[u8]) {
    write_fixture(root.join("src/lib.rs"), "");
    write_fixture(root.join("Cargo.toml"), manifest);
    write_fixture(root.join("terms"), terms);
    git(root, &["init", "-q", "--template="]);
    git(root, &["add", "."]);
}

// Commit a symlink blob directly so the test also works when the host cannot
// create worktree symlinks (such as unprivileged Windows checkouts).
fn link(root: &Path, path: &str, target: &str) {
    fs::write(root.join(".git/link-target"), target).unwrap();
    let object = git(
        root,
        &["hash-object", "-w", "--no-filters", ".git/link-target"],
    );
    git(
        root,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("120000,{object},{path}"),
        ],
    );
}

fn create_app(root: &Path, dependency: &str, repository: &Path) {
    let app = root.join("app");
    write_fixture(app.join("src/main.rs"), "fn main() {}\n");
    write_fixture(
        app.join("Cargo.toml"),
        format!(
            "[package]\nname='app'\nversion='1.0.0'\nedition='2024'\n[dependencies]\n{dependency}={{git='{}'}}",
            common::file_url(repository)
        ),
    );
}

fn cargo(root: &Path, args: &[&str]) -> Vec<u8> {
    let output = cargo_command(
        &root.join("app"),
        &root.join("cargo-home"),
        &root.join(".fixture-config"),
    )
    .args(args)
    .output()
    .unwrap();
    successful(output)
}

fn fixture_metadata(root: &Path) -> Metadata {
    serde_json::from_slice(&cargo(
        root,
        &["metadata", "--format-version=1", "--locked", "--offline"],
    ))
    .unwrap()
}

fn built_packages<'a>(root: &Path, metadata: &'a Metadata) -> Vec<&'a Package> {
    let messages = cargo(
        root,
        &["build", "--message-format=json", "--locked", "--offline"],
    );
    let artifacts = read_build_artifacts(messages.as_slice()).unwrap();
    artifact_packages(metadata, &artifacts).unwrap()
}

fn collect_fixture<'a>(
    metadata: &Metadata,
    packages: impl IntoIterator<Item = &'a Package>,
) -> Result<NoticeSnapshot> {
    let lock = fs::read(metadata.workspace_root.join("Cargo.lock")).unwrap();
    collect(&lock, packages, &metadata.workspace_members, None)
}

#[test]
fn collects_locked_submodule_and_symlink_notices() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let child = root.join("child");
    repository(
        &child,
        "[package]\nname='child'\nversion='1.0.0'\nedition='2024'\nlicense-file='terms-link'",
        b"Child terms\r\n",
    );
    link(&child, "terms-link", "terms");
    git(&child, &["commit", "-qm", "child"]);

    let vendor = root.join("vendor");
    write_fixture(vendor.join("terms"), b"Vendor terms\r\n");
    write_fixture(vendor.join("LICENSE"), "Vendor notice");
    git(&vendor, &["init", "-q", "--template="]);
    git(&vendor, &["add", "."]);
    git(&vendor, &["commit", "-qm", "vendor"]);

    let documents = root.join("documents");
    write_fixture(documents.join("MIT.txt"), b"MIT terms\r\n");
    write_fixture(documents.join("Apache-2.0.txt"), b"Apache terms\r\n");
    write_fixture(documents.join("example.rs"), "");
    write_fixture(documents.join("nested/LICENSE"), "Nested notice");
    git(&documents, &["init", "-q", "--template="]);
    git(&documents, &["add", "."]);
    git(&documents, &["commit", "-qm", "license documents"]);

    let parent = root.join("parent");
    repository(
        &parent,
        "[project]\nname='parent'\nversion='1.0.0'\nedition='2021'\nlicense-file='alias/../../vendor/terms'\n[dependencies]\nchild={path='sub'}",
        b"Parent terms\r\n",
    );
    write_fixture(parent.join("a/b/.keep"), "");
    git(&parent, &["add", "a"]);
    link(&parent, "alias", "a/b");
    for (path, repository) in [
        ("sub", &child),
        ("vendor", &vendor),
        ("linked", &vendor),
        ("LICENSES", &documents),
        ("docs/LICENSES", &documents),
    ] {
        git(
            &parent,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                &common::file_url(repository),
                path,
            ],
        );
    }
    link(&parent, "LICENSE", "terms");
    link(&parent, "NOTICE", "linked/terms");
    git(&parent, &["commit", "-qm", "parent"]);
    let revision = git(&parent, &["rev-parse", "HEAD"]);

    create_app(root, "parent", &parent);
    cargo(root, &["generate-lockfile"]);
    let metadata = fixture_metadata(root);
    let packages = built_packages(root, &metadata);
    let cached_child = packages
        .iter()
        .find(|package| package.name == "child")
        .unwrap()
        .manifest_path
        .as_std_path()
        .parent()
        .unwrap();
    fs::write(cached_child.join("terms"), "Changed child terms").unwrap();
    git(cached_child, &["add", "terms"]);
    git(cached_child, &["commit", "-qm", "changed child"]);
    let cached_parent = cached_child.parent().unwrap();
    for path in ["vendor", "linked"] {
        let worktree = cached_parent.join(path);
        fs::write(worktree.join("terms"), "Changed vendor terms").unwrap();
        git(&worktree, &["add", "terms"]);
        git(&worktree, &["commit", "-qm", "changed vendor"]);
    }
    for path in ["LICENSES", "docs/LICENSES"] {
        let worktree = cached_parent.join(path);
        fs::write(worktree.join("MIT.txt"), "Changed MIT terms").unwrap();
        fs::write(worktree.join("Apache-2.0.txt"), "Changed Apache terms").unwrap();
        git(&worktree, &["add", "."]);
        git(&worktree, &["commit", "-qm", "changed license documents"]);
    }

    let snapshot = collect_fixture(&metadata, packages).unwrap();
    let parent_notice = format!("git/{revision}/LICENSE");
    let child_notice = format!("git/{revision}/sub/terms-link");
    let vendor_notice = format!("git/{revision}/vendor/terms");
    let vendor_link = format!("git/{revision}/NOTICE");
    assert_eq!(snapshot.files()[&parent_notice], b"Parent terms\r\n");
    assert_eq!(snapshot.files()[&child_notice], b"Child terms\r\n");
    assert_eq!(snapshot.files()[&vendor_notice], b"Vendor terms\r\n");
    assert_eq!(snapshot.files()[&vendor_link], b"Vendor terms\r\n");
    let parent_record = snapshot
        .manifest()
        .packages
        .iter()
        .find(|package| package.identity.name == "parent")
        .unwrap();
    assert!(
        parent_record
            .notices
            .iter()
            .any(|notice| notice.path == vendor_link
                && notice.origin
                    == NoticeOrigin::GitFile {
                        path: "linked/terms".into()
                    })
    );
    assert!(
        parent_record
            .notices
            .iter()
            .any(|notice| notice.path == vendor_notice
                && notice.origin
                    == NoticeOrigin::GitFile {
                        path: "vendor/terms".into()
                    })
    );
    let child = snapshot
        .manifest()
        .packages
        .iter()
        .find(|package| package.identity.name == "child")
        .unwrap();
    assert!(
        child
            .notices
            .iter()
            .any(|notice| notice.path == parent_notice)
    );
    assert!(
        child
            .notices
            .iter()
            .any(|notice| notice.path == child_notice
                && notice.origin
                    == NoticeOrigin::GitFile {
                        path: "sub/terms".into()
                    })
    );
    for directory in ["LICENSES", "docs/LICENSES"] {
        for (name, bytes) in [
            ("MIT.txt", b"MIT terms\r\n".as_slice()),
            ("Apache-2.0.txt", b"Apache terms\r\n".as_slice()),
        ] {
            let path = format!("{directory}/{name}");
            let output = format!("git/{revision}/{path}");
            assert_eq!(snapshot.files()[&output], bytes);
            let origin = NoticeOrigin::GitFile { path };
            assert!(
                parent_record
                    .notices
                    .iter()
                    .any(|notice| notice.path == output && notice.origin == origin)
            );
            assert_eq!(
                child
                    .notices
                    .iter()
                    .any(|notice| notice.path == output && notice.origin == origin),
                directory == "LICENSES"
            );
        }
        assert!(
            !snapshot
                .files()
                .contains_key(&format!("git/{revision}/{directory}/example.rs"))
        );
    }

    // Submodules below a package belong to it, but not to packages beside them.
    for path in [
        "vendor/LICENSE",
        "linked/LICENSE",
        "LICENSES/nested/LICENSE",
        "docs/LICENSES/nested/LICENSE",
    ] {
        let output = format!("git/{revision}/{path}");
        assert!(snapshot.files().contains_key(&output), "{path}");
        assert!(!child.notices.iter().any(|notice| notice.path == output));
    }

    link(&parent, "alias", "a");
    git(&parent, &["commit", "-qm", "escaping license-file"]);
    cargo(root, &["update"]);
    let metadata = fixture_metadata(root);
    let error = collect_fixture(&metadata, &metadata.packages).unwrap_err();
    assert!(
        error.to_string().contains("escapes the locked tree"),
        "{error}"
    );

    // A conventional broken link must fail instead of being silently omitted
    // when the package still has other recognizable notices.
    link(&parent, "alias", "a/b");
    fs::write(parent.join("AUTHORS"), "Other notice").unwrap();
    git(&parent, &["add", "AUTHORS"]);
    link(&parent, "LICENSE", "LICENSE");
    git(&parent, &["commit", "-qm", "cyclic notice"]);
    cargo(root, &["update"]);
    let metadata = fixture_metadata(root);
    let error = collect_fixture(&metadata, &metadata.packages).unwrap_err();
    assert!(error.to_string().contains("symlink"), "{error}");
}

// Cargo itself must follow the workspace directory link on checkout.
#[cfg(unix)]
#[test]
fn collects_notices_from_linked_git_workspace() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let workspace = root.join("workspace");
    write_fixture(workspace.join("manifests/deep/.keep"), "");
    write_fixture(
        workspace.join("manifests/workspace.toml"),
        "[workspace]\nmembers=['../member']\n[workspace.package]\nversion='1.0.0'\nlicense-file='documents/../terms'\n",
    );
    write_fixture(workspace.join("LICENSE"), b"Workspace license\r\n");
    write_fixture(workspace.join("terms"), b"Workspace terms\r\n");
    write_fixture(workspace.join("manifests/terms"), b"Other terms\r\n");
    git(&workspace, &["init", "-q", "--template="]);
    git(&workspace, &["add", "."]);
    link(&workspace, "Cargo.toml", "manifests/workspace.toml");
    link(&workspace, "documents", "manifests/deep");
    git(&workspace, &["commit", "-qm", "workspace"]);

    let source = root.join("source");
    write_fixture(
        source.join("member/Cargo.toml"),
        "[package]\nname='member'\nversion.workspace=true\nedition='2024'\nlicense-file.workspace=true\nworkspace='../alias'\n",
    );
    write_fixture(source.join("member/src/lib.rs"), "");
    git(&source, &["init", "-q", "--template="]);
    git(&source, &["add", "."]);
    git(
        &source,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            &common::file_url(&workspace),
            "actual",
        ],
    );
    link(&source, "alias", "actual");
    git(&source, &["commit", "-qm", "source"]);
    let revision = git(&source, &["rev-parse", "HEAD"]);

    create_app(root, "member", &source);
    cargo(root, &["generate-lockfile"]);
    let metadata = fixture_metadata(root);
    let member = metadata
        .packages
        .iter()
        .find(|package| package.name == "member")
        .unwrap();
    let license_file = member.license_file.as_ref().unwrap();
    assert_eq!(license_file.as_str(), "../alias/terms");
    let directory = member.manifest_path.as_std_path().parent().unwrap();
    assert_eq!(
        fs::read(directory.join(license_file.as_std_path())).unwrap(),
        b"Workspace terms\r\n"
    );
    assert_eq!(
        fs::read(directory.join("../alias/documents/../terms")).unwrap(),
        b"Other terms\r\n"
    );
    let packages = built_packages(root, &metadata);
    let snapshot = collect_fixture(&metadata, packages).unwrap();
    let terms = format!("git/{revision}/alias/terms");
    assert_eq!(snapshot.files()[&terms], b"Workspace terms\r\n");
    assert!(
        !snapshot
            .files()
            .contains_key(&format!("git/{revision}/actual/manifests/terms"))
    );
    assert_eq!(
        snapshot.files()[&format!("git/{revision}/actual/LICENSE")],
        b"Workspace license\r\n"
    );
    assert!(
        snapshot.manifest().packages[0]
            .notices
            .iter()
            .any(|notice| notice.path == terms
                && notice.origin
                    == NoticeOrigin::GitFile {
                        path: "actual/terms".into()
                    })
    );
    let mut mismatched_member = member.clone();
    mismatched_member.license_file = Some("../alias/manifests/terms".into());
    let error = collect_fixture(&metadata, [&mismatched_member]).unwrap_err();
    assert!(
        error.to_string().contains("differs from Cargo metadata"),
        "{error}"
    );
}

#[test]
fn collects_notices_from_workspace_discovered_through_ancestors() {
    let redirected_parent =
        "[package]\nname='parent'\nversion='1.0.0'\nedition='2024'\nworkspace='../../ws'\n";
    let missing_redirect =
        "[package]\nname='parent'\nversion='1.0.0'\nedition='2024'\nworkspace='../../absent'\n";
    let inherited_fields = "edition='2024'\nversion.workspace=true\nlicense-file.workspace=true\n";
    let direct_fields = "edition='2024'\nversion='1.0.0'\n";
    let containing_workspace = Some(("[]", "[]"));
    let invalid_ancestors = [
        ("invalid ancestor manifest", "invalid manifest\n"),
        (
            "invalid workspace members",
            "[workspace]\nmembers='child'\n",
        ),
        (
            "integer workspace version",
            "[workspace]\nmembers=['child']\n[workspace.package]\nversion=1\n",
        ),
        (
            "invalid workspace version",
            "[workspace]\nmembers=['child']\n[workspace.package]\nversion='invalid'\n",
        ),
        (
            "conflicting workspace declarations",
            "[package]\nname='parent'\nversion='1.0.0'\nedition='2024'\nworkspace='../../ws'\n[workspace]\nmembers=['child']\n[workspace.package]\nversion='1.0.0'\nlicense-file='terms'\n",
        ),
        (
            "conflicting workspace declarations with different version",
            "[package]\nname='parent'\nversion='1.0.0'\nedition='2024'\nworkspace='../../ws'\n[workspace]\nmembers=['child']\n[workspace.package]\nversion='2.0.0'\nlicense-file='terms'\n",
        ),
        (
            "unsupported Cargo feature",
            "cargo-features=['no-such-cargo-feature']\n[workspace]\nmembers=['child']\n[workspace.package]\nversion='1.0.0'\nlicense-file='terms'\n",
        ),
    ];
    for (case, root_membership, parent, fields, version, redirect, license) in [
        (
            "ancestor redirect",
            None,
            Some(redirected_parent),
            inherited_fields,
            "2.0.0",
            true,
            Some("ws/terms"),
        ),
        (
            "containing workspace",
            containing_workspace,
            Some(redirected_parent),
            inherited_fields,
            "1.0.0",
            false,
            Some("terms"),
        ),
        (
            "excluded member",
            Some(("[]", "['./outside']")),
            Some(redirected_parent),
            inherited_fields,
            "2.0.0",
            true,
            Some("ws/terms"),
        ),
        (
            "member prefix overrides exclusion",
            Some(("['./outside/parent']", "['outside/parent/child']")),
            Some(redirected_parent),
            inherited_fields,
            "1.0.0",
            false,
            Some("terms"),
        ),
        (
            "explicit member with direct version and license fields",
            Some(("['outside/parent/child']", "['outside']")),
            Some(redirected_parent),
            "edition.workspace=true\nversion='1.0.0'\nlicense-file='terms'\n",
            "1.0.0",
            false,
            Some("outside/parent/child/terms"),
        ),
        (
            "glob member remains excluded",
            Some(("['outside/parent/*']", "['outside/parent/child']")),
            Some(redirected_parent),
            inherited_fields,
            "2.0.0",
            true,
            Some("ws/terms"),
        ),
        (
            "literal exclusions",
            Some(("[]", "['outside/*', 'outside/../outside']")),
            Some(redirected_parent),
            inherited_fields,
            "1.0.0",
            false,
            Some("terms"),
        ),
        (
            "absent redirect",
            containing_workspace,
            Some(missing_redirect),
            inherited_fields,
            "1.0.0",
            false,
            Some("terms"),
        ),
        (
            "unsupported Cargo feature with inherited version only",
            containing_workspace,
            Some("cargo-features=['no-such-cargo-feature']\n[workspace]\nmembers=['child']\n[workspace.package]\nversion='2.0.0'\n"),
            "edition='2024'\nversion.workspace=true\n",
            "1.0.0",
            false,
            None,
        ),
        (
            "own workspace root",
            containing_workspace,
            None,
            "edition='2024'\nversion.workspace=true\nlicense-file.workspace=true\n[workspace]\nresolver='3'\n[workspace.package]\nversion='1.0.0'\nlicense-file='terms'\n",
            "1.0.0",
            false,
            Some("outside/parent/child/terms"),
        ),
        (
            "direct fields",
            None,
            Some(redirected_parent),
            direct_fields,
            "1.0.0",
            true,
            None,
        ),
        (
            "standalone package",
            None,
            Some("invalid manifest\n"),
            "edition='2024'\nversion='1.0.0'\n[package.metadata]\nworkspace=true\n",
            "1.0.0",
            false,
            None,
        ),
        (
            "standalone with absent redirect",
            None,
            Some(missing_redirect),
            direct_fields,
            "1.0.0",
            false,
            None,
        ),
        (
            "standalone with absent ancestor",
            None,
            None,
            direct_fields,
            "1.0.0",
            false,
            None,
        ),
    ]
    .into_iter()
    .chain(invalid_ancestors.map(|(case, parent)| {
        (
            case,
            containing_workspace,
            Some(parent),
            inherited_fields,
            "1.0.0",
            false,
            Some("terms"),
        )
    })) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let source = root.join("source");
        let parent_directory = source.join("outside/parent");
        let child_directory = parent_directory.join("child");
        if let Some(parent) = parent {
            write_fixture(parent_directory.join("Cargo.toml"), parent);
            write_fixture(parent_directory.join("src/lib.rs"), "");
            write_fixture(parent_directory.join("terms"), b"Conflicting terms\r\n");
        }
        write_fixture(
            child_directory.join("Cargo.toml"),
            format!("[package]\nname='child'\n{fields}"),
        );
        write_fixture(child_directory.join("src/lib.rs"), "");
        let child_notice = b"Child notice\r\n";
        write_fixture(child_directory.join("NOTICE"), child_notice);

        let root_terms = b"Containing workspace terms\r\n";
        if matches!(case, "own workspace root" | "explicit member with direct version and license fields") {
            write_fixture(child_directory.join("terms"), root_terms);
        }
        if let Some((members, exclude)) = root_membership {
            write_fixture(
                source.join("Cargo.toml"),
                format!("[workspace]\nresolver='3'\nmembers={members}\nexclude={exclude}\n[workspace.package]\nversion='1.0.0'\nedition='2024'\nlicense-file='terms'\n"),
            );
            write_fixture(source.join("terms"), root_terms);
        }
        let workspace = source.join("ws");
        write_fixture(
            workspace.join("Cargo.toml"),
            "[workspace]\nresolver='3'\nmembers=['../outside/parent','../outside/parent/child']\n[workspace.package]\nversion='2.0.0'\nedition='2021'\nlicense-file='terms'\n",
        );
        let redirect_terms = b"Redirected workspace terms\r\n";
        let redirect_notice = b"Redirected workspace notice\r\n";
        write_fixture(workspace.join("terms"), redirect_terms);
        write_fixture(workspace.join("LICENSE"), redirect_notice);
        git(&source, &["init", "-q", "--template="]);
        git(&source, &["add", "."]);
        git(&source, &["commit", "-qm", case]);
        let revision = git(&source, &["rev-parse", "HEAD"]);

        create_app(root, "child", &source);
        cargo(root, &["generate-lockfile"]);
        let metadata = fixture_metadata(root);
        let child = metadata
            .packages
            .iter()
            .find(|package| package.name == "child")
            .unwrap();
        assert_eq!(child.version.to_string(), version, "{case}");
        assert_eq!(child.edition.to_string(), "2024", "{case}");
        if case == "own workspace root" {
            let mut mismatched_child = child.clone();
            mismatched_child.license_file = Some("../../../terms".into());
            let error = collect_fixture(&metadata, [&mismatched_child]).unwrap_err();
            assert!(error.to_string().contains("differs from Cargo metadata"), "{error}");
        }
        let mut expected = vec![("outside/parent/child/NOTICE", child_notice.as_slice())];
        let directory = child.manifest_path.as_std_path().parent().unwrap();
        if let Some(path) = license {
            let bytes = if redirect {
                redirect_terms.as_slice()
            } else {
                root_terms.as_slice()
            };
            let file = directory.join(child.license_file.as_ref().unwrap().as_std_path());
            assert_eq!(fs::read(&file).unwrap(), bytes, "{case}");
            expected.push((path, bytes));
        } else {
            assert!(child.license_file.is_none(), "{case}");
        }
        if redirect {
            expected.push(("ws/LICENSE", redirect_notice.as_slice()));
        }
        let packages = if matches!(case,
            "direct fields" | "conflicting workspace declarations" | "explicit member with direct version and license fields" | "unsupported Cargo feature"
        ) {
            built_packages(root, &metadata)
        } else {
            vec![child]
        };
        let checkout = directory.ancestors().nth(3).unwrap();
        for (path, _) in &expected {
            fs::write(checkout.join(path), "Changed notice in Cargo checkout").unwrap();
        }
        let snapshot =
            collect_fixture(&metadata, packages).unwrap_or_else(|error| panic!("{case}: {error}"));
        assert_eq!(snapshot.manifest().packages.len(), 1, "{case}");
        assert_eq!(snapshot.manifest().files.len(), expected.len(), "{case}");
        let child = &snapshot.manifest().packages[0];
        assert_eq!(child.identity.name, "child", "{case}");
        for (path, bytes) in expected {
            let output = format!("git/{revision}/{path}");
            assert_eq!(snapshot.files()[&output], bytes, "{case}: {path}");
            assert!(child.notices.iter().any(|notice| notice.path == output
                && notice.origin == NoticeOrigin::GitFile { path: path.into() }));
        }
    }
}

#[test]
fn includes_redirected_workspace_notices_when_inheritance_matches_an_invalid_ancestor() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = root.join("source");
    write_fixture(
        source.join("outside/Cargo.toml"),
        "cargo-features=['no-such-cargo-feature']\n[workspace]\n[workspace.package]\nversion='1.0.0'\nedition='2024'\n",
    );
    write_fixture(
        source.join("outside/parent/Cargo.toml"),
        "[package]\nname='parent'\nversion='1.0.0'\nedition='2024'\nworkspace='../../ws'\n",
    );
    write_fixture(source.join("outside/parent/src/lib.rs"), "");
    write_fixture(
        source.join("outside/parent/child/Cargo.toml"),
        "[package]\nname='child'\nversion.workspace=true\nedition.workspace=true\n",
    );
    write_fixture(source.join("outside/parent/child/src/lib.rs"), "");
    write_fixture(
        source.join("outside/parent/child/NOTICE"),
        b"Child notice\r\n",
    );
    write_fixture(
        source.join("ws/Cargo.toml"),
        "[workspace]\nresolver='3'\nmembers=['../outside/parent','../outside/parent/child']\n[workspace.package]\nversion='1.0.0'\nedition='2024'\n",
    );
    write_fixture(source.join("ws/LICENSE"), b"Redirected workspace terms\r\n");
    git(&source, &["init", "-q", "--template="]);
    git(&source, &["add", "."]);
    git(&source, &["commit", "-qm", "matching workspace versions"]);
    let revision = git(&source, &["rev-parse", "HEAD"]);

    create_app(root, "child", &source);
    cargo(root, &["generate-lockfile"]);
    let metadata = fixture_metadata(root);
    let packages = built_packages(root, &metadata);
    let child = packages
        .iter()
        .find(|package| package.name == "child")
        .unwrap();
    assert_eq!(child.version.to_string(), "1.0.0");
    assert_eq!(child.edition.to_string(), "2024");

    let snapshot = collect_fixture(&metadata, packages).unwrap();
    assert_eq!(snapshot.manifest().packages.len(), 1);
    assert_eq!(snapshot.manifest().files.len(), 2);
    for (path, bytes) in [
        (
            "outside/parent/child/NOTICE",
            b"Child notice\r\n".as_slice(),
        ),
        ("ws/LICENSE", b"Redirected workspace terms\r\n".as_slice()),
    ] {
        let output = format!("git/{revision}/{path}");
        assert_eq!(snapshot.files()[&output], bytes);
        assert!(
            snapshot.manifest().packages[0]
                .notices
                .iter()
                .any(|notice| notice.path == output
                    && notice.origin == NoticeOrigin::GitFile { path: path.into() })
        );
    }
}

#[cfg(windows)]
#[test]
fn collects_git_notices_through_windows_manifest_path_references() {
    for (fields, workspace) in [
        (
            r"version='1.0.0'
license-file='legal\terms'",
            false,
        ),
        (
            r"version.workspace=true
license-file.workspace=true
workspace='..\ws'",
            true,
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let source = root.join("source");
        write_fixture(
            source.join("member/Cargo.toml"),
            format!("[package]\nname='member'\nedition='2024'\n{fields}\n"),
        );
        write_fixture(source.join("member/src/lib.rs"), "");
        let license = if workspace {
            write_fixture(
                source.join("ws/Cargo.toml"),
                r"[workspace]
resolver='3'
members=['../member']
[workspace.package]
version='1.0.0'
license-file='legal\terms'
",
            );
            "ws/legal/terms"
        } else {
            "member/legal/terms"
        };
        write_fixture(source.join(license), b"Original terms\r\n");
        git(&source, &["init", "-q", "--template="]);
        git(&source, &["add", "."]);
        git(&source, &["commit", "-qm", "Windows manifest references"]);
        let revision = git(&source, &["rev-parse", "HEAD"]);

        create_app(root, "member", &source);
        cargo(root, &["generate-lockfile"]);
        let metadata = fixture_metadata(root);
        let snapshot = collect_fixture(&metadata, built_packages(root, &metadata)).unwrap();
        let output = format!("git/{revision}/{license}");
        assert_eq!(snapshot.files()[&output], b"Original terms\r\n");
        assert_eq!(
            snapshot.manifest().packages[0].notices[0].origin,
            NoticeOrigin::GitFile {
                path: license.into()
            }
        );
    }
}

#[test]
fn skips_unusable_implicit_workspace_manifests() {
    const CASES: &[(&str, Option<&str>)] = &[
        #[cfg(unix)]
        ("dangling manifest", Some("missing")),
        ("manifest directory", None),
        #[cfg(unix)]
        ("cyclic manifest", Some("Cargo.toml")),
    ];
    for &(case, target) in CASES {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let source = root.join("source");
        let child = source.join("parent/child");
        write_fixture(child.join("src/lib.rs"), "");
        write_fixture(
            child.join("Cargo.toml"),
            "[package]\nname='child'\nedition='2024'\nversion.workspace=true\nlicense-file.workspace=true\n",
        );
        write_fixture(
            source.join("Cargo.toml"),
            "[workspace]\nresolver='3'\nmembers=[]\n[workspace.package]\nversion='1.0.0'\nlicense-file='terms'\n",
        );
        write_fixture(source.join("terms"), b"Workspace terms\r\n");
        if target.is_none() {
            fs::create_dir(source.join("parent/Cargo.toml")).unwrap();
            fs::write(source.join("parent/Cargo.toml/.keep"), "").unwrap();
        }
        git(&source, &["init", "-q", "--template="]);
        git(&source, &["add", "."]);
        if let Some(target) = target {
            link(&source, "parent/Cargo.toml", target);
        }
        git(&source, &["commit", "-qm", case]);
        let revision = git(&source, &["rev-parse", "HEAD"]);

        create_app(root, "child", &source);
        cargo(root, &["generate-lockfile"]);
        let metadata = fixture_metadata(root);
        let packages = built_packages(root, &metadata);
        let snapshot =
            collect_fixture(&metadata, packages).unwrap_or_else(|error| panic!("{case}: {error}"));
        assert_eq!(snapshot.manifest().packages.len(), 1, "{case}");
        assert_eq!(
            snapshot.files()[&format!("git/{revision}/terms")],
            b"Workspace terms\r\n",
            "{case}"
        );
    }
}

#[test]
fn rejects_empty_declared_git_license_file() {
    for (license, effective_path, diagnostic) in [
        ("license-file=''", "", "Invalid Git license-file path"),
        (
            "license-file.workspace=true",
            "..",
            "Unsafe relative notice path",
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let source = root.join("source");
        let member = source.join("member");
        write_fixture(member.join("src/lib.rs"), "");
        write_fixture(member.join("LICENSE"), b"Conventional original\r\n");
        write_fixture(
            member.join("Cargo.toml"),
            format!("[package]\nname='member'\nversion='1.0.0'\nedition='2024'\n{license}\n"),
        );
        write_fixture(
            source.join("Cargo.toml"),
            "[workspace]\nresolver='3'\nmembers=['member']\n[workspace.package]\nlicense-file=''\n",
        );
        git(&source, &["init", "-q", "--template="]);
        git(&source, &["add", "."]);
        git(&source, &["commit", "-qm", "empty license-file"]);

        create_app(root, "member", &source);
        cargo(root, &["generate-lockfile"]);
        let metadata = fixture_metadata(root);
        let member = metadata
            .packages
            .iter()
            .find(|package| package.name == "member")
            .unwrap();
        assert_eq!(
            member.license_file.as_ref().unwrap().as_str(),
            effective_path
        );
        let packages = built_packages(root, &metadata);
        let error = collect_fixture(&metadata, packages).unwrap_err();
        assert!(error.to_string().contains(diagnostic), "{license}: {error}");
    }
}

#[cfg(unix)]
#[test]
fn collects_notices_from_symlinked_checkout_ending_in_carriage_return() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = root.join("source");
    repository(
        &source,
        "[package]\nname='member'\nversion='1.0.0'\nedition='2024'\nlicense-file='terms'",
        b"Original terms\r\n",
    );
    git(&source, &["commit", "-qm", "checkout"]);
    let revision = git(&source, &["rev-parse", "HEAD"]);
    create_app(root, "member", &source);
    cargo(root, &["generate-lockfile"]);
    let metadata = fixture_metadata(root);
    let member = metadata
        .packages
        .iter()
        .find(|package| package.name == "member")
        .unwrap();
    let checkout = member.manifest_path.as_std_path().parent().unwrap();
    let physical = checkout.with_file_name("checkout\r");
    fs::rename(checkout, &physical).unwrap();
    std::os::unix::fs::symlink(&physical, checkout).unwrap();
    assert_eq!(
        checkout.canonicalize().unwrap().file_name().unwrap(),
        "checkout\r"
    );

    let metadata = fixture_metadata(root);
    let packages = built_packages(root, &metadata);
    let snapshot = collect_fixture(&metadata, packages).unwrap();
    assert_eq!(
        snapshot.files()[&format!("git/{revision}/terms")],
        b"Original terms\r\n"
    );
}

#[cfg(unix)]
#[test]
fn collects_notices_from_linked_git_package() {
    let vendor = tempfile::tempdir().unwrap();
    write_fixture(vendor.path().join("LICENSE"), b"Vendor license\r\n");
    git(vendor.path(), &["init", "-q", "--template="]);
    git(vendor.path(), &["add", "."]);
    git(vendor.path(), &["commit", "-qm", "vendor"]);
    let implicit_fields = "version.workspace=true\nlicense-file.workspace=true\n";
    for (fields, license_path, license_bytes) in [
        (
            implicit_fields,
            "outer/terms",
            b"Workspace terms\r\n".as_slice(),
        ),
        (
            "version.workspace=true\nlicense-file.workspace=true\nworkspace='..'\n",
            "outer/terms",
            b"Workspace terms\r\n".as_slice(),
        ),
        (
            "version='1.0.0'\nlicense-file='../terms'\n",
            ".actual/terms",
            b"Direct terms\r\n".as_slice(),
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let source = root.join("source");
        repository(
            &source,
            "[package]\nname='parent'\nversion='1.0.0'\nedition='2024'\n[dependencies]\nchild={path='outer/alias'}",
            b"Parent terms\r\n",
        );
        // Cargo discovers this package through the path dependency and skips
        // the hidden physical directory during recursive package discovery.
        let physical = source.join(".actual/child");
        write_fixture(physical.join("src/lib.rs"), "");
        write_fixture(
            physical.join("Cargo.toml"),
            format!("[package]\nname='child'\nedition='2024'\n{fields}"),
        );
        let workspace = source.join("outer");
        write_fixture(
            workspace.join("Cargo.toml"),
            "[workspace]\nresolver='3'\nmembers=['alias']\n[workspace.package]\nversion='1.0.0'\nlicense-file='terms'\n",
        );
        // Inherited paths use the workspace declaration. Direct paths traverse
        // the package alias to the physical parent.
        write_fixture(source.join("outer/terms"), b"Workspace terms\r\n");
        write_fixture(source.join(".actual/terms"), license_bytes);
        for (path, bytes) in [
            ("outer/LICENSE", b"Workspace license\r\n".as_slice()),
            (
                ".actual/LICENSE",
                b"Physical ancestor license\r\n".as_slice(),
            ),
            (".actual/child/NOTICE", b"Child notice\r\n".as_slice()),
            (
                "outer/unrelated/LICENSE",
                b"Unrelated license\r\n".as_slice(),
            ),
        ] {
            write_fixture(source.join(path), bytes);
        }
        git(&source, &["add", "."]);
        git(
            &source,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                &common::file_url(vendor.path()),
                ".actual/child/vendor",
            ],
        );
        link(&source, "outer/alias", "../.actual/child/vendor/..");
        git(&source, &["commit", "-qm", "linked package"]);
        let revision = git(&source, &["rev-parse", "HEAD"]);

        create_app(root, "child", &source);
        cargo(root, &["generate-lockfile"]);
        let metadata = fixture_metadata(root);
        let child = metadata
            .packages
            .iter()
            .find(|package| package.name == "child")
            .unwrap();
        assert!(child.manifest_path.ends_with("outer/alias/Cargo.toml"));
        assert_eq!(child.license_file.as_ref().unwrap().as_str(), "../terms");
        let packages = if fields == implicit_fields {
            built_packages(root, &metadata)
        } else {
            vec![child]
        };
        let cached_workspace = child
            .manifest_path
            .as_std_path()
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        fs::write(cached_workspace.join("terms"), b"Changed terms").unwrap();
        fs::write(cached_workspace.join("LICENSE"), b"Changed license").unwrap();
        fs::write(cached_workspace.join("Cargo.toml"), "Changed manifest").unwrap();
        fs::write(
            cached_workspace.parent().unwrap().join(".actual/terms"),
            b"Changed physical terms",
        )
        .unwrap();
        let snapshot = collect_fixture(&metadata, packages).unwrap();
        assert_eq!(snapshot.manifest().packages.len(), 1);
        let child = &snapshot.manifest().packages[0];
        assert_eq!(child.identity.name, "child");
        for (path, bytes) in [
            (license_path, license_bytes),
            ("outer/LICENSE", b"Workspace license\r\n".as_slice()),
            (
                ".actual/LICENSE",
                b"Physical ancestor license\r\n".as_slice(),
            ),
            (".actual/child/NOTICE", b"Child notice\r\n".as_slice()),
            (".actual/child/vendor/LICENSE", b"Vendor license\r\n"),
        ] {
            let output = format!("git/{revision}/{path}");
            assert_eq!(snapshot.files()[&output], bytes);
            assert!(child.notices.iter().any(|notice| notice.path == output
                && notice.origin == NoticeOrigin::GitFile { path: path.into() }));
        }
        for path in [".actual/terms", "outer/terms", "outer/unrelated/LICENSE"]
            .into_iter()
            .filter(|path| *path != license_path)
        {
            let output = format!("git/{revision}/{path}");
            assert!(!child.notices.iter().any(|notice| notice.path == output));
            assert!(!snapshot.files().contains_key(&output));
        }
    }
}

#[test]
fn collects_direct_notices_from_linked_license_directories() {
    for directory in ["shared", "."] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let source = root.join("source");
        repository(
            &source,
            "[package]\nname='member'\nversion='1.0.0'\nedition='2024'\nlicense-file='LICENSES/MIT.txt'",
            b"Other terms\r\n",
        );
        let documents = source.join(directory);
        write_fixture(documents.join("MIT.txt"), b"MIT terms\r\n");
        write_fixture(documents.join("Apache-2.0.txt"), b"Apache terms\r\n");
        write_fixture(documents.join("example.rs"), "");
        write_fixture(
            documents.join("nested/other.txt"),
            "Unselected nested document",
        );
        write_fixture(source.join("physical/LICENSES/ISC.txt"), b"ISC terms\r\n");
        fs::create_dir_all(source.join("vendor")).unwrap();
        git(&source, &["add", "."]);
        link(&source, "LICENSES", directory);
        let folder = if directory == "." {
            "folder".to_owned()
        } else {
            format!("{directory}/folder")
        };
        link(&source, &folder, "nested");
        link(&source, "physical/LICENSES/folder", "..");
        link(&source, "NOTICE", "physical");
        link(&source, "vendor/LICENSES", "../terms");
        git(&source, &["commit", "-qm", "license directories"]);
        let revision = git(&source, &["rev-parse", "HEAD"]);

        create_app(root, "member", &source);
        cargo(root, &["generate-lockfile"]);
        let metadata = fixture_metadata(root);
        let member = metadata
            .packages
            .iter()
            .find(|package| package.name == "member")
            .unwrap();
        let snapshot = collect_fixture(&metadata, [member]).unwrap();
        for (path, bytes) in [
            ("LICENSES/MIT.txt", b"MIT terms\r\n".as_slice()),
            ("LICENSES/Apache-2.0.txt", b"Apache terms\r\n".as_slice()),
            ("physical/LICENSES/ISC.txt", b"ISC terms\r\n".as_slice()),
            ("vendor/LICENSES", b"Other terms\r\n".as_slice()),
        ] {
            assert_eq!(snapshot.files()[&format!("git/{revision}/{path}")], bytes);
        }
        for path in [
            "LICENSES",
            "LICENSES/folder",
            "LICENSES/LICENSES",
            "LICENSES/example.rs",
            "LICENSES/nested/other.txt",
            "physical/LICENSES/folder",
            "physical/LICENSES/folder/LICENSES/ISC.txt",
            "NOTICE",
            "NOTICE/LICENSES/ISC.txt",
        ] {
            assert!(
                !snapshot
                    .files()
                    .contains_key(&format!("git/{revision}/{path}"))
            );
        }
        let origin = if directory == "." {
            "MIT.txt".into()
        } else {
            format!("{directory}/MIT.txt")
        };
        assert!(
            snapshot.manifest().packages[0]
                .notices
                .iter()
                .any(
                    |notice| notice.path == format!("git/{revision}/LICENSES/MIT.txt")
                        && notice.origin
                            == NoticeOrigin::GitFile {
                                path: origin.clone()
                            }
                )
        );
    }
}

#[test]
fn excludes_nested_license_directories_from_ancestor_notices() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let documents = root.join("documents");
    write_fixture(documents.join("MIT.txt"), b"MIT terms\r\n");
    git(&documents, &["init", "-q", "--template="]);
    git(&documents, &["add", "."]);
    git(&documents, &["commit", "-qm", "license documents"]);

    let source = root.join("source");
    repository(
        &source,
        "[package]\nname='parent'\nversion='1.0.0'\nedition='2024'\n[dependencies]\nchild={path='outer/child'}",
        b"Other terms\r\n",
    );
    write_fixture(
        source.join("outer/child/Cargo.toml"),
        "[package]\nname='child'\nversion='1.0.0'\nedition='2024'",
    );
    write_fixture(source.join("outer/child/src/lib.rs"), "");
    write_fixture(source.join("LICENSES/ISC.txt"), b"ISC terms\r\n");
    git(&source, &["add", "."]);
    git(
        &source,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            &common::file_url(&documents),
            "LICENSES/LICENSES",
        ],
    );
    link(
        &source,
        "outer/LICENSES/LICENSES",
        "../../LICENSES/LICENSES",
    );
    git(&source, &["commit", "-qm", "nested license directories"]);
    let revision = git(&source, &["rev-parse", "HEAD"]);

    create_app(root, "parent", &source);
    cargo(root, &["generate-lockfile"]);
    let metadata = fixture_metadata(root);
    for name in ["child", "parent"] {
        let package = metadata
            .packages
            .iter()
            .find(|package| package.name == name)
            .unwrap();
        let snapshot = collect_fixture(&metadata, [package]).unwrap();
        assert_eq!(
            snapshot.files()[&format!("git/{revision}/LICENSES/ISC.txt")],
            b"ISC terms\r\n"
        );
        assert_eq!(
            snapshot.manifest().files.len(),
            if name == "child" { 1 } else { 3 }
        );
        for path in [
            "LICENSES/LICENSES/MIT.txt",
            "outer/LICENSES/LICENSES/MIT.txt",
        ] {
            let output = format!("git/{revision}/{path}");
            if name == "parent" {
                assert_eq!(snapshot.files()[&output], b"MIT terms\r\n");
                assert!(
                    snapshot.manifest().packages[0]
                        .notices
                        .iter()
                        .any(|notice| notice.path == output
                            && notice.origin
                                == NoticeOrigin::GitFile {
                                    path: "LICENSES/LICENSES/MIT.txt".into()
                                })
                );
            } else {
                assert!(!snapshot.files().contains_key(&output));
            }
        }
    }
}

#[test]
fn reads_pinned_commits_despite_foreign_git_state() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let dependency = root.join("dependency");
    repository(
        &dependency,
        "[package]\nname='dependency'\nversion='1.0.0'\nedition='2024'\nlicense-file='terms'",
        b"Original terms",
    );
    git(&dependency, &["commit", "-qm", "dependency"]);
    create_app(root, "dependency", &dependency);
    cargo(root, &["generate-lockfile"]);
    let metadata = fixture_metadata(root);
    let package = metadata
        .packages
        .iter()
        .find(|package| package.name.as_str() == "dependency")
        .unwrap();
    let expected = collect_fixture(&metadata, [package]).unwrap();

    let checkout = package.manifest_path.parent().unwrap().as_std_path();
    let replacement = checkout.join("replacement");
    fs::write(&replacement, b"Replaced terms").unwrap();
    let replacement = git(checkout, &["hash-object", "-w", "replacement"]);
    let original = git(checkout, &["rev-parse", "HEAD:terms"]);
    git(checkout, &["replace", &original, &replacement]);
    assert_eq!(
        git(checkout, &["cat-file", "blob", &original]),
        "Replaced terms"
    );
    // Git queries a repository around the checkout, which must not run its program.
    git(root, &["init", "-q", "--template="]);
    git(root, &["add", "app/Cargo.toml"]);
    git(root, &["config", "core.fsmonitor", "echo >started; false"]);
    let snapshot = collect_fixture(&metadata, [package]).unwrap();
    assert_eq!(snapshot.files(), expected.files());
    assert!(!root.join("started").exists());

    // The environment is process-wide, so check it through the binary.
    #[cfg(feature = "cli")]
    {
        let output = root.join("notices");
        expected.write_to(&output).unwrap();
        let binary = env!("CARGO_BIN_EXE_cargo-license-notices");
        let mut command = std::process::Command::new(binary);
        command
            .current_dir(root.join("app"))
            .env("CARGO", env!("CARGO"))
            .env("CARGO_HOME", root.join("cargo-home"))
            .env("GIT_CONFIG_GLOBAL", root.join(".fixture-config"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["check", "--snapshot"])
            .arg(&output);
        for variable in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
        ] {
            command.env(variable, root.join("absent"));
        }
        // Git's own switch for its tests makes every repository look foreign.
        command.env("GIT_TEST_ASSUME_DIFFERENT_OWNER", "1");
        successful(command.output().unwrap());
    }
}

#[test]
fn bundled_and_empty_git_notices_do_not_cover_the_package() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = root.join("source");
    write_fixture(source.join("LICENSE"), b"");
    write_fixture(source.join("vendor/LICENSE"), b"Bundled code");
    repository(
        &source,
        "[package]\nname='member'\nversion='1.0.0'\nedition='2024'",
        b"",
    );
    git(&source, &["commit", "-qm", "bundled notice"]);
    create_app(root, "member", &source);
    cargo(root, &["generate-lockfile"]);
    let metadata = fixture_metadata(root);
    let error = collect_fixture(&metadata, &metadata.packages).unwrap_err();
    assert!(error.to_string().contains("\n  member 1.0.0\n"), "{error}");
}
