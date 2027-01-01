# Cargo License Notices

Follow the public contract in [README.md](README.md) and [docs/REFERENCE.md](docs/REFERENCE.md).

Collect original notices offline from checksummed Cargo registry archives,
pinned Git commits and the selected Rust compiler. Use Cargo's structured
metadata and build messages, plus system Git. The distributor establishes
trust in the inputs and handles product packaging and release execution.

Preserve original bytes and exact package identities. Verify locked archive
digests, require original notices and enforce portable output paths. Keep
source and configuration credentials out of inventories and diagnostics.

Use isolated Cargo homes and Git configuration for dependency fixtures.
Support the declared minimum Rust version and library use without the CLI.
Verify affected behavior when changing dependency version bounds.

Use the pinned Rust toolchain and `mise run check`.

Create version tags and releases only when asked. For a release, update the
version in `Cargo.toml`, `Cargo.lock` and the library example of the README,
commit to `main` and push a matching tag such as `v0.1.2`. The Release workflow
publishes it.

Write maintained code, comments and documentation in English.
