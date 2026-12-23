use cargo_license_notices::runtime::{LIBRARY_NOTICE, capture_runtime, read_retained};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const VERSION: &str = "1.2.3";
const REVISION: &str = "0123456789abcdef0123456789abcdef01234567";
const LIBRARY: &[u8] = b"<p>Rust library copyright</p>\n";

fn retain_fixture(directory: &Path, version: &str, revision: &str, library: &[u8]) {
    fs::create_dir_all(directory).unwrap();
    let mut records = serde_json::Map::new();
    for (name, bytes) in [
        ("COPYRIGHT", b"Copyright notice\r\n".as_slice()),
        ("LICENSE-APACHE", b"Apache license\n"),
        ("LICENSE-MIT", b"MIT license\n"),
        (LIBRARY_NOTICE, library),
    ] {
        if name != LIBRARY_NOTICE {
            fs::write(directory.join(name), bytes).unwrap();
        }
        records.insert(
            name.into(),
            json!({
                "bytes": bytes.len(),
                "sha256": hex::encode(Sha256::digest(bytes)),
            }),
        );
    }
    fs::write(
        directory.join("provenance.json"),
        serde_json::to_vec(&json!({
            "version": version,
            "revision": revision,
            "files": records,
            "source": {
                "repository": "https://github.com/rust-lang/rust",
            },
        }))
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn verifies_retained_originals_and_inventory() {
    let temp = tempfile::tempdir().unwrap();
    retain_fixture(temp.path(), VERSION, REVISION, LIBRARY);
    fs::write(temp.path().join("README.md"), b"Source details").unwrap();
    let retained = read_retained(temp.path()).unwrap();
    assert_eq!(retained.version(), VERSION);
    assert_eq!(retained.revision(), REVISION);
    assert_eq!(retained.files()["COPYRIGHT"], b"Copyright notice\r\n");
    assert_eq!(retained.files().len(), 4);
    retained.verify_library_notice(LIBRARY).unwrap();
    assert!(retained.verify_library_notice(b"Changed").is_err());

    fs::write(temp.path().join("COPYRIGHT"), b"Copyright notice!\n").unwrap();
    assert!(read_retained(temp.path()).is_err());
}

#[test]
fn accepts_caller_authenticated_repository_urls() {
    let temp = tempfile::tempdir().unwrap();
    retain_fixture(temp.path(), VERSION, REVISION, LIBRARY);
    let path = temp.path().join("provenance.json");
    let mut provenance: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for repository in [
        "https://github.com/rust-lang/rust.git",
        "https://example.invalid/fork/rust",
    ] {
        provenance["source"]["repository"] = json!(repository);
        let raw = format!("{}\r\n", serde_json::to_string_pretty(&provenance).unwrap());
        fs::write(&path, &raw).unwrap();
        let retained = read_retained(temp.path()).unwrap();
        assert_eq!(retained.files()["provenance.json"], raw.as_bytes());
        assert_eq!(retained.files()["COPYRIGHT"], b"Copyright notice\r\n");
        retained.verify_library_notice(LIBRARY).unwrap();
    }

    let credential = "synthetic-test-credential";
    let url = format!("https://user:{credential}@example.invalid/fork/rust");
    provenance["source"]["repository"] = json!(url);
    fs::write(&path, serde_json::to_vec(&provenance).unwrap()).unwrap();
    let error = read_retained(temp.path()).unwrap_err().to_string();
    assert!(error.contains("credential-free"));
    assert!(!error.contains(credential));

    provenance["source"] = json!(url);
    fs::write(&path, serde_json::to_vec_pretty(&provenance).unwrap()).unwrap();
    let error = read_retained(temp.path()).unwrap_err().to_string();
    assert!(error.contains(&path.display().to_string()));
    assert!(error.contains("at line ") && error.contains("column "));
    assert!(!error.contains(credential));
}

#[test]
fn captures_installed_compiler_and_rejects_changed_provenance() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let compiler_text = |args: [&str; 2]| {
        let output = Command::new(&rustc)
            .current_dir(root)
            .env("RUSTUP_AUTO_INSTALL", "0")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{} failed", args.join(" "));
        String::from_utf8(output.stdout).unwrap()
    };
    let report = compiler_text(["--version", "--verbose"])
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let field = |prefix: &str| {
        report
            .lines()
            .find_map(|line| line.strip_prefix(prefix))
            .unwrap()
    };
    let version = field("release: ");
    let revision = field("commit-hash: ");
    let sysroot_text = compiler_text(["--print", "sysroot"]);
    let sysroot = sysroot_text.strip_suffix('\n').unwrap();
    let sysroot = PathBuf::from(if cfg!(windows) {
        sysroot.strip_suffix('\r').unwrap_or(sysroot)
    } else {
        sysroot
    });
    let library = fs::read(sysroot.join("share/doc/rust").join(LIBRARY_NOTICE)).unwrap();

    let temp = tempfile::tempdir().unwrap();
    retain_fixture(temp.path(), version, revision, &library);
    let capture = || {
        let retained = read_retained(temp.path()).unwrap();
        capture_runtime(root, &rustc, retained, None)
    };
    let runtime = capture().unwrap();
    assert_eq!(runtime.compiler().report(), report);
    assert_eq!(runtime.compiler().sysroot(), sysroot);
    assert_eq!(runtime.files()[LIBRARY_NOTICE], library);

    #[cfg(feature = "cli")]
    {
        use cargo_license_notices::{FileRecord, Manifest, RuntimeRecord};

        let project = temp.path().join("project");
        fs::create_dir_all(project.join("src")).unwrap();
        fs::write(
            project.join("Cargo.toml"),
            "[package]\nname='runtime-fixture'\nversion='0.1.0'\nedition='2024'\n",
        )
        .unwrap();
        fs::write(project.join("src/lib.rs"), b"").unwrap();
        let compiler = sysroot
            .join("bin")
            .join(format!("rustc{}", env::consts::EXE_SUFFIX));
        let cargo = Path::new(env!("CARGO"));
        let command = |program: &Path| {
            let mut command = Command::new(program);
            command
                .current_dir(&project)
                .env("CARGO", cargo)
                .env("CARGO_HOME", temp.path().join("cargo-home"))
                .env("CARGO_NET_OFFLINE", "true")
                .env("RUSTC", &compiler)
                .env("RUSTUP_AUTO_INSTALL", "0")
                .env_remove("CARGO_TARGET_DIR")
                .env_remove("CARGO_BUILD_TARGET");
            command
        };
        let lock = command(cargo)
            .args(["generate-lockfile", "--offline"])
            .output()
            .unwrap();
        assert!(
            lock.status.success(),
            "{}",
            String::from_utf8_lossy(&lock.stderr)
        );

        let output = project.join("notices");
        let notices = |operation| {
            command(Path::new(env!("CARGO_BIN_EXE_cargo-license-notices")))
                .env_remove("RUSTC")
                .env_remove("CARGO_BUILD_RUSTC")
                .args([operation, "--runtime"])
                .arg(temp.path())
                .arg("--rustc")
                .arg(&compiler)
                .arg("--output")
                .arg(&output)
                .output()
                .unwrap()
        };
        for operation in ["collect", "check"] {
            let result = notices(operation);
            assert!(
                result.status.success(),
                "{}: {}",
                operation,
                String::from_utf8_lossy(&result.stderr)
            );
        }

        let manifest: Manifest =
            serde_json::from_slice(&fs::read(output.join("manifest.json")).unwrap()).unwrap();
        let files = runtime
            .files()
            .iter()
            .map(|(name, contents)| {
                let path = format!("runtime/{name}");
                assert_eq!(fs::read(output.join(&path)).unwrap(), *contents);
                let record = FileRecord {
                    bytes: contents.len() as u64,
                    sha256: hex::encode(Sha256::digest(contents)),
                };
                (path, record)
            })
            .collect();
        assert_eq!(
            manifest,
            Manifest {
                schema_version: 1,
                lock_sha256: hex::encode(Sha256::digest(
                    fs::read(project.join("Cargo.lock")).unwrap()
                )),
                packages: Vec::new(),
                runtime: Some(RuntimeRecord {
                    version: version.into(),
                    revision: revision.into(),
                }),
                files,
            }
        );

        let copyright = output.join("runtime/COPYRIGHT");
        let mut changed = fs::read(&copyright).unwrap();
        changed[0] ^= 1;
        fs::write(copyright, changed).unwrap();
        let failure = notices("check");
        assert!(!failure.status.success());
        assert!(String::from_utf8_lossy(&failure.stderr).contains("runtime/COPYRIGHT"));
    }

    assert_eq!(runtime.into_files().len(), 5);

    let mut changed = library.clone();
    changed[0] ^= 1;
    retain_fixture(temp.path(), version, revision, &changed);
    assert!(
        capture()
            .unwrap_err()
            .to_string()
            .contains("differs from retained provenance")
    );
    retain_fixture(temp.path(), version, REVISION, &library);
    assert!(
        capture()
            .unwrap_err()
            .to_string()
            .contains("differs from the retained notice release and commit")
    );
}

#[cfg(unix)]
#[test]
fn captures_linked_rust_library_notice_with_trailing_carriage_return() {
    use std::{
        collections::BTreeMap,
        ffi::OsStr,
        os::unix::fs::{PermissionsExt, symlink},
    };

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let retained_dir = root.join("retained");
    retain_fixture(&retained_dir, VERSION, REVISION, LIBRARY);
    let retained = read_retained(&retained_dir).unwrap();
    let original = root.join("library.html");
    fs::write(&original, LIBRARY).unwrap();
    let docs = root.join("docs");
    fs::create_dir(&docs).unwrap();
    symlink(&original, docs.join(LIBRARY_NOTICE)).unwrap();
    let sysroot = root.join("sysroot\r");
    let doc = sysroot.join("share/doc");
    fs::create_dir_all(&doc).unwrap();
    symlink(&docs, doc.join("rust")).unwrap();
    let report = format!(
        "rustc {VERSION} (fixture)\nhost: aarch64-apple-darwin\nrelease: {VERSION}\ncommit-hash: {REVISION}\n"
    );
    fs::write(root.join("report"), &report).unwrap();
    let rustc = root.join("fixture-rustc");
    fs::write(
        &rustc,
        r#"#!/bin/sh
case "$1 $2" in
  '--version --verbose') /bin/cat report ;;
  '--print sysroot') printf '%s\r\n' "$PWD/sysroot" ;;
  *) exit 1 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&rustc, fs::Permissions::from_mode(0o700)).unwrap();
    let environment = BTreeMap::from([("PATH".into(), root.as_os_str().to_owned())]);
    let runtime = capture_runtime(
        &root,
        OsStr::new("fixture-rustc"),
        retained,
        Some(&environment),
    )
    .unwrap();
    assert_eq!(
        runtime.compiler().banner(),
        format!("rustc {VERSION} (fixture)")
    );
    assert_eq!(runtime.compiler().report(), report);
    assert_eq!(runtime.compiler().sysroot(), sysroot);
    assert_eq!(runtime.files()[LIBRARY_NOTICE], LIBRARY);
}
