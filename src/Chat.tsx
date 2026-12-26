import { Fragment, Suspense, lazy, useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import UpdateButton from "./UpdateButton";
import { friendly } from "./errors";
import Providers, { Provider } from "./Providers";
import Models from "./Models";
import Markdown from "./Markdown";
import Settings from "./Settings";
import Mcp from "./Mcp";
import Plugins, { Plugin } from "./Plugins";
import Benchmark from "./Benchmark";
import Agent, { AgentPanel, handoff, intentOf } from "./Agent";
import Projects from "./Projects";
import Documents, { DocsPanel } from "./Documents";
import Memory from "./Memory";
import { canSpeak, speak, startRecording, stopSpeaking } from "./voice";
import Preview from "./Preview";
// The code editor (CodeMirror) is large, so it loads only when first opened.
const CodeWorkspace = lazy(() => import("./CodeWorkspace"));
const Term = lazy(() => import("./CodeWorkspace").then((m) => ({ default: m.Term })));
const Diff = lazy(() => import("./CodeWorkspace").then((m) => ({ default: m.Diff })));

type ChatItem = { id: number; title: string; provider_id: number | null; effort: number; length: string; auto_model: boolean; persona: number | null; favorite: boolean; created: number };
const EFFORT = ["1 · Быстро", "2 · Лёгкий", "3 · Обычный", "4 · С планом", "5 · Глубокий (план + проверка)"];
const LENGTH: [string, string][] = [["short", "Кратко"], ["standard", "Обычно"], ["detailed", "Подробно"], ["max", "Максимально"]];
type Msg = { id: number; role: string; content: string; model: string | null; rating?: number };

const DAY = 86400;
function groupOf(c: ChatItem, now: number): string {
  if (c.favorite) return "Закреплённые";
  const age = now - c.created;
  if (age < DAY) return "Сегодня";
  if (age < 2 * DAY) return "Вчера";
  if (age < 8 * DAY) return "Предыдущие 7 дней";
  if (age < 31 * DAY) return "Предыдущие 30 дней";
  return "Раньше";
}

const svg = (d: string) => (
  <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d={d} /></svg>
);
const I = {
  edit: svg("M12 20h9M16.5 3.5a2.1 2.1 0 013 3L7 19l-4 1 1-4z"),
  search: svg("M11 19a8 8 0 100-16 8 8 0 000 16zM21 21l-4.3-4.3"),
  plus: svg("M12 5v14M5 12h14"),
  mic: svg("M12 2a3 3 0 00-3 3v7a3 3 0 006 0V5a3 3 0 00-3-3zM19 11a7 7 0 01-14 0M12 18v4"),
  up: svg("M12 19V5M5 12l7-7 7 7"),
  stop: <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><rect x="5" y="5" width="14" height="14" rx="2" /></svg>,
  panel: svg("M3 5h18v14H3zM9 5v14"),
  more: <svg width="20" height="20" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><circle cx="5" cy="12" r="1.8" /><circle cx="12" cy="12" r="1.8" /><circle cx="19" cy="12" r="1.8" /></svg>,
};

export default function Chat({ theme, setTheme }: { theme: string; setTheme: (t: string) => void }) {
  const [chats, setChats] = useState<ChatItem[]>([]);
  const [active, setActive] = useState<number | null>(null);
  const [msgs, setMsgs] = useState<Msg[]>([]);
  const [stream, setStream] = useState<string | null>(null);
  const [input, setInput] = useState("");
  const [handed, setHanded] = useState("");
  const [model, setModel] = useState<"loading" | "ready" | "error">("loading");
  const [error, setError] = useState<string | null>(null);
  const [providers, setProviders] = useState<Provider[]>([]);
  const [pending, setPending] = useState<number | null>(null);
  const [showProv, setShowProv] = useState(false);
  const [showModels, setShowModels] = useState(false);
  const [opt, setOpt] = useState({ auto: false, effort: 3, length: "standard" });
  const [note, setNote] = useState("");
  const [query, setQuery] = useState("");
  const [info, setInfo] = useState<string | null>(null);
  const [renaming, setRenaming] = useState<number | null>(null);
  const [showSet, setShowSet] = useState(false);
  const [showMcp, setShowMcp] = useState(false);
  const [showPl, setShowPl] = useState(false);
  const [showBench, setShowBench] = useState(false);
  const [showCode, setShowCode] = useState(false);
  const [showAgent, setShowAgent] = useState(false);
  const [showProj, setShowProj] = useState(false);
  const [showDocs, setShowDocs] = useState(false);
  const [showMem, setShowMem] = useState(false);
  const [rec, setRec] = useState<Awaited<ReturnType<typeof startRecording>> | null>(null);
  const [img, setImg] = useState<string | null>(null);
  const [recMsg, setRecMsg] = useState("");
  const [speaking, setSpeaking] = useState<number | null>(null);
  const [projects, setProjects] = useState<{ id: number; name: string }[]>([]);
  const [project, setProject] = useState<number | null>(null);
  const [split, setSplit] = useState<"none" | "code" | "terminal" | "agent" | "preview" | "docs">("none");
  const [paneW, setPaneW] = useState(560);
  const [personas, setPersonas] = useState<Plugin[]>([]);
  const [pendingPersona, setPendingPersona] = useState<number | null>(null);
  const [archived, setArchived] = useState(false);
  const [upd, setUpd] = useState(false);
  const [speed, setSpeed] = useState<string | null>(null);
  const tk = useRef({ t0: 0, n: 0 });
  const nowSec = Math.floor(Date.now() / 1000);
  const [hideSide, setHideSide] = useState(() => { try { return localStorage.getItem("hide_side") === "1"; } catch { return false; } });
  const toggleSide = () => setHideSide((v) => { try { localStorage.setItem("hide_side", v ? "0" : "1"); } catch { /* storage unavailable */ } return !v; });
  const [ctx, setCtx] = useState<[number, number, number] | null>(null);
  const [ask, setAsk] = useState<{ id: number; server: string; tool: string; args: unknown } | null>(null);
  const activeRef = useRef<number | null>(null);
  const bottom = useRef<HTMLDivElement>(null);
  activeRef.current = active;

  const loadProjects = useCallback(async () => {
    setProjects(await invoke<{ id: number; name: string }[]>("project_list"));
    setProject(await invoke<number | null>("project_active"));
  }, []);
  const switchProject = async (v: string) => {
    await invoke("project_open", { id: v === "" ? null : Number(v) });
    setActive(null);
    await loadProjects();
    await loadChats();
  };
  // the divider between chat and the side panel: drag to resize
  const drag = (e: React.PointerEvent) => {
    const x0 = e.clientX, w0 = paneW;
    const move = (m: PointerEvent) => setPaneW(Math.min(Math.max(w0 + (x0 - m.clientX), 280), window.innerWidth - 600));
    const up = () => { window.removeEventListener("pointermove", move); window.removeEventListener("pointerup", up); };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };
  const loadProviders = useCallback(() => invoke<Provider[]>("provider_list").then(setProviders), []);
  const loadChats = useCallback(() => invoke<ChatItem[]>("chat_search", { q: query, archived }).then(setChats), [query, archived]);
  const loadPersonas = useCallback(() => invoke<Plugin[]>("plugin_list").then((l) => setPersonas(l.filter((p) => p.kind === "gpt" && p.enabled))), []);
  const loadDefaults = useCallback(async () => {
    const [e, l] = await Promise.all([invoke<string>("setting_get", { key: "default_effort" }), invoke<string>("setting_get", { key: "default_length" })]);
    setOpt((o) => ({ ...o, effort: Number(e) || 3, length: l || "standard" }));
  }, []);
  const loadMsgs = useCallback((id: number) => invoke<Msg[]>("chat_messages", { id }).then(setMsgs), []);

  useEffect(() => {
    void loadChats();
    void loadProjects();
    void loadProviders();
    void loadDefaults();
    void loadPersonas();
    invoke("start_model").then(() => {
      setModel("ready");
      void invoke<string | null>("hw_notice_take").then((n) => n && setInfo(n));
    }).catch((e) => {
      setModel("error");
      setError(String(e));
    });
    const un = listen<{ chat_id: number; token: string }>("chat-token", (e) => {
      if (tk.current.n === 0) tk.current.t0 = performance.now();
      tk.current.n += 1;
      if (e.payload.chat_id === activeRef.current) setStream((s) => (s ?? "") + e.payload.token);
    });
    const st = listen<{ chat_id: number; text: string }>("chat-status", (e) => {
      if (e.payload.chat_id === activeRef.current) setNote(e.payload.text);
    });
    const ap = listen<{ id: number; server: string; tool: string; args: unknown }>("mcp-approve", (e) => setAsk(e.payload));
    const ti = listen("chat-title", () => void loadChats());
    return () => {
      void ti.then((f) => f());
      void un.then((f) => f());
      void st.then((f) => f());
      void ap.then((f) => f());
    };
  }, [loadChats, loadProjects, loadProviders, loadDefaults, loadPersonas]);

  const draftKey = (id: number | null) => "draft_" + (id ?? "new");
  const setDraft = (v: string) => { setInput(v); try { v ? localStorage.setItem(draftKey(active), v) : localStorage.removeItem(draftKey(active)); } catch { /* storage unavailable */ } };
  useEffect(() => {
    try { setInput(localStorage.getItem(draftKey(active)) ?? ""); } catch { /* storage unavailable */ }
  }, [active]); // eslint-disable-line react-hooks/exhaustive-deps

  const sending = useRef<number | null>(null);
  useEffect(() => {
    // a chat that send() has just created: its message and indicator are already on screen
    if (active !== null && active === sending.current) { sending.current = null; return; }
    setStream(null);
    if (active !== null) void loadMsgs(active);
    else setMsgs([]);
  }, [active, loadMsgs]);

  useEffect(() => {
    bottom.current?.scrollIntoView({ block: "end" });
  }, [msgs, stream]);

  useEffect(() => {
    if (active === null || stream !== null) return setCtx(null);
    const pid = chats.find((c) => c.id === active)?.provider_id ?? null;
    void invoke<[number, number, number]>("chat_context", { chatId: active, providerId: pid }).then(setCtx);
  }, [active, msgs, stream, chats]);

  const chat = chats.find((c) => c.id === active);
  const current = active !== null ? chat?.provider_id ?? null : pending;
  const o = chat ? { auto: chat.auto_model, effort: chat.effort, length: chat.length } : opt;
  const provider = providers.find((p) => p.id === current);
  const cloud = !!provider;

  const save = async (provider: number | null, next: { auto: boolean; effort: number; length: string }) => {
    if (active !== null) {
      await invoke("chat_set_options", { chatId: active, providerId: provider, auto: next.auto, effort: next.effort, length: next.length });
      await loadChats();
    } else {
      setPending(provider);
      setOpt(next);
    }
  };

  const pick = async (value: string) => {
    if (value === "auto") return save(null, { ...o, auto: true });
    const id = value === "" ? null : Number(value);
    const p = providers.find((x) => x.id === id);
    if (p && !p.cloud_consent) {
      const host = new URL(p.base_url).host;
      if (!window.confirm(`Сообщения этого чата будут отправляться на внешний сервис ${host}. Условия, цена и хранение данных зависят от провайдера. Продолжить?`)) return;
      await invoke("provider_consent", { id: p.id });
      await loadProviders();
    }
    await save(id, { ...o, auto: false });
  };

  const exportChat = async () => {
    if (active === null) return;
    try {
      const r = await invoke<{ path: string; text: string }>("chat_export", { id: active });
      await navigator.clipboard?.writeText(r.text).catch(() => undefined);
      setInfo(`Чат сохранён в файл ${r.path} и скопирован в буфер обмена`);
    } catch (e) {
      setError(String(e));
    }
  };

  const rename = async (id: number, title: string) => {
    setRenaming(null);
    await invoke("chat_rename", { id, title });
    await loadChats();
  };

  const send = async (again?: string) => {
    const text = (again ?? input).trim();
    if (!text || stream !== null || (!cloud && model !== "ready" && !intentOf(text))) return;
    const todo = again === undefined && !img ? intentOf(text) : null;
    if (todo) {
      // "make a game / a model / a site": the agent plans and builds it, no further steps from the user
      setDraft("");
      handoff.v = { task: text, game: todo === "game" };
      setSplit("agent");
      window.dispatchEvent(new Event("agent-handoff"));
      setHanded("Передал задачу агенту: он составит план и сделает всё сам, ход работы справа.");
      return;
    }
    if (again === undefined) { setDraft(""); document.querySelector<HTMLTextAreaElement>(".composer textarea")?.style.removeProperty("height"); }
    setError(null);
    setHanded("");
    let id = active;
    if (id === null) {
      id = await invoke<number>("chat_create");
      await invoke("chat_set_options", { chatId: id, providerId: pending, auto: opt.auto, effort: opt.effort, length: opt.length });
      if (pendingPersona !== null) await invoke("chat_set_persona", { chatId: id, persona: pendingPersona });
      await loadChats();
      sending.current = id;
      setActive(id);
    }
    setMsgs((m) => [...m, { id: -1, role: "user", content: text, model: null }]);
    setStream("");
    setNote("");
    setSpeed(null);
    tk.current = { t0: 0, n: 0 };
    try {
      const image = again === undefined ? img : null;
      if (again === undefined) setImg(null);
      await invoke("chat_send", { chatId: id, text, image });
    } catch (e) {
      setError(String(e));
    }
    const secs = (performance.now() - tk.current.t0) / 1000;
    if (tk.current.n >= 8 && secs > 0.5) setSpeed(`≈ ${(tk.current.n / secs).toFixed(1)} ток/с`);
    setStream(null);
    setNote("");
    await loadMsgs(id);
    void loadChats();
  };

  // Edit: the message and everything after it go, the text returns to the input. Regenerate: only the answer goes.
  const edit = async (m: Msg) => {
    if (active === null || stream !== null || !window.confirm("Это сообщение и все ответы после него будут удалены. Продолжить?")) return;
    await invoke("chat_truncate", { chatId: active, msgId: m.id });
    setInput(m.content);
    await loadMsgs(active);
  };
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const mod = e.ctrlKey || e.metaKey;
      if (mod && e.key.toLowerCase() === "k") { e.preventDefault(); document.querySelector<HTMLInputElement>(".search")?.focus(); }
      else if (mod && e.shiftKey && e.key.toLowerCase() === "o") { e.preventDefault(); setActive(null); }
      else if (e.key === "Escape" && stream !== null) void invoke("chat_stop");
    };
    // the popup menus (<details>) close on a click elsewhere or on Esc
    const closeMenus = (e: Event) => document.querySelectorAll<HTMLDetailsElement>("details.acct[open], details.more[open], details.plus[open]").forEach((d) => { if (e.type === "keydown" || !d.contains(e.target as Node)) d.open = false; });
    const onKeyAll = (e: KeyboardEvent) => { onKey(e); if (e.key === "Escape") closeMenus(e); };
    window.addEventListener("keydown", onKeyAll);
    window.addEventListener("click", closeMenus);
    return () => { window.removeEventListener("keydown", onKeyAll); window.removeEventListener("click", closeMenus); };
  }, [stream]);

  const onDrop = (e: React.DragEvent) => {
    e.preventDefault();
    const f = e.dataTransfer.files[0];
    if (!f) return;
    if (f.type.startsWith("image/")) pickImage(f); else void attach(f);
  };
  const importChats = async (f?: File) => {
    if (!f) return;
    try {
      const n = await invoke<number>("chats_import", { json: await f.text() });
      setInfo(`Импортировано чатов: ${n}`);
      void loadChats();
    } catch (e) {
      setError(String(e));
    }
  };
  const pickImage = (f?: File) => {
    if (!f) return;
    if (!f.type.startsWith("image/") || f.size > 5_000_000) return setError("Нужна картинка до 5 МБ");
    const r = new FileReader();
    r.onload = () => setImg(String(r.result));
    r.readAsDataURL(f);
  };

  const mic = async () => {
    setRecMsg("");
    if (rec) {
      setRec(null);
      setRecMsg("Распознаю…");
      try {
        const wav = await rec.stop();
        const model = localStorage.getItem("stt_model") || "base";
        const text = await invoke<string>("stt_transcribe", { wav, model, lang: localStorage.getItem("stt_lang") || "auto" });
        setInput((i) => (i ? i + " " : "") + text);
        setRecMsg(text ? "" : "Речь не распознана");
      } catch (e) {
        setRecMsg(String(e));
      }
      return;
    }
    try {
      const st = await invoke<{ exe: boolean; models: [string, boolean, string][] }>("stt_status");
      if (!st.exe || !st.models.some((m) => m[1])) return setRecMsg("Распознавание речи не установлено: Настройки → Голос");
      setRec(await startRecording());
    } catch (e) {
      setRecMsg("Нет доступа к микрофону: " + String(e));
    }
  };

  const regenerate = async (i: number) => {
    if (active === null || stream !== null || i < 1) return;
    await invoke("chat_truncate", { chatId: active, msgId: msgs[i - 1].id });
    setMsgs(msgs.slice(0, i - 1));
    await send(msgs[i - 1].content);
  };
  const attach = async (f: File | undefined) => {
    if (!f) return;
    if (f.size > 200_000) return setError("Файл больше 200 КБ. Для больших файлов нужен этап «Работа с файлами».");
    const text = await f.text();
    if (text.includes("\u0000")) return setError("Поддерживаются только текстовые файлы.");
    setInput((i) => `${i ? i + "\n\n" : ""}Файл ${f.name}:\n\`\`\`\n${text}\n\`\`\``);
  };
  const flag = async (id: number, f: "favorite" | "archived", on: boolean) => {
    await invoke("chat_flag", { id, flag: f, on });
    if (f === "archived" && active === id) setActive(null);
    await loadChats();
  };

  const remove = async (id: number) => {
    if (!window.confirm("Удалить чат?")) return;
    await invoke("chat_delete", { id });
    if (active === id) setActive(null);
    void loadChats();
  };

  return (
    <div className={"app" + (hideSide ? " nosb" : "")}>
      <aside>
        <div className="toprow"><button className="primary" onClick={() => setActive(null)}>{I.edit} Новый чат</button><button className="sbtoggle" aria-label="Скрыть панель" title="Скрыть панель" onClick={toggleSide}>{I.panel}</button></div>
        <div className="searchbox">{I.search}<input className="search" value={query} onChange={(e) => setQuery(e.target.value)} placeholder="Поиск в чатах" aria-label="Поиск по чатам" /></div>
        <nav className="nav">
          <select value={project ?? ""} onChange={(e) => (e.target.value === "__manage" ? setShowProj(true) : void switchProject(e.target.value))} aria-label="Проект">
            <option value="">Без проекта</option>
            {projects.map((p) => <option key={p.id} value={p.id}>Проект: {p.name}</option>)}
            <option value="__manage">Управление проектами…</option>
          </select>
        </nav>
        <div className="listhead"><span>{archived ? "Архив" : "Чаты"}</span></div>
        <div className="list">
          {chats.map((c, n) => (
            <Fragment key={c.id}>
            {(n === 0 || groupOf(chats[n - 1], nowSec) !== groupOf(c, nowSec)) && <div className="grp">{groupOf(c, nowSec)}</div>}
            <div className={"item" + (c.id === active ? " on" : "")} onClick={() => setActive(c.id)}>
              {renaming === c.id ? (
                <input
                  autoFocus
                  defaultValue={c.title}
                  onClick={(e) => e.stopPropagation()}
                  onBlur={(e) => void rename(c.id, e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") e.currentTarget.blur();
                    if (e.key === "Escape") setRenaming(null);
                  }}
                />
              ) : (
                <span title="Двойной щелчок — переименовать" onDoubleClick={() => setRenaming(c.id)}>{c.title}</span>
              )}
              <button aria-label={c.favorite ? "Убрать из избранного" : "В избранное"} onClick={(e) => { e.stopPropagation(); void flag(c.id, "favorite", !c.favorite); }}>{c.favorite ? "★" : "☆"}</button>
              <button aria-label={archived ? "Вернуть из архива" : "В архив"} title={archived ? "Вернуть из архива" : "В архив"} onClick={(e) => { e.stopPropagation(); void flag(c.id, "archived", !archived); }}>{archived ? "↩" : "▤"}</button>
              <button aria-label="Удалить чат" onClick={(e) => { e.stopPropagation(); void remove(c.id); }}>×</button>
            </div>
            </Fragment>
          ))}
        </div>
        <div className="foot">
          <details className="acct">
            <summary>Hive-ai{upd && <i className="dot" />}</summary>
            <div className="menu">
              <button onClick={() => setShowDocs(true)}>Документы</button>
              <button onClick={() => setShowMem(true)}>Память</button>
              <button onClick={() => setShowAgent(true)}>Автономный агент</button>
              <button onClick={() => setShowCode(true)}>Программирование</button>
              <button onClick={() => setShowModels(true)}>Модели</button>
              <button onClick={() => setShowBench(true)}>Бенчмарк моделей</button>
              <button onClick={() => setShowMcp(true)}>Инструменты MCP</button>
              <button onClick={() => setShowPl(true)}>Плагины</button>
              <button onClick={() => setShowProv(true)}>Провайдеры API</button>
              <button onClick={() => setArchived(!archived)}>{archived ? "Обычные чаты" : "Архив"}</button>
              <label className="menuitem" title="Файл conversations.json из архива экспорта ChatGPT или Claude (архив сначала распакуйте)">Импорт чатов
                <input type="file" accept=".json,application/json" hidden onChange={(e) => { void importChats(e.target.files?.[0]); e.target.value = ""; }} />
              </label>
              <button onClick={() => setShowSet(true)}>Настройки</button>
              <UpdateButton onUpdate={setUpd} />
            </div>
          </details>
        </div>
      </aside>
      <div className="work">
      <section onDragOver={(e) => e.preventDefault()} onDrop={onDrop} className={"main" + (msgs.length === 0 && stream === null ? " empty" : "")}>
        <header>
          {hideSide && <button className="sbtoggle" aria-label="Показать панель" title="Показать панель" onClick={toggleSide}>{I.panel}</button>}
          <select value={o.auto && current === null ? "auto" : current ?? ""} onChange={(e) => void pick(e.target.value)} aria-label="Модель">
            <option value="auto">Auto Select (локально)</option>
            <option value="">Локальная модель (основная)</option>
            {providers.filter((p) => p.enabled).map((p) => (
              <option key={p.id} value={p.id}>{p.name} · {p.model} (облако)</option>
            ))}
          </select>
          <span className="grow" />
          <details className="more">
            <summary aria-label="Параметры чата" title="Параметры чата">{I.more}</summary>
            <div className="menu">
          <span className="status">
            {cloud
              ? `Обработка: облако, ${new URL(provider!.base_url).host}`
              : model === "loading" ? "Запуск модели…" : model === "ready" ? "Модель запущена · обработка локально" : "Модель не запущена"}
          </span>
          <select value={o.effort} onChange={(e) => void save(current, { ...o, effort: Number(e.target.value) })} aria-label="Усилие ИИ" title="AI Effort: чем выше, тем больше шагов и времени">
            {EFFORT.map((t, i) => <option key={i} value={i + 1}>{t}</option>)}
          </select>
          <select value={o.length} onChange={(e) => void save(current, { ...o, length: e.target.value })} aria-label="Длина ответа">
            {LENGTH.map(([v, t]) => <option key={v} value={v}>{t}</option>)}
          </select>
          {personas.length > 0 && (
            <select
              aria-label="Роль GPT"
              value={(active !== null ? chat?.persona : pendingPersona) ?? ""}
              onChange={(e) => {
                const v = e.target.value === "" ? null : Number(e.target.value);
                if (active !== null) void invoke("chat_set_persona", { chatId: active, persona: v }).then(loadChats);
                else setPendingPersona(v);
              }}
            >
              <option value="">Без роли</option>
              {personas.map((p) => <option key={p.id} value={p.id}>Роль: {p.name}</option>)}
            </select>
          )}
          <select value={split} onChange={(e) => setSplit(e.target.value as typeof split)} aria-label="Разделить экран" title="Разделить экран: чат рядом с кодом, терминалом, агентом или сайтом">
            <option value="none">Только чат</option>
            <option value="code">Чат + код</option>
            <option value="terminal">Чат + терминал</option>
            <option value="agent">Чат + агент и журнал</option>
            <option value="preview">Чат + предпросмотр сайта</option>
            <option value="docs">Чат + документы</option>
          </select>
              {active !== null && <button onClick={() => void exportChat()}>Экспорт</button>}
            </div>
          </details>
        </header>
        <div className="msgs" aria-live="polite">
          {msgs.length === 0 && stream === null && <div className="hello">Чем могу помочь?</div>}
          {msgs.map((m, i) => (
            <div key={i} className={"msg " + m.role + (m.role === "assistant" ? " md" : "") + (i === msgs.length - 1 ? " last" : "")}>
              {m.role === "assistant" ? <Markdown text={m.content} /> : m.content}
              {stream === null && m.id > 0 && (
                <div className="msg-actions">
                  {m.role === "user" && <button onClick={() => void edit(m)}>Изменить</button>}
                  {m.role === "assistant" && i === msgs.length - 1 && <button onClick={() => void regenerate(i)}>Повторить</button>}
                  <button onClick={() => void navigator.clipboard?.writeText(m.content)}>Копировать</button>
                  {m.role === "assistant" && (["1", "-1"] as const).map((r) => (
                    <button key={r} className={m.rating === Number(r) ? "rated" : ""} aria-pressed={m.rating === Number(r)} aria-label={r === "1" ? "Хороший ответ" : "Плохой ответ"} title={r === "1" ? "Хороший ответ" : "Плохой ответ"}
                      onClick={() => void invoke<number>("msg_rate", { id: m.id, rating: Number(r) }).then((v) => setMsgs((all) => all.map((x) => (x.id === m.id ? { ...x, rating: v } : x))))}>{r === "1" ? "👍" : "👎"}</button>
                  ))}
                  {m.role === "assistant" && i === msgs.length - 1 && speed && <small className="speed" title="Приблизительно: считается по числу частей ответа">{speed}</small>}
                  {m.role === "assistant" && canSpeak() && (speaking === i
                    ? <button onClick={() => { stopSpeaking(); setSpeaking(null); }}>Стоп</button>
                    : <button onClick={() => { setSpeaking(i); if (!speak(m.content, () => setSpeaking(null))) setSpeaking(null); }}>Озвучить</button>)}
                </div>
              )}
            </div>
          ))}
          {stream !== null && <div className="msg assistant md">{stream ? <Markdown text={stream} /> : note || <span className="typing" aria-label="Модель думает"><i /><i /><i /></span>}</div>}
          {stream && note && <div className="msg-note">{note}</div>}
          {handed && <div className="msg-note">{handed}</div>}
          <div ref={bottom} />
        </div>
        {info && <div className="note" onClick={() => setInfo(null)}>{info}</div>}
        {error && (() => { const f = friendly(error); return <div className="err">{f.text}{f.raw && <details><summary>Подробности</summary><small>{f.raw}</small></details>}</div>; })()}
        {ctx && (
          <div className="ctx" title="Модели отправляется только то, что помещается в контекст (60% окна; остальное — ответ и инструменты). Размер локального контекста — в настройках.">
            Контекст: ~{ctx[0]} из {Math.floor((ctx[1] * 6) / 10)} токенов{ctx[2] > 0 && ` · ${ctx[2]} старых сообщ. сжаты в краткую справку`}
          </div>
        )}
        <div className="composer">
          <div className="box">
            {(img || recMsg) && (
              <div className="chips">
                {img && <span className="chip" onClick={() => setImg(null)} title="Убрать"><img src={img} alt="" /> ×</span>}
                {recMsg && <small>{recMsg}</small>}
              </div>
            )}
            <textarea
              value={input}
              rows={1}
              placeholder="Напишите сообщение"
              aria-label="Сообщение"
              onChange={(e) => { setDraft(e.target.value); e.target.style.height = "auto"; e.target.style.height = Math.min(e.target.scrollHeight, 200) + "px"; }}
              onPaste={(e) => { const f = [...e.clipboardData.files].find((x) => x.type.startsWith("image/")); if (f) { e.preventDefault(); pickImage(f); } }}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  void send();
                } else if (e.key === "ArrowUp" && !input) {
                  const last = [...msgs].reverse().find((m) => m.role === "user" && m.id > 0);
                  if (last) { e.preventDefault(); void edit(last); }
                }
              }}
            />
            <div className="tools-row">
              <details className="plus">
                <summary aria-label="Добавить" title="Добавить файл или изображение">{I.plus}</summary>
                <div className="menu">
                  <label>🖼 Изображение<input type="file" accept="image/*" hidden onChange={(e) => { pickImage(e.target.files?.[0]); e.target.value = ""; (e.target.closest("details") as HTMLDetailsElement).open = false; }} /></label>
                  <label>📎 Текстовый файл<input type="file" hidden onChange={(e) => { void attach(e.target.files?.[0]); e.target.value = ""; (e.target.closest("details") as HTMLDetailsElement).open = false; }} /></label>
                </div>
              </details>
              <span className="grow" />
              <button className="attach" title={rec ? "Остановить запись" : "Продиктовать сообщение"} aria-label="Микрофон" onClick={() => void mic()}>{rec ? I.stop : I.mic}</button>
              {stream !== null ? (
                <button className="send" aria-label="Остановить ответ" title="Остановить" onClick={() => invoke("chat_stop")}>{I.stop}</button>
              ) : (
                <button className="send" aria-label="Отправить" title="Отправить (Enter)" disabled={(!cloud && model !== "ready") || !input.trim()} onClick={() => void send()}>{I.up}</button>
              )}
            </div>
          </div>
          {msgs.length === 0 && stream === null && (
            <div className="suggest">
              {["Объясни простыми словами, как работает…", "Помоги написать письмо…", "Найди ошибку в этом коде:", "Составь план на неделю"].map((s) => (
                <button key={s} onClick={() => { setDraft(s + " "); document.querySelector<HTMLTextAreaElement>(".composer textarea")?.focus(); }}>{s}</button>
              ))}
            </div>
          )}
        </div>
      </section>
      {split !== "none" && (
        <>
          <div className="divider" onPointerDown={drag} role="separator" aria-orientation="vertical" title="Потяните, чтобы изменить размер" />
          <div className="pane" style={{ width: paneW }}>
            {split === "code" && <Suspense fallback={null}><CodeWorkspace inline dark={document.documentElement.dataset.theme === "dark"} /></Suspense>}
            {split === "terminal" && <Suspense fallback={null}><Term /></Suspense>}
            {split === "agent" && <AgentPanel />}
            {split === "preview" && <Preview />}
            {split === "docs" && <DocsPanel inline />}
          </div>
        </>
      )}
      </div>
      {showProj && <Projects onClose={() => { setShowProj(false); void loadProjects(); void loadChats(); }} />}
      {showSet && <Settings theme={theme} setTheme={setTheme} onClose={() => { setShowSet(false); void loadDefaults(); }} />}
      {showDocs && <Documents onClose={() => setShowDocs(false)} />}
      {showMem && <Memory onClose={() => setShowMem(false)} onCleared={() => { setActive(null); void loadChats(); }} />}
      {showAgent && <Agent onClose={() => setShowAgent(false)} />}
      {showCode && <Suspense fallback={null}><CodeWorkspace dark={document.documentElement.dataset.theme === "dark" || (document.documentElement.dataset.theme !== "light" && matchMedia("(prefers-color-scheme: dark)").matches)} onClose={() => setShowCode(false)} /></Suspense>}
      {showBench && <Benchmark onClose={() => setShowBench(false)} />}
      {showPl && <Plugins onClose={() => { setShowPl(false); void loadPersonas(); }} />}
      {showMcp && <Mcp onClose={() => setShowMcp(false)} onInsert={(t) => setInput((i) => (i ? i + "\n\n" : "") + t)} />}
      {ask && (
        <div className="modal">
          <div role="dialog" aria-modal="true" className="dialog">
            <b>Разрешить вызов инструмента?</b>
            <div>Сервер: {ask.server}</div>
            <div>Инструмент: {ask.tool}</div>
            {typeof (ask.args as { diff?: unknown }).diff === "string" ? (
              <>
                <div>Файл: {(ask.args as { path: string }).path}</div>
                <Suspense fallback={null}><Diff text={(ask.args as { diff: string }).diff} /></Suspense>
              </>
            ) : <pre className="args">{JSON.stringify(ask.args, null, 2)}</pre>}
            <div className="row">
              <button className="primary" onClick={() => { void invoke("mcp_answer", { id: ask.id, allow: true }); setAsk(null); }}>Разрешить</button>
              <button onClick={() => { void invoke("mcp_answer", { id: ask.id, allow: false }); setAsk(null); }}>Отклонить</button>
            </div>
          </div>
        </div>
      )}
      {showModels && <Models onClose={() => setShowModels(false)} />}
      {showProv && <Providers onClose={() => { setShowProv(false); void loadProviders(); }} />}
    </div>
  );
}
