# Contributing to QuanY

[简体中文](CONTRIBUTING.md) · [Code of conduct](CODE_OF_CONDUCT.en.md) · [Security reports](SECURITY.en.md)

## Opening an issue

Use the bug or feature template in Issues. Include the QuanY and Windows versions, steps, expected behaviour and actual result. For save problems, reproduce with a disposable document and describe its encoding, whether another process has it open and whether the destination is writable. Report possible security issues privately.

## Developing on Windows

1. Install the Visual Studio 2022 Build Tools **Desktop development with C++** workload, Windows SDK and WebView2 Evergreen Runtime. [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)
2. Install 64-bit Node.js and the Rust MSVC toolchain. CI uses Node 24.12.0, Rust 1.100.0 and the `windows-2022` runner.
3. Clone your fork and branch from the latest `main`. Run these commands from the repository root:

```powershell
rustup toolchain install 1.100.0 --profile minimal --component rustfmt --component clippy
$env:RUSTUP_TOOLCHAIN = "1.100.0"
npm ci
cargo fmt --check
npm run build:ui
npm run test:ui
cargo clippy --workspace --release --locked --features custom-protocol -- -D warnings
cargo test --workspace --locked --features custom-protocol
cargo build -p quany-cli --release --locked
npm run build:portable
.\release\portable\QuanY.exe --workspace "$env:TEMP\quany-contributor"
```

`npm run dev` starts Vite and the development edition. SQLite, WebView2 preferences and new manuscripts live under `.quany-dev\data`. `--workspace` gives the application separate SQLite, text and WebView2 directories. Sign-in startup in the installed edition writes to the Windows user's registry, and global hotkeys belong to the desktop session. Use a dedicated Windows account or VM to exercise these features.

## Code and review

`ui/` contains the React interface, CodeMirror editor, Markdown rendering and command calls. `src/` implements SQLite persistence, file watching, external pipes, the agent bridge, window sessions and Windows integration. `crates/quany-protocol/` defines the bridge wire protocol, and `crates/quany-cli/` implements the Agent CLI and built-in zero-dependency stdio MCP server. Explain which entry point needs any new IPC, bridge command or window permission. For changes to persistence, describe behaviour on retries, library migration backups and external file changes.

Keep each PR focused and include verification commands and their results. Redacted light and dark screenshots help with UI changes. Commit lockfile updates alongside dependency changes and check distribution notices when adding a dependency. Maintainers squash-merge once the Windows check passes and review conversations are resolved.

QuanY source code is dual-licensed under AGPL-3.0-only and a commercial license. By submitting a pull request, external contributors grant the project maintainers a non-exclusive right to distribute their contribution under AGPL-3.0-only and under a commercial license. Preserve the original license and attribution notices for any third-party code you import.
