import { createRoot } from "react-dom/client";
import "./style.css";

/**
 * Which window this WebView is.
 *
 * The host builds tool panels with a hash route (`#tool-dir`, `#tool-outline`) and the settings
 * window with `#settings`. A reference card is its own route too (`#ref-card?id=…`), because its
 * excerpt only exists in the host's memory. A comparison window shares the editor's entry point,
 * so it is told apart by its `ref-N` label rather than by a route.
 */
const hash = window.location.hash;
const label = window.__TAURI__.webviewWindow.getCurrentWebviewWindow().label;
/** Mirrors the host's own `ref-N` rule, so a `ref-card-N` note is never mistaken for one. */
const isReference = /^ref-\d+$/.test(label);

const entry = hash === "#settings"
  ? import("./settings").then(module => module.Settings)
  : hash === "#tool-dir"
    ? import("./panels/directory-window").then(module => module.DirectoryWindow)
    : hash === "#tool-outline"
      ? import("./panels/outline-window").then(module => module.OutlineWindow)
      : hash.startsWith("#ref-card")
        ? import("./panels/reference-card-window").then(module => module.ReferenceCardWindow)
        : hash === "#ref" || isReference
          ? import("./panels/reference-window").then(module => module.ReferenceWindow)
          : import("./app").then(module => module.App);

// Resolve the entry before mounting so the initial commit has no Suspense fallback.
void entry.then(Window => createRoot(document.getElementById("root")!).render(<Window />));
