import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

type Doc = { id: number; path: string; name: string; chunks: number; indexed: number; error: string | null };
type Hit = { doc_id: number; name: string; path: string; n: number; text: string };

export function DocsPanel({ inline }: { inline?: boolean }) {
  const [docs, setDocs] = useState<Doc[]>([]);
  const [path, setPath] = useState("");
  const [q, setQ] = useState("");
  const [hits, setHits] = useState<Hit[] | null>(null);
  const [view, setView] = useState<{ name: string; text: string } | null>(null);
  const [msg, setMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [rag, setRag] = useState(false);
  type Sem = { enabled: boolean; model: boolean; chunks: number; embedded: number };
  const [sem, setSem] = useState<Sem | null>(null);
  const [semErr, setSemErr] = useState("");
  const [semBusy, setSemBusy] = useState(false);

  const load = useCallback(async () => {
    setDocs(await invoke<Doc[]>("doc_list"));
    setRag((await invoke<string>("setting_get", { key: "rag_in_chat" })) === "1");
    setSem(await invoke<Sem>("semantic_state").catch(() => null));
  }, []);
  useEffect(() => { void load(); }, [load]);
  useEffect(() => {
    const un = listen<{ error?: string }>("embed-progress", (e) => { if (e.payload.error) setSemErr(e.payload.error); void load(); });
    return () => { void un.then((f) => f()); };
  }, [load]);
  const toggleSem = async (on: boolean) => {
    setSemErr(""); setSemBusy(true);
    try { await invoke("semantic_enable", { on }); } catch (e) { setSemErr(String(e)); }
    setSemBusy(false);
    await load();
  };

  const run = async (f: () => Promise<string>) => {
    setBusy(true);
    try {
      setMsg(await f());
    } catch (e) {
      setMsg(String(e));
    }
    setBusy(false);
    await load();
  };
  const add = () => run(async () => {
    const [n, errs] = await invoke<[number, string[]]>("doc_add", { path });
    setPath("");
    return `Проиндексировано файлов: ${n}${errs.length ? `. Не удалось: ${errs.slice(0, 5).join("; ")}` : ""}`;
  });
  const refresh = () => run(async () => {
    const [u, g] = await invoke<[number, number]>("doc_refresh");
    return `Обновлено: ${u}, удалено из индекса (файла нет): ${g}`;
  });
  const search = async () => setHits(await invoke<Hit[]>("doc_search", { q }).catch(() => []));
  const open = async (d: { id: number; name: string }) => {
    try {
      setView({ name: d.name, text: await invoke<string>("doc_text", { id: d.id }) });
    } catch (e) {
      setMsg(String(e));
    }
  };

  return (
    <div className={inline ? "panel" : "form"} style={inline ? { height: "100%", overflow: "auto" } : undefined}>
      <small>
        Поддерживаются PDF, DOCX, XLSX, PPTX и текстовые файлы (txt, md, json, csv, html, исходный код). Индекс хранится на этом ПК. Поиск по словам (без нейросетевых эмбеддингов): ищите словами из документа. DOC, XLS и сканы без текста не читаются.
      </small>
      <div className="row">
        <input className="grow" value={path} onChange={(e) => setPath(e.target.value)} placeholder="Путь к файлу или папке, например C:\Документы\договоры" onKeyDown={(e) => e.key === "Enter" && path.trim() && void add()} />
        <button className="primary" disabled={busy || !path.trim()} onClick={() => void add()}>{busy ? "…" : "Добавить"}</button>
        <button disabled={busy} onClick={() => void refresh()} title="Перечитать изменённые файлы, убрать удалённые">Обновить индекс</button>
      </div>
      {msg && <div className="note" onClick={() => setMsg(null)}>{msg}</div>}
      <label className="check">
        <input type="checkbox" checked={rag} onChange={(e) => void invoke("setting_set", { key: "rag_in_chat", value: e.target.checked ? "1" : "0" }).then(load)} />
        Подставлять найденные фрагменты в ответы чата и указывать источники
      </label>
      {sem && (
        <label className="check">
          <input type="checkbox" disabled={semBusy} checked={sem.enabled} onChange={(e) => void toggleSem(e.target.checked)} />
          Смысловой поиск (находит по смыслу, а не только по словам){sem.model ? "" : "; скачает модель 132 МБ"}
          {sem.enabled && sem.chunks > 0 && ` — готово ${sem.embedded} из ${sem.chunks} фрагментов`}
        </label>
      )}
      {semErr && <div className="note err" onClick={() => setSemErr("")}>{semErr}</div>}
      <div className="row">
        <input className="grow" value={q} onChange={(e) => setQ(e.target.value)} placeholder="Найти в документах" onKeyDown={(e) => e.key === "Enter" && void search()} />
        <button onClick={() => void search()}>Найти</button>
      </div>
      {hits && (
        <div className="out">
          {hits.length === 0 && "Ничего не найдено"}
          {hits.map((h, i) => <div key={i} className="hit" onClick={() => void open({ id: h.doc_id, name: h.name })}><b>{h.name}</b> <small>фрагмент {h.n}</small><pre style={{ whiteSpace: "pre-wrap", margin: 0, fontSize: 12 }}>{h.text.slice(0, 300)}</pre></div>)}
        </div>
      )}
      <b>Документы ({docs.length})</b>
      <div className="out">
        {docs.map((d) => (
          <div key={d.id} className="hit" onClick={() => !d.error && void open(d)}>
            {d.name} <small>{d.error ? `ошибка: ${d.error}` : `${d.chunks} фрагм. · ${new Date(d.indexed * 1000).toLocaleDateString("ru-RU")}`}</small>
            <button onClick={(e) => { e.stopPropagation(); void invoke("doc_remove", { id: d.id }).then(load); }} title="Убрать из индекса (файл не удаляется)">×</button>
          </div>
        ))}
        {docs.length === 0 && "Документов нет"}
      </div>
      {view && (
        <div>
          <div className="row"><b>{view.name}</b><button onClick={() => setView(null)}>Скрыть</button></div>
          <pre className="out" style={{ maxHeight: 300, overflow: "auto", whiteSpace: "pre-wrap" }}>{view.text}</pre>
        </div>
      )}
    </div>
  );
}

export default function Documents({ onClose }: { onClose: () => void }) {
  return (
    <div className="modal" onClick={onClose}>
      <div role="dialog" aria-modal="true" className="dialog wide" onClick={(e) => e.stopPropagation()}>
        <div className="row"><b>Документы</b><button onClick={onClose}>Закрыть</button></div>
        <DocsPanel />
      </div>
    </div>
  );
}
