import { StrictMode, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App.tsx";
import { Portal } from "./Portal.tsx";
import "./index.css";

function Root() {
  const pathIsPortal =
    typeof window !== "undefined" && window.location.pathname.startsWith("/portal");
  const [surface, setSurface] = useState<"loading" | "portal" | "operator">(
    pathIsPortal ? "portal" : "loading",
  );

  useEffect(() => {
    if (pathIsPortal) return;
    let cancelled = false;
    fetch("/portal/api/config", { credentials: "same-origin" })
      .then((r) => (r.ok ? (r.json() as Promise<{ portal_only?: boolean }>) : null))
      .then((cfg) => {
        if (!cancelled) setSurface(cfg?.portal_only ? "portal" : "operator");
      })
      .catch(() => {
        if (!cancelled) setSurface("operator");
      });
    return () => {
      cancelled = true;
    };
  }, [pathIsPortal]);

  if (surface === "loading") {
    return <div className="h-screen w-screen bg-[var(--spock-paper)]" />;
  }
  return surface === "portal" ? <Portal /> : <App />;
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <Root />
  </StrictMode>,
);
