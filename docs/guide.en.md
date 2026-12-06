
# User guide

[简体中文](guide.zh-CN.md) · [Home](../README.en.md)

## Install and launch

Download [QuanY-Setup.exe](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY-Setup.exe) for a per-user installation or run the portable [QuanY.exe](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY.exe). To check a download, compare `Get-FileHash .\QuanY-Setup.exe -Algorithm SHA256` with `SHA256SUMS.txt` from the same release.

In the installed edition, choose **Settings → Windows & files → Default TXT app** to open Windows settings and associate `.txt` with **泉涌 QuanY**. Opening individual TXT files from Explorer routes them to a standalone editor window. Dropping a file opens a tab. Dropping a folder can bind an empty editor, or open a new editor window bound to that folder.

## Tabs, windows and navigation

- Press **Ctrl+T** to open a draft. Press **F2** or double-click a tab to rename it in place. A linked document takes its tab label from the filename.
- Drag a tab to reorder it, out of the title bar to move it into a new window, or onto another title bar to merge. Use the pin to keep a window on top and **Ctrl+Shift+T** to reopen a closed tab or window.
- Press **Ctrl+K**, or click the folder icon at the top left, for **Folders and commands**. With a folder bound, files are grouped by their real directories and you can create files and subfolders there; without one, the list shows open files, drafts and recently used documents. A file that is open elsewhere can be focused directly, and the row-end **New window** chip opens it in a standard new editor window; the file context menu also offers **Open in a new read-only window**.
- **Standalone outline window**: press **Ctrl+B** to toggle it. It is the only external tool window in the application. It follows whichever editor window has focus and always names the document it follows under its title bar, so switching between editor windows swaps the outline immediately and a background window never overwrites it with an empty one. While it is open the paper-edge outline ruler in the main window steps aside. The ruler itself can be switched off under **Appearance & layout**.
- Choose read-only reading from a tab’s context menu. Press Space to page down and Shift+Space to page up.
- **Several views of one document**: choose **Clone to a new window (synced)** from a tab’s context menu, or **Clone to a new window here** in the editor context menu, to immediately open a standard mergeable editor window landed at that exact position without dragging. Each view keeps its own scroll position, read-only state and undo history. When one document is open in several views, its tab shows the line that view is on (such as `L2964`), follows the scroll position once the caret is elsewhere, and the status bar shows how many views are synced.
- **Changes from other windows and agents**: when another window or an external agent or CLI tool (see the [CLI guide](cli.en.md)) edits the same document, the changed lines flash briefly and keep a thin marker in the left margin. When the changes are off screen or in more than one place, a review pill appears in the lower right; step through the changes with it and press **Esc** to dismiss it. Agent edits use a warm amber tone, and the pill’s **Compare** button opens version snapshots while **Revert** puts those lines back exactly.
- **Window layout snapshots and raising the group**: open **Window layout snapshots…** from **⋯** to name and save the position, tabs and reading place of every editor window, then restore or delete a saved layout in one step. **Show all editor windows** brings every editor window to the front together.

## The editor’s right-click menu

Right-click the text and the menu offers only what can actually work at that spot — never an action that would fail, and never a row of greyed-out entries. Global commands (new draft, settings, themes) stay in **Ctrl+K**, and a submenu never nests more than one level deep.

**With no selection** (at most one contextual group on top):

- Pointer on a link: **Open link** / **Copy link** are added.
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

- **Paste without formatting (Ctrl+Shift+V)** normalizes line endings, strips zero-width characters and trailing blanks, collapses runs of three or more blank lines down to one, and conservatively rejoins Chinese sentences that a hard wrap cut in half. Lists, headings, quotes, tables and fenced code are left exactly as they are. The insert is a single transaction, so one **Ctrl+Z** takes it back.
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
| Ctrl+F / Ctrl+H | Find in the current document / show Replace |
| Ctrl+Shift+F | Search the bound folder and jump from a hit to its file and line |
| Ctrl+N / Ctrl+O | Open a standalone window / open a TXT |
| Ctrl+S / Ctrl+Shift+S | Save / Save as |
| Ctrl+W / Alt+1–9 | Close a tab / switch tabs by position |
| Ctrl+wheel / Ctrl+± / Ctrl+Shift+0 | Adjust text size / reset text size |
| Ctrl+, | Settings |

Type directly in **Folders and commands** to search across files, drafts and commands. Start with `>` for commands — an empty `>` lists only the everyday ones rather than every installed theme — or `@` for headings in the current document. Enter `:320` to jump to line 320. Use the arrow keys to select a result, Enter to run it, and Esc to close. Folder search skips individual files over 20 MB and shows up to 200 matching lines.

Open **Snapshots** from **⋯** or **Folders and commands** to create a snapshot, compare a version with the current text, or restore it. Restore is an undoable edit. It keeps the linked file and follows normal autosave.

To permanently delete a file, choose **Permanently delete current file…**, verify its path and choose **Continue**, then type `DELETE` and confirm. This removes the disk file, recovery text and snapshots.

## Saving, encoding and data folders

Draft edits are stored in local SQLite. Naming a draft or choosing a save path writes it to a TXT file. In a folder window, naming a draft saves it inside the bound folder. Standalone windows use the configured default folder. Linked files are saved after 0.65, 2 or 5 seconds of inactivity, depending on the setting.

QuanY detects UTF-8, UTF-8 BOM, BOM-marked UTF-16 LE/BE and GB18030, including GBK and GB2312. Saving preserves encoding and mixed line endings. Use the encoding badge to convert to UTF-8 without a BOM. If another program changes a linked file, QuanY preserves the recovery text and offers Save as.

| Edition | Data folder | Default folder |
| --- | --- | --- |
| Installed | `%LOCALAPPDATA%\cn.quany.writer` | `Documents\泉涌` |
| Portable | `QuanY-Data` beside `QuanY.exe` | `QuanY-Data\drafts` |
| Development | `.quany-dev\data` in the checkout or `QuanY-DevData` beside the executable elsewhere | `drafts` inside the data folder |
| Workspace | The folder passed to `--workspace <directory>` | `文本` inside the workspace |

Before upgrading from v1, save temporary drafts as TXT files in the old app and copy any sticky notes you want to keep into TXT files. Choose **Save and exit** from the tray, then back up the old data folder and any TXT files saved elsewhere. v2 uses a separate `quany.sqlite3` library. Use the previous version to view the old library's settings, sessions, drafts and sticky notes. Saved TXT files open directly in v2.

To back up v2, choose **Save and exit** from the tray, then copy the data folder and any TXT files saved elsewhere. Move `QuanY.exe` with the entire `QuanY-Data` folder to relocate the portable edition.

## Settings, tray and updates

- **Appearance & layout** controls language, paper, interface / writing / code typefaces, text size, line spacing, paragraph spacing, text width, line wrapping and the paper-edge outline ruler. Custom JSON themes are described in the [theme guide](themes.zh-CN.md) (Chinese). **Typewriter scrolling** keeps the caret line centred; **Caret line guide** offers off, dashed rule, margin ticks and line wash, marks only the visual wrapped line holding the caret, and stays faint in the unfocused window when two views sit side by side. Both can also be toggled from **Folders and commands**.
- **Windows & files** controls session restore, the last editor’s close behavior, empty drafts, folder inheritance and the default save folder.
- **Shortcuts & tray** lets you record editor bindings and the global shortcut, and lists the built-in fixed shortcuts for reference. Esc cancels recording, and conflicts leave the earlier binding in place. The installed edition also supports Windows sign-in startup.
- **About & updates** shows the version, edition and data folder, with buttons to open the folder and view third-party notices. The installed edition checks for updates on demand, verifies the downloaded package offline, and saves all windows before starting NSIS. Other editions open the release page.

When reporting a problem, include your app and Windows versions, reproduction steps, and what happens with a blank sample. Redact filenames, account paths and manuscript contents from screenshots.
