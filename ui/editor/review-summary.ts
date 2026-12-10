import type { ChangeOrigin } from "../ipc";

/** The floating review pill's public snapshot. */
export interface RemoteChangesSummary {
  total: number;
  offscreen: number;
  lines: number[];
  cursor: number;
  showPill: boolean;
  origin: ChangeOrigin;
  source: string | null;
  snapshotSeq: number | null;
  canRevert: boolean;
  activeHunk: ActiveHunk | null;
}

export interface ActiveHunk {
  index: number;
  line: number;
  endLine: number;
  canRevert: boolean;
  originalPreview: string;
  insertedPreview: string;
}

export function makeReviewSummary(
  total: number,
  offscreen: number,
  lines: number[],
  cursor: number,
  showPill: boolean,
  origin: ChangeOrigin,
  source: string | null,
  snapshotSeq: number | null,
  canRevert: boolean,
  activeHunk: ActiveHunk | null,
): RemoteChangesSummary {
  return { total, offscreen, lines, cursor, showPill, origin, source, snapshotSeq, canRevert, activeHunk };
}

/** One-line, whitespace-collapsed, length-capped preview for the review pill. */
export function preview(text: string) {
  const flat = text.replace(/\s+/g, " ").trim();
  if (flat.length <= 120) return flat;
  const cut = flat.charCodeAt(120) >= 0xdc00 && flat.charCodeAt(120) <= 0xdfff ? 119 : 120;
  return flat.slice(0, cut) + "…";
}

/** Everything the review pill can display, in one comparable string. */
export function summarySignature(summary: RemoteChangesSummary | null): string {
  if (!summary) return "";
  const active = summary.activeHunk;
  return [summary.showPill ? 1 : 0, summary.origin, summary.source ?? "", summary.snapshotSeq ?? "",
    summary.canRevert ? 1 : 0, summary.cursor, summary.lines.join(","),
    active ? `${active.index}:${active.line}:${active.endLine}:${active.canRevert ? 1 : 0}:${active.originalPreview}:${active.insertedPreview}` : "",
  ].join("|");
}
