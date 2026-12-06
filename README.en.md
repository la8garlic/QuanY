
# QuanY (泉涌)

[简体中文](README.md) · [Download Windows x64 installer](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY-Setup.exe) · [Portable](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY.exe) · [User guide](docs/guide.en.md)

QuanY is a Windows plain-text editor with English and Simplified Chinese interfaces. Manuscripts are saved as TXT files. Drafts, snapshots and window sessions stay in the local library.

![QuanY’s paper editor and floating command palette](docs/images/main-window.png)

## Getting started

1. Run `QuanY-Setup.exe` to install for your Windows account, or run the portable `QuanY.exe` directly.
2. Press **Ctrl+T** for a new draft and **F2** to name it and save to disk, or **Ctrl+O** to open an existing TXT.
3. Press **Ctrl+B** for the navigation hub. Bind a folder to browse its subfolders, or use a standalone window to see open files and drafts.
4. Press **Ctrl+,** for appearance, default save folder, shortcuts and tray behavior.

QuanY targets Windows x64 and uses the [Microsoft Edge WebView2 Evergreen Runtime](https://developer.microsoft.com/microsoft-edge/webview2/).

| Task | Controls |
| --- | --- |
| Write side by side | Drag a tab out of the title bar to create a window, or onto another window’s title bar to merge |
| Find and navigate | Press Ctrl+K for files and commands, type `>` for commands, `@` for headings, or `:line` to jump |
| Search text | Press Ctrl+F for the current document or Ctrl+Shift+F for the bound folder |
| Right-click the text | With no selection: paste, paste without formatting, a comparison view, read-only lock, find and snapshots. With a selection: search, text tools, external pipes and a reference card |
| Tear out a panel | Tear the folder or outline into its own window, or pop a selection out as an always-on-top note |
| Edit older files | QuanY detects UTF-8, UTF-8 BOM, BOM-marked UTF-16 and GB18030 including GBK, with UTF-8 conversion in the status bar |
| Compare and restore | Open Snapshots from the palette to compare lines or restore an earlier version |

## Building and contributing

Install Node.js, the Rust MSVC toolchain, Visual Studio C++ Build Tools and the Windows SDK. See the contribution guide for versions.

```powershell
npm ci
npm run distribute
```

The installer, portable executable and `SHA256SUMS.txt` are written to `release/distribution/`. Open **Settings → About & updates** for the data folder, updates, and third-party notices.

- [User guide and backups](docs/guide.en.md)
- [Contributing](CONTRIBUTING.en.md) · [Code of conduct](CODE_OF_CONDUCT.en.md)
- [Report a vulnerability privately](SECURITY.en.md) · [Repository and release operations](docs/maintaining.en.md)
- [Release history](https://github.com/la8garlic/QuanY/releases)

[Agent CLI guide](docs/cli.en.md)

## Licensing

QuanY source code is dual-licensed under [AGPL-3.0-only](LICENSE) and a commercial license. Personal and open-source use is free. Contact the author, la8garlic, for a commercial license for proprietary software integration or closed-source redistribution.

Brand and trademark rights are reserved for the names "泉涌" and "QuanY" and the application and document icons under `assets/`. JSON theme templates and built-in color palettes in `themes/` use the [MIT License](themes/LICENSE). See [NOTICE](NOTICE).
