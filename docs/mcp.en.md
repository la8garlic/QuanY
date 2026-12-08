# QuanY MCP setup guide

[简体中文](mcp.zh-CN.md) · [CLI guide](cli.en.md) · [User guide](guide.en.md) · [Home](../README.en.md)

`quany mcp` starts a stdio MCP server inside the same binary as the CLI. No extra Node, Python, or standalone service process is involved. It exposes QuanY's windows, documents, outlines, revision snapshots and editing ability to any client that speaks MCP (Model Context Protocol), through both Tools and Resources.

stdout carries JSON-RPC frames only; logs and diagnostics always go to stderr, so a line-oriented client is never interrupted by log output. Protocol negotiation accepts `2025-03-26` and `2024-11-05`; any other requested version falls back to `2025-03-26`.

## Overview and safety boundary

- **Nothing is written to disk by default.** `patch_document` and `write_document` always submit with `publish: false`, so changes live only in editor memory and the library's recovery copy. Only `publish_document` rewrites the file on disk, and it requires `--allow-publish`.
- **Every change is preceded by a snapshot.** The `snapshot_seq` in the response addresses the body as it stood before the change; the editor marks the touched lines and offers Diff and Undo.
- **Changes are visible.** The editor shows a warm amber review pill on the edited lines, labelled with the source (`--source` or the client name), in a different palette from human edits and cross-window syncs.
- **Your file format is preserved.** Writing back keeps the original encoding (UTF-8, UTF-8 BOM, BOM-marked UTF-16, GB18030) and the existing newline style.
- **No dangerous capabilities.** MCP exposes no permanent document deletion, no external command pipes, and no settings changes. It can reach only open documents and the bound workspace folder (`open_or_focus` confines `paths` to bound workspace folders, rejects UNC paths, directories and symlinks/junctions, and requires `--allow-publish` for `create: true`).

## Three permission profiles

| Profile | Flag | Tools registered | What it can do |
| --- | --- | --- | --- |
| Read-only | `--read-only` | 6 | Queries only: overview, read, outline, tree, search, revisions. |
| Default (review) | no flag | 11 | The 6 above plus 5 review-write tools; every write is forced to `publish: false`. |
| Full (publish) | `--allow-publish` | 12 | The 11 above plus `publish_document`, the only tool that reaches the disk. |

`--read-only` and `--allow-publish` are mutually exclusive; passing both is a usage error. A tool outside the active profile is never listed by `tools/list`, and calling it directly returns a readable permission explanation rather than failing silently.

Other startup options:

| Option | Effect |
| --- | --- |
| `--source ID` | Labels the author of edits and the status slot. Must match `^[a-z0-9][a-z0-9_-]{0,31}$`. When omitted, the client's `clientInfo.name` is sanitized into that shape, falling back to `mcp-client`. |
| `--workspace DIR` | Connect to that library only. Required for the portable build or when several libraries run at once. |
| `--dev` | Allow discovery of `.quany-dev/data` inside the repository. Development only. |
| `--timeout MS` | Per-request bridge timeout, default 5000. Raise it for long folder searches. |

The `QUANY_DATA_DIR` environment variable is equivalent to `--workspace`, and `QUANY_ENV=dev` is equivalent to `--dev`.

## Client configuration

The Windows per-user installer adds `bin\quany.exe` to your user `PATH`, so most clients can simply invoke `"command": "quany"`. If a GUI client does not inherit the updated user `PATH`, use the full installed path instead (by default `%LOCALAPPDATA%\泉涌\bin\quany.exe`, expanded to an absolute path such as `C:\Users\<username>\AppData\Local\泉涌\bin\quany.exe`). The examples below assume a library at `D:\library`; omit `--workspace` if you only use the default installed library.

### Claude Desktop

The file is `claude_desktop_config.json` (on Windows, under `%APPDATA%\Claude\`):

```json
{
  "mcpServers": {
    "quany": {
      "command": "quany",
      "args": ["mcp", "--workspace", "D:\\library", "--source", "claude-desktop"]
    }
  }
}
```

### Cursor

The file is `.cursor/mcp.json` in the project:

```json
{
  "mcpServers": {
    "quany": {
      "command": "quany",
      "args": ["mcp", "--workspace", "D:\\library", "--source", "cursor"]
    }
  }
}
```

### Claude Code / Codex

Register from the command line:

```bash
claude mcp add quany -- quany mcp --workspace "D:\library" --source claude-code
```

The equivalent `.mcp.json`:

```json
{
  "mcpServers": {
    "quany": {
      "command": "quany",
      "args": ["mcp", "--workspace", "D:\\library", "--source", "claude-code"]
    }
  }
}
```

### Portable build, read-only

The portable build writes no registry entries and its paths move with the folder. When several libraries run at once, name the one you want with `--workspace`, and use `--read-only` to keep permissions minimal:

```json
{
  "mcpServers": {
    "quany-portable": {
      "command": "D:\\Tools\\QuanY\\quany.exe",
      "args": ["mcp", "--workspace", "D:\\QuanY-library", "--read-only", "--source", "portable-readonly"]
    }
  }
}
```

Note: the MCP server lives inside `quany.exe`, not inside the portable `QuanY.exe`. With only the portable executable, take `bin\quany.exe` from the installer and place it beside the portable folder, or use the installed build.

## The 12 tools

Tool names are literal; call them exactly as written. Every write needs `base_version`, the `doc_version` from the most recent read.

### Read-only (6, always registered)

| Tool | Purpose | Key arguments |
| --- | --- | --- |
| `get_workspace_overview` | Bridge status plus every window in one call. Start here. | none |
| `read_document` | Read a body, optionally a 1-based inclusive line range. Unbounded reads of documents over 500 lines are truncated to the first 200 lines. | `doc_id`, `path`, `start_line`, `end_line`, `numbered` (default true) |
| `get_outline` | Headings and chapters with 1-based line numbers, for planning a paged read or a targeted patch. | `doc_id`, `path` |
| `get_workspace_tree` | Directories, files and file metadata of a window's bound folder, with per-entry errors. | `window_id` (defaults to the active window) |
| `search_documents` | Literal text search in one document, or across the bound folder when no document selector is given. | `term` (required), `doc_id`, `path`, `active_document`, `window_id`, `max_hits` |
| `get_revisions` | List revision snapshots, or read one snapshot body with `seq`. | `doc_id`, `path`, `seq` |

### Review write (5, in the default profile, `publish: false` forced)

| Tool | Purpose | Key arguments |
| --- | --- | --- |
| `patch_document` | The preferred way to edit: apply 1–256 incremental edits on `base_version`; untouched lines are never resent. | `doc_id`, `base_version` (required), `edits` (required), `dry_run` |
| `write_document` | Replace the whole body. Only for new short content or a deliberate rewrite; prefer `patch_document`. | `doc_id`, `base_version` (required), `body` (required, 4 MiB cap) |
| `create_draft` | Create an unsaved draft holding the given body. | `body` (required), `new_window` |
| `open_or_focus` | Open files inside a bound workspace folder, or focus an existing tab by `doc_id`, optionally jumping to a line; `create: true` requires `--allow-publish`. | `doc_id` or `paths` (one only), `line`, `new_window`, `read_only`, `create` |
| `set_status_slot` | Show one line of plain text in the main window status bar, or clear the slot, owned by this server's source id. | `text`, `clear`, `ttl_secs` (only with `text`) |

`edits` uses exactly the CLI shapes: `{"start_line":5,"end_line":5,"insert":"…"}` (omit `insert` to delete) or `{"from":120,"to":124,"insert":"…"}` (UTF-16 code units). `dry_run: true` validates the version, writability and coordinates without writing to the library, creating a snapshot, or notifying viewports.

### Publish (1, `--allow-publish` only)

| Tool | Purpose | Key arguments |
| --- | --- | --- |
| `publish_document` | Write a pending body back to its linked disk file. The only tool that writes changes to disk; returns `publish_conflict` on disk conflicts or missing files. | `doc_id` (defaults to the active document) |

## The 7 resource URIs

A client that prefers resources over tools can read the URIs below; the data matches the corresponding tools exactly.

| URI | Kind | MIME |
| --- | --- | --- |
| `quany://status` | static | `application/json` |
| `quany://windows` | static | `application/json` |
| `quany://doc/active` | static | `text/plain` |
| `quany://workspace/tree` | static | `application/json` |
| `quany://doc/{doc_id}` | template | `text/plain` |
| `quany://doc/{doc_id}/outline` | template | `application/json` |
| `quany://doc/{doc_id}/revisions` | template | `application/json` |

`{doc_id}` must be a positive integer, otherwise the read returns an invalid-parameter error. Static resources and templates are read-only and never trigger a write.

## Troubleshooting

| Symptom | Cause and fix |
| --- | --- |
| `not_running` | QuanY is not running, or the server is pointed at a different library. Start the app; with the portable build or several libraries, pass `--workspace` and confirm `status` shows the window. |
| `version_conflict` | The document changed after it was read (by a person or another agent). Call `read_document` again for the current `doc_version` and redo the edit against the new body; the error carries `current_version` and `base_version`. |
| `read_only` | The target document is open read-only. Ask the user to reopen it writable, or work on another document. This is a document-level restriction, unrelated to the `--read-only` profile. |
| `no_workspace_folder` | The current window has no bound workspace folder. Bind one in the app, then use `get_workspace_tree` or a folder search. |
| `not_open` | The target document is not currently open in any editor window (for example a closed historical document). Open it with `open_or_focus` first. |
| `permission_denied` | Blocked by the MCP safety boundary: e.g. `open_or_focus` received a path outside bound workspace folders, a UNC path, a directory, or a symlink/junction, or `create: true` was passed without `--allow-publish`. |
| `publish_conflict` | The disk file changed externally or went missing since it was opened, so publishing stopped to avoid silent overwrites. Pending edits remain safe inside QuanY; resolve the conflict in the app first. |
| Some tools are missing | A server started with `--read-only` registers only 6 tools; `publish_document` needs `--allow-publish`. Restart the client connection after changing flags. |
| Several libraries bleed together | Each `QUANY_DATA_DIR` / `--workspace` instance is independent, with its own library and windows. When running more than one, give each server a distinct `--source` (for example `novel-agent` and `notes-agent`) so the review pills and status slots show who made the change. |
| Chinese text turns into `?` | That is Windows PowerShell 5.1 pipe encoding, not MCP. On the CLI side use `patch --file`; MCP never goes through a pipe, because `body` and `edits` are UTF-8 strings inside a JSON-RPC frame. |
