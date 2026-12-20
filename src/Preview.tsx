import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

const rel = (u: string) => !/^([a-z]+:)?\/\//i.test(u) && !u.startsWith("data:") && !u.startsWith("/");

/** Preview of index.html from the project folder. Local CSS and JS files are inlined; the page runs in a sandbox without network access to the app. */
export default function Preview() {
  const [doc, setDoc] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const load = useCallback(async () => {
    try {
      let h = await invoke<string>("code_read", { rel: "index.html" });
      for (const m of [...h.matchAll(/<link[^>]*href="([^"]+\.css)"[^>]*>/gi)]) {
        if (rel(m[1])) h = h.replace(m[0], `<style>${await invoke<string>("code_read", { rel: m[1] }).catch(() => "")}</style>`);
      }
      for (const m of [...h.matchAll(/<script[^>]*src="([^"]+)"[^>]*><\/script>/gi)]) {
        if (rel(m[1])) h = h.replace(m[0], `<script>${(await invoke<string>("code_read", { rel: m[1] }).catch(() => "")).replace(/<\/script/gi, "<\\/script")}</script>`);
      }
      setDoc(h);
      setErr(null);
    } catch (e) {
      setErr(/index\.html|os error 2|не найден|не удаётся/i.test(String(e)) ? "Файла index.html пока нет: агент его не создал." : String(e));
    }
  }, []);
  useEffect(() => { void load(); }, [load]);
  return (
    <div className="panel" style={{ height: "100%" }}>
      <div className="row"><b>Предпросмотр index.html</b><button onClick={() => void load()}>Обновить</button></div>
      {err ? <div className="err">{err}</div> : <iframe title="Предпросмотр сайта" sandbox="allow-scripts" srcDoc={doc} style={{ flex: 1, width: "100%", border: "1px solid var(--line)", background: "#fff" }} />}
      <small>Относительные картинки и вложенные файлы не подгружаются: показываются сам HTML, CSS и JS.</small>
    </div>
  );
}
