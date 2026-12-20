import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import UpdateButton from "./UpdateButton";
import "./styles.css";
import { initI18n } from "./i18n";

class Boundary extends React.Component<{ children: React.ReactNode }, { error: string | null }> {
  state = { error: null as string | null };
  static getDerivedStateFromError(e: unknown) {
    return { error: String((e as Error)?.stack ?? e) };
  }
  render() {
    return this.state.error ? (
      <div style={{ padding: 16 }}>
        <UpdateButton />
        <pre className="err" style={{ whiteSpace: "pre-wrap" }}>Ошибка интерфейса:{"\n"}{this.state.error}</pre>
      </div>
    ) : (
      this.props.children
    );
  }
}

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <Boundary>
      <App />
    </Boundary>
  </React.StrictMode>,
);

try { document.body.style.zoom = localStorage.getItem("ui_zoom") ?? "1"; } catch { /* storage unavailable */ }

export function applyLook() {
  try {
    const r = document.documentElement.style;
    r.setProperty("--fs", (localStorage.getItem("ui_font") ?? "15.5") + "px");
    r.setProperty("--col", (localStorage.getItem("ui_col") ?? "760") + "px");
  } catch { /* storage unavailable */ }
}
applyLook();

// Screen-reader labels: dialogs take their heading, icon-only buttons take their tooltip.
const label = () => {
  document.querySelectorAll<HTMLElement>('[role="dialog"]:not([aria-label])').forEach((d) => {
    const h = d.querySelector("h1,h2,h3,b")?.textContent?.trim();
    if (h) d.setAttribute("aria-label", h);
  });
  document.querySelectorAll<HTMLElement>("button:not([aria-label])").forEach((b) => {
    if (!b.textContent?.trim() && b.title) b.setAttribute("aria-label", b.title);
  });
};
new MutationObserver(label).observe(document.body, { childList: true, subtree: true });

// The window is created hidden; show it once the first frame is drawn.
import("@tauri-apps/api/core").then(({ invoke }) => requestAnimationFrame(() => void invoke("ui_ready").catch(() => {}))).catch(() => {});

initI18n();
