import { lazy, Suspense } from "react";
import { createRoot } from "react-dom/client";
import "./style.css";

const Window = window.location.hash === "#settings"
  ? lazy(() => import("./settings").then(module => ({ default: module.Settings })))
  : lazy(() => import("./app").then(module => ({ default: module.App })));

createRoot(document.getElementById("root")!).render(<Suspense fallback={null}><Window /></Suspense>);
