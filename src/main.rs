use cargo_license_notices::{
    NoticeSnapshot, Result, artifact_packages, collect, read_build_artifacts, runtime,
};
use cargo_metadata::{
    Artifact, CargoOpt, DependencyKind, Error as MetadataError, Metadata, MetadataCommand, Package,
    PackageId,
};
use clap::{Args, Parser, Subcommand};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    io::{self, BufReader},
    path::{Path, PathBuf},
    process::ExitCode,
};

#[derive(Parser)]
#[command(version, about, bin_name = "cargo license-notices")]
struct Cli {
    #[command(subcommand)]
    command: Operation,
}

#[derive(Subcommand)]
enum Operation {
    /// Verify selected notices, optionally comparing an existing snapshot.
    Check {
        #[command(flatten)]
        selection: Selection,
        /// Existing snapshot directory to compare.
        #[arg(long, value_name = "DIR")]
        snapshot: Option<PathBuf>,
    },
    /// Write original notices into a new directory.
    Collect {
        #[command(flatten)]
        selection: Selection,
        /// New snapshot directory to create.
        #[arg(long, value_name = "DIR")]
        output: PathBuf,
    },
}

#[derive(Args, Default)]
struct Selection {
    /// Cargo.toml to inspect.
    #[arg(long, value_name = "PATH")]
    manifest_path: Option<PathBuf>,
    /// Cargo configuration override (repeatable).
    #[arg(long, value_name = "KEY=VALUE|PATH")]
    config: Vec<String>,
    /// Workspace package name (repeatable).
    #[arg(
        short = 'p',
        long = "package",
        value_name = "NAME",
        conflicts_with = "workspace"
    )]
    packages: Vec<String>,
    /// Select all workspace members.
    #[arg(long)]
    workspace: bool,
    /// Exclude a workspace member (repeatable, requires --workspace).
    #[arg(long, value_name = "NAME", requires = "workspace")]
    exclude: Vec<String>,
    /// Filter Cargo metadata to this target tuple and the host (repeatable). Needs Cargo 1.91 or later.
    #[arg(long = "target", value_name = "TUPLE")]
    targets: Vec<String>,
    /// Activate Cargo features (repeatable).
    #[arg(short = 'F', long = "features")]
    features: Vec<String>,
    /// Disable Cargo default features.
    #[arg(long)]
    no_default_features: bool,
    /// Activate all Cargo features.
    #[arg(long)]
    all_features: bool,
    /// Successful JSON build output; use - for stdin (repeatable).
    #[arg(long, value_name = "FILE", conflicts_with_all = ["packages", "workspace", "exclude"])]
    build_messages: Vec<PathBuf>,
    /// Directory of catalog.json and the upstream notices it describes.
    #[arg(long, value_name = "DIR")]
    supplements: Option<PathBuf>,
    /// Directory of retained Rust runtime notices and provenance.json.
    #[arg(long, value_name = "DIR")]
    runtime: Option<PathBuf>,
    /// Compiler used for the build (required for runtime verification unless set by the environment).
    #[arg(long, value_name = "PATH")]
    rustc: Option<OsString>,
}

fn main() -> ExitCode {
    let mut args: Vec<_> = std::env::args_os().collect();
    // Cargo forwards the subcommand name as the first argument.
    if args.get(1).is_some_and(|arg| arg == "license-notices") {
        args.remove(1);
    }
    match run(Cli::parse_from(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Operation::Collect { selection, output } => {
            let notices = notices(&selection)?;
            notices.write_to(&output)?;
            let (files, packages) = counts(&notices);
            println!("Collected {files} for {packages}.");
        }
        Operation::Check {
            selection,
            snapshot,
        } => {
            let notices = notices(&selection)?;
            let (files, packages) = counts(&notices);
            if let Some(directory) = snapshot {
                notices.verify_directory(&directory)?;
                println!("Snapshot matches: {files} for {packages}.");
            } else {
                println!("Notices available: {files} for {packages}. No snapshot compared.");
            }
        }
    }
    Ok(())
}

fn counts(notices: &NoticeSnapshot) -> (String, String) {
    let count = |number: usize, noun: &str| {
        let plural = if number == 1 { "" } else { "s" };
        format!("{number} {noun}{plural}")
    };
    let manifest = notices.manifest();
    (
        count(manifest.files.len(), "file"),
        count(manifest.packages.len(), "package"),
    )
}

fn runtime_compiler(selection: &Selection) -> Result<OsString> {
    selection
        .rustc
        .clone()
        .or_else(|| std::env::var_os("RUSTC"))
        .or_else(|| std::env::var_os("CARGO_BUILD_RUSTC"))
        .filter(|path| !path.is_empty())
        .ok_or_else(|| {
            "Runtime notices require the build compiler (--rustc, RUSTC or CARGO_BUILD_RUSTC)"
                .into()
        })
}

fn metadata_command(selection: &Selection) -> MetadataCommand {
    let mut command = MetadataCommand::new();
    let mut options = vec!["--locked".into(), "--offline".into()];
    for config in &selection.config {
        options.extend(["--config".into(), config.clone()]);
    }
    if !selection.targets.is_empty() {
        // Cargo resolves the host using the same compiler as the metadata command.
        let mut targets: BTreeSet<_> = selection.targets.iter().map(String::as_str).collect();
        targets.insert("host-tuple");
        for target in targets {
            options.extend(["--filter-platform".into(), target.to_owned()]);
        }
    }
    command
        .other_options(options)
        .env("RUSTUP_AUTO_INSTALL", "0");
    if let Some(path) = &selection.manifest_path {
        command.manifest_path(path);
    }
    command.features(CargoOpt::SomeFeatures(selection.features.clone()));
    if selection.all_features {
        command.features(CargoOpt::AllFeatures);
    }
    if selection.no_default_features {
        command.features(CargoOpt::NoDefaultFeatures);
    }
    if let Some(rustc) = &selection.rustc {
        command.env("RUSTC", rustc);
    }
    command
}

fn reachable_packages<'a>(
    metadata: &'a Metadata,
    selection: &Selection,
) -> Result<Vec<&'a Package>> {
    let workspace = metadata.workspace_packages();
    let roots = if !selection.packages.is_empty() {
        selection
            .packages
            .iter()
            .map(|name| {
                workspace
                    .iter()
                    .copied()
                    .find(|package| package.name.as_str() == name)
                    .ok_or_else(|| format!("Unknown workspace package: {name}").into())
            })
            .collect::<Result<Vec<_>>>()?
    } else if selection.workspace {
        for name in &selection.exclude {
            if !workspace
                .iter()
                .any(|package| package.name.as_str() == name)
            {
                return Err(format!("Unknown excluded workspace package: {name}").into());
            }
        }
        workspace
            .into_iter()
            .filter(|package| {
                !selection
                    .exclude
                    .iter()
                    .any(|name| package.name.as_str() == name)
            })
            .collect()
    } else {
        metadata.workspace_default_packages()
    };
    if roots.is_empty() {
        return Err("No workspace packages selected".into());
    }
    let resolve = metadata
        .resolve
        .as_ref()
        .ok_or("Missing Cargo dependency graph")?;
    let nodes: BTreeMap<_, _> = resolve.nodes.iter().map(|node| (&node.id, node)).collect();
    let mut pending: Vec<&PackageId> = roots.iter().map(|package| &package.id).collect();
    let mut seen = BTreeSet::new();
    let mut packages = Vec::new();
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        let package = metadata
            .packages
            .iter()
            .find(|package| &package.id == id)
            .ok_or("Missing package in Cargo dependency graph")?;
        packages.push(package);
        let node = nodes.get(id).ok_or("Missing resolved Cargo package")?;
        for dep in &node.deps {
            if dep
                .dep_kinds
                .iter()
                .any(|kind| kind.kind != DependencyKind::Development)
            {
                pending.push(&dep.pkg);
            }
        }
    }
    Ok(packages)
}

fn artifacts(paths: &[PathBuf]) -> Result<Vec<Artifact>> {
    let mut artifacts = Vec::new();
    let mut used_stdin = false;
    for path in paths {
        let messages = if path.as_os_str() == "-" {
            if used_stdin {
                return Err("Read build messages from stdin only once".into());
            }
            used_stdin = true;
            read_build_artifacts(io::stdin().lock())
                .map_err(|error| format!("Cargo build messages from stdin: {error}"))?
        } else {
            let source = path.display();
            let file = fs::File::open(path)
                .map_err(|error| format!("Cannot open Cargo build messages {source}: {error}"))?;
            read_build_artifacts(BufReader::new(file))
                .map_err(|error| format!("Cargo build messages {source}: {error}"))?
        };
        artifacts.extend(messages);
    }
    Ok(artifacts)
}

fn notices(selection: &Selection) -> Result<NoticeSnapshot> {
    let rustc = selection
        .runtime
        .as_ref()
        .map(|_| runtime_compiler(selection))
        .transpose()?;
    let artifacts = artifacts(&selection.build_messages)?;
    // Resolve the platforms together so a target-only dependency can retain
    // its host-only build dependencies in the same graph.
    let metadata = metadata_command(selection).exec().map_err(|error| match error {
        // Cargo diagnostics can contain credentials from dependency URLs or configuration.
        MetadataError::CargoMetadata { .. } | MetadataError::ErrUtf8(_) => {
            "Cargo metadata failed (--locked --offline). Check Cargo.lock and the dependency \
             cache (cargo fetch --locked). Run cargo metadata --format-version 1 --locked --offline \
             with matching manifest, features, --filter-platform and --config options and the same \
             RUSTC for details."
                .to_owned()
        }
        MetadataError::Json(error) => format!(
            "Invalid Cargo metadata JSON at line {} column {}",
            error.line(),
            error.column()
        ),
        error @ (MetadataError::Io(_) | MetadataError::Utf8(_) | MetadataError::NoJson) => {
            error.to_string()
        }
    })?;
    let root = metadata.workspace_root.as_std_path().canonicalize()?;
    let lock_path = root.join("Cargo.lock");
    let read_lock = || {
        fs::read(&lock_path)
            .map_err(|error| format!("Cannot read {}: {error}", lock_path.display()))
    };
    let lock = read_lock()?;
    let packages = if artifacts.is_empty() {
        reachable_packages(&metadata, selection)?
    } else {
        artifact_packages(&metadata, &artifacts)?
    };
    let mut snapshot = collect(
        &lock,
        packages,
        &metadata.workspace_members,
        selection.supplements.as_deref(),
    )?;
    if let (Some(directory), Some(rustc)) = (&selection.runtime, rustc) {
        let retained = runtime::read_retained(directory)?;
        snapshot =
            snapshot.with_runtime(runtime::collect(Path::new("."), &rustc, retained, None)?)?;
    }
    if read_lock()? != lock {
        return Err("Cargo.lock changed during notice collection".into());
    }
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn resolves_target_only_packages_with_host_only_build_dependencies() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let host_os = std::env::consts::OS;
        let (target, target_os) = if host_os == "windows" {
            ("x86_64-unknown-linux-gnu", "linux")
        } else {
            ("x86_64-pc-windows-msvc", "windows")
        };
        for (directory, name, extra) in [
            (
                "",
                "fixture",
                format!(
                    "[workspace]\nmembers=['platform','helper','other']\n[target.'cfg(target_os=\"{target_os}\")'.dependencies]\nplatform={{path='platform'}}\n[target.'cfg(target_os=\"none\")'.dependencies]\nother={{path='other'}}\n"
                ),
            ),
            (
                "platform",
                "platform",
                format!(
                    "[target.'cfg(target_os=\"{host_os}\")'.build-dependencies]\nhelper={{path='../helper'}}\n"
                ),
            ),
            ("helper", "helper", String::new()),
            ("other", "other", String::new()),
        ] {
            let directory = root.join(directory);
            fs::create_dir_all(directory.join("src")).unwrap();
            fs::write(
                directory.join("Cargo.toml"),
                format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2024'\n{extra}"),
            )
            .unwrap();
            fs::write(directory.join("src/lib.rs"), "").unwrap();
        }
        let status = Command::new(env!("CARGO"))
            .current_dir(root)
            .env("CARGO_HOME", root.join("cargo-home"))
            .env_remove("CARGO_BUILD_TARGET")
            .args(["generate-lockfile", "--offline"])
            .status()
            .unwrap();
        assert!(status.success());
        let selection = Selection {
            manifest_path: Some(root.join("Cargo.toml")),
            packages: vec!["fixture".into()],
            targets: vec![target.into()],
            ..Selection::default()
        };
        let metadata = metadata_command(&selection)
            .current_dir(root)
            .env("CARGO_HOME", root.join("cargo-home"))
            .env_remove("CARGO_BUILD_TARGET")
            .exec()
            .unwrap();
        let selected = reachable_packages(&metadata, &selection).unwrap();
        assert_eq!(
            selected
                .iter()
                .map(|package| package.name.as_str())
                .collect::<BTreeSet<_>>(),
            BTreeSet::from(["fixture", "platform", "helper"])
        );
    }
}
