# QuanY agent CLI

The Windows installer adds bin\quany.exe beneath the installation directory and appends that bin directory to the current user's PATH. Open a new terminal to use quany. A development build via cargo build -p quany-cli --release produces target\release\quany-cli.exe.

Discovery checks for a portable library next to the CLI or one level above it, then checks the installed profile. --workspace DIR or QUANY_DATA_DIR selects only that library. From inside the repository, --dev or QUANY_ENV=dev also enables discovery of .quany-dev/data. --timeout MS defaults to 5000. open and draft can start the GUI on demand. Use --help or --version for terminal help or the build version.

| Command | Usage |
| --- | --- |
| status | Show app version, runtime mode, library directory, and the active window and document. |
| list | List windows, parked quick capture, and document tabs with doc_id, doc_version, pending, read_only, and conflict. |
| read | Read the active document by default, or use --active, --doc ID, --quick, or --path FILE. |
| open PATH... | Open TXT files or folders. Use --line N for a 1-based line, and optionally --new-window, --read-only, or --create. |
| draft | Create a scratch document with --text TEXT, --file FILE, or --stdin. Optionally use --quick or --new-window. |
| write | Choose --active, --doc ID, or --quick, supply --base-version V, and select one body source. --publish attempts to save to the linked file. |

--json writes successful results to stdout and error objects to stderr. read includes body, doc_version, encoding, pending, place, line_count, and char_count. Plain read outputs the UTF-8 body alone. open returns window_id, doc_ids, and the per-path opened entries. draft returns doc_id, doc_version, and window_id. write returns doc_id, doc_version, pending, and published. The body limit is 4 MiB. Agent writes remain staged until you save, continue editing, or request --publish.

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
