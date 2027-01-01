# Cargo License Notices

Collect the original license, copyright and notice files of the Rust
dependencies you distribute.

- **What you built.** Select packages from the messages of the real build, or
  from Cargo metadata.
- **Original bytes.** Read checksummed registry archives and pinned Git commits
  offline, never the unpacked sources.
- **No silent gaps.** A package without its own notice fails the run. Every such
  package is listed.
- **Checked in CI.** A deterministic snapshot records the origin and digest of
  each file, and `check` names every difference.

Your workspace's own notices and those of non-Cargo components are up to you.

## Install

```sh
cargo install --locked cargo-license-notices
```

This requires Rust 1.98 or later on Linux, macOS or Windows. Git dependencies
also require `git`.

## Quick start

In your Cargo workspace, build what you distribute and collect its notices into
a new directory:

```sh
cargo fetch --locked
cargo build --locked --offline --release --message-format=json-render-diagnostics > cargo-build.json
cargo license-notices collect --build-messages cargo-build.json --output notices
```

Windows PowerShell 5.1 writes UTF-16 with `>`, so use Command Prompt or
PowerShell 7.4 or later.

Review the result, since files are [found by
name](https://github.com/naviapps/cargo-license-notices/blob/main/docs/REFERENCE.md#which-files-are-collected).
Notices embedded in source files or stored under unusual names can still be
missing.

If packages are reported as missing original notices, use a
[supplemental catalog](https://github.com/naviapps/cargo-license-notices/blob/main/docs/REFERENCE.md#supplemental-notices)
for registry packages. For a Git dependency, add the notice upstream or use a
fork through Cargo's `[patch]`.

Binaries also contain Rust's standard library. To include its notices, prepare a
[runtime directory](https://github.com/naviapps/cargo-license-notices/blob/main/docs/REFERENCE.md#rust-runtime)
and pass it with `--runtime`.

### Check in CI

Keep the snapshot in your repository and compare it with each release build:

```sh
cargo license-notices check --build-messages cargo-build.json --snapshot notices
```

Use the messages of the build that produced the binary, and the same options as
for `collect`. Packages differ by platform, so keep one snapshot for each
target.

Digests cover exact bytes, so Git must not convert line endings. Add this to
`.gitattributes`. The last line is only for a supplemental catalog or runtime
directory that you keep in `legal`:

```gitattributes
Cargo.lock -text
notices/** -text
legal/** -text
```

Without `--snapshot`, `check` only verifies that all notices can be collected.
To update a snapshot, collect into another directory and compare the two before
replacing it. The
[reference](https://github.com/naviapps/cargo-license-notices/blob/main/docs/REFERENCE.md#snapshot)
describes its files.

### Match the build

Repeat the options of the build: `--manifest-path`, `--target`, `--features`,
`--all-features`, `--no-default-features` and `--config`. For several builds,
repeat `--build-messages` and enable every feature that any of them used. The
[reference](https://github.com/naviapps/cargo-license-notices/blob/main/docs/REFERENCE.md#match-the-build)
has the details, and explains how to select packages without build messages.

## Rust library

Omit the command-line interface by disabling default features:

```toml
[dependencies]
cargo-license-notices = { version = "0.1.1", default-features = false }
```

```rust
use cargo_license_notices::{
    Result, artifact_packages, cargo_metadata::MetadataCommand, collect, read_build_artifacts,
};
use std::{fs, io::BufReader, path::Path};

fn notices(build: &Path, output: &Path) -> Result<()> {
    let metadata = MetadataCommand::new()
        .other_options(vec!["--locked".into(), "--offline".into()])
        .exec()
        .map_err(|_| "Cannot resolve locked Cargo metadata")?;
    let lock = fs::read(metadata.workspace_root.join("Cargo.lock"))?;
    let artifacts = read_build_artifacts(BufReader::new(fs::File::open(build)?))?;
    let packages = artifact_packages(&metadata, &artifacts)?;
    let snapshot = collect(&lock, packages, &metadata.workspace_members, None)?;
    snapshot.write_to(output)
}
```

Use the manifest, features and configuration of the build for the metadata. If
you filter it by platform, include the host. Cargo's own errors can contain
credentials from dependency URLs, so the example does not pass them on.

See the [API documentation](https://docs.rs/cargo-license-notices) for runtime
notices and for access to the files without writing them.

## Other needs

This tool does not judge licenses or render a single document. See
[cargo-about](https://crates.io/crates/cargo-about) for a generated license
listing, [cargo-deny](https://crates.io/crates/cargo-deny) for license policies
and
[cargo-license](https://crates.io/crates/cargo-license) for an overview of license
expressions.

## Development

Run `mise run check` with [mise](https://mise.jdx.dev/).

## License

[MIT](https://github.com/naviapps/cargo-license-notices/blob/main/LICENSE)
