
const cjk = "\\u2e80-\\u2fdf\\u3000-\\u303f\\u3040-\\u30ff\\u3100-\\u312f\\u3200-\\u4dbf\\u4e00-\\u9fff\\uac00-\\ud7af\\uf900-\\ufaff\\ufe30-\\ufe4f";
const halfWidth = "A-Za-z0-9";
const cjkBeforeLatin = new RegExp("([" + cjk + "])([" + halfWidth + "])", "g");
const latinBeforeCjk = new RegExp("([" + halfWidth + "])([" + cjk + "])", "g");
/** Capturing group keeps URLs at odd indices, so `https://` never grows a space. */
const urlSplit = /(https?:\/\/\S+)/;

function spaceCjkLatin(line: string) {
  return line.split(urlSplit)
    .map((part, index) => index % 2 ? part : part.replace(cjkBeforeLatin, "$1 $2").replace(latinBeforeCjk, "$1 $2"))
    .join("");
}

export interface ChineseProseOptions {
  /** Insert a single space between CJK characters and half-width letters or digits. */
  spaceCjkLatin?: boolean;
}

/**
 * Tidies a Chinese manuscript without touching its wording: strips trailing blanks,
 * collapses runs of three or more empty lines down to one, and optionally adds the
 * customary space between CJK text and half-width Latin letters or digits.
 */
export function formatChineseProse(text: string, options: ChineseProseOptions = {}): string {
  const result: string[] = [];
  let run: string[] = [];
  const flush = () => {
    // Three or more consecutive blank lines are treated as a single paragraph break.
    result.push(...(run.length >= 3 ? run.slice(0, 1) : run));
    run = [];
  };
  for (const raw of text.split("\n")) {
    const line = raw.replace(/[ \t]+$/, "");
    if (line.trim() === "") { run.push(line); continue; }
    flush();
    result.push(options.spaceCjkLatin ? spaceCjkLatin(line) : line);
  }
  flush();
  return result.join("\n");
}
