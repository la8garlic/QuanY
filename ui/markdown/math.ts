interface MathSpan {
  from: number;
  to: number;
  tex: string;
  display: boolean;
}

export function* mathSpans(source: string): Iterable<MathSpan> {
  const delimiter = /\\+|\$+/g;
  const math = /\$\$((?:\\[\s\S]|[^\\$]|\$(?!\$))+?)\$\$|\$(?![\s$])((?:\\[^\n]|[^\\\n$])+?)(?<!\s)\$(?![\d$])/y;
  for (let token = delimiter.exec(source); token; token = delimiter.exec(source)) {
    const from = token.index;
    if (token[0][0] === "\\") {
      if (token[0].length % 2 && source[delimiter.lastIndex] === "$") delimiter.lastIndex++;
      continue;
    }
    if (token[0].length > 2) continue;
    math.lastIndex = from;
    const match = math.exec(source);
    if (!match) continue;
    delimiter.lastIndex = math.lastIndex;
    const tex = (match[1] ?? match[2]!).trim();
    if (tex) yield { from, to: math.lastIndex, tex, display: match[1] !== undefined };
  }
}
