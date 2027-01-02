# Reference

The formats and rules behind the [README](../README.md).

## Match the build

Both commands run `cargo metadata --locked --offline`, so they need a filled
dependency cache and `Cargo.lock` (version 3 or 4) in the workspace root. Cargo's
`resolver.lockfile-path` setting is not supported. Repeat the options of the build:

- `--manifest-path PATH` selects the Cargo manifest. Use the working directory and
  path spelling of the build, including symlinks, so that package IDs match.
- `-F FEATURES`, `--all-features` and `--no-default-features` select features. For
  several builds, enable every feature that any of them used.
- `--target TUPLE` limits metadata to a target and the host. Repeat it for each
  target, or omit it for all platforms. It needs Cargo 1.91 or later in the
  inspected workspace.
- `--config KEY=VALUE` or `--config PATH` overrides Cargo configuration. Cargo does
  not pass its own `--config` options to subcommands.
- `--rustc PATH` selects the compiler.

`--build-messages` accepts `-` for standard input and can be repeated for builds
of the same workspace, lockfile and cache. Messages must be the complete UTF-8
output of successful builds.

### Without build messages

Without `--build-messages`, the normal and build dependencies of the default
workspace members are selected. Choose members with `-p NAME`, or with
`--workspace` and `--exclude NAME`. This can include packages that were never
built, because Cargo metadata unifies features and platforms.

## Snapshot

```text
notices/
  manifest.json
  registry/example-1.2.3-<identity-sha256>/LICENSE
  git/<commit>/LICENSE
  upstream/example/LICENSE
  runtime/COPYRIGHT
```

`collect` creates the directory atomically and never replaces an existing one.
`check --snapshot` allows no other files, directories, symbolic links or Windows
reparse points in it, so keep your own notices elsewhere.

`manifest.json` contains:

- `schema_version`, currently `2`.
- `lock_sha256`, the SHA-256 of `Cargo.lock`. Any change to that file requires a
  new snapshot.
- `packages`, the selected remote packages. Each has its locked `name`,
  `version` and `source`, its archive `checksum` if it comes from a registry, and
  `notices` with a `path` and an `origin`.
- `runtime`, the `version` and `revision` of Rust if its notices are included.
- `files`, the `bytes` and `sha256` of every other file by path.

| Origin `kind`   | Fields                                        |
| --------------- | --------------------------------------------- |
| `registry-file` | `archive_path` as spelled in the archive      |
| `registry-span` | `archive_path`, `offset`, `length`            |
| `git-file`      | `path` resolved within the pinned source tree |
| `upstream-file` | `repository`, `revision`, `path`              |

Output paths are portable. Collection fails if one is unsafe on Windows, has a
component longer than 255 bytes, or differs from another only by case or Unicode
normalization.

## Which files are collected

Names are compared without case or version suffixes, such as `v3` in `COPYINGv3`.
A file is a notice if it is not hidden, has no code or data extension and meets
one of these conditions:

- Its name starts or ends with a word such as license, copying, copyright, notice,
  patents, legal, authors, credits, attribution or acknowledgments, or starts with
  third-party. An extension counts as such an ending, as in `font.LICENSE`.
- It is a text named after a license, such as `OFL.txt` or `GPL-2.0`.
- It is directly under a directory such as `LICENSES` or `LICENSE-THIRD-PARTY`.

The file that `license-file` declares is always included and must exist and not be
empty. Other empty files are skipped.

This covers the package directory and everything below it, including checked-out
Git submodules. For Git dependencies it also covers notices directly in parent
directories and the dependency's workspace root, or in every candidate if the root
is ambiguous.

Notices in Git can be links to files or license directories in the pinned tree. A
broken link fails the run. Links to other directories are not followed.

Each package needs a notice of its own, not necessarily a license text. A notice for
bundled code in a subdirectory does not count. An entry in the supplemental catalog
counts, whatever it selects, so check that it covers the package itself.

### Supported sources

- Registries, including alternate and sparse ones, in Cargo's standard cache.
  Archives are limited to 1 GiB and selected files to 128 MiB.
- Git repositories over HTTP, HTTPS, SSH, `git://` and `file://`.
- Workspace members, whose notices you supply yourself.

Path dependencies outside the workspace, vendored directories and `local-registry`
replacements are rejected. So are source URLs with credentials, other than an SSH
user name.

The tool trusts your lockfile, cache, checkouts and compiler.

## Supplemental notices

Pass `--supplements legal` to both commands to add notices that discovery cannot
find in registry packages. Describe them in `legal/catalog.json`:

```json
{
  "schema_version": 2,
  "packages": [
    {
      "name": "example",
      "version": "1.2.3",
      "source": "registry+https://github.com/rust-lang/crates.io-index",
      "checksum": "<archive SHA-256 from Cargo.lock>",
      "upstream_notices": ["example/LICENSE"],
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
  "upstream_files": {
    "example/LICENSE": {
      "repository": "https://github.com/example/example",
      "revision": "<full upstream commit>",
      "path": "LICENSE",
      "sha256": "<original file SHA-256>"
    }
  }
}
```

- `archive_notices` selects files, or byte ranges of files, in the package's own
  archive. `output` is relative to the package's directory in the snapshot.
- `upstream_notices` adds files that the archive lacks, described in
  `upstream_files`. Store each one under `legal/upstream/`, here
  `legal/upstream/example/LICENSE`. Packages can share a file. The archive's
  `.cargo_vcs_info.json` usually names the commit.

Each package needs at least one of the two and must match `Cargo.lock`, even if
the build does not use it. Every upstream file must be used and match its digest.
Revisions and digests are lowercase and complete. The catalog is limited to
16 MiB and each upstream file to 64 MiB. The tool works offline and cannot
confirm the recorded origins, so check them yourself.

Review the catalog whenever dependencies change.

## Rust runtime

Pass `--runtime legal/rust` to both commands to include the notices of Rust's
standard library, with the build's compiler in `--rustc`, `RUSTC` or
`CARGO_BUILD_RUSTC`. Collect separately for builds with different compilers.

For each Rust release, prepare `legal/rust` with:

1. `COPYRIGHT`, `LICENSE-APACHE` and `LICENSE-MIT` from the source archive
   `https://static.rust-lang.org/dist/rustc-<version>-src.tar.xz`. Authenticate it
   with the `.asc` signature beside it and the
   [Rust signing key](https://static.rust-lang.org/rust-key.gpg.ascii).
2. `provenance.json`, with the digests of those files and of
   `share/doc/rust/COPYRIGHT-library.html` in the compiler's sysroot:

```json
{
  "version": "1.101.0",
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

With rustup, these commands print the current toolchain's values. The version and
revision are `release` and `commit-hash`.

```sh
compiler="$(rustup which rustc)"
"$compiler" -vV
wc -c "$("$compiler" --print sysroot)/share/doc/rust/COPYRIGHT-library.html"
shasum -a 256 "$("$compiler" --print sysroot)/share/doc/rust/COPYRIGHT-library.html"
```

`source` can also record the archive with both `archive_url` (HTTPS) and
`archive_sha256`. The compiler's release, commit and installed notice must match
the provenance.
