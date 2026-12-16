# Security & Code Signing Policy

## Supported Versions

Only the latest tagged release on the `main` branch receives fixes and security updates.

## Code Signing & Build Provenance

- Official release binaries (`sideeye.exe`) are built strictly from source in this public GitHub repository using GitHub Actions on GitHub-hosted `windows-latest` runners (no self-hosted runners).
- Releases are prepared for automated Authenticode signing via **SignPath Foundation** ([`.github/workflows/release.yml`](.github/workflows/release.yml) and [`docs/signpath-artifact-configuration.xml`](docs/signpath-artifact-configuration.xml)).
- SideEye contains no network client code, does not transmit camera frames or embeddings, and stores only local settings (`config.json`) and 128-D normalized vectors (`authorized_faces.json`) in `%LOCALAPPDATA%\SideEye\`.

## Team Roles (Maintainer Separation)

- **Maintainer / Repository Owner:** `@DoctorKishor`
- **Build Integrity:** Release tags (`v*`) trigger reproducible Cargo release builds checked by `cargo test --workspace` prior to artifact upload.

## Reporting a Vulnerability

If you discover a security or privacy vulnerability (for example, bypass of screen shield protection, unintended camera access while paused/locked, or unsafe Win32/FFI handling):

1. Please **do not** open a public issue with exploit details first.
2. Report privately via **GitHub Security Advisories** (`Security` tab → *Report a vulnerability* on https://github.com/DoctorKishor/SideEye-Windows/security/advisories).
3. You can expect an acknowledgment within 72 hours and a coordinated fix/release once verified.
