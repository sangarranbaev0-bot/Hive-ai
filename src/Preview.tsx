import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

// the project folder is served by the app itself (game:// scheme): its own origin keeps the game's scripts outside the app's strict CSP
const BASE = /Windows/i.test(navigator.userAgent) ? "http://game.localhost/" : "game://localhost/";

/** Preview of index.html from the project folder, with its CSS, JS and other files; the page runs in a sandbox. */
export default function Preview() {
  const [src, setSrc] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const [jsErr, setJsErr] = useState("");
  useEffect(() => {
    const h = (e: MessageEvent) => typeof e.data?.pe === "string" && setJsErr(e.data.pe);
    window.addEventListener("message", h);
    return () => window.removeEventListener("message", h);
  }, []);
  const load = useCallback(async () => {
    try {
      await invoke<string>("code_read", { rel: "index.html" });
      setJsErr("");
      setSrc(`${BASE}index.html?v=${Date.now()}`);
      setErr(null);
    } catch (e) {
      setErr(/index\.html|os error 2|не найден|не удаётся/i.test(String(e)) ? "Файла index.html пока нет: агент его не создал." : String(e));
    }
  }, []);
  useEffect(() => { void load(); }, [load]);
  return (
    <div className="panel" style={{ height: "100%" }}>
      <div className="row"><b>Предпросмотр index.html</b><button onClick={() => void load()}>Обновить</button></div>
      {err ? <div className="err">{err}</div> : <iframe title="Предпросмотр сайта" sandbox="allow-scripts" src={src} style={{ flex: 1, width: "100%", border: "1px solid var(--line)", background: "#fff" }} />}
      {jsErr && <div className="err">Ошибка в игре: {jsErr}</div>}
    </div>
  );
}
