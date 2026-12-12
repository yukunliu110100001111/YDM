import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import "./styles.css";

// Inside the macOS app the title bar is transparent and the window shows the
// sidebar material behind the page (see tauri.macos.conf.json).
const root0 = document.documentElement;
if (/Mac/.test(navigator.userAgent) && "__TAURI_INTERNALS__" in window) {
  root0.classList.add("macos", "vibrancy");
}

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
}
