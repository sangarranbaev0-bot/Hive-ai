import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

type Server = { id: number; name: string; transport: string; command: string; args: string[]; env: Record<string, string>; url: string; enabled: boolean; approve: string };
type Tool = { name: string; description?: string };
type Log = { ts: number; server: string; tool: string; args: string; approved: boolean; ok: boolean; result: string };

const blank: Server = { id: 0, name: "", transport: "stdio", command: "", args: [], env: {}, url: "", enabled: true, approve: "ask" };

export default function Mcp({ onClose }: { onClose: () => void }) {
  const [list, setList] = useState<Server[]>([]);
  const [edit, setEdit] = useState<Server | null>(null);
  const [argText, setArgText] = useState("");
  const [envText, setEnvText] = useState("");
  const [tools, setTools] = useState<Record<number, Tool[]>>({});
  const [log, setLog] = useState<Log[] | null>(null);
  const [inChat, setInChat] = useState(true);
  const [msg, setMsg] = useState<string | null>(null);

  const load = useCallback(() => invoke<Server[]>("mcp_list").then(setList), []);
  useEffect(() => {
    void load();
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
      setMsg("Ошибка: " + String(e));
    }
  };

  const remove = async (s: Server) => {
    if (!window.confirm(`Удалить сервер «${s.name}»?`)) return;
    await invoke("mcp_delete", { id: s.id });
    await load();
  };

  return (
    <div className="modal" onClick={onClose}>
      <div className="dialog" onClick={(e) => e.stopPropagation()}>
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
                {tools[s.id]?.map((t) => <small key={t.name}>• {t.name}{t.description ? `: ${t.description.slice(0, 120)}` : ""}</small>)}
                <div className="row">
                  <button onClick={() => void showTools(s)}>Инструменты</button>
                  <button onClick={() => start(s)}>Изменить</button>
                  <button onClick={() => void remove(s)}>Удалить</button>
                </div>
              </div>
            ))}
            <div className="row">
              <button className="primary" onClick={() => start(blank)}>+ Добавить сервер</button>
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
              <label>URL<input value={edit.url} onChange={(e) => set("url", e.target.value)} placeholder="https://…/mcp" /></label>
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
