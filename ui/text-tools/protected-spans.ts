import { mathSpans } from "../markdown/math";
export function findClosingBackticks(line: string, from: number, count: number): number {
  let pos = from;
  while (pos < line.length) {
    const idx = line.indexOf("`", pos);
    if (idx === -1) return -1;
    let end = idx;
    while (end < line.length && line[end] === "`") end++;
    if (end - idx === count) return end;
    pos = end;
  }
  return -1;
}

function findMarkdownLinkTargetEnd(line: string, start: number): number {
  let j = start + 2;
  let depth = 1;
  while (j < line.length) {
    const ch = line[j]!;
    if (ch === "\\" && j + 1 < line.length) { j += 2; continue; }
    if (ch === "(") depth++;
    else if (ch === ")" && --depth === 0) return j + 1;
    j++;
  }
  return -1;
}

const URL_STOP_NON_ASCII = /[\u3000-\u303f\uff00-\uffef\u2018-\u201f]/;

function findProtectedUrlEnd(line: string, start: number): number {
  const scheme = line.slice(start, start + 8).toLowerCase();
  const schemeLength = scheme.startsWith("https://") ? 8 : scheme.startsWith("http://") ? 7 : 0;
  if (!schemeLength) return -1;
  let i = start + schemeLength;
  let parenDepth = 0;
  let inPath = false;
  while (i < line.length) {
    const ch = line[i]!;
    const code = line.charCodeAt(i);
    if (code <= 0x20 || ch === "<" || ch === ">" || ch === "\"" || ch === "'" || ch === "`" || ch === "[" || ch === "]") break;
    if (code > 0x7e && (!inPath || URL_STOP_NON_ASCII.test(ch))) break;
    if (ch === "/" || ch === "?" || ch === "#") inPath = true;
    if (ch === "(") parenDepth++;
    else if (ch === ")") {
      if (parenDepth === 0) break;
      parenDepth--;
    }
    i++;
  }
  while (i > start + schemeLength && /[.,;:!?]/.test(line[i - 1]!)) i--;
  return i > start + schemeLength ? i : -1;
}

export function opensMathBlock(line: string): boolean {
  const trimmed = line.trim();
  return trimmed.startsWith("$$") && !trimmed.slice(2).includes("$$");
}

export function closesMathBlock(line: string): boolean {
  return line.includes("$$");
}

export function isEscapedAt(line: string, pos: number): boolean {
  let slashes = 0;
  for (let i = pos - 1; i >= 0 && line[i] === "\\"; i--) slashes++;
  return (slashes & 1) === 1;
}

export function mapProtectedSegments(
  line: string,
  onPlain: (plain: string) => string,
  onProtected: (span: string) => string,
): string {
  const math = [...mathSpans(line)];
  let mathIndex = 0;
  let out = "";
  let plainStart = 0;
  let i = 0;
  while (i < line.length) {
    while (mathIndex < math.length && math[mathIndex]!.from < i) mathIndex++;
    if (line[i] === "`" && !isEscapedAt(line, i)) {
      let ticks = 1;
      while (i + ticks < line.length && line[i + ticks] === "`") ticks++;
      const closeEnd = findClosingBackticks(line, i + ticks, ticks);
      if (closeEnd !== -1) {
        if (i > plainStart) out += onPlain(line.slice(plainStart, i));
        out += onProtected(line.slice(i, closeEnd));
        i = closeEnd;
        plainStart = i;
        continue;
      }
      i += ticks;
      continue;
    }
    if (line[i] === "]" && line[i + 1] === "(") {
      const targetEnd = findMarkdownLinkTargetEnd(line, i);
      if (targetEnd !== -1) {
        if (i > plainStart) out += onPlain(line.slice(plainStart, i));
        out += onProtected(line.slice(i, targetEnd));
        i = targetEnd;
        plainStart = i;
        continue;
      }
    }
    if (line[i] === "$" && !isEscapedAt(line, i)) {
      const span = math[mathIndex];
      const matchedEnd = span?.from === i ? span.to : -1;
      if (matchedEnd !== -1) {
        if (i > plainStart) out += onPlain(line.slice(plainStart, i));
        out += onProtected(line.slice(i, matchedEnd));
        i = matchedEnd;
        plainStart = i;
        continue;
      }
    }
    if (line[i] === "h" || line[i] === "H") {
      const urlEnd = findProtectedUrlEnd(line, i);
      if (urlEnd !== -1) {
        if (i > plainStart) out += onPlain(line.slice(plainStart, i));
        out += onProtected(line.slice(i, urlEnd));
        i = urlEnd;
        plainStart = i;
        continue;
      }
    }
    i++;
  }
  if (plainStart < line.length) out += onPlain(line.slice(plainStart));
  return out;
}

export function mapOutsideProtectedSpans(line: string, onPlain: (plain: string) => string): string {
  return mapProtectedSegments(line, onPlain, span => span);
}
