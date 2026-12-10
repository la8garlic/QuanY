import { createRoot } from "react-dom/client";
import { suppressBrowserAccelerators } from "./browser-accelerators";
import { CrashFallback, ErrorBoundary, installGlobalErrorHooks } from "./components/error-boundary";
import "./style.css";

installGlobalErrorHooks();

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

const rootElement = document.getElementById("root")!;
const root = createRoot(rootElement);

// Resolve the entry before mounting so the initial commit has no Suspense fallback,
// while still catching chunk/module load failures inside the recovery shell.
void entry.then(
  Window => root.render(
    <ErrorBoundary>
      <Window />
    </ErrorBoundary>,
  ),
  error => root.render(<CrashFallback error={error} />),
);
