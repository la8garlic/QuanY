import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";
let cachedLicenseText;

function licenseText() {
  if (cachedLicenseText === undefined) {
    cachedLicenseText = execFileSync(process.execPath, ["scripts/notices.mjs"], { maxBuffer: 32 * 1024 * 1024 });
  }
  return cachedLicenseText;
}

export default defineConfig({
  root: fileURLToPath(new URL("./ui", import.meta.url)),
  base: "./",
  resolve: {
    alias: {
      katex: fileURLToPath(new URL("./node_modules/katex", import.meta.url)),
    },
  },
  server: { host: "127.0.0.1", port: 5173, strictPort: true },
  plugins: [react(), {
    name: "quany-katex-fonts",
    enforce: "pre",
    transform(source, id) {
      const normalizedId = id.replaceAll("\\", "/");
      if (!normalizedId.includes("/node_modules/katex/dist/katex.min.css")) return;
      return source.replace(/@font-face\s*{[^}]*}/gi, (fontFace) =>
        fontFace
          .replace(/url\([^)]*\.(?:woff|ttf)(?:[?#][^)]*)?\)\s*format\([^)]*\)/gi, "")
          .replace(/,\s*,/g, ",")
          .replace(/:\s*,/g, ":")
          .replace(/,\s*;/g, ";"),
      );
    },
  }, {
    name: "quany-licenses",
    generateBundle() {
      // Tauri embeds this asset. The editor loads it only when the notices are opened.
      this.emitFile({ type: "asset", fileName: "licenses.txt", source: licenseText() });
    },
    configureServer(server) {
      server.middlewares.use("/licenses.txt", (_request, response) => {
        response.setHeader("Content-Type", "text/plain; charset=utf-8");
        response.end(licenseText());
      });
    },
  }],
  build: {
    outDir: "../dist",
    emptyOutDir: true,
    // Optional diagram renderers such as ELK can be large and load on demand from Tauri's bundled assets.
    chunkSizeWarningLimit: 1600,
    rollupOptions: {
      input: fileURLToPath(new URL("./ui/index.html", import.meta.url)),
      output: {
        manualChunks(id) {
          // Vite's dynamic-import helper is shared by every lazy boundary. Left to Rollup it
          // drifts into whichever chunk is built last, which would make the entry bundle
          // statically import that chunk. Pinning it keeps the graph honest.
          if (id.includes("vite/preload-helper") || id.includes("commonjsHelpers")) return "vite-preload";
          // DOMPurify is shared by the reader and by Mermaid. Without an explicit home Rollup
          // folds it into the Mermaid chunk, which would drag Mermaid into the Markdown chunk
          // as a static import.
          if (id.includes("/node_modules/dompurify/") || (id.includes("/node_modules/marked/") && !id.includes("/node_modules/mermaid/"))) return "sanitize";
          // Rich content blocks stay out of every statically imported bundle. They are only
          // reached through dynamic import() from ui/markdown/renderers.ts, so a plain .txt or
          // prose-only .md tab never downloads them.
          if (id.includes("/node_modules/katex/")) return "katex";
          if (id.includes("/node_modules/echarts/") || id.includes("/node_modules/zrender/")) return "echarts";
          // highlight.js is reached only through the dynamic import() in ui/markdown/highlight.ts,
          // and only once a document actually contains a fenced block in a language we know.
          // Pinning it to its own chunk keeps it out of the entry, the editor and the Markdown
          // chunk, so a plain .txt tab or a prose-only .md never downloads it.
          if (id.includes("/node_modules/highlight.js/lib/languages/")) return;
          if (id.includes("/node_modules/highlight.js/")) return "highlight";
          // Mermaid pulls one module per diagram type through import(). Folding those into the
          // manual chunk would turn them into eager imports of the entry bundle, so they are
          // left to Rollup and stay asynchronous.
          if (id.includes("/node_modules/mermaid/dist/chunks/")) return;
          if (id.includes("/node_modules/mermaid/") || id.includes("/node_modules/cytoscape") || id.includes("/node_modules/d3")) return "mermaid";
          // The Markdown grammar, its HTML/CSS/JS sub-languages and the syntax-tree API belong to
          // the lazily loaded ui/markdown module, not to the always-loaded editor chunk.
          if (/\/node_modules\/(?:@codemirror\/(?:language|lang-markdown|lang-html|lang-css|lang-javascript|autocomplete)|@lezer\/(?:markdown|highlight|css|html|javascript|lr))\//.test(id)) return;
          if (id.includes("/node_modules/@codemirror/") || id.includes("/node_modules/@lezer/")) return "editor";
          if (/\/node_modules\/(react|react-dom|scheduler)\//.test(id)) return "react";
        },
      },
    },
  },
});
