# QuanY agent CLI

[简体中文](cli.zh-CN.md) · [MCP setup guide](mcp.en.md) · [User guide](guide.en.md) · [Home](../README.en.md)

The Windows installer adds bin\quany.exe beneath the installation directory and appends that bin directory to the current user's PATH. Open a new terminal to use quany. A development build via cargo build -p quany-cli --release produces target\release\quany-cli.exe.

Discovery checks for a portable library next to the CLI or one level above it, then checks the installed profile. --workspace DIR or QUANY_DATA_DIR selects only that library. From inside the repository, --dev or QUANY_ENV=dev also enables discovery of .quany-dev/data. --timeout MS defaults to 5000. open and draft can start the GUI on demand. Use --help or --version for terminal help or the build version.

Global options: --json prints machine-readable results, --workspace DIR selects a library, --timeout MS caps a single request, --dev enables repository discovery, and --help / -h and --version / -V answer without touching the bridge.

| Command | Usage |
| --- | --- |
| status | Show app version, runtime mode, library directory, and the active window and document. |
| list | List windows and document tabs with doc_id, doc_version, pending, read_only, and conflict. |
| read | Read the active document by default, or use --active, --doc ID, or --path FILE. --lines RANGE reads a slice and --number or -n adds a gutter. |
| open PATH... | Open TXT / Markdown files or folders. Use --line N for a 1-based line, and optionally --new-window, --read-only, or --create. |
| draft | Create a scratch document with --text TEXT, --file FILE, or --stdin. Optionally use --new-window. |
| write | Choose --active or --doc ID, supply --base-version V, and select one body source. --publish attempts to save to the linked file. --source ID labels the author of the edit. |
| patch | Apply incremental edits on top of --base-version V with one JSON edit array on --stdin or --file. Edits the active document by default, or use --active or --doc ID. Optionally --source ID, --dry-run, and --publish. |
| watch | Subscribe to the read-only event stream and print every NDJSON event to stdout as it arrives. Narrow it with --topics activity,document,status; omit it or pass an empty string for every topic. |
| status-slot | Use --source ID to name the slot, --text TEXT to write plain text (optionally --ttl SEC, default 30, range 1–3600), or --clear to remove it. Exactly one of --text or --clear is required. |
| outline | Parse the document's headings and chapters and return level, title, and 1-based start line. The active document by default, or use --active, --doc ID, or --path FILE. |
| tree | List the directories and files of the folder bound to a window, with file metadata and per-entry errors. --window ID picks the window; without it the most recently visible window that has a workspace folder is used. |
| search | Search text. search TERM is required and unique; --active, --doc ID, or --path FILE searches one document, --folder searches the bound folder, --window ID only scopes a folder search, and --max-hits N defaults to 100 with a server cap of 200. |
| revisions | List a document's revision snapshots; --seq N reads the body of one snapshot. The active document by default, or use --active, --doc ID, or --path FILE. |
| focus | Bring the window and tab holding the target document to the front, optionally jumping to --line N. The active document by default, or use --active, --doc ID, or --path FILE. |
| publish | Write an already-staged pending body back to its disk file. Requires an explicit --active or --doc ID. |
| mcp | Start the built-in stdio MCP server in this process for Claude Desktop, Cursor, Claude Code and similar clients. --source ID, --read-only, and --allow-publish set the identity and permissions. |

This CLI is the out-of-process interface for agents and scripts, and it is not the same thing as the editor’s external pipes. Pipes are configured by you in `pipes.json` in the data directory: they hand a selection to a local command-line tool and write the result back. Their format and limits are described in the [user guide](guide.en.md#external-pipes).

--json writes successful results to stdout and error objects to stderr. open returns window_id, doc_ids, and the per-path opened entries. draft returns doc_id, doc_version, and window_id. write returns doc_id, doc_version, snapshot_seq, pending, and published; patch returns doc_id, doc_version, applied_edits, snapshot_seq, pending, and published. The body limit is 4 MiB. Agent writes remain staged until you save, continue editing, or request --publish.

## Reading a line range

With --json, read returns doc_id, doc_version, name, path, is_draft, pending, encoding, place, line_count, char_count, start_line, end_line, truncated, cursor_line, selection_end_line, and body. Without --number the body is printed as raw UTF-8; with --number or -n every line is prefixed with the document line it came from (`{:>4} | {}`), and empty lines keep their number so the gutter stays aligned with the file an agent will patch.

All four --lines shapes are 1-based and inclusive at both ends:

| Form | Meaning |
| --- | --- |
| `--lines 10` | Read line 10 only. |
| `--lines 10:50` | Read lines 10 through 50. |
| `--lines 10:` | Read from line 10 to the end of the document. |
| `--lines :50` | Read lines 1 through 50. |

~~~bash
# Outline first, then read just line 10
quany --json outline --doc 12
quany read --doc 12 --lines 10 --number

# Read lines 10-50 with a gutter, ready for a line-based patch
quany read --doc 12 --lines 10:50 -n

# Read from line 120 to the end
quany read --doc 12 --lines 120:

# Read the first 30 lines
quany read --doc 12 --lines :30
~~~

## Incremental patches

patch sends one batch of line-range or UTF-16-offset edits, which the editor applies to the body behind base_version in a single transaction. It is the right tool for small changes far apart in a long manuscript: editing line 5 and line 2900 does not resend the whole body, and only those spots move, so the caret and every other paragraph stay put.

Line numbers are 1-based and match what the editor shows:

| JSON | Meaning |
| --- | --- |
| `{"start_line":5,"end_line":5,"insert":"new fifth line"}` | Replace line 5 (the line's trailing newline stays). |
| `{"start_line":8,"end_line":7,"insert":"a fresh line"}` | Insert one line before line 8; `start_line` equal to line count + 1 appends at EOF. |
| `{"start_line":2,"end_line":3}` | Delete lines 2–3 together with their newlines. Omitting insert means delete. |
| `{"from":120,"to":124,"insert":"replacement"}` | Edit the UTF-16 code-unit range `[from, to)`, the same coordinates CodeMirror uses. |

One patch carries at most 256 edits. Line numbers must be inside the document, offsets must not split a UTF-16 surrogate pair, edits must not overlap, and the same offset cannot be inserted twice; a single violation rejects the whole batch and leaves the body untouched.

The edit array comes from exactly one source: `--stdin` reads standard input, `--file FILE` reads a file. `--dry-run` only validates: it writes nothing to the library, creates no snapshot and notifies no viewport, so it is safe to probe whether an edit batch is legal. It is mutually exclusive with `--publish`; passing both is a usage error (exit code 2).

A dry run returns doc_id, base_version, dry_run, valid, applied_edits, and edits (`[{from,to,insert}]`, the resolved offsets and inserted text of each edit). A normal run returns doc_id, doc_version, applied_edits, snapshot_seq, pending, and published.

~~~bash
# Read the live body and its version
quany --json read --doc 12 | jq -r '.doc_version'

# Change line 5 and line 2900, then append a line at EOF
printf '[{"start_line":5,"end_line":5,"insert":"a new fifth line"},
         {"start_line":2900,"end_line":2900,"insert":"a new last line"},
         {"start_line":2901,"end_line":2900,"insert":"afterword"}]' \
  | quany --json patch --doc 12 --base-version 41 --stdin --source my-agent

# Rehearse the same batch: validate only, nothing is written
quany --json patch --doc 12 --base-version 41 --file edits.json --dry-run

# Apply it for real once the rehearsal passes
quany --json patch --doc 12 --base-version 41 --file edits.json --source my-agent
~~~

`snapshot_seq` addresses the body as it stood before the patch. The editor marks the changed lines, raises a pill reading "AI edited N places", and offers Diff (opens the version snapshots) and Undo (preferentially reverts tracked patches in reverse batch order, preserving independent user edits elsewhere and skipping spans that overlap with user edits; only when no tracked spans exist and no local edits followed does it fall back to restoring from the pre-patch snapshot). Edits arriving from other windows use a different colour, so a human sync is never confused with an agent rewrite. --source only accepts `^[a-z0-9][a-z0-9_-]{0,31}$` and names the agent on the pill.

### Use --file for Chinese JSON on Windows PowerShell

Windows PowerShell 5.1 hands piped data to native programs in the local code page, so Chinese text is replaced with `?` before quany ever sees it. Writing a file and passing `--file` sidesteps that entirely: the file is UTF-8, and quany reads the bytes directly without going through the pipe encoder.

~~~powershell
# Write the edit array as UTF-8, then pass it with --file
$edits = '[{"start_line":5,"end_line":5,"insert":"新的第五行"}]'
[System.IO.File]::WriteAllText("$env:TEMP\quany-edits.json", $edits, [System.Text.UTF8Encoding]::new($false))
quany --json patch --doc 12 --base-version 41 --file "$env:TEMP\quany-edits.json" --source my-agent
~~~

PowerShell 7 defaults to UTF-8 and rarely hits this, but --file is still the safer habit: it makes the encoding an explicit fact instead of a side effect of the terminal state.

## Outline, workspace tree and search

outline returns doc_id, doc_version, format (`"md"` or `"txt"`), line_count, and items (`[{level,title,line}]`). For a long manuscript, take the outline first and then read section by section by line number; it is usually far cheaper than one whole-document read.

tree returns window_id, root, directories, files, file_meta, and errors. Every relative path uses `/` as its separator so it can be joined without platform guessing. Without --window it picks the most recently visible window that has a workspace folder bound; a window with no bound folder answers no_workspace_folder.

search requires exactly one TERM. Use `--` to end option parsing and search for a word that starts with a dash:

~~~bash
# Search one document
quany --json search "night ferry" --doc 12

# Search the whole folder bound to the active window, at most 50 hits
quany --json search "night ferry" --folder --window editor-1 --max-hits 50

# Search for a term starting with a dash
quany search -- -dash
~~~

A document search returns scope (`"document"`), doc_id, doc_version, hits (`[{line,snippet,matches}]`), and truncated. A folder search returns scope (`"folder"`), window_id, root, hits (`[{relative,line,snippet,matches}]`), truncated, skipped_large, and errors. The number of oversized files skipped is reported in skipped_large and unreadable files land in errors; neither aborts the scan. --max-hits must be at least 1, the server caps it at 200, and it defaults to 100. --folder is mutually exclusive with a document selector, and --window is mutually exclusive with a document selector.

## Revisions, focus and publish

Without --seq, revisions returns doc_id and revisions (`[{seq,written,created}]`). With --seq N (N must be greater than 0) it returns doc_id, seq, line_count, char_count, and body, and outside --json mode prints that body raw so it can be archived or diffed as-is. A missing snapshot answers revision_not_found.

focus returns window_id, doc_id, and line (possibly `null`, meaning the document has no line position to report right now). It also focuses unsaved drafts, which makes it the right way to bring a person to the line an agent just changed.

publish returns doc_id, doc_version, path, pending, and published. It requires an explicit --active or --doc ID and rejects both --path and omission: a disk write must never depend on which tab happens to be focused. A draft with no linked file answers unlinked_draft.

~~~bash
# List snapshots, then read one of them
quany --json revisions --doc 12
quany revisions --doc 12 --seq 41

# Bring a person to line 128
quany --json focus --doc 12 --line 128

# Publish only when the user asked for a disk save
quany --json publish --doc 12
~~~

## MCP server

mcp starts a stdio MCP server inside the same binary, with no extra Node or Python runtime. stdout carries JSON-RPC frames only; logs never go there. Three permission profiles: --read-only registers the 6 read-only tools, the default registers 11 (review writes included, with `publish: false` forced), and --allow-publish registers 12, adding the only tool that touches the disk, publish_document. --read-only and --allow-publish are mutually exclusive, and --source must match `^[a-z0-9][a-z0-9_-]{0,31}$`.

~~~bash
# Default review profile: read and stage edits, never write to disk
quany mcp --workspace "D:\library" --source claude-code

# Read-only profile: the 6 query tools only
quany mcp --workspace "D:\library" --read-only

# Full profile: publish_document is added
quany mcp --workspace "D:\library" --allow-publish
~~~

Client configuration and the full list of 12 tools and 7 resource URIs are in the [MCP setup guide](mcp.en.md).

## Event stream and status bar slot

watch upgrades the connection to a long-lived stream. The first frame is the subscription handshake, followed by newline-delimited JSON events. Press Ctrl+C to stop. watch never starts the GUI; if the selected library is offline it returns not_running (exit code 3).

| Event | Fields | Meaning |
| --- | --- | --- |
| subscribed | protocol_version, topics | Handshake frame sent once the subscription is accepted. |
| activity | ts_ms, window_id, doc_id, inserted_chars, deleted_utf16, doc_version | Character-count delta after one edit is staged. |
| document_focus | ts_ms, window_id, doc_id | The active document of a window changed. |
| document_saved | ts_ms, doc_id, is_draft, pending | A document finished writing to disk. |
| status_changed | ts_ms, slots | Status bar slots updated. |
| lagged | dropped | This subscriber fell behind and the bridge dropped old events. |

**Privacy boundary: the event stream carries metadata and character counts only, never any document body text.** An external process cannot read an unpublished manuscript from it. The counts are derived inside the editor from the patch in O(edits), without re-reading the body.

Subscribers filter by topic; control frames (subscribed and lagged) are always delivered. The bridge reserves 16 subscriber slots separately from the 8 short-lived RPC slots, so a burst of watchers cannot starve agents. A subscriber may fall up to 256 events behind, after which it receives lagged rather than slowing the editor down; a subscriber that cannot accept a frame within 2 seconds is disconnected. The stream is push-only and never applies backpressure to editor writes or IPC.

status-slot writes plain text only: source must match `^[a-z0-9][a-z0-9_-]{0,31}$`, at most 4 distinct sources may be active, and text is limited to 64 characters with control characters folded into spaces. No HTML, CSS, or DOM injection is possible; the frontend renders it as escaped text. A slot expires on its own, so a crashed script cannot leave stale text behind permanently.

See `examples/typing-speed.py` for a complete runnable example using only the Python 3 standard library: it subscribes to activity events, tracks net characters, active typing time and speed in real time, writes the status bar slot every 2 seconds, and clears it on Ctrl+C. Start QuanY first, and make sure quany is on PATH or pass --cli.

## Errors and exit codes

Shared business error codes (the `error` field of an error object): invalid_request, document_not_found, read_only, version_conflict, window_not_found, no_workspace_folder, revision_not_found, body_too_large, not_open, unlinked_draft, permission_denied, not_running, timeout, operation_failed.

| Exit code | Meaning |
| --- | --- |
| 0 | Success. On write and patch, pending=true means the body is staged; check list for disk conflicts. |
| 1 | General failure: operation, bridge, or I/O error. |
| 2 | Usage error: a missing, conflicting, or out-of-range argument. |
| 3 | The selected library is offline. |
| 4 | A version conflict. The error object includes error="version_conflict", current_version, and base_version. |
| 5 | The bridge request timed out. Read the document before retrying a write. |

## Example agent prompt

~~~text
Always use quany --workspace <library-directory> --json. Run status or list to confirm the window and document, then call outline for the headings. Never read the whole manuscript: page through the sections you need with read --lines <start>:<end> --number and keep the doc_version. Every change goes through patch: write the edit array to a UTF-8 file and pass it with patch --doc <ID> --base-version <version-from-read> --file <file>; add --dry-run first, then apply it for real. On exit code 4, reread the document and reapply against the current body. Call publish --doc <ID> or add --publish only when the user requests a disk save. To send a person to a line for review, run focus --doc <ID> --line <line>.
~~~
