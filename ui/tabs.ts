/**
 * Public facade of the editor layer.
 *
 * The implementation lives in `ui/editor/`: the coordinator (`tab-pool`), the disk-conflict
 * store, the remote-review tracker and the document-sync controller. Everything that imports
 * from here keeps the same surface it had before the split.
 */
import type { Text } from "@codemirror/state";
import type { DocumentExtension } from "./formats";
import type { DocId } from "./ipc";

export { TabPool } from "./editor/tab-pool";
export type { RemoteChangesSummary } from "./editor/remote-review";

/** The read-only view of the active body that auxiliary panels need. */
export interface ActiveBody {
  subscribeBody(receive: () => void): () => void;
  getBody(): Text | null;
  getFormat(id: DocId): DocumentExtension;
  subscribeCursor(receive: () => void): () => void;
  getCursorPos(): number;
}
