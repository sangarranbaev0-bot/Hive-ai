import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import UpdateButton from "./UpdateButton";

type ChatItem = { id: number; title: string };
type Msg = { id: number; role: string; content: string; model: string | null };

export default function Chat({ theme, setTheme }: { theme: string; setTheme: (t: string) => void }) {
  const [chats, setChats] = useState<ChatItem[]>([]);
  const [active, setActive] = useState<number | null>(null);
  const [msgs, setMsgs] = useState<Msg[]>([]);
  const [stream, setStream] = useState<string | null>(null);
  const [input, setInput] = useState("");
  const [model, setModel] = useState<"loading" | "ready" | "error">("loading");
  const [error, setError] = useState<string | null>(null);
  const activeRef = useRef<number | null>(null);
  const bottom = useRef<HTMLDivElement>(null);
  activeRef.current = active;

  const loadChats = useCallback(() => invoke<ChatItem[]>("chat_list").then(setChats), []);
  const loadMsgs = useCallback((id: number) => invoke<Msg[]>("chat_messages", { id }).then(setMsgs), []);

  useEffect(() => {
    void loadChats();
    invoke("start_model").then(() => setModel("ready")).catch((e) => {
      setModel("error");
      setError(String(e));
    });
    const un = listen<{ chat_id: number; token: string }>("chat-token", (e) => {
      if (e.payload.chat_id === activeRef.current) setStream((s) => (s ?? "") + e.payload.token);
    });
    return () => void un.then((f) => f());
  }, [loadChats]);

  useEffect(() => {
    setStream(null);
    if (active !== null) void loadMsgs(active);
    else setMsgs([]);
  }, [active, loadMsgs]);

  useEffect(() => {
    bottom.current?.scrollIntoView({ block: "end" });
  }, [msgs, stream]);

  const send = async () => {
    const text = input.trim();
    if (!text || stream !== null || model !== "ready") return;
    setInput("");
    setError(null);
    const id = active ?? (await invoke<number>("chat_create"));
    if (active === null) setActive(id);
    setMsgs((m) => [...m, { id: -1, role: "user", content: text, model: null }]);
    setStream("");
    try {
      await invoke("chat_send", { chatId: id, text });
    } catch (e) {
      setError(String(e));
    }
    setStream(null);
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
        <div className="list">
          {chats.map((c) => (
            <div key={c.id} className={"item" + (c.id === active ? " on" : "")} onClick={() => setActive(c.id)}>
              <span>{c.title}</span>
              <button aria-label="Удалить чат" onClick={(e) => { e.stopPropagation(); void remove(c.id); }}>×</button>
            </div>
          ))}
        </div>
        <select value={theme} onChange={(e) => setTheme(e.target.value)} aria-label="Тема">
          <option value="system">Тема: системная</option>
          <option value="light">Тема: светлая</option>
          <option value="dark">Тема: тёмная</option>
        </select>
        <UpdateButton />
      </aside>
      <section className="main">
        <header>
          {model === "loading" && "Запуск модели…"}
          {model === "ready" && "Модель запущена · обработка локально"}
          {model === "error" && "Модель не запущена"}
        </header>
        <div className="msgs">
          {msgs.length === 0 && stream === null && <div className="hello">Чем могу помочь?</div>}
          {msgs.map((m, i) => (
            <div key={i} className={"msg " + m.role}>{m.content}</div>
          ))}
          {stream !== null && <div className="msg assistant">{stream || "…"}</div>}
          <div ref={bottom} />
        </div>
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
            <button className="primary" disabled={model !== "ready" || !input.trim()} onClick={send}>Отправить</button>
          )}
        </div>
      </section>
    </div>
  );
}
