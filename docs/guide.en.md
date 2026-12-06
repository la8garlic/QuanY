
# User guide

[简体中文](guide.zh-CN.md) · [Home](../README.en.md)

## Install and launch

Download [QuanY-Setup.exe](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY-Setup.exe) for a per-user installation or run the portable [QuanY.exe](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY.exe). To check a download, compare `Get-FileHash .\QuanY-Setup.exe -Algorithm SHA256` with `SHA256SUMS.txt` from the same release.

In the installed edition, choose **Settings → Windows & files → Default TXT app** to open Windows settings and associate `.txt` with **泉涌 QuanY**. Opening individual TXT files from Explorer routes them to a standalone editor window. Dropping a file opens a tab. Dropping a folder can bind an empty editor or open a separate folder window.

## Tabs, windows and the drawer

- Press **Ctrl+T** to open a draft. Press **F2** or double-click a tab to rename it in place. A linked document takes its tab label from the filename.
- Drag a tab to reorder it, out of the title bar to detach it, or onto another title bar to merge. Use the pin to keep a window on top and **Ctrl+Shift+T** to reopen a closed tab or window.
- Press **Ctrl+Alt+J** or click the tray icon for the pinned quick-capture window. Press **Ctrl+Alt+M** to summon the most recently active editor.
- Press **Ctrl+B** for Files and Outline. Folder mode groups files by their directories and lets you create a file with the plus button. Standalone mode lists open files and drafts. Click a file that is open elsewhere to focus that window, or choose **New window** to open a separate view.
- Choose read-only reading from a tab’s context menu. Press Space to page down and Shift+Space to page up.
- **Several views of one document**: choose **Clone current tab (same-document view)** from a tab’s context menu, the **⋯** menu or the palette to open a second synchronized view in the same window, or drag that view out into its own window for side-by-side reading. Each view keeps its own scroll position, read-only state and undo history. When one document is open in several views, its tab shows the line that view is on (such as `L2964`), follows the scroll position once the caret is elsewhere, and the status bar shows how many views are synced.
- **Changes from other windows and agents**: when another window or an external agent or CLI tool (see the [CLI guide](cli.en.md)) edits the same document, the changed lines flash briefly and keep a thin marker in the left margin. When the changes are off screen or in more than one place, a review pill appears in the lower right; step through the changes with it and press **Esc** to dismiss it. Agent edits use a warm amber tone, and the pill’s **Compare** button opens version snapshots while **Revert** puts those lines back exactly.
- **Window layout snapshots and raising the group**: open **Window layout snapshots…** from the palette or **⋯** to name and save the position, tabs and reading place of every editor window, then restore or delete a saved layout in one step. **Show all editor windows** brings every editor window to the front together.

## Find, navigate and recover

| Default keys | Action |
| --- | --- |
| Ctrl+K | Open the command palette with recently visited documents first |
| Ctrl+F / Ctrl+H | Find in the current document / show Replace |
| Ctrl+Shift+F | Search the bound folder and jump from a hit to its file and line |
| Ctrl+N / Ctrl+O | Open a standalone window / open a TXT |
| Ctrl+S / Ctrl+Shift+S | Save / Save as |
| Ctrl+W / Ctrl+1–9 | Close a tab / switch tabs by position |
| Ctrl+wheel / Ctrl+± / Ctrl+0 | Adjust text size / reset text size |
| Ctrl+, | Settings |

Type directly in the palette to search across files, drafts and commands. Start with `>` for commands or `@` for headings in the current document. Enter `:320` to jump to line 320. Use the arrow keys to select a result, Enter to run it, and Esc to close. Folder search skips individual files over 20 MB and shows up to 200 matching lines.

Open **Snapshots** from the palette or the **⋯** menu to create a snapshot, compare a version with the current text, or restore it. Restore is an undoable edit. It keeps the linked file and follows normal autosave.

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

- **Appearance & layout** controls language, paper, interface / writing / code typefaces, text size, line spacing, paragraph spacing, text width and line wrapping. Custom JSON themes are described in the [theme guide](themes.zh-CN.md) (Chinese). **Typewriter scrolling** keeps the caret line centred; **Caret line guide** offers off, dashed rule, margin ticks and line wash, marks only the visual wrapped line holding the caret, and stays faint in the unfocused window when two views sit side by side. Both can also be toggled from the palette.
- **Windows & files** controls session restore, the last editor’s close behavior, empty drafts, folder inheritance and the default save folder.
- **Shortcuts & tray** lets you record editor bindings and both global shortcuts. Esc cancels recording, and conflicts leave the earlier binding in place. The installed edition also supports Windows sign-in startup.
- **About & updates** shows the version, edition and data folder, with buttons to open the folder and view third-party notices. The installed edition checks for updates on demand, verifies the downloaded package offline, and saves all windows before starting NSIS. Other editions open the release page.

When reporting a problem, include your app and Windows versions, reproduction steps, and what happens with a blank sample. Redact filenames, account paths and manuscript contents from screenshots.
