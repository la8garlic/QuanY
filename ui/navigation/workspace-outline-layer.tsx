import { useEffect, useMemo, useState } from "react";
import type { ReactNode } from "react";
import type { DocumentExtension } from "../formats";
import type { DocId } from "../ipc";
import type { ActiveBody } from "../tabs";
import { MarginOutline } from "./margin-outline";
import { useOutline, usePublishOutline, type OutlineState } from "./use-outline";

export interface WorkspaceOutlineState {
  outline: OutlineState;
  effectiveOutline: OutlineState;
  readerLine: number | null;
  setReaderLine(line: number | null): void;
  publishNow(force?: boolean): void;
}

export function WorkspaceOutlineLayer({ body, format, enabled, reading, docId, docTitle, open,
  margin, suppressed, avoidTop, avoidBottom, jump, openOutline, children }: {
  body: ActiveBody | null; format: DocumentExtension; enabled: boolean; reading: boolean;
  docId: DocId | null; docTitle: string; open: boolean; margin: boolean; suppressed: boolean;
  avoidTop: boolean; avoidBottom: boolean; jump(item: import("../formats").OutlineItem): void;
  openOutline(): void; children(state: WorkspaceOutlineState): ReactNode;
}) {
  const outline = useOutline(body, format, enabled);
  const [readerLine, setReaderLine] = useState<number | null>(null);
  useEffect(() => { setReaderLine(null); }, [docId, reading]);
  const effectiveOutline = useMemo<OutlineState>(() => {
    if (!reading || !outline.items.length) return outline;
    let currentIndex = -1;
    if (readerLine !== null) {
      for (let index = 0; index < outline.items.length; index++) {
        if (outline.items[index]!.line > readerLine) break;
        currentIndex = index;
      }
    }
    return currentIndex === outline.currentIndex ? outline : { items: outline.items, currentIndex };
  }, [outline, reading, readerLine]);
  const publishNow = usePublishOutline(effectiveOutline, docId, docTitle, open);
  return <>
    {margin && <MarginOutline outline={effectiveOutline} suppressed={suppressed} avoidTop={avoidTop}
      avoidBottom={avoidBottom} jump={jump} openOutline={openOutline} />}
    {children({ outline, effectiveOutline, readerLine, setReaderLine, publishNow })}
  </>;
}
