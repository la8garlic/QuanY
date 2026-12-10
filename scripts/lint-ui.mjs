import { readFileSync, readdirSync } from "node:fs";
import { join, relative, sep } from "node:path";

const allowedHtmlAssignments = new Map([
  ["markdown/live-preview.ts", [/^host\.innerHTML\s*=\s*html\s*;/, /^box\.innerHTML\s*=\s*`<svg[\s\S]*ICONS\.check[\s\S]*`;/, /^codeEl\.innerHTML\s*=\s*html\s*;/, /^body\.innerHTML\s*=\s*svg\s*;/]],
  ["markdown/renderers.ts", [/^button\.innerHTML\s*=\s*`<svg[\s\S]*path[\s\S]*`;/]],
  ["markdown/export.ts", [/^host\.innerHTML\s*=\s*html\s*;/]],
  ["markdown/preview.tsx", [/^node\.innerHTML\s*=\s*(?:html|await renderMath\([\s\S]*\))\s*;/, /^code\.innerHTML\s*=\s*html\s*;/, /holder\.innerHTML\s*=\s*(?:svg|await renderMermaid\([\s\S]*\))\s*;/]],
]);

function sourceFiles(directory) {
  return readdirSync(directory, { withFileTypes: true }).flatMap(entry => {
    const path = join(directory, entry.name);
    if (entry.isDirectory()) return sourceFiles(path);
    if (!entry.isFile() || !/\.(?:[cm]?[jt]sx?)$/.test(entry.name) || entry.name.endsWith(".check.ts")) return [];
    return [path];
  });
}

const errors = [];
for (const file of sourceFiles("ui")) {
  const name = relative("ui", file).split(sep).join("/");
  const lines = readFileSync(file, "utf8").split(/\r?\n/);
  for (let index = 0; index < lines.length; index++) {
    const line = lines[index].trim();
    if (/\bconsole\.log\s*(?:\.|\()/.test(line)) errors.push(`${file}:${index + 1}: console.log is not allowed`);
    if (/\.innerHTML\s*=/.test(line)) {
      // These fixed sites insert generated Math/highlight/Mermaid markup, an internal SVG glyph,
      // or the sanitized export fragment. Every other innerHTML assignment is rejected.
      const allowed = (allowedHtmlAssignments.get(name) ?? []).some(pattern => pattern.test(line));
      if (!allowed) errors.push(`${file}:${index + 1}: unapproved innerHTML assignment`);
    }
  }
}

if (errors.length) {
  process.stderr.write(`${errors.join("\n")}\n`);
  process.exitCode = 1;
} else {
  process.stdout.write("UI lint passed\n");
}
