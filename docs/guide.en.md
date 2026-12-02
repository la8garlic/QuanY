# User guide

[简体中文](guide.zh-CN.md) · [Home](../README.en.md)

## Download and language

Download [QuanY-Setup.exe](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY-Setup.exe) (recommended per-user installer, no administrator rights required) or the portable [QuanY.exe](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY.exe). The installer keeps a single copy under `%LOCALAPPDATA%\泉涌`, so deleting the downloaded setup file does not affect shortcuts or file associations. QuanY starts in Chinese on Chinese-language systems and in English elsewhere. Choose **Settings → Tray & shortcuts → Language** to change or remember your preference.

To check that your download matches the release, compare the output below with `SHA256SUMS.txt` from the same release. The check is optional. Neither the installer nor the portable executable currently has a Windows code signature.

```powershell
Get-FileHash .\QuanY-Setup.exe -Algorithm SHA256
```

## Open TXT files from Explorer

Open the installed edition. In **Settings → Files & saving → Default app for TXT files**, choose **Choose in Windows…** and select **泉涌 QuanY** for `.txt`. You can also right-click a TXT, choose **Open with**, select QuanY and choose **Always**.

## Default shortcuts

| Keys | Action |
| --- | --- |
| Ctrl+Alt+M / Ctrl+Alt+J | Summon the main window / quick capture from another app |
| Ctrl+N / Ctrl+O | Create a manuscript / open a TXT |
| Ctrl+S / Ctrl+Shift+S | Save / save as |
| Ctrl+F / Ctrl+H | Find / replace |
| Ctrl+K / F8 | Switch manuscript / toggle focus mode |
| Ctrl+, | Settings |

Choose **Save and quit** from the tray menu to exit fully. If a global shortcut is already registered by another program, open shortcut settings and record a different combination. Escape cancels recording.

## Saving and recovery

Choose 0.65, 2 or 5 seconds of inactivity before autosave. The default folder controls where a new manuscript is first written. Existing manuscripts keep their linked paths. Use **Save as** for a separate copy. If another editor has changed the same file and QuanY reports a conflict, save your edits to a second file and compare both copies. For legacy encodings, keep the original and convert a copy to UTF-8 or BOM-marked UTF-16 before importing it.

A TXT contains the body. The SQLite library holds titles, tags, revisions and memos. The **Tray & shortcuts** tab in Settings shows your version, edition and data folder.

| Edition | Data folder | Default manuscript folder |
| --- | --- | --- |
| Installed | `%LOCALAPPDATA%\cn.quany.writer` | `Documents\泉涌` |
| Portable | `QuanY-Data` beside `QuanY.exe` | `QuanY-Data\drafts` |
| Development | `.quany-dev\data` in the checkout, or `QuanY-DevData` beside the executable outside a checkout | `drafts` inside the data folder |
| Workspace | The folder passed to `--workspace <directory>` | `文本` inside the workspace |

To make a backup, save and quit from the tray, then copy the data folder and any TXT files saved elsewhere. To move the portable edition, keep `QuanY.exe` and the entire `QuanY-Data` folder together in a writable location. The installed edition moves the old `%LOCALAPPDATA%\cn.jianji.writer` folder on startup if no library exists at the new location. To carry an older library into the portable edition, quit the old edition and copy its data folder as `QuanY-Data`.

Right-click a manuscript in the sidebar and choose **Remove from library…** to hide it. Reopening the same TXT restores its tags and revision history. **Permanently delete…** deletes the linked TXT, recovery copy and revision history. Check the path, choose **Continue to delete**, then type `DELETE` and confirm. Press Esc at either step to cancel.

## Updating and troubleshooting

The installed edition supports sign-in startup and setting the default TXT app. To check for updates, open **Settings → Tray & shortcuts → Updates** and click **Check for updates**. After verifying the Ed25519 signature, QuanY saves your manuscript and sticky notes before running the installer in place and restarting. You can also exit normally and run the new `QuanY-Setup.exe`. Uninstalling from Windows **Settings → Apps** preserves your local library by default.

The portable, development and workspace editions link to the release page for updates. Their sign-in startup and default TXT app settings are disabled. To update the portable edition, exit normally, replace `QuanY.exe` and keep `QuanY-Data`.

When reporting a problem, include the app and Windows versions, reproduction steps and what happens with a blank sample. Redact filenames, account paths and manuscript contents from screenshots.
