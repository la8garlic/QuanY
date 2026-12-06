# QuanY agent CLI

The Windows installer adds bin\quany.exe beneath the installation directory and appends that bin directory to the current user's PATH. Open a new terminal to use quany. A development build via cargo build -p quany-cli --release produces target\release\quany-cli.exe.

Discovery checks for a portable library next to the CLI or one level above it, then checks the installed profile. --workspace DIR or QUANY_DATA_DIR selects only that library. From inside the repository, --dev or QUANY_ENV=dev also enables discovery of .quany-dev/data. --timeout MS defaults to 5000. open and draft can start the GUI on demand. Use --help or --version for terminal help or the build version.

| Command | Usage |
| --- | --- |
| status | Show app version, runtime mode, library directory, and the active window and document. |
| list | List windows and document tabs with doc_id, doc_version, pending, read_only, and conflict. |
| read | Read the active document by default, or use --active, --doc ID, or --path FILE. |
| open PATH... | Open TXT files or folders. Use --line N for a 1-based line, and optionally --new-window, --read-only, or --create. |
| draft | Create a scratch document with --text TEXT, --file FILE, or --stdin. Optionally use --new-window. |
| write | Choose --active or --doc ID, supply --base-version V, and select one body source. --publish attempts to save to the linked file. --source ID labels the author of the edit. |
| patch | Apply incremental edits on top of --base-version V with one JSON edit array on --stdin. Edits the active document by default, or use --active or --doc ID. Optionally --source ID and --publish. |
| watch | Subscribe to the read-only event stream and print every NDJSON event to stdout as it arrives. Narrow it with --topics activity,document,status; omit it or pass an empty string for every topic. |
| status-slot | Use --source ID to name the slot, --text TEXT to write plain text (optionally --ttl SEC, default 30, range 1–3600), or --clear to remove it. Exactly one of --text or --clear is required. |

This CLI is the out-of-process interface for agents and scripts, and it is not the same thing as the editor’s external pipes. Pipes are configured by you in `pipes.json` in the data directory: they hand a selection to a local command-line tool and write the result back. Their format and limits are described in the [user guide](guide.en.md#external-pipes).

--json writes successful results to stdout and error objects to stderr. read includes body, doc_version, encoding, pending, place, line_count, and char_count. Plain read outputs the UTF-8 body alone. open returns window_id, doc_ids, and the per-path opened entries. draft returns doc_id, doc_version, and window_id. write returns doc_id, doc_version, snapshot_seq, pending, and published; patch returns doc_id, doc_version, applied_edits, snapshot_seq, pending, and published. The body limit is 4 MiB. Agent writes remain staged until you save, continue editing, or request --publish.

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

~~~bash
# Read the live body and its version
quany --json read --doc 12 | jq -r '.doc_version'

# Change line 5 and line 2900, then append a line at EOF
printf '[{"start_line":5,"end_line":5,"insert":"a new fifth line"},
         {"start_line":2900,"end_line":2900,"insert":"a new last line"},
         {"start_line":2901,"end_line":2900,"insert":"afterword"}]' \
  | quany --json patch --doc 12 --base-version 41 --stdin --source my-agent
~~~

`snapshot_seq` addresses the body as it stood before the patch. The editor marks the changed lines, raises a pill reading "AI edited N places", and offers Diff (opens the version snapshots) and Undo (writes that snapshot back as one ordinary edit). Edits arriving from other windows use a different colour, so a human sync is never confused with an agent rewrite. --source only accepts `^[a-z0-9][a-z0-9_-]{0,31}$` and names the agent on the pill.

## Event stream and status bar slot

watch upgrades the connection to a long-lived stream. The first frame is the subscription handshake, followed by newline-delimited JSON events. Press Ctrl+C to stop. watch never starts the GUI; if the selected library is offline it returns not_running (exit code 3).

| Event | Fields | Meaning |
| --- | --- | --- |
| subscribed | protocol_version, topics | Handshake frame sent once the subscription is accepted. |
| activity | ts_ms, window_id, doc_id, inserted_chars, deleted_utf16, doc_version | Character-count delta after one edit is staged. |
| document_focus | ts_ms, window_id, doc_id | The active document of a window changed. |
| document_saved | ts_ms, doc_id, is_draft, pending | A document finished writing to disk. |
| lagged | dropped | This subscriber fell behind and the bridge dropped old events. |

**Privacy boundary: the event stream carries metadata and character counts only, never any document body text.** An external process cannot read an unpublished manuscript from it. The counts are derived inside the editor from the patch in O(edits), without re-reading the body.

Subscribers filter by topic; control frames (subscribed and lagged) are always delivered. The bridge reserves 16 subscriber slots separately from the 8 short-lived RPC slots, so a burst of watchers cannot starve agents. A subscriber may fall up to 256 events behind, after which it receives lagged rather than slowing the editor down; a subscriber that cannot accept a frame within 2 seconds is disconnected. The stream is push-only and never applies backpressure to editor writes or IPC.

status-slot writes plain text only: source must match `^[a-z0-9][a-z0-9_-]{0,31}$`, at most 4 distinct sources may be active, and text is limited to 64 characters with control characters folded into spaces. No HTML, CSS, or DOM injection is possible; the frontend renders it as escaped text. A slot expires on its own, so a crashed script cannot leave stale text behind permanently.

See `examples/typing-speed.py` for a complete runnable example using only the Python 3 standard library: it subscribes to activity events, tracks net characters, active typing time and speed in real time, writes the status bar slot every 2 seconds, and clears it on Ctrl+C. Start QuanY first, and make sure quany is on PATH or pass --cli.

| Exit code | Meaning |
| --- | --- |
| 0 | Success. On write, pending=true means the body is staged. Check list for disk conflicts. |
| 1 | Operation, bridge, or I/O error. |
| 2 | Invalid arguments. |
| 3 | The selected library is offline. |
| 4 | A version conflict. The error object includes error="version_conflict", current_version, and base_version. |
| 5 | The bridge request timed out. Read the document before retrying a write. |

## Example agent prompt

~~~text
Always use quany --workspace <library-directory> --json. Run status or list, then read --doc <ID> for the live body and doc_version. Pass the edited body on stdin to write --doc <ID> --base-version <version-from-read> --stdin. On exit code 4, reread the document and reapply the change against the current body. Add --publish only when the user requests a disk save. To send a person to a line for review, run open <file> --line <line>.
~~~
