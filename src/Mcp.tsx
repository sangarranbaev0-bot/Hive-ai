import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

type Server = { signed_in?: boolean; id: number; name: string; transport: string; command: string; args: string[]; env: Record<string, string>; url: string; enabled: boolean; approve: string };
type Tool = { name: string; description?: string };
type Log = { ts: number; server: string; tool: string; args: string; approved: boolean; ok: boolean; result: string };

type Item = { name: string; description?: string; uri?: string; arguments?: { name: string; description?: string }[] };

const FOLDER = "<укажите папку>";
const PRESETS = [
  { title: "Файлы", note: "чтение и запись файлов в выбранной папке", name: "files", command: "npx", args: ["-y", "@modelcontextprotocol/server-filesystem", FOLDER] },
  { title: "Память", note: "запоминает факты между разговорами", name: "memory", command: "npx", args: ["-y", "@modelcontextprotocol/server-memory"] },
  { title: "Пошаговое мышление", note: "помогает модели разбирать сложные задачи", name: "thinking", command: "npx", args: ["-y", "@modelcontextprotocol/server-sequential-thinking"] },
  { title: "Загрузка веб-страниц", note: "читает страницы по адресу", name: "fetch", command: "uvx", args: ["mcp-server-fetch"] },
  { title: "Время и часовые пояса", note: "текущее время и пересчёт между поясами", name: "time", command: "uvx", args: ["mcp-server-time"] },
  { title: "Git", note: "история и состояние репозитория в выбранной папке", name: "git", command: "uvx", args: ["mcp-server-git", "--repository", FOLDER] },
  { title: "Blender (3D)", note: "агент сам строит 3D-модели и сцены. Нужен Blender с аддоном blender-mcp (его включают в Blender: Edit → Preferences → Add-ons, затем в боковой панели «Connect»)", name: "blender", command: "uvx", args: ["blender-mcp"] },
  { title: "Тестовый сервер", note: "набор примеров для проверки", name: "everything", command: "npx", args: ["-y", "@modelcontextprotocol/server-everything"] },
];

const blank: Server = { id: 0, name: "", transport: "stdio", command: "", args: [], env: {}, url: "", enabled: true, approve: "ask" };

export default function Mcp({ onClose, onInsert }: { onClose: () => void; onInsert: (t: string) => void }) {
  const [list, setList] = useState<Server[]>([]);
  const [edit, setEdit] = useState<Server | null>(null);
  const [argText, setArgText] = useState("");
  const [envText, setEnvText] = useState("");
  const [tools, setTools] = useState<Record<number, Tool[]>>({});
  const [log, setLog] = useState<Log[] | null>(null);
  const [inChat, setInChat] = useState(true);
  const [msg, setMsg] = useState<string | null>(null);
  const [have, setHave] = useState<Record<string, boolean>>({});
  const [extra, setExtra] = useState<Record<number, { kind: "res" | "prompt"; items: Item[] }>>({});
  const [shown, setShown] = useState<string | null>(null);
  const [pargs, setPargs] = useState<Record<string, string>>({});

  const load = useCallback(() => invoke<Server[]>("mcp_list").then(setList), []);
  useEffect(() => {
    void load();
    ["npx", "uvx"].forEach((c) => void invoke<boolean>("mcp_prereq", { command: c }).then((ok) => setHave((o) => ({ ...o, [c]: ok }))));
    invoke<string>("setting_get", { key: "mcp_in_chat" }).then((v) => setInChat(v !== "0"));
  }, [load]);

  const set = <K extends keyof Server>(k: K, v: Server[K]) => setEdit((p) => (p ? { ...p, [k]: v } : p));

  const start = (s: Server) => {
    setEdit(s);
    setArgText(s.args.join("\n"));
    setEnvText(Object.entries(s.env).map(([k, v]) => `${k}=${v}`).join("\n"));
    setMsg(null);
  };

  const save = async () => {
    if (!edit) return;
    if (argText.includes(FOLDER)) return setMsg("Замените «<укажите папку>» в аргументах на путь к папке");
    const env = Object.fromEntries(envText.split("\n").filter((l) => l.includes("=")).map((l) => [l.slice(0, l.indexOf("=")).trim(), l.slice(l.indexOf("=") + 1)]));
    try {
      await invoke("mcp_save", { server: { ...edit, args: argText.split("\n").map((a) => a.trim()).filter(Boolean), env } });
      setEdit(null);
      setMsg("Сохранено");
      await load();
    } catch (e) {
      setMsg(String(e));
    }
  };

  const showTools = async (s: Server) => {
    setMsg(`Подключаюсь к «${s.name}»…`);
    try {
      const t = await invoke<Tool[]>("mcp_tools", { id: s.id });
      setTools((o) => ({ ...o, [s.id]: t }));
      setMsg(t.length ? null : "Сервер не предоставляет инструментов");
    } catch (e) {
      fail(e);
    }
  };

  const fail = (e: unknown) => setMsg(String(e).startsWith("AUTH:") ? "Сервер требует вход: нажмите «Войти»" : "Ошибка: " + String(e));

  const login = async (s: Server) => {
    setMsg("Открыл страницу входа в браузере. Войдите и вернитесь сюда (до 5 минут)…");
    try {
      await invoke("mcp_login", { id: s.id });
      setMsg("Вход выполнен");
      await load();
    } catch (e) {
      fail(e);
    }
  };

  const loadExtra = async (s: Server, kind: "res" | "prompt") => {
    setMsg(null);
    setShown(null);
    try {
      const items = await invoke<Item[]>(kind === "res" ? "mcp_resources" : "mcp_prompts", { id: s.id });
      setExtra((o) => ({ ...o, [s.id]: { kind, items } }));
      if (!items.length) setMsg(kind === "res" ? "У сервера нет ресурсов" : "У сервера нет шаблонов");
    } catch (e) {
      fail(e);
    }
  };

  const open = async (s: Server, it: Item) => {
    try {
      if (it.uri) setShown(await invoke<string>("mcp_read", { id: s.id, uri: it.uri }));
      else {
        const args = Object.fromEntries((it.arguments ?? []).map((a) => [a.name, pargs[`${s.id}/${it.name}/${a.name}`] ?? ""]));
        setShown(await invoke<string>("mcp_prompt", { id: s.id, name: it.name, args }));
      }
    } catch (e) {
      fail(e);
    }
  };

  const remove = async (s: Server) => {
    if (!window.confirm(`Удалить сервер «${s.name}»?`)) return;
    await invoke("mcp_delete", { id: s.id });
    await load();
  };

  return (
    <div className="modal" onClick={onClose}>
      <div role="dialog" aria-modal="true" className="dialog" onClick={(e) => e.stopPropagation()}>
        <div className="row"><b>MCP-серверы (инструменты)</b><button onClick={onClose}>Закрыть</button></div>
        <label className="opt">
          <input type="checkbox" checked={inChat} onChange={(e) => { setInChat(e.target.checked); void invoke("setting_set", { key: "mcp_in_chat", value: e.target.checked ? "1" : "0" }); }} />
          <span>Давать модели инструменты включённых серверов в чате</span>
        </label>
        <small>Сервер типа «Программа» запускается как процесс на этом компьютере с вашими правами. Добавляйте только то, чему доверяете. Каждый вызов инструмента по умолчанию требует вашего подтверждения.</small>
        {msg && <div className="note">{msg}</div>}
        {!edit && !log && (
          <>
            {list.map((s) => (
              <div key={s.id} className="card">
                <div className="row"><b>{s.name}</b><span>{s.enabled ? "включён" : "выключен"} · {s.approve === "auto" ? "без подтверждения" : "с подтверждением"}</span></div>
                <small>{s.transport === "http" ? s.url : `${s.command} ${s.args.join(" ")}`}</small>
                {s.transport === "http" && <small>OAuth: {s.signed_in ? "вход выполнен" : "не выполнен"}</small>}
                {tools[s.id]?.map((t) => <small key={t.name}>• {t.name}{t.description ? `: ${t.description.slice(0, 120)}` : ""}</small>)}
                {extra[s.id]?.items.map((it) => (
                  <div key={(it.uri ?? "") + it.name} className="row">
                    <small>• {it.name}{it.description ? `: ${it.description.slice(0, 80)}` : ""}</small>
                    {it.arguments?.map((a) => (
                      <input key={a.name} placeholder={a.name} value={pargs[`${s.id}/${it.name}/${a.name}`] ?? ""} onChange={(e) => setPargs((o) => ({ ...o, [`${s.id}/${it.name}/${a.name}`]: e.target.value }))} />
                    ))}
                    <button onClick={() => void open(s, it)}>Открыть</button>
                  </div>
                ))}
                <div className="row">
                  <button onClick={() => void showTools(s)}>Инструменты</button>
                  <button onClick={() => void loadExtra(s, "res")}>Ресурсы</button>
                  <button onClick={() => void loadExtra(s, "prompt")}>Шаблоны</button>
                  {s.transport === "http" && <button onClick={() => void login(s)}>Войти</button>}
                  {s.transport === "http" && s.signed_in && <button onClick={() => void invoke("mcp_logout", { id: s.id }).then(load)}>Выйти</button>}
                  <button onClick={() => start(s)}>Изменить</button>
                  <button onClick={() => void remove(s)}>Удалить</button>
                </div>
              </div>
            ))}
            {shown !== null && (
              <div className="card">
                <pre className="args">{shown}</pre>
                <div className="row">
                  <button className="primary" onClick={() => { onInsert(shown); onClose(); }}>Вставить в чат</button>
                  <button onClick={() => setShown(null)}>Скрыть</button>
                </div>
              </div>
            )}
            <b>Готовые серверы</b>
            {PRESETS.map((p) => (
              <div key={p.name} className="card">
                <div className="row"><b>{p.title}</b><button onClick={() => start({ ...blank, name: p.name, command: p.command, args: p.args })}>Добавить</button></div>
                <small>{p.note}</small>
                {have[p.command] === false && (
                  <small>Нужна программа «{p.command}»: {p.command === "npx" ? "установите Node.js с nodejs.org" : "установите uv с docs.astral.sh/uv"}</small>
                )}
              </div>
            ))}
            <div className="row">
              <button className="primary" onClick={() => start(blank)}>+ Добавить свой сервер</button>
              <button onClick={() => void invoke<Log[]>("mcp_log").then(setLog)}>Журнал вызовов</button>
            </div>
          </>
        )}
        {log && (
          <>
            {log.length === 0 && <div>Вызовов ещё не было</div>}
            {log.map((l, i) => (
              <div key={i} className="card">
                <b>{l.server}/{l.tool}</b> · {new Date(l.ts * 1000).toLocaleString("ru")} · {!l.approved ? "отклонён" : l.ok ? "успешно" : "ошибка"}
                <small>Аргументы: {l.args}</small>
                <small>Ответ: {l.result.slice(0, 300)}</small>
              </div>
            ))}
            <button onClick={() => setLog(null)}>Назад</button>
          </>
        )}
        {edit && (
          <div className="form">
            <label>Имя (латиницей, без «/»)<input value={edit.name} onChange={(e) => set("name", e.target.value)} /></label>
            <label>Тип
              <select value={edit.transport} onChange={(e) => set("transport", e.target.value)}>
                <option value="stdio">Программа на этом компьютере (stdio)</option>
                <option value="http">Адрес в сети (HTTP)</option>
              </select>
            </label>
            {edit.transport === "stdio" ? (
              <>
                <label>Команда<input value={edit.command} onChange={(e) => set("command", e.target.value)} placeholder="например npx" /></label>
                <label>Аргументы (по одному в строке)<textarea rows={3} value={argText} onChange={(e) => setArgText(e.target.value)} /></label>
                <label>Переменные окружения (ИМЯ=значение, по одной в строке)<textarea rows={2} value={envText} onChange={(e) => setEnvText(e.target.value)} /></label>
              </>
            ) : (
              <>
                <label>URL<input value={edit.url} onChange={(e) => set("url", e.target.value)} placeholder="https://…/mcp" /></label>
                <label>Заголовки (Имя=значение, по одному в строке, например ключ доступа)<textarea rows={2} value={envText} onChange={(e) => setEnvText(e.target.value)} /></label>
                <small>Если сервер поддерживает вход через OAuth, сохраните сервер и нажмите «Войти».</small>
              </>
            )}
            <label>Разрешения
              <select value={edit.approve} onChange={(e) => set("approve", e.target.value)}>
                <option value="ask">Спрашивать перед каждым вызовом</option>
                <option value="auto">Выполнять без вопросов (только для доверенных серверов)</option>
              </select>
            </label>
            <label className="opt"><input type="checkbox" checked={edit.enabled} onChange={(e) => set("enabled", e.target.checked)} /><span>Включён</span></label>
            <div className="row"><button className="primary" onClick={() => void save()}>Сохранить</button><button onClick={() => setEdit(null)}>Отмена</button></div>
          </div>
        )}
      </div>
    </div>
  );
}
