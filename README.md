# Cargo License Notices

Collect original license, copyright and notice files for Rust software from
dependencies selected by a Cargo build or Cargo metadata. Preserve bytes from
checksummed registry archives and pinned Git commits, optionally include Rust
runtime notices, and generate a deterministic manifest of their origins.

Supply your workspace's own notices and any non-Cargo notices separately.
To include Rust's release notices and the standard library's copyright notice,
prepare the [Rust runtime files](#rust-runtime) and pass `--runtime` to both
`collect` and `check`.

## Install

Building or installing requires Rust 1.99.1 or later and Cargo. Collection also
uses system Git for Git dependencies. Supports macOS, Linux and Windows.

```sh
cargo install --locked cargo-license-notices
```

Install the current Git version directly with Cargo.

```sh
cargo install --locked --git https://github.com/naviapps/cargo-license-notices.git
```

For a fixed Git version, use the install command in the corresponding
[GitHub release](https://github.com/naviapps/cargo-license-notices/releases).
From a local checkout, run `cargo install --locked --path .`.

## Quick start

From your Cargo workspace, prepare the locked dependency cache and collect notices
for an actual distribution build. If `Cargo.lock` is absent, run
`cargo generate-lockfile` first. Lockfile versions 3 and 4 are supported.

`collect` atomically creates a new directory and fails if it already exists.

```sh
cargo fetch --locked
cargo build --locked --offline --release --message-format=json > cargo-build.json
cargo license-notices collect --build-messages cargo-build.json --output notices
cargo license-notices check --build-messages cargo-build.json --output notices
```

Pass the same feature flags to `build`, `collect` and `check` so Cargo metadata
includes the optional dependencies you built. See [Match the build](#match-the-build).

If you see `Missing original notices for …`, a package's `license` expression
alone is insufficient. For registry packages, use [`--supplements`](#supplemental-registry-notices)
to select a file or byte range in the archive or supply a reviewed upstream original.

### CI checks

In CI, save `cargo-build.json` from the successful build that produced the
binary you distribute. Messages from an earlier build can still match a saved
snapshot even when the new binary uses different features.

Both `collect` and `check` use locked, offline Cargo metadata. Repeat the same
selection, Cargo configuration, supplement and runtime options used for collection.

```sh
cargo license-notices check --build-messages cargo-build.json
```

This verifies that the selected source notices can be collected. Add
`--output notices` to also compare them against the saved snapshot.

### Review a snapshot update

If `check --output` reports a difference, collect a fresh snapshot alongside
`notices/` using the same build messages and options.

```sh
cargo license-notices collect --build-messages cargo-build.json --output notices-new
```

Compare `notices/` with `notices-new/` for missing, extra or changed files.
If `manifest.json` differs, review the [manifest fields](#output) in order.

### Build message format

Supply complete UTF-8 JSON lines from successful builds (an initial BOM is
accepted). On Windows, use PowerShell 7.4 or later or Command Prompt to redirect
the build output. Windows PowerShell 5.1 writes UTF-16 with `>`.
Repeat `--build-messages` for multiple builds from the same workspace, lockfile
and cache, or use `--build-messages -` once for standard input. The artifact
selection includes host-side build dependencies.

## Select from Cargo metadata

After preparing the dependency cache, you can also collect from Cargo metadata.

```sh
cargo license-notices collect --output metadata-notices
cargo license-notices check --output metadata-notices
```

By default, this selects Cargo's default workspace members and follows their
normal and build dependency edges. Use repeatable `-p NAME` (`--package NAME`)
to select specific workspace members, or `--workspace` to select all members
with repeatable `--exclude NAME` to omit members. These package-selection options
cannot be combined with `--build-messages`.

Cargo metadata can unify features across workspace members, development
dependencies and platforms, so this mode may include dependencies that were
never built. Prefer actual build messages for distribution.

## Match the build

These options apply to both `collect` and `check`.

- `--manifest-path PATH` selects a manifest. Use the working directory and path
  spelling, including symlink aliases, of the build so Cargo package IDs match.
- `--target TRIPLE` filters metadata to the target and Cargo host. Repeat for
  multiple targets or omit for all platforms. Match targets used by
  `cargo fetch --locked --target TRIPLE`. Whole-workspace metadata may still
  require a full `cargo fetch --locked`. All supplied artifacts must match the
  resulting metadata.
- Match build features with repeatable `-F FEATURES` (`--features FEATURES`),
  `--all-features` and `--no-default-features`. For multiple builds, include the
  union of their features, retaining default features if any build used them.
  Use Cargo's `member/feature` syntax to specify workspace member features.
- `--rustc PATH` selects the compiler for metadata and runtime verification.

Cargo configuration files are read as usual. Cargo does not forward global
`--config` options to external subcommands. Pass repeatable `--config KEY=VALUE`
or `--config PATH` to `collect` and `check`, matching the overrides used to
generate the lockfile, fetch dependencies and build.
For example, with `release.toml`, run `cargo --config release.toml generate-lockfile`
first if the lockfile is absent. This example also enables the project's
`sqlite` feature for the build and both notice commands.

```sh
cargo --config release.toml fetch --locked
cargo --config release.toml build --locked --offline --release -F sqlite --message-format=json > configured-build.json
cargo license-notices collect --config release.toml -F sqlite --build-messages configured-build.json --output configured-notices
cargo license-notices check --config release.toml -F sqlite --build-messages configured-build.json --output configured-notices
```

Run `cargo license-notices collect --help` or `cargo license-notices check --help`
for the complete options.

## Output

A snapshot may contain the following files, depending on the selected packages
and options.

```text
notices/
  manifest.json
  registry/example-1.2.3-<identity-sha256>/LICENSE
  git/<commit>/LICENSE
  supplements/example/LICENSE
  runtime/COPYRIGHT
  runtime/LICENSE-APACHE
  runtime/LICENSE-MIT
  runtime/COPYRIGHT-library.html
  runtime/provenance.json
```

`manifest.json` sets `schema_version` to `1`. When reviewing a snapshot update,
compare these fields in order.

- `lock_sha256` is the SHA-256 of `Cargo.lock`. Even a whitespace change alters it.
- `packages` contains selected remote packages, with their exact locked `identity`
  (`name`, `version` and `source`), archive `checksum` where applicable, and
  `notices` entries with `path` and `origin`.
- `files` maps relative output paths to `bytes` and `sha256` for every
  snapshot file except the manifest itself, including retained provenance.
- `runtime` records the compiler's `version` and `revision`, present when runtime
  notices are included.

Each notice has an `origin` with a `kind` and its associated source fields.

| Kind            | Source fields                                 |
| --------------- | --------------------------------------------- |
| `registry-file` | `archive_path`                                |
| `registry-span` | `archive_path`, `offset`, `length`            |
| `git-file`      | `path` resolved within the pinned source tree |
| `upstream-git`  | `repository`, `revision`, `path`              |

Registry paths use exact package identities, Git paths use pinned commits, and
retained originals use supplemental catalog keys. Registry origins preserve the
raw package-relative path inside the archive.

`check --output` verifies the exact bytes and directory structure, including
`manifest.json`. Missing, extra or changed entries fail verification, as do
symbolic links and Windows reparse points.
Keep workspace-owned notices and other packaging files outside the snapshot
when using this check.

## Supported sources and notice discovery

Registry collection uses Cargo's standard `registry/src` and `registry/cache`
layout, including alternate registries. Archives must match the locked
checksum and are limited to 1 GiB compressed and 128 MiB per selected entry.
Vendored directory sources and `local-registry` replacements are unsupported.
Git collection reads pinned commits, following the commits recorded by the
superproject for selected packages or referenced notices in submodules.

Git and Git-index registry URLs use Cargo's URL identity rules, supporting HTTP,
HTTPS, SSH (including `git+ssh` and `ssh+git`), `git://` and `file://` URLs.
Sparse registries use HTTP or HTTPS. Source URLs must be credential-free, with
SSH usernames allowed. The manifest and catalog retain the exact locked source.

Filename-based discovery includes conventional license files (including vendor
names such as `LICENSE.leveldb`), copyright, COPYING, NOTICE, AUTHORS, attribution
and similar documents in package directories and their subdirectories, plus
documents directly under `LICENSES`. Git collection also includes direct notices
in applicable ancestor and workspace directories. It conservatively includes direct
notices from pinned workspace candidates when inherited version, edition and
license-file fields cannot identify a unique root.

Explicitly declared `license-file` paths must resolve to nonempty regular files.
Inherited Git `version`, `edition` and `license-file` declarations must agree with
Cargo metadata. Registry inheritance is resolved from the archived root manifest.
Git notice links resolve within pinned source trees. During filename-based discovery,
`LICENSES` directories reached through symlinks or pinned submodules include direct
license documents. Other directory symlinks and unrelated submodules are skipped.
Broken or cyclic notice links fail collection.

Manifest path references accept backslash separators on Windows. Archive entry
paths and logical Git tree paths use `/`. Registry selection normalizes redundant
separators and `.` components. References use exact filename case. Incidental
empty files and non-UTF-8 paths are skipped during discovery. Each selected remote
package requires a nonempty original notice, even if its manifest declares a
license expression.

Output requires portable relative paths with at most 255 UTF-8 bytes per
component, without Windows-reserved names or characters, case or
Unicode-normalization collisions, or file and directory conflicts.

External path dependencies are rejected. The distributor supplies workspace and
non-Cargo notices, establishes trust in the lockfile, cache, checkout and compiler,
and reviews the output for missing originals, including those embedded in source files.

## Supplemental registry notices

Use `--supplements legal` to include reviewed upstream originals missing from
registry archives, or select additional archive files and byte ranges. Put a
catalog such as the following at `legal/catalog.json`.

```json
{
  "schema_version": 1,
  "packages": [
    {
      "name": "example",
      "version": "1.2.3",
      "source": "registry+https://github.com/rust-lang/crates.io-index",
      "checksum": "<locked archive SHA-256>",
      "files": ["example/LICENSE"],
      "archive_notices": [
        { "kind": "file", "path": "vendor/README.md" },
        {
          "kind": "span",
          "path": "vendor/library.h",
          "offset": 0,
          "length": 1484,
          "output": "vendor/library.h.NOTICE"
        }
      ]
    }
  ],
  "files": {
    "example/LICENSE": {
      "repository": "https://github.com/example/example",
      "revision": "<full upstream commit>",
      "path": "LICENSE",
      "sha256": "<original file SHA-256>"
    }
  }
}
```

Every catalog package must match its exact identity and archive checksum in the
complete Cargo.lock, including packages unused in the current build. Package
`files` and `archive_notices` are independently optional, with at least one
nonempty. Keep package identities unique and avoid duplicate file references
within a package. Each top-level file must be referenced. Multiple packages can
share a retained original. Omit the top-level `files` map if retaining none.

Store the retained original at `legal/originals/example/LICENSE`, using the key
in the top-level `files` map. Record its credential-free repository URL without
query or fragment, full Git revision (40 or 64 lowercase hexadecimal
characters), repository-relative path and SHA-256 (64 lowercase hexadecimal
characters). The collector checks all retained hashes, including those for
unused catalog packages. The distributor authenticates upstream provenance.

Archive selections use normalized package-relative paths. A `file` copies a
nonempty regular archive entry. A `span` copies `length` bytes from the zero-based
`offset` to a package-relative `output` path. The span must be nonempty and fit
within the file. Selection outputs must be distinct, and spans cannot collide with
other notices. Required `license-file` and explicit archive selections must
exist and be nonempty even with supplements. The catalog is limited to 16 MiB
and each retained original to 64 MiB.

```sh
cargo license-notices collect --build-messages cargo-build.json --supplements legal --output notices-supplemented
cargo license-notices check --build-messages cargo-build.json --supplements legal --output notices-supplemented
```

Review and update the catalog and retained originals when dependencies change.

## Rust runtime

Include Rust's source release originals and the selected compiler's
standard-library notice with `--runtime`. Retain the original
`COPYRIGHT`, `LICENSE-APACHE` and `LICENSE-MIT` from the authenticated Rust
source release, together with `provenance.json`, in a directory such as
`legal/rust`.

Runtime verification requires the build compiler via `--rustc`, `RUSTC` or
`CARGO_BUILD_RUSTC`. Use that compiler for every step and collect runtime notices
separately for builds that use different compilers. This example uses the current
rustup toolchain.

```sh
compiler="$(rustup which rustc)"
"$compiler" -vV
sysroot="$("$compiler" --print sysroot)"
```

In PowerShell, use `$compiler = rustup which rustc`,
`& $compiler -vV` and `$sysroot = & $compiler --print sysroot`.

Record the `release` and `commit-hash` from the report and byte counts and SHA-256
digests of the three retained originals and `$sysroot/share/doc/rust/COPYRIGHT-library.html`.
Use `wc -c` and `sha256sum` or `shasum -a 256`. In PowerShell, use
`(Get-Item PATH).Length` and `(Get-FileHash -Algorithm SHA256 PATH).Hash.ToLowerInvariant()`.

The following example of `legal/rust/provenance.json` uses the release, commit,
byte counts and digests as placeholders for those from your build.

```json
{
  "version": "1.100.1",
  "revision": "<full Rust source commit>",
  "files": {
    "COPYRIGHT": { "bytes": 1571, "sha256": "<sha256>" },
    "LICENSE-APACHE": { "bytes": 9723, "sha256": "<sha256>" },
    "LICENSE-MIT": { "bytes": 1068, "sha256": "<sha256>" },
    "COPYRIGHT-library.html": { "bytes": 1512515, "sha256": "<sha256>" }
  },
  "source": { "repository": "https://github.com/rust-lang/rust" }
}
```

Use a 40-character lowercase hexadecimal Git commit and 64-character lowercase
hexadecimal SHA-256 digests. The `source.repository` URL may identify a mirror
or fork. Optionally include both `archive_url` (HTTPS) and `archive_sha256` in
`source`. Both URLs must be credential-free without query or fragment. The
distributor authenticates the source and archive. The collector verifies
retained bytes and the compiler's release, commit and installed HTML.

```sh
cargo license-notices collect --build-messages cargo-build.json --runtime legal/rust --rustc "$compiler" --output notices-with-runtime
cargo license-notices check --build-messages cargo-build.json --runtime legal/rust --rustc "$compiler" --output notices-with-runtime
```

The provenance file is limited to 1 MiB. Other files in the retained directory
are ignored. `--runtime` and `--supplements` can be combined.

## Rust library

Disable default features in your dependency declaration to omit the CLI.

```toml
[dependencies]
cargo-license-notices = { version = "0.1", default-features = false }
cargo_metadata = "0.23"
```

Obtain full metadata with the same manifest, features and Cargo configuration as
the build. Unfiltered metadata is valid. When filtering, include every build
target and the Cargo host. Supply the selected packages with the exact lockfile
and workspace member IDs from the build.

```rust
use cargo_license_notices::{artifact_packages, collect, read_build_artifacts, Result};
use cargo_metadata::MetadataCommand;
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
    snapshot.write_to(output)?;
    snapshot.verify_directory(output)
}
```

`collect` accepts caller-selected package metadata and an optional supplemental
catalog directory (for example, `Some(Path::new("legal"))`). Add runtime notices
to the snapshot before writing it to disk.

```rust
use cargo_license_notices::{runtime, NoticeSnapshot, Result};
use std::{ffi::OsStr, path::Path};

fn add_runtime(
    snapshot: NoticeSnapshot,
    root: &Path,
    compiler: &OsStr,
    retained_directory: &Path,
) -> Result<NoticeSnapshot> {
    let retained = runtime::read_retained(retained_directory)?;
    let runtime = runtime::capture_runtime(root, compiler, retained, None)?;
    snapshot.with_runtime(runtime)
}
```

Pass the build working directory and compiler. An explicit compiler path such
as `./bin/rustc` is joined to that directory before launch. Bare compiler
names use the platform's executable search rules. The final argument to
`capture_runtime` optionally supplies the build process environment. `None`
inherits the current environment. Prefer an absolute compiler path when
supplying an environment for a separate build directory, especially on Windows,
where relative `PATH` entries and fallback searches can use the calling process's
working directory and `PATH`.

Read the typed inventory with `snapshot.manifest()`. `snapshot.files()` and
`snapshot.into_files()` expose all snapshot bytes, including `manifest.json`,
for integration into another packaging format. `validate_output_paths` and
`write_files` support custom file collections.

See the [Rust API documentation](https://docs.rs/cargo-license-notices) for the
complete public interface.

## Development

Run the development checks from the checkout with [mise](https://mise.jdx.dev/).

```sh
mise run check
cargo package --locked
```

For a release, update the package version and lockfile, commit the changes,
and push a tag prefixed with `v` that matches the package version. The Release
workflow runs the checks, publishes to crates.io using Trusted Publishing, and
creates the GitHub release. Run the workflow manually to verify authentication.

Licensed under MIT. See `LICENSE`.
