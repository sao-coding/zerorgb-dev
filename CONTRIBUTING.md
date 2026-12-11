# Contributing to zerorgb

Thank you for your interest in contributing to **zerorgb**!

## Development Prerequisites

- **OS**: Windows 10 / 11 (x64)
- **Rust**: Stable toolchain (`rustup`, Rust 1.85+)
- **Node.js**: 20+ (with `npm`)
- **WebView2**: Preinstalled on Windows 10/11

## Running Without Hardware (Demo Mode)

You can run the full Tauri desktop app and CLI against virtual demo devices (`examples/plugins`):

```powershell
$env:ZERORGB_DEMO = "1"
$env:ZERORGB_PLUGIN_DIRS = "$PWD\examples\plugins"
cd apps/zerorgb
npm install
npx tauri dev
```

## Checks & Tests

Run these before opening a pull request:

```powershell
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --workspace --lib --bins
```

Frontend typecheck & build:

```powershell
cd apps/zerorgb
npm run build
```

Plugin golden packet tests (Git Bash / bash):

```bash
bash tools/check-plugins.sh
```

## Versioning & Releasing (Knope + Changesets)

`zerorgb` uses [Knope](https://knope.tech/) with `.changeset/` files (the same workflow as `sao-coding/locus`):

1. When your PR introduces a user-facing change or bug fix, add a changeset file in `.changeset/`:
   - Locally with Knope: `knope document-change`
   - Or create `.changeset/<short-name>.md` manually:
     ```markdown
     ---
     default: minor # or patch / major
     ---

     Short description of the change (#123)
     ```
2. Merging to `main` triggers `.github/workflows/version.yml`, which runs `knope prepare-release` to:
   - Bump `Cargo.toml`, `apps/zerorgb/package.json`, and `apps/zerorgb/src-tauri/tauri.conf.json`
   - Update `CHANGELOG.md` and `Cargo.lock`
   - Open or update the `chore(release): <version>` pull request
3. Merging the release PR tags `v<version>` and triggers `.github/workflows/release.yml` to build and publish the Windows NSIS installer, Portable ZIP, SHA-256 checksums, and GitHub build provenance attestations.
