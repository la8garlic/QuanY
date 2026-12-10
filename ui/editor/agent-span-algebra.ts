import { ChangeDesc, ChangeSet, Text } from "@codemirror/state";
import type { RemoteHunk } from "../diff";

export interface AgentSpan {
  from: number;
  to: number;
  inserted: string;
  original: string;
  tainted: boolean;
  accepted?: boolean;
  containedIn?: { batchIndex: number; spanIndex: number; relFrom: number; relTo: number };
}

export interface AgentBatch {
  source: string | null;
  snapshotSeq: number | null;
  spans: AgentSpan[];
}

export function shiftBatchesForEdit(batches: AgentBatch[], changes: ChangeDesc) {
  if (changes.empty) return;
  const ranges: { fromA: number; toA: number }[] = [];
  changes.iterChangedRanges((fromA, toA) => { ranges.push({ fromA, toA }); });
  if (!ranges.length) return;
  for (const batch of batches) for (const span of batch.spans) {
    if (span.accepted || span.containedIn || span.tainted) continue;
    const sFrom = span.from, sTo = span.to;
    let overlapped = false;
    for (const { fromA, toA } of ranges) {
      if (sFrom < sTo ? fromA < sTo && toA > sFrom || fromA === toA && fromA > sFrom && fromA < sTo
        : fromA < sFrom && toA > sFrom || fromA !== toA && (fromA === sFrom || toA === sFrom)) { overlapped = true; break; }
    }
    if (overlapped) {
      span.tainted = true; span.original = ""; span.inserted = "";
      span.from = changes.mapPos(sFrom, -1);
      span.to = changes.mapPos(sTo, 1);
    } else if (sFrom < sTo) {
      span.from = changes.mapPos(sFrom, 1);
      span.to = changes.mapPos(sTo, -1);
    } else span.from = span.to = changes.mapPos(sFrom, -1);
  }
}

export function shiftBatchesForAgent(batches: AgentBatch[], changes: ChangeSet, newBatchIndex: number) {
  if (changes.empty) return;
  const ranges: { fromA: number; toA: number; fromB: number; toB: number; index: number }[] = [];
  let index = 0;
  changes.iterChanges((fromA, toA, fromB, toB) => ranges.push({ fromA, toA, fromB, toB, index: index++ }));
  if (!ranges.length) return;
  for (const batch of batches) for (const span of batch.spans) {
    if (span.accepted || span.containedIn || span.tainted) continue;
    const sFrom = span.from, sTo = span.to;
    const cover = ranges.find(r => r.fromA <= sFrom && r.toA >= sTo);
    if (cover) {
      span.containedIn = { batchIndex: newBatchIndex, spanIndex: cover.index, relFrom: sFrom - cover.fromA, relTo: sTo - cover.fromA };
      span.from = cover.fromB; span.to = cover.toB; continue;
    }
    let crossed = false, hasInside = false, insideStart = false, insideEnd = false;
    for (const r of ranges) {
      if (sFrom < sTo) {
        if (r.fromA >= sFrom && r.toA <= sTo) { hasInside = true; if (r.fromA === sFrom) insideStart = true; if (r.toA === sTo) insideEnd = true; }
        else if (r.fromA < sTo && r.toA > sFrom) { crossed = true; break; }
      } else if (r.fromA < sFrom && r.toA > sFrom) { crossed = true; break; }
    }
    if (crossed) { span.tainted = true; span.original = ""; span.inserted = ""; span.from = changes.mapPos(sFrom, -1); span.to = changes.mapPos(sTo, 1); }
    else if (hasInside) { span.from = changes.mapPos(sFrom, insideStart ? -1 : 1); span.to = changes.mapPos(sTo, insideEnd ? 1 : -1); }
    else if (sFrom < sTo) { span.from = changes.mapPos(sFrom, 1); span.to = changes.mapPos(sTo, -1); }
    else span.from = span.to = changes.mapPos(sFrom, -1);
  }
}

export function selectHunkSpans(state: { agentBatches: AgentBatch[] }, hunk: RemoteHunk): { spans: AgentSpan[]; keys: Set<string> } {
  const spans: AgentSpan[] = [], rootKeys = new Set<string>(), keys = new Set<string>();
  for (let b = 0; b < state.agentBatches.length; b++) for (let s = 0; s < state.agentBatches[b]!.spans.length; s++) {
    const span = state.agentBatches[b]!.spans[s]!;
    if (span.tainted || span.accepted || span.containedIn) continue;
    const overlaps = span.from === span.to ? span.from >= hunk.pos && span.from <= hunk.endPos : span.from < hunk.endPos && span.to > hunk.pos;
    if (overlaps) { const key = `${b}:${s}`; rootKeys.add(key); keys.add(key); spans.push(span); }
  }
  if (!rootKeys.size) return { spans, keys };
  for (let b = 0; b < state.agentBatches.length; b++) for (let s = 0; s < state.agentBatches[b]!.spans.length; s++) {
    const span = state.agentBatches[b]!.spans[s]!;
    if (span.tainted || span.accepted || !span.containedIn) continue;
    let cur: AgentSpan | undefined = span, rootKey: string | null = null;
    while (cur?.containedIn) {
      const ref: { batchIndex: number; spanIndex: number } = cur.containedIn;
      const parent: AgentSpan | undefined = state.agentBatches[ref.batchIndex]?.spans[ref.spanIndex];
      if (!parent || parent.tainted || parent.accepted) { rootKey = null; break; }
      rootKey = `${ref.batchIndex}:${ref.spanIndex}`; cur = parent;
    }
    if (rootKey && rootKeys.has(rootKey)) { keys.add(`${b}:${s}`); spans.push(span); }
  }
  return { spans, keys };
}

export function canSurgicallyRevert(batches: AgentBatch[]): boolean {
  for (const batch of batches) for (const span of batch.spans) {
    if (span.tainted || span.accepted) continue;
    if (!span.containedIn) return true;
    let current: AgentSpan | undefined = span, ok = true;
    while (current?.containedIn) {
      const parent: AgentSpan | undefined = batches[current.containedIn.batchIndex]?.spans[current.containedIn.spanIndex];
      if (!parent || parent.tainted || parent.accepted) { ok = false; break; }
      current = parent;
    }
    if (ok) return true;
  }
  return false;
}

export function taintOrphanSpans(state: { agentBatches: AgentBatch[] }) {
  for (const batch of state.agentBatches) for (const span of batch.spans) {
    if (span.tainted || span.accepted) continue;
    let link = span.containedIn;
    while (link) {
      const parent = state.agentBatches[link.batchIndex]?.spans[link.spanIndex];
      if (!parent) break;
      if (parent.tainted || parent.accepted) { span.tainted = true; span.original = ""; span.inserted = ""; break; }
      link = parent.containedIn;
    }
  }
}

function shiftSpanForAgentStep(span: AgentSpan, changes: ChangeDesc) {
  let crossed = false, hasInside = false, insideStart = false, insideEnd = false;
  const sFrom = span.from, sTo = span.to;
  changes.iterChangedRanges((fromA, toA) => {
    if (sFrom < sTo) {
      if (fromA >= sFrom && toA <= sTo) { hasInside = true; if (fromA === sFrom) insideStart = true; if (toA === sTo) insideEnd = true; }
      else if (fromA < sTo && toA > sFrom) crossed = true;
    } else if (fromA < sFrom && toA > sFrom) crossed = true;
  });
  if (crossed) { span.tainted = true; span.original = ""; span.inserted = ""; }
  else if (hasInside) { span.from = changes.mapPos(sFrom, insideStart ? -1 : 1); span.to = changes.mapPos(sTo, insideEnd ? 1 : -1); }
  else if (sFrom < sTo) { span.from = changes.mapPos(sFrom, 1); span.to = changes.mapPos(sTo, -1); }
  else span.from = span.to = changes.mapPos(sFrom, -1);
}

export function simulateBatchRevert(batches: readonly AgentBatch[], currentDoc: Text, isAllowed?: (batchIndex: number, spanIndex: number) => boolean): { changes: ChangeSet; workingDoc: Text } {
  let workingDoc = currentDoc, totalChanges = ChangeSet.empty(currentDoc.length);
  const simBatches = batches.map(batch => ({ ...batch, spans: batch.spans.map(span => ({ ...span, containedIn: span.containedIn ? { ...span.containedIn } : undefined })) }));
  for (let b = simBatches.length - 1; b >= 0; b--) {
    const batch = simBatches[b]!, stepEdits: { from: number; to: number; insert: string }[] = [], revertedSpans: { spanIndex: number; fromA: number }[] = [];
    for (let s = 0; s < batch.spans.length; s++) {
      const span = batch.spans[s]!;
      if (isAllowed && !isAllowed(b, s) || span.tainted || span.accepted || span.containedIn) continue;
      if (span.from < 0 || span.to > workingDoc.length || span.from > span.to || workingDoc.sliceString(span.from, span.to) !== span.inserted) continue;
      stepEdits.push({ from: span.from, to: span.to, insert: span.original }); revertedSpans.push({ spanIndex: s, fromA: span.from });
    }
    if (!stepEdits.length) continue;
    const stepChanges = ChangeSet.of(stepEdits, workingDoc.length); workingDoc = stepChanges.apply(workingDoc); totalChanges = totalChanges.compose(stepChanges);
    for (let prev = 0; prev < b; prev++) for (const earlier of simBatches[prev]!.spans) {
      if (earlier.containedIn && earlier.containedIn.batchIndex === b) {
        const parent = revertedSpans.find(item => item.spanIndex === earlier.containedIn!.spanIndex);
        if (parent) { const newParentFrom = stepChanges.mapPos(parent.fromA, -1); earlier.from = newParentFrom + earlier.containedIn.relFrom; earlier.to = newParentFrom + earlier.containedIn.relTo; earlier.containedIn = undefined; }
        else { earlier.tainted = true; earlier.original = ""; earlier.inserted = ""; }
      } else if (!earlier.tainted && !earlier.accepted && !earlier.containedIn) shiftSpanForAgentStep(earlier, stepChanges);
    }
  }
  return { changes: totalChanges, workingDoc };
}
