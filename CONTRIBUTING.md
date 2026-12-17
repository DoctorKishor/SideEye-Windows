# Contributing to SideEye for Windows

Thanks for contributing! SideEye is MIT-licensed and aims to stay lightweight, privacy-first, and faithful to the design principles of [ishmael07/SideEye](https://github.com/ishmael07/SideEye).

All contributors and maintainers agree to follow our [Code of Conduct](CODE_OF_CONDUCT.md).

## Getting Started

1. Install Rust (`stable-x86_64-pc-windows-msvc`) and Visual Studio Build Tools with the Windows 11 SDK.
2. Run the full test suite:
   ```powershell
   cargo test --workspace
   ```
3. Test UI and overlay changes locally:
   ```powershell
   cargo run -p sideeye-win -- --popover
   ```

## Guidelines

- Keep `crates/sideeye-core` pure logic with zero OS/UI dependencies and comprehensive deterministic tests.
- Keep `crates/sideeye-win` strictly privacy-preserving: zero telemetry, analytics, crash uploads, or external transmission of camera frames or face embeddings. Keep the optional GitHub Releases update checker read-only, SHA-256 verified, and cleanly disableable via `auto_check_updates`.
- Preserve `with_arena_allocator(false)` and `with_memory_pattern(false)` on ONNX Runtime sessions so idle RAM remains minimal.
- Before opening a pull request, confirm `cargo test --workspace` passes with zero failures.
