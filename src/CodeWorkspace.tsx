import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Terminal as XTerm } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import { EditorView, basicSetup } from "codemirror";
import { keymap } from "@codemirror/view";
import { EditorState } from "@codemirror/state";
import { oneDark } from "@codemirror/theme-one-dark";
import { javascript } from "@codemirror/lang-javascript";
import { python } from "@codemirror/lang-python";
import { html } from "@codemirror/lang-html";
import { css } from "@codemirror/lang-css";
import { json } from "@codemirror/lang-json";
import { rust } from "@codemirror/lang-rust";
import { markdown } from "@codemirror/lang-markdown";
import { AgentPanel } from "./Agent";

type Entry = { name: string; dir: boolean; size: number };
type Change = { id: number; ts: number; path: string; author: string; created: boolean; added: number; removed: number };

// shortcut: highlighting for the common web/Python/Rust/JSON/Markdown languages only; other files open as plain text.
const lang = (f: string) => {
  const e = f.split(".").pop()?.toLowerCase() ?? "";
  if (["js", "jsx", "mjs"].includes(e)) return [javascript()];
  if (["ts", "tsx"].includes(e)) return [javascript({ typescript: true, jsx: e === "tsx" })];
  if (e === "py") return [python()];
  if (["html", "htm"].includes(e)) return [html()];
  if (e === "css") return [css()];
  if (e === "json") return [json()];
  if (e === "rs") return [rust()];
  if (e === "md") return [markdown()];
  return [];
};

export function Diff({ text }: { text: string }) {
  return (
    <pre className="args diff">
      {text.split("\n").map((l, i) => <div key={i} className={l[0] === "+" ? "add" : l[0] === "-" ? "del" : ""}>{l || " "}</div>)}
    </pre>
  );
}

function Node({ path, depth, open }: { path: string; depth: number; open: (p: string) => void }) {
  const [items, setItems] = useState<Entry[] | null>(null);
  const [err, setErr] = useState("");
  useEffect(() => {
    invoke<Entry[]>("code_tree", { rel: path }).then(setItems).catch((e) => setErr(String(e)));
  }, [path]);
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  if (err) return <div className="err">{err}</div>;
  return (
    <div>
      {items?.map((e) => {
        const p = path ? `${path}/${e.name}` : e.name;
        return (
          <div key={p}>
            <div className="tnode" style={{ paddingLeft: depth * 12 }} onClick={() => (e.dir ? setExpanded({ ...expanded, [p]: !expanded[p] }) : open(p))}>
              {e.dir ? (expanded[p] ? "▾ " : "▸ ") : "· "}{e.name}
            </div>
            {e.dir && expanded[p] && <Node path={p} depth={depth + 1} open={open} />}
          </div>
        );
      })}
    </div>
  );
}

export default function CodeWorkspace({ dark, onClose, inline }: { dark: boolean; onClose?: () => void; inline?: boolean }) {
  const [root, setRoot] = useState<string | null>(null);
  const [pathInput, setPathInput] = useState("");
  const [file, setFile] = useState<string | null>(null);
  const [dirty, setDirty] = useState(false);
  const [tab, setTab] = useState<"term" | "search" | "git" | "changes" | "agent">("term");
  const [err, setErr] = useState<string | null>(null);
  const [treeKey, setTreeKey] = useState(0);
  const host = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  const fileRef = useRef<string | null>(null); // Ctrl+S is bound once per editor, so it must not read stale state

  useEffect(() => {
    void invoke<string | null>("code_current").then((r) => { setRoot(r); if (r) setPathInput(r); });
  }, []);

  const openRoot = async () => {
    try {
      setRoot(await invoke<string>("code_open", { path: pathInput }));
      setFile(null);
      setErr(null);
    } catch (e) {
      setErr(String(e));
    }
  };

  const save = useCallback(async () => {
    const f = fileRef.current;
    if (!f || !view.current) return;
    try {
      await invoke("code_write", { rel: f, content: view.current.state.doc.toString() });
      setDirty(false);
      setErr(null);
    } catch (e) {
      setErr(String(e));
    }
  }, []);

  const openFile = async (p: string) => {
    if (dirty && !window.confirm("Есть несохранённые изменения. Открыть другой файл без сохранения?")) return;
    try {
      const text = await invoke<string>("code_read", { rel: p });
      view.current?.destroy();
      fileRef.current = p;
      view.current = new EditorView({
        parent: host.current!,
        state: EditorState.create({
          doc: text,
          extensions: [basicSetup, ...lang(p), ...(dark ? [oneDark] : []), keymap.of([{ key: "Mod-s", run: () => { void save(); return true; } }]), EditorView.updateListener.of((u) => u.docChanged && setDirty(true))],
        }),
      });
      setFile(p);
      setDirty(false);
      setErr(null);
    } catch (e) {
      setErr(String(e));
    }
  };
  // keep the Ctrl+S handler pointing at the file that is open now
  useEffect(() => () => view.current?.destroy(), []);

  const refreshAfterAgent = () => {
    setTreeKey((k) => k + 1);
    if (file && !dirty) void invoke<string>("code_read", { rel: file }).then((t) => {
      const v = view.current;
      if (v && v.state.doc.toString() !== t) { v.dispatch({ changes: { from: 0, to: v.state.doc.length, insert: t } }); setDirty(false); }
    }).catch(() => undefined);
  };

  const body = (
    <>
        <div className="row">
          <b>Программирование</b>
          <input className="grow" value={pathInput} onChange={(e) => setPathInput(e.target.value)} placeholder="Путь к папке проекта, например C:\Проекты\сайт" onKeyDown={(e) => e.key === "Enter" && void openRoot()} />
          <button onClick={() => void openRoot()}>Открыть папку</button>
          {onClose && <button onClick={() => { if (!dirty || window.confirm("Закрыть без сохранения изменений?")) onClose(); }}>Закрыть</button>}
        </div>
        {err && <div className="err" onClick={() => setErr(null)}>{err}</div>}
        {!root ? <small>Откройте папку проекта. Всё, что делают редактор, терминал и агент, происходит только внутри неё.</small> : (
          <div className="cw">
            <div className="ctree" key={treeKey}><Node path="" depth={0} open={(p) => void openFile(p)} /></div>
            <div className="ced">
              <div className="row"><span>{file ?? "Выберите файл слева"}{dirty && " ●"}</span>{file && <button disabled={!dirty} onClick={() => void save()}>Сохранить (Ctrl+S)</button>}</div>
              <div ref={host} className="cm-host" />
            </div>
            <div className="cbot">
              <div className="tabs">
                {([["term", "Терминал"], ["search", "Поиск"], ["git", "Git"], ["changes", "Изменения"], ["agent", "Агент"]] as const).map(([k, n]) => (
                  <button key={k} className={tab === k ? "on" : ""} onClick={() => setTab(k)}>{n}</button>
                ))}
              </div>
              {tab === "term" && <Term />}
              {tab === "search" && <Search open={(p) => void openFile(p)} />}
              {tab === "git" && <Git />}
              {tab === "changes" && <Changes onRestore={refreshAfterAgent} />}
              {tab === "agent" && <AgentPanel onChanged={refreshAfterAgent} />}
            </div>
          </div>
        )}
    </>
  );
  return inline ? <div role="dialog" aria-modal="true" className="dialog code inline">{body}</div> : <div className="modal"><div role="dialog" aria-modal="true" className="dialog code">{body}</div></div>;
}

export function Term() {
  const host = useRef<HTMLDivElement>(null);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    const el = host.current;
    if (!el) return;
    const css = getComputedStyle(document.documentElement);
    const term = new XTerm({
      fontFamily: "ui-monospace, Consolas, 'Cascadia Mono', monospace",
      fontSize: 13,
      cursorBlink: true,
      theme: { background: css.getPropertyValue("--panel").trim() || "#222", foreground: css.getPropertyValue("--fg").trim() || "#eee" },
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(el);
    fit.fit();
    let id: number | null = null;
    let dead = false;
    const unlisten: Promise<() => void>[] = [];
    void invoke<number>("pty_open", { cols: term.cols, rows: term.rows }).then((n) => {
      if (dead) return void invoke("pty_close", { id: n });
      id = n;
      unlisten.push(listen<{ id: number; data: string }>("pty-data", (e) => { if (e.payload.id === n) term.write(e.payload.data); }));
      unlisten.push(listen<number>("pty-exit", (e) => { if (e.payload === n) term.write("\r\n[оболочка завершена, закройте и откройте вкладку заново]\r\n"); }));
    }).catch((e) => setErr(String(e)));
    const d = term.onData((s) => { if (id !== null) void invoke("pty_write", { id, data: s }).catch(() => {}); });
    const ro = new ResizeObserver(() => {
      try { fit.fit(); } catch { /* hidden */ }
      if (id !== null) void invoke("pty_resize", { id, cols: term.cols, rows: term.rows }).catch(() => {});
    });
    ro.observe(el);
    return () => {
      dead = true;
      ro.disconnect();
      d.dispose();
      unlisten.forEach((u) => void u.then((f) => f()));
      if (id !== null) void invoke("pty_close", { id });
      term.dispose();
    };
  }, []);
  return (
    <div className="panel termwrap">
      {err && <div className="err">{err}</div>}
      <div ref={host} className="xterm-host" />
    </div>
  );
}

function Search({ open }: { open: (p: string) => void }) {
  const [q, setQ] = useState("");
  const [r, setR] = useState<[string, number, string][] | null>(null);
  const go = async () => setR(await invoke<[string, number, string][]>("code_search", { q }).catch(() => []));
  return (
    <div className="panel">
      <div className="row"><input className="grow" value={q} onChange={(e) => setQ(e.target.value)} onKeyDown={(e) => e.key === "Enter" && void go()} placeholder="Найти текст во всех файлах" /><button onClick={() => void go()}>Найти</button></div>
      <div className="out">{r?.length === 0 && "Ничего не найдено"}{r?.map(([f, n, t], i) => <div key={i} className="hit" onClick={() => open(f)}>{f}:{n} <small>{t}</small></div>)}</div>
    </div>
  );
}

function Git() {
  const [out, setOut] = useState("");
  const [msg, setMsg] = useState("");
  const run = async (op: string, m?: string) => setOut(await invoke<string>("code_git", { op, msg: m }).catch((e) => String(e)));
  return (
    <div className="panel">
      <div className="row">
        {["status", "diff", "log", "init"].map((o) => <button key={o} onClick={() => void run(o)}>{{ status: "Статус", diff: "Изменения", log: "История", init: "git init" }[o]}</button>)}
        <input className="grow" value={msg} onChange={(e) => setMsg(e.target.value)} placeholder="Сообщение коммита" />
        <button disabled={!msg.trim()} onClick={() => window.confirm("Добавить все изменения и сделать коммит?") && void run("commit", msg).then(() => setMsg(""))}>Коммит</button>
      </div>
      {out.includes("\n+") || out.includes("\n-") ? <Diff text={out} /> : <pre className="out">{out || "Нужен установленный git."}</pre>}
    </div>
  );
}

function Changes({ onRestore }: { onRestore: () => void }) {
  const [list, setList] = useState<Change[]>([]);
  const [sel, setSel] = useState<{ id: number; diff: string } | null>(null);
  const load = useCallback(() => invoke<Change[]>("code_changes").then(setList).catch(() => undefined), []);
  useEffect(() => { void load(); }, [load]);
  const show = async (id: number) => setSel({ id, diff: await invoke<string>("code_change_diff", { id }) });
  const undo = async (c: Change) => {
    if (!window.confirm(`Отменить это изменение файла ${c.path}? Текущее содержимое будет заменено.`)) return;
    await invoke("code_restore", { id: c.id }).catch((e) => window.alert(String(e)));
    setSel(null);
    await load();
    onRestore();
  };
  return (
    <div className="panel split">
      <div className="out">
        {list.length === 0 && "Изменений через редактор и агента пока нет"}
        {list.map((c) => (
          <div key={c.id} className={"hit" + (sel?.id === c.id ? " on" : "")} onClick={() => void show(c.id)}>
            {new Date(c.ts * 1000).toLocaleTimeString("ru-RU")} · {c.author} · {c.path} <small>{c.created ? "новый" : ""} +{c.added} −{c.removed}</small>
            <button onClick={(e) => { e.stopPropagation(); void undo(c); }}>Отменить</button>
          </div>
        ))}
      </div>
      {sel && <div className="out"><Diff text={sel.diff} /></div>}
    </div>
  );
}
