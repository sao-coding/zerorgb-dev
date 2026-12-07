import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { RouterProvider, createHashHistory, createRouter } from "@tanstack/react-router";
import "./styles/index.css";
import { routeTree } from "./routeTree.gen";
import { initRuntimeSync } from "./store/runtime-sync";
import { initI18n } from "./lib/i18n";

// Hash history: works for any frontendDist/custom-protocol build without server-side SPA fallback.
const router = createRouter({ routeTree, history: createHashHistory(), defaultPreload: "intent" });

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router;
  }
}

initRuntimeSync();

// Language first (a local IPC round trip) so the first paint is already translated.
void initI18n().finally(() => {
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <RouterProvider router={router} />
    </StrictMode>,
  );
});
