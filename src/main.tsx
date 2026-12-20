import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import UpdateButton from "./UpdateButton";
import "./styles.css";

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
