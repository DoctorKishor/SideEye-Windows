# Security & Code Signing Policy

## Supported Versions

Only the latest tagged release on the `main` branch receives fixes and security updates.

## Code Signing & Build Provenance

- Official release binaries (`sideeye.exe` and `sideeye-setup.exe`) are built strictly from source in this public GitHub repository using GitHub Actions on GitHub-hosted `windows-latest` runners (no self-hosted runners).
- Releases are configured for automated Authenticode signing via **SignPath Foundation** ([`.github/workflows/release.yml`](.github/workflows/release.yml) and [`docs/signpath-artifact-configuration.xml`](docs/signpath-artifact-configuration.xml)), signing `sideeye.exe` first and then embedding the signed `sideeye.exe` into `sideeye-setup.exe` before signing the installer.
- **Privacy Guarantee:** SideEye processes all webcam frames strictly in local RAM and never transmits camera images or face embeddings externally. The only network activity is the optional, toggleable read-only GitHub Releases update check (`auto_check_updates`, `WinHTTP`) verified with SHA-256 checksums (`SHA256SUMS.txt`). Local settings (`config.json`) and 128-D normalized vectors (`authorized_faces.json`) stay in `%LOCALAPPDATA%\SideEye\`. See [PRIVACY.md](PRIVACY.md).

## Team Roles

- **Author / Committer / Reviewer / Approver:** `@DoctorKishor`
- **Build Integrity:** Release tags (`v*`) trigger reproducible Cargo release builds verified by `cargo test --workspace` prior to artifact staging and signing.

## Reporting a Vulnerability

If you discover a security or privacy vulnerability (for example, bypass of screen shield protection, unintended camera access while paused/locked, update verification bypass, or unsafe Win32/FFI handling):

1. Please **do not** open a public issue with exploit details first.
2. Report privately via **GitHub Security Advisories** (`Security` tab → *Report a vulnerability* on https://github.com/DoctorKishor/SideEye-Windows/security/advisories).
3. You can expect an acknowledgment within 72 hours and a coordinated fix/release once verified.
4. Community interactions are governed by our [Code of Conduct](CODE_OF_CONDUCT.md).
