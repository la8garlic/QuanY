import { createRoot } from "react-dom/client";
import "./style.css";

/**
 * Which window this WebView is.
 *
 * There are exactly three entries: the settings window (`#settings`), the standalone outline
 * window (`#tool-outline`) and the standard editor window, which is everything else.
 */
const hash = window.location.hash;

const entry = hash === "#settings"
  ? import("./settings").then(module => module.Settings)
  : hash === "#tool-outline"
    ? import("./panels/outline-window").then(module => module.OutlineWindow)
    : import("./app").then(module => module.App);

// Resolve the entry before mounting so the initial commit has no Suspense fallback.
void entry.then(Window => createRoot(document.getElementById("root")!).render(<Window />));
