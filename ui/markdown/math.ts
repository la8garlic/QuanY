export interface MathSpan {
  from: number;
  to: number;
  tex: string;
  display: boolean;
}

const isSpace = (ch: string) => ch === " " || ch === "\t" || ch === "\n" || ch === "\r" || ch === "\f" || ch === "\v";
const isDigit = (ch: string) => ch >= "0" && ch <= "9";

/**
 * Linear single-pass scanner for `$$...$$` display math and `$...$` inline math.
 *
 * Avoids regex backtracking on unmatched currency signs (e.g. `$100 $200 ... $999`).
 */
export function* mathSpans(source: string): Iterable<MathSpan> {
  const len = source.length;
  let i = 0;
  let noMoreDisplay = false;
  while (i < len) {
    const ch = source[i]!;
    if (ch === "\\") {
      let slashes = 1;
      while (i + slashes < len && source[i + slashes] === "\\") slashes++;
      if ((slashes & 1) && source[i + slashes] === "$") i += slashes + 1;
      else i += slashes;
      continue;
    }
    if (ch !== "$") {
      i++;
      continue;
    }
    let dollars = 1;
    while (i + dollars < len && source[i + dollars] === "$") dollars++;
    if (dollars > 2) {
      i += dollars;
      continue;
    }
    if (dollars === 2) {
      if (noMoreDisplay) {
        i += 2;
        continue;
      }
      let j = i + 2;
      let closed = -1;
      while (j < len) {
        const c = source[j]!;
        if (c === "\\") {
          j += j + 1 < len ? 2 : 1;
          continue;
        }
        if (c === "$" && source[j + 1] === "$") {
          closed = j;
          break;
        }
        j++;
      }
      if (closed < 0) {
        noMoreDisplay = true;
        i += 2;
        continue;
      }
      const start = i;
      const tex = source.slice(i + 2, closed).trim();
      i = closed + 2;
      if (tex) yield { from: start, to: i, tex, display: true };
      continue;
    }
    // Single `$`: inline math cannot start after whitespace, cross newlines, or end before a digit/$.
    const next = source[i + 1];
    if (next === undefined || isSpace(next) || next === "$") {
      i++;
      continue;
    }
    let j = i + 1;
    let foundDollar = -1;
    while (j < len) {
      const c = source[j]!;
      if (c === "\n" || c === "\r") break;
      if (c === "\\") {
        if (j + 1 < len && source[j + 1] !== "\n" && source[j + 1] !== "\r") j += 2;
        else j++;
        continue;
      }
      if (c === "$") {
        foundDollar = j;
        break;
      }
      j++;
    }
    if (foundDollar < 0) {
      i = j;
      continue;
    }
    const prev = source[foundDollar - 1]!;
    const after = source[foundDollar + 1];
    if (foundDollar > i + 1 && !isSpace(prev) && after !== "$" && (after === undefined || !isDigit(after))) {
      const start = i;
      const tex = source.slice(i + 1, foundDollar).trim();
      i = foundDollar + 1;
      if (tex) yield { from: start, to: i, tex, display: false };
      continue;
    }
    // Candidate at `i` cannot cross `foundDollar`; resume directly at `foundDollar` for O(N) scanning.
    i = foundDollar;
  }
}
