import React from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router-dom";
import App from "./App";
import { applyRuntimeApiBase } from "./lib/apiBase";
import { I18nProvider } from "./i18n";
import { initTheme } from "./store/prefs";
import "./styles/global.css";

// Must run before the first render so every request and the signalling socket
// use the same base URL.
applyRuntimeApiBase((window as unknown as Record<string, unknown>).__ER_API_BASE__);

initTheme();

const container = document.getElementById("root");
if (!container) {
  throw new Error("root element missing");
}

createRoot(container).render(
  <React.StrictMode>
    <I18nProvider>
      <BrowserRouter>
        <App />
      </BrowserRouter>
    </I18nProvider>
  </React.StrictMode>,
);
