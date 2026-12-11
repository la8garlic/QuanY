import type { Text } from "@codemirror/state";

const stride = 128;
type Matches = { count: number; anchors: number[] };

/** Escapes a literal query so it can be handed to `RegExp` as a plain pattern. */
function escapeRegex(value: string) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/**
 * Finds one literal string in a document.
 *
 * The default search ignores case. A lowercased copy of each leaf is searched instead of the
 * original text, which is only sound while lowercasing keeps every character one UTF-16 unit
 * long; `İ` lowercases to two units, so a leaf containing such a character is scanned through a
 * `gi` regex on the original text instead. Offsets therefore always index the document itself,
 * and `nearest`/`replacements`/`matchesIn` can be trusted by the find bar and the highlighter.
 *
 * The find box only accepts single-line queries, and matching never crosses the newline between
 * two tree nodes.
 */
export class LiteralIndex {
  private readonly blocks = new WeakMap<Text, Matches>();
  /** The query as it appears inside a leaf: lowercased when the search ignores case. */
  private readonly needle: string;
  /** Built on demand, only for leaves whose lowercased form would shift offsets. */
  private fallback: RegExp | null = null;

  constructor(readonly query: string, readonly caseSensitive = false) {
    if (!query.length) throw new RangeError("Empty search query");
    this.needle = caseSensitive ? query : query.toLowerCase();
  }

  /** Width of every match in UTF-16 units. */
  get width() { return this.query.length; }

  /**
   * The copy of a leaf to search plus the needle for it, or null when lowercasing this leaf would
   * move offsets and the original text has to be scanned with the regex fallback.
   */
  private fold(text: string): { haystack: string; needle: string } | null {
    if (this.caseSensitive) return { haystack: text, needle: this.query };
    const haystack = text.toLowerCase();
    return haystack.length === text.length && this.needle.length === this.query.length
      ? { haystack, needle: this.needle } : null;
  }

  private expression() {
    if (!this.fallback) {
      const pattern = escapeRegex(this.query);
      // `u` folds a few more characters (`ſ`, `K`); a lone surrogate is only legal without it.
      try { this.fallback = new RegExp(pattern, "gui"); }
      catch { this.fallback = new RegExp(pattern, "gi"); }
    }
    return this.fallback;
  }

  /** Visits every non-overlapping match offset inside one leaf's text. */
  private each(text: string, visit: (at: number) => boolean | void) {
    const folded = this.fold(text);
    if (folded) {
      const { haystack, needle } = folded;
      for (let at = haystack.indexOf(needle); at >= 0; at = haystack.indexOf(needle, at + needle.length)) {
        if (visit(at) === false) break;
      }
      return;
    }
    const expression = this.expression();
    expression.lastIndex = 0;
    // The query is never empty, so a global scan always moves forward.
    for (let match = expression.exec(text); match !== null; match = expression.exec(text)) {
      if (visit(match.index) === false) break;
    }
  }

  private block(node: Text): Matches {
    const known = this.blocks.get(node);
    if (known) return known;
    const result: Matches = { count: 0, anchors: [] };
    if (node.children) {
      for (const child of node.children) result.count += this.block(child).count;
    } else {
      this.each(node.toString(), at => {
        if (result.count % stride === 0) result.anchors.push(at);
        result.count++;
      });
    }
    this.blocks.set(node, result);
    return result;
  }

  count(doc: Text) { return this.block(doc).count; }

  /** Number of matches that start before `at`. */
  rank(doc: Text, at: number): number {
    const visit = (node: Text, offset: number): number => {
      if (at <= offset) return 0;
      if (at >= offset + node.length) return this.block(node).count;
      if (node.children) {
        let start = offset, total = 0;
        for (const child of node.children) {
          total += visit(child, start);
          start += child.length + 1;
          if (at < start) break;
        }
        return total;
      }
      let total = 0;
      this.each(node.toString(), hit => { if (offset + hit < at) total++; });
      return total;
    };
    return visit(doc, 0);
  }

  /** Every match that lies entirely inside `[from, to]`, in document order. */
  matchesIn(doc: Text, from: number, to: number, maxMatches = Infinity): number[] {
    const found: number[] = [];
    if (maxMatches <= 0) return found;
    const visit = (node: Text, offset: number) => {
      if (found.length >= maxMatches || offset + node.length < from || offset > to || this.block(node).count === 0) return;
      if (node.children) {
        let child = offset;
        for (const next of node.children) {
          visit(next, child);
          if (found.length >= maxMatches) break;
          child += next.length + 1;
        }
        return;
      }
      this.each(node.toString(), at => {
        const position = offset + at;
        if (position >= from && position + this.width <= to) {
          found.push(position);
          return found.length < maxMatches;
        }
      });
    };
    visit(doc, 0);
    return found;
  }

  replacements(doc: Text, value: string) {
    const edits: {from: number; to: number; insert: string}[] = [];
    // Replacing a match with itself is a no-op, but only an exact search knows that.
    if (this.caseSensitive && value === this.query) return edits;
    let start = -1, end = 0;
    let parts: string[] = [];
    // Neighbouring hits share one edit, so a dense run costs one change instead of thousands.
    const flush = () => {
      if (start < 0) return;
      edits.push({ from: start, to: end, insert: parts.join("") });
      start = -1;
      parts = [];
    };
    const hit = (at: number) => {
      if (start < 0 || at - end > 256 || at - start >= 65536) {
        flush();
        start = at;
      } else {
        parts.push(doc.sliceString(end, at));
      }
      parts.push(value);
      end = at + this.width;
    };
    const visit = (node: Text, offset: number) => {
      if (!this.block(node).count) return;
      if (node.children) {
        let child = offset;
        for (const next of node.children) {
          visit(next, child);
          child += next.length + 1;
        }
        return;
      }
      this.each(node.toString(), at => hit(offset + at));
    };
    visit(doc, 0);
    flush();
    return edits;
  }

  private seek(node: Text, edge: number, back: boolean): number {
    if ((back ? edge <= 0 : edge >= node.length) || !this.block(node).count) return -1;
    if (node.children) {
      const children = node.children;
      let offset = back ? node.length + 1 : 0;
      for (let i = back ? children.length - 1 : 0; i >= 0 && i < children.length; i += back ? -1 : 1) {
        const child = children[i]!;
        if (back) offset -= child.length + 1;
        const found = this.seek(child, edge - offset, back);
        if (found >= 0) return offset + found;
        if (!back) offset += child.length + 1;
      }
      return -1;
    }

    // From the nearest sparse anchor, replay forwards so "previous" and replacement pick the same
    // positions on overlapping strings.
    const { anchors } = this.block(node);
    let lo = 0, hi = anchors.length;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (anchors[mid]! < edge) lo = mid + 1;
      else hi = mid;
    }
    const text = node.toString();
    let previous = -1, at = anchors[Math.max(0, lo - 1)]!;
    const folded = this.fold(text);
    while (at >= 0 && at < edge) {
      previous = at;
      at = this.next(text, at + this.width, folded);
    }
    return back ? previous : at;
  }

  /** The first match at or after `from` inside one leaf, or -1. */
  private next(text: string, from: number, folded = this.fold(text)): number {
    if (folded) return folded.haystack.indexOf(folded.needle, from);
    const expression = this.expression();
    expression.lastIndex = from;
    const match = expression.exec(text);
    return match ? match.index : -1;
  }

  /** The caller has already confirmed at least one match; a miss at the document edge wraps once. */
  nearest(doc: Text, edge: number, back: boolean) {
    const found = this.seek(doc, edge, back);
    return found >= 0 ? found : this.seek(doc, back ? doc.length : 0, back);
  }
}
