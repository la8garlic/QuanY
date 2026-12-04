import { createRoot } from "react-dom/client";
import "./style.css";

const entry = window.location.hash === "#settings"
  ? import("./settings").then(module => module.Settings)
  : import("./app").then(module => module.App);

// Resolve the entry before mounting so the initial commit has no Suspense fallback.
void entry.then(Window => createRoot(document.getElementById("root")!).render(<Window />));
