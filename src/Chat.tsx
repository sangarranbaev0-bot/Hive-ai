import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import UpdateButton from "./UpdateButton";
import Providers, { Provider } from "./Providers";
import Models from "./Models";
import Markdown from "./Markdown";
import Settings from "./Settings";
import Mcp from "./Mcp";
import Plugins, { Plugin } from "./Plugins";

type ChatItem = { id: number; title: string; provider_id: number | null; effort: number; length: string; auto_model: boolean; persona: number | null };
const EFFORT = ["1 · Быстро", "2 · Лёгкий", "3 · Обычный", "4 · С планом", "5 · Глубокий (план + проверка)"];
const LENGTH: [string, string][] = [["short", "Кратко"], ["standard", "Обычно"], ["detailed", "Подробно"], ["max", "Максимально"]];
type Msg = { id: number; role: string; content: string; model: string | null };

export default function Chat({ theme, setTheme }: { theme: string; setTheme: (t: string) => void }) {
  const [chats, setChats] = useState<ChatItem[]>([]);
  const [active, setActive] = useState<number | null>(null);
  const [msgs, setMsgs] = useState<Msg[]>([]);
  const [stream, setStream] = useState<string | null>(null);
  const [input, setInput] = useState("");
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
  const [personas, setPersonas] = useState<Plugin[]>([]);
  const [pendingPersona, setPendingPersona] = useState<number | null>(null);
  const [ask, setAsk] = useState<{ id: number; server: string; tool: string; args: unknown } | null>(null);
  const activeRef = useRef<number | null>(null);
  const bottom = useRef<HTMLDivElement>(null);
  activeRef.current = active;

  const loadProviders = useCallback(() => invoke<Provider[]>("provider_list").then(setProviders), []);
  const loadChats = useCallback(() => invoke<ChatItem[]>("chat_search", { q: query }).then(setChats), [query]);
  const loadPersonas = useCallback(() => invoke<Plugin[]>("plugin_list").then((l) => setPersonas(l.filter((p) => p.kind === "gpt" && p.enabled))), []);
  const loadDefaults = useCallback(async () => {
    const [e, l] = await Promise.all([invoke<string>("setting_get", { key: "default_effort" }), invoke<string>("setting_get", { key: "default_length" })]);
    setOpt((o) => ({ ...o, effort: Number(e) || 3, length: l || "standard" }));
  }, []);
  const loadMsgs = useCallback((id: number) => invoke<Msg[]>("chat_messages", { id }).then(setMsgs), []);

  useEffect(() => {
    void loadChats();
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
      if (e.payload.chat_id === activeRef.current) setStream((s) => (s ?? "") + e.payload.token);
    });
    const st = listen<{ chat_id: number; text: string }>("chat-status", (e) => {
      if (e.payload.chat_id === activeRef.current) setNote(e.payload.text);
    });
    const ap = listen<{ id: number; server: string; tool: string; args: unknown }>("mcp-approve", (e) => setAsk(e.payload));
    return () => {
      void un.then((f) => f());
      void st.then((f) => f());
      void ap.then((f) => f());
    };
  }, [loadChats, loadProviders, loadDefaults, loadPersonas]);

  useEffect(() => {
    setStream(null);
    if (active !== null) void loadMsgs(active);
    else setMsgs([]);
  }, [active, loadMsgs]);

  useEffect(() => {
    bottom.current?.scrollIntoView({ block: "end" });
  }, [msgs, stream]);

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

  const send = async () => {
    const text = input.trim();
    if (!text || stream !== null || (!cloud && model !== "ready")) return;
    setInput("");
    setError(null);
    let id = active;
    if (id === null) {
      id = await invoke<number>("chat_create");
      await invoke("chat_set_options", { chatId: id, providerId: pending, auto: opt.auto, effort: opt.effort, length: opt.length });
      if (pendingPersona !== null) await invoke("chat_set_persona", { chatId: id, persona: pendingPersona });
      await loadChats();
      setActive(id);
    }
    setMsgs((m) => [...m, { id: -1, role: "user", content: text, model: null }]);
    setStream("");
    setNote("");
    try {
      await invoke("chat_send", { chatId: id, text });
    } catch (e) {
      setError(String(e));
    }
    setStream(null);
    setNote("");
    await loadMsgs(id);
    void loadChats();
  };

  const remove = async (id: number) => {
    if (!window.confirm("Удалить чат?")) return;
    await invoke("chat_delete", { id });
    if (active === id) setActive(null);
    void loadChats();
  };

  return (
    <div className="app">
      <aside>
        <button className="primary" onClick={() => setActive(null)}>+ Новый чат</button>
        <input className="search" value={query} onChange={(e) => setQuery(e.target.value)} placeholder="Поиск по чатам" aria-label="Поиск по чатам" />
        <div className="list">
          {chats.map((c) => (
            <div key={c.id} className={"item" + (c.id === active ? " on" : "")} onClick={() => setActive(c.id)}>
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
              <button aria-label="Удалить чат" onClick={(e) => { e.stopPropagation(); void remove(c.id); }}>×</button>
            </div>
          ))}
        </div>
        <button onClick={() => setShowSet(true)}>Настройки</button>
        <button onClick={() => setShowModels(true)}>Модели</button>
        <button onClick={() => setShowMcp(true)}>Инструменты MCP</button>
        <button onClick={() => setShowPl(true)}>Плагины</button>
        <button onClick={() => setShowProv(true)}>Провайдеры API</button>
        <UpdateButton />
      </aside>
      <section className="main">
        <header>
          <select value={o.auto && current === null ? "auto" : current ?? ""} onChange={(e) => void pick(e.target.value)} aria-label="Модель">
            <option value="auto">Auto Select (локально)</option>
            <option value="">Локальная модель (основная)</option>
            {providers.filter((p) => p.enabled).map((p) => (
              <option key={p.id} value={p.id}>{p.name} · {p.model} (облако)</option>
            ))}
          </select>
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
          {active !== null && <button onClick={() => void exportChat()}>Экспорт</button>}
          <span>
            {cloud
              ? `Обработка: облако, ${new URL(provider!.base_url).host}`
              : model === "loading" ? "Запуск модели…" : model === "ready" ? "Модель запущена · обработка локально" : "Модель не запущена"}
          </span>
        </header>
        <div className="msgs">
          {msgs.length === 0 && stream === null && <div className="hello">Чем могу помочь?</div>}
          {msgs.map((m, i) => (
            <div key={i} className={"msg " + m.role + (m.role === "assistant" ? " md" : "")}>
              {m.role === "assistant" ? <Markdown text={m.content} /> : m.content}
            </div>
          ))}
          {stream !== null && <div className="msg assistant md">{stream ? <Markdown text={stream} /> : note || "…"}</div>}
          {stream && note && <div className="msg-note">{note}</div>}
          <div ref={bottom} />
        </div>
        {info && <div className="note" onClick={() => setInfo(null)}>{info}</div>}
        {error && <div className="err">{error}</div>}
        <div className="composer">
          <textarea
            value={input}
            placeholder="Напишите сообщение (Enter — отправить, Shift+Enter — новая строка)"
            onChange={(e) => setInput(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                void send();
              }
            }}
          />
          {stream !== null ? (
            <button onClick={() => invoke("chat_stop")}>Стоп</button>
          ) : (
            <button className="primary" disabled={(!cloud && model !== "ready") || !input.trim()} onClick={send}>Отправить</button>
          )}
        </div>
      </section>
      {showSet && <Settings theme={theme} setTheme={setTheme} onClose={() => { setShowSet(false); void loadDefaults(); }} />}
      {showPl && <Plugins onClose={() => { setShowPl(false); void loadPersonas(); }} />}
      {showMcp && <Mcp onClose={() => setShowMcp(false)} onInsert={(t) => setInput((i) => (i ? i + "\n\n" : "") + t)} />}
      {ask && (
        <div className="modal">
          <div className="dialog">
            <b>Разрешить вызов инструмента?</b>
            <div>Сервер: {ask.server}</div>
            <div>Инструмент: {ask.tool}</div>
            <pre className="args">{JSON.stringify(ask.args, null, 2)}</pre>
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
