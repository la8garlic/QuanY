<div align="center">

<img src="assets/quany.png" width="88" height="88" alt="QuanY (泉涌)" />

# QuanY · 泉涌

**A local TXT and Markdown editor for Windows**
<br />
<sub>Plain local files · Synced multi-window views · Reviewable AI edits · Built-in MCP & CLI</sub>

<br />

[![Release](https://img.shields.io/github/v/release/la8garlic/QuanY?style=flat-square&label=release&color=0b57d0)](https://github.com/la8garlic/QuanY/releases/latest)
[![Platform](https://img.shields.io/badge/platform-Windows%20x64-444746?style=flat-square)](https://github.com/la8garlic/QuanY/releases/latest)
[![Windows CI](https://img.shields.io/github/actions/workflow/status/la8garlic/QuanY/windows.yml?branch=main&label=Windows%20x64&style=flat-square)](https://github.com/la8garlic/QuanY/actions/workflows/windows.yml)
[![License](https://img.shields.io/badge/license-AGPL--3.0%20%7C%20Commercial-146c2e?style=flat-square)](LICENSE)

[**Download Installer**](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY-Setup.exe) ·
[**User Guide**](docs/guide.en.md) ·
[**CLI Docs**](docs/cli.en.md) ·
[**MCP Setup**](docs/mcp.en.md) ·
[**Latest Release Notes**](https://github.com/la8garlic/QuanY/releases/latest) ·
[**简体中文**](README.md)

<br />

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/main-window.png" />
  <source media="(prefers-color-scheme: light)" srcset="docs/images/main-window-light.png" />
  <img src="docs/images/main-window.png" alt="QuanY main editor window (adapts to light and dark themes)" width="100%" />
</picture>

<sub>Main editor window (adapts to system light/dark mode) with Markdown Live Preview, syntax highlighting, KaTeX math, and margin outline</sub>

</div>

---

## Features

- **Local files first**: Opens and saves standard `.txt` and `.md` files directly in your own folders, while keeping drafts and snapshots in local SQLite. `.txt` stays lightweight with zero rendering overhead, and UTF-8, UTF-16, and GB18030 work losslessly.
- **Clean Markdown editing and reading**: Switch between Live Preview, Split View, and Reading View (`Ctrl+E`). Renders syntax highlighting, KaTeX math, Mermaid, and ECharts on demand, with frontmatter metadata cards, callout cards, `==highlight==`, footnotes and inline shortcuts (`Ctrl+I`, `Ctrl+Alt+B`, …); copy rich HTML, export a single-file HTML page or print the rendered view to PDF.
- **Multi-window and cloned views**: Tear off or merge tabs like a browser. Open the same document in multiple synced windows—each with its own scroll position, read-only toggle, and undo history—and save or restore full window layouts in one click.
- **Fast navigation**: Jump across files, drafts, commands, headings, and `:line` numbers with `Ctrl+K`; in-page find offers match case, whole word, find in selection and a hit counter with highlights; `Ctrl+Shift+F` searches folders (regex, case, unsaved text included) with safe bulk replace; `Ctrl+B` keeps a standalone outline window synced to your active document.
- **Reviewable AI and script edits**: External edits do not overwrite disk files by default. QuanY snapshots the document first, applies minimal diffs with concurrency checks, and highlights changes inline so you can accept or revert a single change, compare a disk conflict, or keep labelled, pinned, source-badged snapshots. Includes a zero-dependency MCP server (`quany mcp`), CLI (`quany`), metadata-only event stream (`watch`), status bar slots (`status-slot`, see [`examples/typing-speed.py`](examples/typing-speed.py)), and local `pipes.json` hooks — with a copyable setup generated on the **Integrations** settings page.
- **Themes and comfort**: Ships with 5 built-in themes (Chrome Sky, Midnight, Rice paper, Cool mist, Sage paper), hot-reloaded JSON themes, per-zone system fonts, and typewriter scrolling.

<div align="center">
  <img src="docs/images/markdown-split.png" alt="QuanY Markdown Split View with live Mermaid diagram and table" width="100%" />
  <br />
  <sub>Markdown Split View with live Mermaid diagram and GFM table</sub>
</div>

---

## MCP & CLI

The installer adds `quany` to your user `PATH`, so **Claude Desktop, Cursor, Claude Code, and Codex** can connect without Node or Python (12 tools, 7 resources, review-only by default; see [MCP Setup](docs/mcp.en.md) and [CLI Docs](docs/cli.en.md)):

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

| Edition | Download | Notes |
| --- | --- | --- |
| **Windows Installer** | [QuanY-Setup.exe](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY-Setup.exe) | Per-user install (no admin required), sets up `quany` CLI, `.txt`/`.md` file associations, tray startup, and verified updates |

> Only the per-user installer is distributed. To keep several libraries apart, name one with `--workspace <dir>`; the single-file portable edition is no longer shipped, and its old data can be scanned and moved to the Recycle Bin from Settings → About & updates → Legacy and portable cleanup.
>
> Built for **Windows x64** using [WebView2 Evergreen Runtime](https://developer.microsoft.com/microsoft-edge/webview2/). Before upgrading from v2.x, save any unlinked drafts; first launch automatically backs up the old database to `quany.sqlite3.v1.bak`.

<details>
<summary><strong>Keyboard shortcuts & building from source</strong></summary>

| Shortcut | Action | Shortcut | Action |
| --- | --- | --- | --- |
| `Ctrl+T` / `F2` | New draft / Rename & save | `Ctrl+K` | Files & commands (`>` / `@` / `:line`) |
| `Ctrl+O` / `Ctrl+N` | Open file / New window | `Ctrl+B` / `Ctrl+E` | Outline window / Reading view |
| `Ctrl+S` / `Ctrl+Shift+S` | Save / Save as | `Ctrl+F` / `Ctrl+Shift+F` | Find in file / Search folder |
| `Ctrl+W` / `Ctrl+Shift+T` | Close tab / Reopen closed | `Alt+1–9` / `Alt+← →` | Switch tab / Prev & next file |
| `Ctrl+Shift+V` | Paste plain text | `Ctrl+1–6` / `Ctrl+0` / `Ctrl+Enter` | Headings / body / toggle task |
| `F11` | Fullscreen | `Ctrl+,` | Settings |

Building from source requires 64-bit Node.js, Rust MSVC, VS 2022 C++ Build Tools, and the Windows SDK (see [Contributing](CONTRIBUTING.en.md)). Output is written to `release/distribution/`:

```powershell
npm ci
npm run distribute
```

</details>

---

## Docs, Community & License

- **Docs**: [User Guide](docs/guide.en.md) · [Custom Themes](docs/themes.en.md) · [CLI Docs](docs/cli.en.md) · [MCP Setup](docs/mcp.en.md) · [Release Notes](https://github.com/la8garlic/QuanY/releases) · [Contributing](CONTRIBUTING.en.md) · [Maintaining](docs/maintaining.en.md) · [Security](SECURITY.en.md) · [Code of Conduct](CODE_OF_CONDUCT.en.md)
- **Community**: [LINUX DO](https://linux.do/)
- **License**: Dual-licensed under **[AGPL-3.0-only](LICENSE)** and a **commercial license** (free for personal and open-source use; contact la8garlic for closed-source integration or redistribution). Trademark rights are reserved for "泉涌", "QuanY", and icons under `assets/`; palettes and templates under `themes/` use the [MIT License](themes/LICENSE). See [NOTICE](NOTICE).
