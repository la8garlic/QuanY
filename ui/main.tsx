import { createRoot } from "react-dom/client";
import { suppressBrowserAccelerators } from "./browser-accelerators";
import "./style.css";

/**
 * Which window this WebView is.
 *
 * There are exactly three entries: the settings window (`#settings`), the standalone outline
 * window (`#tool-outline`) and the standard editor window, which is everything else.
 */
const hash = window.location.hash;
const tool = hash === "#settings" || hash === "#tool-outline";

// The editor window has its own dispatcher for find, replace and print; the tool windows do not,
// so they also have to claim WebView2's native versions of those gestures.
suppressBrowserAccelerators(tool);

const entry = hash === "#settings"
  ? import("./settings").then(module => module.Settings)
  : hash === "#tool-outline"
    ? import("./panels/outline-window").then(module => module.OutlineWindow)
    : import("./app").then(module => module.App);

// Resolve the entry before mounting so the initial commit has no Suspense fallback.
void entry.then(Window => createRoot(document.getElementById("root")!).render(<Window />));
