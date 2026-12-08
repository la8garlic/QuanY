<div align="center">

<img src="assets/quany.png" width="88" height="88" alt="QuanY (泉涌)" />

# QuanY · 泉涌

**A fast, focused TXT & Markdown editor and reader for Windows**
<br />
<sub>Synced Multi-Window Cloning · Human–AI Review · Bidirectional Data Pipelines · Built-in MCP Server · Engineered for Speed</sub>

<br />

[![Release](https://img.shields.io/badge/release-v3.2.0-0b57d0?style=flat-square)](https://github.com/la8garlic/QuanY/releases/latest)
[![Platform](https://img.shields.io/badge/platform-Windows%20x64-444746?style=flat-square)](https://github.com/la8garlic/QuanY/releases/latest)
[![Windows CI](https://img.shields.io/github/actions/workflow/status/la8garlic/QuanY/windows.yml?branch=main&label=Windows%20x64&style=flat-square)](https://github.com/la8garlic/QuanY/actions/workflows/windows.yml)
[![License](https://img.shields.io/badge/license-AGPL--3.0%20%7C%20Commercial-146c2e?style=flat-square)](LICENSE)

[**Download Installer**](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY-Setup.exe) ·
[**Portable**](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY.exe) ·
[**User Guide**](docs/guide.en.md) ·
[**CLI Docs**](docs/cli.en.md) ·
[**MCP Setup**](docs/mcp.en.md) ·
[**v3.2.0 Notes**](docs/releases/v3.2.0.en.md) ·
[**简体中文**](README.md)

<br />

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/main-window.png" />
  <source media="(prefers-color-scheme: light)" srcset="docs/images/main-window-light.png" />
  <img src="docs/images/main-window.png" alt="QuanY main editor window (adapts to light and dark themes)" width="100%" />
</picture>

<sub>Chrome Sky / Midnight · Markdown Live Preview · Seamless Chrome Refresh tabs · Syntax highlighting & KaTeX math · Paper-edge outline ruler · External status slot</sub>

</div>

---

## Highlights

- **Native TXT & Markdown editing and reading**: Manuscripts live in your own folders as standard `.txt` and `.md` files, with drafts and snapshots in local SQLite. `.txt` carries zero rendering overhead; `.md` offers Live Preview, Split View and Pure Reading View (**Ctrl+E**) with on-demand syntax highlighting, KaTeX math, Mermaid and ECharts, screenshot pasting into `assets/`, URL-over-selection linking, clean paste (**Ctrl+Shift+V**), section folding, Chinese typography tools and lossless UTF-8 / UTF-16 / GB18030 support.
- **Multi-window cloning & fast navigation**: Detach and merge Chrome-style tabs freely, or clone one document into multiple synced windows with independent scroll, read-only state and undo stacks. Save and restore whole arrangements via **Window Layout Snapshots**; use **Ctrl+K** for files, commands, headings and `:line` jumps, **Ctrl+Shift+F** for folder search, and **Ctrl+B** for the standalone outline window that tracks the active editor.
- **Human–AI review & bidirectional pipelines**: External edits apply as minimal diffs with pre-edit snapshots, warm amber review pills (step-through, Compare and one-click Revert) and `base_version` concurrency checks. Ships with a zero-dependency **MCP server** (`quany mcp`), full **Agent CLI** (`quany`), privacy-safe NDJSON event stream (`watch`, metadata only) with status bar slots (`status-slot`, see [`examples/typing-speed.py`](examples/typing-speed.py)), plus local `pipes.json` external pipes.
- **Performance & visual craft**: Editor core decoupled from the React shell to cut typing repaints; tree-cached outlines and search counts; hash-cached, lazy-loaded math and diagrams; incremental long-document patching, fast pure-LF decoding, deduplicated folder/font scans, non-blocking Win32 window calls, `#![forbid(unsafe_code)]` and `unwrap_used = "deny"`. Styled with a clean Chrome Refresh / Material 3 visual language, 5 built-in themes (Chrome Sky [default], Midnight, Rice paper, Cool mist, Sage paper), hot-reloaded JSON themes, three-zone installed fonts, typewriter scrolling and a 4-mode visual-line caret guide.

<div align="center">
  <img src="docs/images/markdown-split.png" alt="QuanY Markdown Split View with live Mermaid diagram and GFM table" width="100%" />
  <br />
  <sub>Chrome Sky theme · Markdown Split View · Live Mermaid flowchart & GFM table</sub>
</div>

---

## Built-in MCP & CLI

The installer adds `quany` to your user `PATH` — no Node or Python runtime required to connect **Claude Desktop, Cursor, Claude Code or Codex** (12 tools, 7 resources, review-only by default without touching disk; see the [MCP setup guide](docs/mcp.en.md) and [CLI docs](docs/cli.en.md)):

```json
{
  "mcpServers": {
    "quany": {
      "command": "quany",
      "args": ["mcp", "--source", "claude-code"]
    }
  }
}
```

---

## Download & Build

| Edition | Download | Details |
| --- | --- | --- |
| **Windows Installer** | [QuanY-Setup.exe](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY-Setup.exe) | Per-user install (no admin rights), includes `quany` CLI, `.txt`/`.md` Default apps registration, tray sign-in startup and offline-signed updates |
| **Portable Single-File** | [QuanY.exe](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY.exe) | Zero registry writes; stores all data in sibling `QuanY-Data`, ready to move anywhere |

> Targets **Windows x64** with [WebView2 Evergreen Runtime](https://developer.microsoft.com/microsoft-edge/webview2/). Before upgrading from v2.x, save unlinked drafts to disk; first launch automatically creates a standalone `VACUUM INTO` backup at `quany.sqlite3.v1.bak`.

<details>
<summary><strong>Keyboard shortcuts & building from source (click to expand)</strong></summary>

| Shortcut | Action | Shortcut | Action |
| --- | --- | --- | --- |
| `Ctrl+T` / `F2` | New draft / Rename & save | `Ctrl+K` | Folders & commands (`>` / `@` / `:line`) |
| `Ctrl+O` / `Ctrl+N` | Open TXT·MD / New window | `Ctrl+B` / `Ctrl+E` | Standalone outline / Pure reading view |
| `Ctrl+S` / `Ctrl+Shift+S` | Save / Save as | `Ctrl+F` / `Ctrl+Shift+F` | Find in file / Search bound folder |
| `Ctrl+W` / `Ctrl+Shift+T` | Close tab / Reopen closed | `Alt+1–9` / `Alt+← →` | Switch tab / Prev & next file in folder |
| `Ctrl+Shift+V` | Paste without formatting | `Ctrl+1–6` / `Ctrl+0` / `Ctrl+Enter` | Markdown headings / body / task toggle |
| `F11` | Focus fullscreen | `Ctrl+,` | Settings |

Building requires 64-bit Node.js, Rust MSVC, VS 2022 C++ Build Tools and the Windows SDK (see [Contributing](CONTRIBUTING.en.md)). Artifacts are written to `release/distribution/`:

```powershell
npm ci
npm run distribute
```

</details>

---

## Documentation & Licensing

- **Docs**: [User guide & backups](docs/guide.en.md) · [Custom JSON themes](docs/themes.en.md) · [Agent CLI](docs/cli.en.md) · [MCP setup](docs/mcp.en.md) · [v3.2.0 release notes](docs/releases/v3.2.0.en.md) · [Contributing](CONTRIBUTING.en.md) · [Maintaining & releases](docs/maintaining.en.md) · [Security](SECURITY.en.md) · [Code of conduct](CODE_OF_CONDUCT.en.md)
- **License**: Dual-licensed under **[AGPL-3.0-only](LICENSE)** and a **commercial license** (free for personal and open-source use; contact la8garlic for proprietary integration or closed-source redistribution). Brand and trademark rights are reserved for "泉涌", "QuanY" and `assets/` icons; `themes/` palettes and templates use the [MIT License](themes/LICENSE). See [NOTICE](NOTICE).
