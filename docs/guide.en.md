# User guide

[简体中文](guide.zh-CN.md) · [Home](../README.en.md)

## Install and launch

Download [QuanY-Setup.exe](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY-Setup.exe) for a per-user installation. To verify a download, compare `Get-FileHash .\QuanY-Setup.exe -Algorithm SHA256` with `SHA256SUMS.txt` from the same release. The installer also places the `quany` CLI at `bin\quany.exe` inside the installation folder and appends that `bin` folder to your user `PATH` (see the [CLI guide](cli.en.md) and [MCP setup guide](mcp.en.md)).

In the installed edition, choose **Settings → Windows & files → Default app (TXT / MD)** to open Windows Default apps and associate `.txt` and `.md` separately with **泉涌 QuanY**. Opening individual TXT or Markdown files from Explorer routes them to a standalone editor window. Dropping a file opens a tab. Dropping a folder can bind an empty editor, or open a new editor window bound to that folder.

## Tabs, windows and navigation

- Press **Ctrl+T** to open a draft. Press **F2** or double-click a tab to rename it in place. A linked document takes its tab label from the filename.
- Chrome-style tabs: drag a tab to reorder it, out of the title bar to move it into a new window, or onto another title bar to merge. Use the pin to keep a window on top and **Ctrl+Shift+T** to reopen a closed tab or window.
- Press **Ctrl+K**, or click the folder icon at the top left, for **Folders and commands**. With a folder bound, files are grouped by their real directories and you can create files and subfolders there; without one, the list shows open files, drafts and recently used documents. A file that is open elsewhere can be focused directly, and the row-end **New window** chip opens it in a standard new editor window; the file context menu also offers **Open in a new read-only window**.
- **Standalone outline window**: press **Ctrl+B** to toggle it. It is the only external tool window in the application. It follows whichever editor window has focus and always names the document it follows under its title bar, so switching between editor windows swaps the outline immediately and a background window never overwrites it with an empty one. While it is open the paper-edge outline ruler in the main window steps aside. The ruler itself can be switched off under **Appearance & layout**.
- Choose read-only reading from a tab’s context menu. Press Space to page down and Shift+Space to page up.
- **Several views of one document**: choose **Clone to a new window (synced)** from a tab’s context menu, or **Clone to a new window here** in the editor context menu, to immediately open a standard mergeable editor window landed at that exact position without dragging. Each view keeps its own scroll position, read-only state and undo history. When one document is open in several views, its tab shows the line that view is on (such as `L2964`), follows the scroll position once the caret is elsewhere, and the status bar shows how many views are synced.
- **Changes from other windows and agents**: when another window or an external agent, CLI or MCP tool (see the [CLI guide](cli.en.md) and [MCP setup guide](mcp.en.md)) edits the same document, the changed lines flash briefly and keep a thin marker in the left margin. When the changes are off screen or in more than one place, a review pill appears in the lower right; step through the changes with it and press **Esc** to dismiss it. Agent edits are highlighted in warm amber. The pill previews the current change as one line (original → revised) and can **accept** or **revert that single change**, or revert the whole rewrite; **Compare** opens version snapshots. An agent pill never times out — it stays until you accept, revert or close it.
- **Window layout snapshots and raising the group**: open **Window layout snapshots…** from **⋮** to name and save the position, tabs and reading place of every editor window, then restore or delete a saved layout in one step. **Show all editor windows** brings every editor window to the front together.
- **Disk conflict comparison**: when another program changes the file on disk, the conflict banner adds **Compare**, which puts the disk version beside your draft before you load the disk version, overwrite it or save elsewhere.

## Markdown writing and reading

QuanY supports both `.txt` and `.md` natively, with distinct cool-toned document icons and clean tab format icons. `.txt` stays clean and lightweight; when a scratch draft contains Markdown headings, fenced code, display math or tables, saving suggests `.md` automatically.

- **Three views**:
  - **Live preview** (default): renders formatting, math and diagrams as you write, revealing raw syntax on the line holding the caret.
  - **Split view**: places subtly dimmed Markdown source on the left beside a live preview on the right, with a draggable / keyboard-adjustable 30%–70% divider (remembered across sessions) and bidirectional fractional scroll sync. Switch between Live preview and Split view in **Settings → Appearance & layout** or via **Ctrl+K**.
  - **Pure reading view (Ctrl+E)**: distraction-free rendered reading with an image lightbox and one-click code copy; double-click blank paper or press **Ctrl+E** again to return to editing.
- **On-demand code, math and diagrams**: GFM tables and task lists, syntax-highlighted code blocks (highlight.js), inline and block math (KaTeX), Mermaid diagrams (`securityLevel: "strict"`), and ECharts or simplified `chart` blocks (automatically adapting to light/dark themes and JSON theme reloads, with unsafe DOM/redirect keys stripped). Heavy engines load only on demand and cache rendered output by content hash, adding zero overhead to `.txt` or plain-prose `.md`.
- **Pasting images and links**: paste PNG, JPEG or WebP screenshots into a saved `.md` file to save them under a sibling `assets/` directory and insert `![](assets/…)`. Paste an `http(s)` URL over a selected single-line phrase to turn it into `[phrase](url)`. A draft that has no file yet keeps its screenshots in a per-document sandbox inside the data folder and moves them into `assets/` when you name and save it. Local image resolution is strictly confined to the document’s directory. **Clean unused images…** works only on a `.md` that owns an `assets/` folder, lists the filenames it would delete before asking, and counts an image referenced only from an unsaved chapter in the library as still in use.
- **New syntax**: a YAML frontmatter block renders as a collapsible metadata card at the top of the page (a thin bar in Live preview); `> [!NOTE]`, `[!TIP]`, `[!IMPORTANT]`, `[!WARNING]` and `[!CAUTION]` render as titled callout cards; `==highlight==` renders as a marker and `[^footnote]` links both ways with the footnote list.
- **Inline shortcuts** (`.md` only, applied to the selection or the word at the caret): **Ctrl+I** italic, **Ctrl+Shift+X** strikethrough, **Ctrl+Shift+K** inline code, **Ctrl+Alt+B** bold (**Ctrl+B** stays with the outline window), **Ctrl+Shift+L** link.
- **Relative links and anchors**: click a link in the reading view or split preview, **Ctrl+click** it in the editor, or use the editor context menu (**Open linked document** / **Jump to linked heading**); a relative link to a sibling `.md` / `.txt` opens inside QuanY instead of a browser, and a `#anchor` then jumps to that heading. Anchors are matched against ATX headings (`#` to `######`) after dropping the `#`s, inline emphasis / code / strikethrough marks and runs of whitespace; Setext headings are not matched, and absolute paths, drive letters, UNC prefixes and `..` are refused.
- **Exporting**: **Ctrl+K** offers **Copy as rich HTML**, which puts the rendered page (styles included) on the clipboard; **Export as standalone HTML…** writes a single offline `<!doctype html>` file with images inlined as `data:`, KaTeX styling inlined, Mermaid kept as SVG — and ECharts blocks written out as source code cards, since a canvas cannot be serialised into static HTML; KaTeX’s own font files are not embedded, so formulas fall back to a serif stack. **Print / export PDF** renders Markdown into a hidden print sheet first, so paper carries the rendered page rather than its source.
- **Pair wrapping and Markdown editing ergonomics**:
  - Both `.txt` and `.md` support select-and-type wrapping for brackets and CJK quotes (`(`, `[`, `「`, `《`, etc.). `.md` adds `*`, `_`, `` ` `` and `~` (press twice to double-wrap, e.g. `*word*` → `**word**`).
  - **Smart Enter**: continues lists, tasks and blockquotes; pressing Enter on an empty item exits the list. **Shift+Enter** always inserts a plain line break.
  - **Tab / Shift+Tab**: indents and outdents lists, quotes and multi-line selections without moving focus out of the editor.
  - **Headings and tasks**: **Ctrl+1–6** set or toggle heading levels, **Ctrl+0** clears a heading back to body text, and **Ctrl+Enter** toggles a task checkbox.

## The editor’s right-click menu

Right-click the text and the menu offers only what can actually work at that spot — never an action that would fail, and never a row of greyed-out entries. Global commands (new draft, settings, themes) stay in **Ctrl+K**, and a submenu never nests more than one level deep.

**With no selection** (at most one contextual group on top):

- Pointer on a link: **Open link** / **Open linked document** / **Jump to linked heading** (matching the link kind) and **Copy link** are added.
- Otherwise, pointer on a heading line: **Collapse this section** / **Expand this section** is added.
- An editable view shows seven rows: Paste (Ctrl+V), Paste without formatting (Ctrl+Shift+V), Clone to a new window here, Read-only reading, Find and replace (Ctrl+F), Snapshots, Select all (Ctrl+A).
- A read-only view is trimmed to five rows: Resume editing, Clone to a new window here, Find (Ctrl+F), Snapshots, Select all (Ctrl+A).

**With a selection** (the menu opens straight on the clipboard rows; the status bar already reports the selection live, so there is no summary line on top):

- An editable view starts with Cut (Ctrl+X) / Copy (Ctrl+C) / Paste (Ctrl+V) / Paste without formatting (Ctrl+Shift+V, which replaces the selection with plain text).
- **Format ▸** (`.md` only): bold / italic / strikethrough / inline code / link, then quote / code block / bullet list / task list. A `.txt` file never shows this row.
- **Chinese typography ▸** (both `.md` and `.txt`): collapse extra blank lines; normalize spacing and punctuation.
- Flat, direct rows: find in this document; search the folder (the whole row is absent when no folder is bound, and the selected text is filled in and searched immediately).
- **Send to an external pipe ▸**: appears only when a configured pipe declares the current format.
- A read-only view keeps only Copy (Ctrl+C) and the two find rows.

## Paste without formatting and section folding

- **Paste without formatting (Ctrl+Shift+V)** normalizes line endings, strips non-semantic zero-width noise (such as zero-width spaces and BOM, while preserving meaningful joiners like ZWJ/ZWNJ) and trailing blanks, collapses runs of three or more blank lines down to one, and conservatively rejoins Chinese sentences that a hard wrap cut in half. Lists, headings, quotes, tables, fenced code blocks and inline code are left exactly as they are. The insert is a single transaction, so one **Ctrl+Z** takes it back.
- **Section folding**: a `.md` file folds an ATX heading (`#` to `######`) up to the next heading of the same or a shallower level; a `.txt` file folds its chapter rules (第 X 章 / 节 / 回 / 卷 / 幕). Folding takes no gutter width — the hidden range simply shows a “…” placeholder in the text — and is toggled from the right-click menu.

## External pipes

An external pipe hands the selected text to a local command-line tool and writes back what the tool produced. Pipes are configured in `pipes.json` in the data directory, written by you and never by the front end. The webview only names a `pipe_id` and hands over the selection; the command line, its arguments and its timeout are looked up by the host, so no IPC payload can ever reach a process spawn.

```json
[
  {
    "id": "tidy-prose",
    "name": "Tidy prose",
    "command": "python",
    "args": ["D:\\tools\\tidy.py"],
    "timeout_ms": 15000,
    "formats": ["txt", "md"]
  }
]
```

- `id` must match `^[a-z0-9][a-z0-9_-]{0,31}$` and be unique; `name` is the menu label, at most 32 characters.
- `command` and `args` are passed item by item — never through a shell, never as a concatenated string.
- `timeout_ms` defaults to 15 seconds and is clamped to 1–60 seconds; a timed-out tool is killed explicitly.
- `formats` accepts only `txt` and `md`, and decides which kind of manuscript shows this pipe.
- At most 12 pipes. A malformed row is skipped with a note on stderr and never fails the whole file.
- Input is capped at 1 MiB, standard output at 2 MiB and standard error at 64 KiB.
- No level of the menu exceeds nine rows, so the right-click menu lists at most the first nine pipes that match the current format.

A version snapshot is taken before the run. When the tool answers, only the minimal change inside the selection is written back as a single undoable step (**Ctrl+Z**), and the changed lines get the warm amber review marks plus the lower-right review pill naming the pipe, with **Compare**, **Revert** and step-through. When the output equals the original selection, the editor reports “No changes” and leaves the text alone.

## Find, navigate and recover

| Default keys | Action |
| --- | --- |
| Ctrl+K | Folders and commands; an empty field browses the folder or the open documents |
| Ctrl+B | Toggle the standalone outline window |
| Ctrl+E | Toggle Markdown pure reading view and editing |
| Ctrl+F / Ctrl+H | Find in the current document / show Replace |
| Ctrl+Shift+F | Search the bound folder and jump from a hit to its file and line |
| Ctrl+T / F2 | New blank draft / rename current file |
| Ctrl+N / Ctrl+O | Open a standalone window / open a TXT or MD file |
| Ctrl+S / Ctrl+Shift+S | Save / Save as |
| Ctrl+W / Ctrl+Shift+T | Close a tab / reopen last closed tab or window |
| Alt+1–9 / Alt+← → | Switch tabs by position / previous or next file in folder |
| Ctrl+Shift+V | Paste without formatting |
| Ctrl+1–6 / Ctrl+0 / Ctrl+Enter | Markdown: heading level / back to body / toggle task checkbox |
| Ctrl+wheel / Ctrl+± / Ctrl+Shift+0 | Adjust text size / reset text size |
| F11 / Ctrl+, | Focus fullscreen / Settings |

Type directly in **Folders and commands** to search across files, drafts and commands. Start with `>` for commands — an empty `>` lists only the everyday ones rather than every installed theme — or `@` for headings in the current document. Enter `:320` to jump to line 320. Use the arrow keys to select a result, Enter to run it, and Esc to close. Folder search skips individual files over 20 MB and shows up to 200 matching lines.

The **find bar** (Ctrl+F / Ctrl+H) toggles match case, whole word, find in selection and regular expressions, and shows a hit counter such as “3 / 40”. Every hit in the viewport is highlighted at once, with the current one marked separately. Whole-word matching adds a boundary only when the term starts or ends with a Latin letter, digit or underscore; a pure Chinese term gets no boundary, so `全词` still matches those two characters inside running Chinese prose. It therefore offers no CJK whole-word semantics.

**Folder search and replace** (Ctrl+Shift+F) toggles regex, match case, whole word and file format (TXT / MD). The search reads the newest body the library holds, including unsaved edits, rather than only what is on disk. Tick the results to replace in bulk: every open document gets a pre-replacement snapshot first, and writes keep the original encoding and line endings. Read-only documents and individual failures are skipped and reported separately without aborting the batch.

Open **Snapshots** from **⋮** or **Folders and commands** to create a snapshot, compare a version with the current text, or restore it. Restore is an undoable edit. It keeps the linked file and follows normal autosave. Each snapshot carries a source badge (manual, automatic, agent or external pipe) and an optional one-line name; a pinned snapshot is never trimmed automatically until you unpin it.

To permanently delete a file, choose **Permanently delete current file…**, verify its path and choose **Continue**, then type `DELETE` and confirm. This removes the disk file, recovery text and snapshots.

## Writing goal

The status-bar counter switches between **Writing words** and **Characters** (non-space), and shows selection counts alongside when text is selected. The same word-count popover sets a **daily writing goal** in writing words (`0` means none); the status bar then shows a compact percentage chip while the popover shows the progress bar tracking the writing words written today. With no goal set, the interface stays exactly as before.

## Saving, encoding, data folders and upgrading

Draft edits are stored in local SQLite. Naming a draft or choosing a save path writes it to a `.txt` or `.md` file. In a folder window, naming a draft saves it inside the bound folder. Standalone windows use the configured default folder. Linked files are saved after 0.65, 2 or 5 seconds of inactivity, depending on the setting.

QuanY detects UTF-8, UTF-8 BOM, BOM-marked UTF-16 LE/BE and GB18030, including GBK and GB2312. Saving preserves encoding and mixed line endings. Use the encoding badge to convert to UTF-8 without a BOM. If another program changes a linked file, QuanY preserves the recovery text and offers Save as.

| Edition | Data folder | Default folder |
| --- | --- | --- |
| Installed | `%LOCALAPPDATA%\cn.quany.writer` | `Documents\泉涌` |
| Development | `.quany-dev\data` in the checkout or `QuanY-DevData` beside the executable elsewhere | `drafts` inside the data folder |
| Workspace | The folder passed to `--workspace <directory>` | `文本` inside the workspace |

**Upgrading to v3.0.0 (SQLite schema v3)**:

- **From v2.x**: before upgrading, save any unlinked temporary drafts to `.txt` or `.md` files and choose **Save and exit** from the tray. When v3.0.0 opens an older `quany.sqlite3`, it automatically writes a full standalone backup via `VACUUM INTO` beside the database (for example `quany.sqlite3.v1.bak`, never overwriting an existing backup) before rebuilding the library at schema v3. Saved `.txt` and `.md` files on disk are untouched and open directly. Opening a library from a newer schema with an older QuanY build is safely refused without writing anything.
- **From v1.x**: save temporary drafts and any sticky notes you want to keep as TXT files in v1, exit and back up the old directory, then open those TXT files directly in v3.0.0.
- **Backing up and moving**: choose **Save and exit** from the tray, then copy the data folder and any `.txt` / `.md` files saved elsewhere. The single-file portable edition is no longer shipped; if you used one, Settings → About & updates → **Legacy and portable cleanup** can scan its leftover data and move it to the Windows Recycle Bin.

## Settings, tray and updates

- **Appearance & layout** controls language, interface size, 5 built-in themes (defaulting to **Chrome Sky**, with live mini-window previews) and custom JSON themes (see the [theme guide](themes.en.md)), separate installed fonts for interface / writing / code plus the writing preset, text size, line spacing, paragraph spacing, text width, default Markdown editing mode (Live preview / Split view), line wrapping, paper-edge outline ruler, typewriter scrolling (also toggleable directly from the status bar) and the 4-mode caret line guide (off, dashed rule, margin ticks, line wash — marking only the visual wrapped line holding the caret and staying faint in the unfocused window during side-by-side reference).
- **Windows & files** controls session restore, keeping the app in the tray when closing the last editor, discarding empty drafts, folder inheritance on detach, default save folder, autosave delay and **Default app (TXT / MD)**.
- **Shortcuts & tray** lets you record the global summon hotkey and rebindable editor shortcuts, and lists built-in fixed shortcuts for reference. Esc cancels recording, and conflicts leave the earlier binding in place. The installed edition also supports starting in the tray at Windows sign-in; autostart entries left behind by an old portable copy can be adopted or removed here.
- **Integrations** shows how outside tools reach QuanY in one page. It generates a copyable MCP configuration snippet per client (Claude Desktop, Cursor, Claude Code, Codex) and permission level (read-only, review writes, full writes); **external pipe diagnostics** list which `pipes.json` rows loaded and why the others were skipped (these diagnostic messages stay in English, and a command line or argument never leaves the host); **status slots** list which source holds each slot and let you clear one.
- **About & updates** shows the version, edition and data folder, with buttons to open the folder and view third-party notices. The installed edition checks for updates on demand, verifies the downloaded package offline, and saves all windows before starting NSIS. Other editions open the release page. **Legacy and portable cleanup** scans the data folders a portable copy left behind and, once confirmed, moves them to the Windows Recycle Bin.

When reporting a problem, include your app and Windows versions, reproduction steps, and what happens with a blank sample. Redact filenames, account paths and manuscript contents from screenshots.
