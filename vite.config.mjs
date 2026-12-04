import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";
function licenseText() {
  return execFileSync(process.execPath, ["scripts/notices.mjs"], { maxBuffer: 32 * 1024 * 1024 });
}

export default defineConfig({
  root: fileURLToPath(new URL("./ui", import.meta.url)),
  base: "./",
  server: { host: "127.0.0.1", port: 5173, strictPort: true },
  plugins: [react(), {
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
    rollupOptions: {
      input: fileURLToPath(new URL("./ui/index.html", import.meta.url)),
      output: {
        manualChunks(id) {
          if (id.includes("/node_modules/@codemirror/")) return "editor";
          if (/\/node_modules\/(react|react-dom|scheduler)\//.test(id)) return "react";
        },
      },
    },
  },
});
