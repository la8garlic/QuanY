export interface Fence { marker: string; language: string }

export function openFence(line: string): Fence | null {
  const match = /^ {0,3}(`{3,}|~{3,})(.*)$/.exec(line);
  if (!match) return null;
  const [, marker, info] = match as RegExpExecArray & [string, string, string];
  if (marker[0] === "`" && info.includes("`")) return null;
  return { marker, language: info.trim().split(/\s+/, 1)[0]!.toLowerCase() };
}

export function closesFence(line: string, fence: Fence) {
  const match = /^ {0,3}(`{3,}|~{3,})[ \t]*$/.exec(line);
  return match !== null && match[1]![0] === fence.marker[0] && match[1]!.length >= fence.marker.length;
}
