interface MathSpan {
  from: number;
  to: number;
  tex: string;
  display: boolean;
}

export function* mathSpans(source: string, skipCode = false): Iterable<MathSpan> {
  const delimiter = skipCode ? /[$`]|~{3}/g : /\$/g;
  const code = /(?:```[\s\S]*?(?:```|$)|~~~[\s\S]*?(?:~~~|$)|`[^`\n]*`)/y;
  const math = /\$\$([\s\S]+?)\$\$|\$([^\n$]+)\$/y;
  // A failed display scan has no later closing pair to rescan from, apart from
  // overlapping dollars at the opener. Other failures stop at the next delimiter or newline.
  for (let token = delimiter.exec(source); token; token = delimiter.exec(source)) {
    const from = token.index;
    if (token[0] !== "$") {
      code.lastIndex = from;
      if (code.test(source)) delimiter.lastIndex = code.lastIndex;
      continue;
    }
    math.lastIndex = from;
    const match = math.exec(source);
    if (!match) continue;
    delimiter.lastIndex = math.lastIndex;
    yield { from, to: math.lastIndex, tex: (match[1] ?? match[2]!).trim(), display: match[1] !== undefined };
  }
}
