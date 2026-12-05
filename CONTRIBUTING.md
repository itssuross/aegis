# Contributing to Aegis

Aegis is completing v1.0.0 ahead of public archival. Current work focuses on release readiness, regression verification, and documentation of the implemented behavior. The public repository will become read-only after archival. [Security and archival policy](SECURITY.md)

## Engineering conventions

- Read `AGENTS.md` and inspect the relevant code and data flow before editing. Keep changes focused on the requested behavior. [Repository rules](AGENTS.md)
- Use freestanding Rust 2024 (`#![no_std]`, `#![no_main]`) and AArch64 assembly for kernel and EL0 sources. Aegis uses zero external crate dependencies and zero C source, headers, or C-generating build scripts.
- Use `#[unsafe(no_mangle)]` for unmangled symbols, `unsafe extern "C"` for foreign declarations, explicit `unsafe` blocks for unsafe operations, and `&raw const` or `&raw mut` for pointers to mutable statics.
- Limit comments to `// SAFETY:` invariants and brief hardware register, bitfield, or ABI notes that the code cannot express.
- Make one atomic Conventional Commit per created or modified file, in dependency order. Verify each change and stage only its file before committing. Use `<type>(<scope>): <concise description>` and keep artifacts and temporary files out of Git.

## Local verification

Use stable Rust with the `aarch64-unknown-none` target. Run `cargo build` or `cargo check` before committing Rust or assembly. Run the full QEMU regression suite for milestone verification.

```sh
./scripts/test-qemu.sh
```

The suite builds the debug and release profiles and verifies the four-core guest, the EL0 shell and drivers, persistent filesystem behavior, and PMM cleanup. Keep compiler output warning-free and preserve the regression assertions. Include the test result and any reproduction commands in the pull request. [Build and test guide](docs/BUILDING.md), [pull request template](.github/PULL_REQUEST_TEMPLATE.md)
