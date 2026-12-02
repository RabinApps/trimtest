# Packaging

Release archives are built by `.github/workflows/release.yml` for six targets: Linux, macOS and Windows,
x86_64 and arm64. Windows archives are `trimtest-<target>.zip`; the others `.tar.gz`. Every archive has a
`.sha256` file and `SHA256SUMS` lists them all.

| Channel | How |
|---|---|
| Shell installer (Linux, macOS) | `install.sh` |
| PowerShell installer (Windows) | `install.ps1` |
| cargo-binstall | `[package.metadata.binstall]` in `crates/trimtest-cli/Cargo.toml` |
| crates.io | `cargo install trimtest`; the `crates` job in `release.yml` publishes on a `v*` tag when the `CARGO_REGISTRY_TOKEN` repository secret is set (skipped otherwise) |
| Scoop | `packaging/scoop/trimtest.json`: publish it in a bucket (`RabinApps/scoop-bucket`); `checkver` and `autoupdate` keep it current |
| winget | `packaging/winget/RabinApps.trimtest.yaml`: after each release run `wingetcreate update RabinApps.trimtest --urls <x64 zip url> <arm64 zip url> --version <v> --submit` (needs a GitHub token with `public_repo`); the `winget` job in `release.yml` does this for stable tags once the secret `WINGET_TOKEN` is set in the `release` environment and the package exists in winget-pkgs |

The hashes in the manifests are for v0.1.1; after each release take the new ones from the release's `SHA256SUMS`.
