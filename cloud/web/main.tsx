import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App.tsx";
import { Portal } from "./Portal.tsx";
import "./index.css";

const isPortal =
  typeof window !== "undefined" && window.location.pathname.startsWith("/portal");

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    {isPortal ? <Portal /> : <App />}
  </StrictMode>,
);
