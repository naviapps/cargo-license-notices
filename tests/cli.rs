#![cfg(feature = "cli")]

mod common;

use cargo_license_notices::{SnapshotManifest, read_build_artifacts};
use cargo_metadata::{Message, Metadata};
use common::{cargo_command, git, successful, write_fixture};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, env, fs, path::Path, process::Command};

fn fixture_cargo(project: &Path, cargo_home: &Path, git_config: &Path) -> Command {
    let binary = Path::new(env!("CARGO_BIN_EXE_cargo-license-notices"));
    let path = env::join_paths(
        std::iter::once(binary.parent().unwrap().to_path_buf())
            .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )
    .unwrap();
    let mut command = cargo_command(project, cargo_home, git_config);
    command.env("PATH", path);
    command
}

#[test]
fn accepts_cargo_subcommand_and_direct_invocation() {
    let binary = env!("CARGO_BIN_EXE_cargo-license-notices");
    for args in [vec!["--help"], vec!["license-notices", "--help"]] {
        let output = Command::new(binary).args(args).output().unwrap();
        assert!(output.status.success());
        let help = String::from_utf8(output.stdout).unwrap();
        assert!(help.contains("cargo license-notices"));
        assert!(help.contains("collect"));
        assert!(help.contains("check"));
    }
    let output = Command::new(binary)
        .args(["license-notices", "--version"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains(env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn metadata_failures_do_not_disclose_dependency_credentials() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let cargo_home = temp.path().join("cargo-home");
    let git_config = temp.path().join("gitconfig");
    write_fixture(project.join("src/lib.rs"), "");
    write_fixture(&git_config, b"");
    let remote = "https://example.invalid/repo.git";
    let credential_url = "https://fixture-user:fixture-password@example.invalid/patched.git";
    let patch = format!("patch.\"{remote}\".sample.git='{credential_url}'");
    for (url, config) in [(credential_url, None), (remote, Some(patch.as_str()))] {
        write_fixture(
            project.join("Cargo.toml"),
            format!(
                "[package]\nname='fixture'\nversion='1.0.0'\nedition='2024'\n[dependencies]\nsample={{git='{url}'}}\n"
            ),
        );
        let mut command = fixture_cargo(&project, &cargo_home, &git_config);
        command.args(["license-notices", "check"]);
        if let Some(config) = config {
            command.args(["--config", config]);
        }
        let output = command.output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("Cargo metadata failed (--locked --offline)"));
        assert!(error.contains("cargo metadata --format-version 1 --locked --offline"));
        assert!(!error.contains("fixture-user"));
        assert!(!error.contains("fixture-password"));
    }
}

#[test]
fn collects_a_locked_cargo_build_and_detects_changed_notices() {
    let temp = tempfile::tempdir().unwrap();
    let dependency = temp.path().join("dependency");
    write_fixture(
        dependency.join("Cargo.toml"),
        "[package]\nname='sample'\nversion='1.0.0'\nedition='2021'\nlicense='MIT'\n",
    );
    write_fixture(dependency.join("src/lib.rs"), "pub fn sample() {}\n");
    let original = b"Original Git notice\r\n";
    write_fixture(dependency.join("LICENSE"), original);
    let git_config = temp.path().join("gitconfig");
    write_fixture(&git_config, b"");
    git(
        &dependency,
        &["init", "-q", "--template=", "-b", "topic/fix+q"],
    );
    git(&dependency, &["add", "Cargo.toml", "src/lib.rs", "LICENSE"]);
    git(&dependency, &["commit", "-qm", "fixture"]);
    git(&dependency, &["branch", "topic%2Ffix+q"]);
    let revision = git(&dependency, &["rev-parse", "HEAD"]);

    let project = temp.path().join("project");
    write_fixture(
        project.join("src/main.rs"),
        "fn main() { sample::sample(); #[cfg(feature=\"literal\")] sample_literal::sample(); }\n",
    );
    let cargo_home = temp.path().join("cargo-home");
    let cargo_command = |home: &Path| fixture_cargo(&project, home, &git_config);
    let cargo = |args: &[&str]| cargo_command(&cargo_home).args(args).output().unwrap();
    #[cfg(unix)]
    let cargo_home_alias = {
        let alias = temp.path().join("cargo-home-alias");
        std::os::unix::fs::symlink(&cargo_home, &alias).unwrap();
        alias
    };
    let dependency_url = common::file_url(&dependency);
    for (rust_version, lock_version) in [("1.82", 3), ("1.83", 4)] {
        let manifest = |url: &str| {
            format!(
                "[package]\nname='fixture'\nversion='1.0.0'\nedition='2021'\nrust-version='{rust_version}'\n[dependencies]\nsample={{git='{0}',branch='topic/fix+q'}}\nsample_literal={{package='sample',git='{0}',branch='topic%2Ffix+q',optional=true}}\n[features]\ndefault=['literal']\nliteral=['dep:sample_literal']\n",
                url,
            )
        };
        let manifest_path = project.join("Cargo.toml");
        fs::write(&manifest_path, manifest(&dependency_url)).unwrap();
        let lock_path = project.join("Cargo.lock");
        if lock_path.exists() {
            fs::remove_file(&lock_path).unwrap();
        }
        // Cargo fetches only the fixture's local Git repository. Subsequent
        // operations must work with Cargo's locked offline cache.
        successful(cargo(&["fetch"]));
        let lock_text = fs::read_to_string(&lock_path).unwrap();
        let lock: toml::Value = toml::from_str(&lock_text).unwrap();
        assert_eq!(lock["version"].as_integer(), Some(lock_version));
        let messages = successful(cargo(&[
            "build",
            "--locked",
            "--offline",
            "--message-format=json",
        ]));
        fs::write(project.join("build.json"), &messages).unwrap();

        let (remote_artifacts, other_messages): (Vec<_>, Vec<_>) = std::str::from_utf8(&messages)
            .unwrap()
            .lines()
            .partition(|line| {
                matches!(
                    serde_json::from_str::<Message>(line),
                    Ok(Message::CompilerArtifact(artifact))
                        if artifact.package_id.repr.starts_with("git+")
                )
            });
        assert_eq!(remote_artifacts.len(), 2);
        let other_messages = other_messages.join("\n");
        fs::write(
            project.join("joined.json"),
            format!(
                "Wrapper text\n{}\n{other_messages}\n",
                remote_artifacts.concat()
            ),
        )
        .unwrap();
        fs::write(
            project.join("bom.json"),
            format!(
                "\u{feff}{}\n{other_messages}\n",
                remote_artifacts.join("\n")
            ),
        )
        .unwrap();
        let failure = cargo(&[
            "license-notices",
            "check",
            "--build-messages",
            "build.json",
            "--build-messages",
            "joined.json",
        ]);
        assert!(!failure.status.success());
        let error = String::from_utf8_lossy(&failure.stderr);
        assert!(error.contains("joined.json"));
        assert!(error.contains("Invalid Cargo JSON build message at line 2"));
        assert!(!error.contains(dependency_url.as_str()));

        let failure = cargo(&[
            "license-notices",
            "check",
            "--build-messages",
            "build.json",
            "--build-messages",
            "missing.json",
        ]);
        assert!(!failure.status.success());
        assert!(
            String::from_utf8_lossy(&failure.stderr)
                .contains("Cannot open Cargo build messages missing.json")
        );

        let output = format!("notices-v{lock_version}");
        successful(cargo(&["license-notices", "collect", "--output", &output]));
        for build_messages in ["build.json", "bom.json"] {
            successful(cargo(&[
                "license-notices",
                "check",
                "--build-messages",
                build_messages,
                "--snapshot",
                &output,
            ]));
        }
        let failure = cargo(&[
            "license-notices",
            "check",
            "--build-messages",
            "build.json",
            "--no-default-features",
        ]);
        assert!(!failure.status.success());
        let error = String::from_utf8_lossy(&failure.stderr);
        assert!(error.contains("target \"sample\""));
        assert!(error.contains("--manifest-path"));
        assert!(error.contains("--features or --all-features"));
        assert!(!error.contains(dependency_url.as_str()));
        let inventory: SnapshotManifest =
            serde_json::from_slice(&fs::read(project.join(&output).join("manifest.json")).unwrap())
                .unwrap();
        let locked_sources = lock["package"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|package| package.get("source").and_then(toml::Value::as_str))
            .collect::<BTreeSet<_>>();
        assert_eq!(locked_sources.len(), 2);
        assert_eq!(
            inventory
                .packages
                .iter()
                .map(|package| package.identity.source.as_str())
                .collect::<BTreeSet<_>>(),
            locked_sources
        );

        // Cargo accepts legacy ref= branches in both lockfile versions, but
        // reports branch= in metadata. Keep the stored source and lock digest.
        let ref_lock = lock_text.replace("?branch=", "?ref=");
        assert_eq!(ref_lock.matches("?ref=").count(), 4);
        fs::write(&lock_path, &ref_lock).unwrap();
        let metadata: Metadata = serde_json::from_slice(&successful(cargo(&[
            "metadata",
            "--locked",
            "--offline",
            "--format-version",
            "1",
        ])))
        .unwrap();
        for branch in ["topic/fix+q", "topic%2Ffix+q"] {
            let reference = format!("?branch={branch}#{revision}");
            assert!(metadata.packages.iter().any(|package| {
                package
                    .source
                    .as_ref()
                    .is_some_and(|source| source.repr.ends_with(&reference))
            }));
        }
        let messages = successful(cargo(&[
            "build",
            "--locked",
            "--offline",
            "--message-format=json",
        ]));
        fs::write(project.join("build-ref.json"), messages).unwrap();
        let ref_output = format!("{output}-ref");
        successful(cargo(&[
            "license-notices",
            "collect",
            "--output",
            &ref_output,
        ]));
        successful(cargo(&[
            "license-notices",
            "check",
            "--build-messages",
            "build-ref.json",
            "--snapshot",
            &ref_output,
        ]));
        let inventory: SnapshotManifest = serde_json::from_slice(
            &fs::read(project.join(&ref_output).join("manifest.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            inventory
                .packages
                .iter()
                .map(|package| package.identity.source.clone())
                .collect::<BTreeSet<_>>(),
            locked_sources
                .iter()
                .map(|source| source.replace("?branch=", "?ref="))
                .collect::<BTreeSet<_>>()
        );
        assert_eq!(
            inventory.lock_sha256,
            hex::encode(Sha256::digest(ref_lock.as_bytes()))
        );
        assert_eq!(fs::read_to_string(&lock_path).unwrap(), ref_lock);
        fs::write(&lock_path, &lock_text).unwrap();

        // Cargo considers the trailing slash equivalent, preserving the locked
        // source spelling while reporting the manifest's new Git URL.
        fs::write(&manifest_path, manifest(&format!("{dependency_url}/"))).unwrap();
        let build = ["build", "--locked", "--offline", "--message-format=json"];
        let messages = successful(cargo(&build));
        fs::write(project.join("build.json"), messages).unwrap();
        assert_eq!(fs::read_to_string(&lock_path).unwrap(), lock_text);
        successful(cargo(&[
            "license-notices",
            "check",
            "--build-messages",
            "build.json",
            "--snapshot",
            &output,
        ]));

        #[cfg(unix)]
        {
            let aliased = successful(
                cargo_command(&cargo_home_alias)
                    .args(build)
                    .output()
                    .unwrap(),
            );
            fs::write(project.join("build-alias.json"), aliased).unwrap();
            successful(cargo(&[
                "license-notices",
                "check",
                "--build-messages",
                "build.json",
                "--build-messages",
                "build-alias.json",
                "--snapshot",
                &output,
            ]));
        }
        let notice = project
            .join(&output)
            .join("git")
            .join(&revision)
            .join("LICENSE");
        assert_eq!(fs::read(&notice).unwrap(), original);
        fs::write(notice, b"Changed").unwrap();
        assert!(
            !cargo(&["license-notices", "check", "--snapshot", &output])
                .status
                .success()
        );
    }

    let failure = cargo(&[
        "license-notices",
        "check",
        "--features",
        "missing-fixture-feature",
    ]);
    assert!(!failure.status.success());
    let error = String::from_utf8_lossy(&failure.stderr);
    assert!(error.contains("Cargo metadata failed (--locked --offline)"));
    assert!(error.contains("matching manifest, features"));
}

#[test]
fn collects_a_build_with_cargo_config_overrides() {
    let temp = tempfile::tempdir().unwrap();
    let original = temp.path().join("original");
    let patched = temp.path().join("patched");
    for (directory, notice) in [(&original, "Original terms"), (&patched, "Patched terms")] {
        write_fixture(
            directory.join("Cargo.toml"),
            "[package]\nname='sample'\nversion='1.0.0'\nedition='2024'\n",
        );
        write_fixture(directory.join("src/lib.rs"), "");
        write_fixture(directory.join("LICENSE"), notice);
        git(directory, &["init", "-q", "--template=", "-b", "patched"]);
        git(directory, &["add", "."]);
        git(directory, &["commit", "-qm", "fixture"]);
    }
    let revision = git(&patched, &["rev-parse", "HEAD"]);
    let original_url = common::file_url(&original);
    let patched_url = common::file_url(&patched);
    let project = temp.path().join("project");
    write_fixture(project.join("src/lib.rs"), "");
    write_fixture(
        project.join("Cargo.toml"),
        format!(
            "[package]\nname='fixture'\nversion='1.0.0'\nedition='2024'\n[dependencies]\nsample={{git='{original_url}'}}\n"
        ),
    );
    write_fixture(
        project.join("patch.toml"),
        format!("[patch.'{original_url}'.sample]\ngit='{patched_url}'\n"),
    );
    let branch = format!("patch.\"{original_url}\".sample.branch='patched'");
    let cargo_home = temp.path().join("cargo-home");
    let git_config = temp.path().join("gitconfig");
    write_fixture(&git_config, b"");
    let cargo = |args: &[&str]| {
        fixture_cargo(&project, &cargo_home, &git_config)
            .args(args)
            .output()
            .unwrap()
    };
    successful(cargo(&[
        "--config",
        "patch.toml",
        "--config",
        &branch,
        "fetch",
    ]));
    let lock = fs::read(project.join("Cargo.lock")).unwrap();
    let messages = successful(cargo(&[
        "--config",
        "patch.toml",
        "--config",
        &branch,
        "build",
        "--locked",
        "--offline",
        "--message-format=json",
    ]));
    fs::write(project.join("build.json"), messages).unwrap();
    assert!(
        !cargo(&["license-notices", "check", "--build-messages", "build.json"])
            .status
            .success()
    );
    successful(cargo(&[
        "license-notices",
        "collect",
        "--build-messages",
        "build.json",
        "--config",
        "patch.toml",
        "--config",
        &branch,
        "--output",
        "notices",
    ]));
    successful(cargo(&[
        "license-notices",
        "check",
        "--config",
        "patch.toml",
        "--config",
        &branch,
        "--snapshot",
        "notices",
    ]));
    let messages = successful(cargo(&[
        "--config",
        "patch.toml",
        "--config",
        &branch,
        "build",
        "--locked",
        "--offline",
        "-p",
        "sample",
        "--message-format=json",
    ]));
    let artifacts = read_build_artifacts(messages.as_slice()).unwrap();
    assert_eq!(artifacts.len(), 1);
    assert!(artifacts[0].package_id.repr.starts_with("git+"));
    fs::write(project.join("remote-build.json"), messages).unwrap();
    successful(cargo(&[
        "license-notices",
        "check",
        "--config",
        "patch.toml",
        "--config",
        &branch,
        "--build-messages",
        "remote-build.json",
        "--target",
        "host-tuple",
        "--target",
        if env::consts::OS == "windows" {
            "x86_64-unknown-linux-gnu"
        } else {
            "x86_64-pc-windows-msvc"
        },
        "--snapshot",
        "notices",
    ]));
    assert_eq!(
        fs::read(project.join("notices/git").join(revision).join("LICENSE")).unwrap(),
        b"Patched terms"
    );
    assert_eq!(fs::read(project.join("Cargo.lock")).unwrap(), lock);
}

#[test]
fn metadata_selection_follows_the_requested_members_and_runtime_edges() {
    let temp = tempfile::tempdir().unwrap();
    let git_config = temp.path().join("gitconfig");
    write_fixture(&git_config, b"");
    let dependency = temp.path().join("dependency");
    write_fixture(
        dependency.join("Cargo.toml"),
        "[workspace]\nmembers=['*-dep']\n",
    );
    for name in ["normal-dep", "build-dep", "dev-dep", "tool-dep"] {
        let directory = dependency.join(name);
        write_fixture(
            directory.join("Cargo.toml"),
            format!("[package]\nname='{name}'\nversion='1.0.0'\nedition='2024'\n"),
        );
        write_fixture(directory.join("src/lib.rs"), "");
        write_fixture(directory.join("LICENSE"), name);
    }
    git(&dependency, &["init", "-q", "--template="]);
    git(&dependency, &["add", "."]);
    git(&dependency, &["commit", "-qm", "fixture"]);

    let project = temp.path().join("project");
    let url = common::file_url(&dependency);
    write_fixture(
        project.join("Cargo.toml"),
        "[workspace]\nresolver='3'\nmembers=['app','tool']\ndefault-members=['app']\n",
    );
    for (name, dependencies) in [
        (
            "app",
            format!(
                "[dependencies]\nnormal-dep={{git='{url}'}}\n\
                 tool-dep={{git='{url}',optional=true}}\n\
                 [build-dependencies]\nbuild-dep={{git='{url}'}}\n\
                 [dev-dependencies]\ndev-dep={{git='{url}'}}\n"
            ),
        ),
        (
            "tool",
            format!("[dependencies]\ntool-dep={{git='{url}'}}\n"),
        ),
    ] {
        write_fixture(
            project.join(name).join("Cargo.toml"),
            format!("[package]\nname='{name}'\nversion='1.0.0'\nedition='2024'\n{dependencies}"),
        );
        write_fixture(project.join(name).join("src/lib.rs"), "");
    }
    let cargo_home = temp.path().join("cargo-home");
    let cargo = |args: &[&str]| {
        fixture_cargo(&project, &cargo_home, &git_config)
            .args(args)
            .output()
            .unwrap()
    };
    successful(cargo(&["fetch"]));
    let app = ["build-dep", "normal-dep"].as_slice();
    let all = ["build-dep", "normal-dep", "tool-dep"].as_slice();
    for (index, (selection, expected)) in [
        ([].as_slice(), app),
        (&["-p", "tool"], &["tool-dep"]),
        (&["-p", "app", "-p", "tool"], all),
        (&["--workspace"], all),
        (&["--all-features"], all),
        (&["--workspace", "--exclude", "tool"], app),
    ]
    .into_iter()
    .enumerate()
    {
        let output = format!("notices-{index}");
        let mut args = vec!["license-notices", "collect", "--output", &output];
        args.extend(selection);
        successful(cargo(&args));
        let manifest: SnapshotManifest =
            serde_json::from_slice(&fs::read(project.join(&output).join("manifest.json")).unwrap())
                .unwrap();
        let names: Vec<_> = manifest
            .packages
            .iter()
            .map(|package| package.identity.name.as_str())
            .collect();
        assert_eq!(names, expected, "{selection:?}");
    }
    for selection in [
        ["-p", "missing"].as_slice(),
        &["--workspace", "--exclude", "missing"],
        &["--supplements", "missing"],
    ] {
        let mut args = vec!["license-notices", "check"];
        args.extend(selection);
        let failure = cargo(&args);
        assert!(!failure.status.success());
        assert!(String::from_utf8_lossy(&failure.stderr).contains("missing"));
    }

    // Reports say what was compared.
    let available = successful(cargo(&["license-notices", "check"]));
    assert_eq!(
        String::from_utf8(available).unwrap(),
        "Notices available: 2 files for 2 packages. No snapshot compared.\n"
    );
    let outside = |cargo_home: &Path| {
        fixture_cargo(temp.path(), cargo_home, &git_config)
            .args(["license-notices", "check"])
            .args(["--manifest-path", "project/Cargo.toml"])
            .args(["--snapshot", "project/notices-0"])
            .output()
            .unwrap()
    };
    let matches = successful(outside(&cargo_home));
    // An empty cache must fail instead of being filled.
    assert!(!outside(&temp.path().join("empty-home")).status.success());
    assert_eq!(
        String::from_utf8(matches).unwrap(),
        "Snapshot matches: 2 files for 2 packages.\n"
    );

    let messages = successful(cargo(&[
        "build",
        "--locked",
        "--offline",
        "-p",
        "tool",
        "--message-format=json-render-diagnostics",
    ]));
    write_fixture(project.join("build.json"), messages);
    let check = fixture_cargo(&project, &cargo_home, &git_config)
        .args([
            "license-notices",
            "check",
            "--build-messages",
            "-",
            "--snapshot",
            "notices-1",
        ])
        .stdin(fs::File::open(project.join("build.json")).unwrap())
        .output()
        .unwrap();
    successful(check);
}
