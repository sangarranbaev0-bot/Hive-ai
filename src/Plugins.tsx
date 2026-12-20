import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

export type Plugin = {
  id: number; name: string; kind: string; description: string; enabled: boolean; approve: string;
  base_url: string; auth_header: string; auth_prefix: string; has_key: boolean;
};
type Tool = { name: string; description?: string };

const KIND: Record<string, string> = { skill: "Навык", gpt: "GPT-роль", openapi: "API-действия" };

export default function Plugins({ onClose }: { onClose: () => void }) {
  const [list, setList] = useState<Plugin[]>([]);
  const [src, setSrc] = useState("");
  const [msg, setMsg] = useState<string | null>(null);
  const [edit, setEdit] = useState<Plugin | null>(null);
  const [key, setKey] = useState("");
  const [tools, setTools] = useState<Record<number, Tool[]>>({});

  const load = useCallback(() => invoke<Plugin[]>("plugin_list").then(setList), []);
  useEffect(() => {
    void load();
  }, [load]);

  const doImport = async () => {
    setMsg("Загружаю…");
    try {
      const names = await invoke<string[]>("plugin_import", { source: src });
      setSrc("");
      setMsg(`Добавлено: ${names.join(", ")}`);
      await load();
    } catch (e) {
      setMsg(String(e));
    }
  };

  const save = async (p: Plugin, apiKey?: string) => {
    try {
      await invoke("plugin_save", { plugin: p, apiKey: apiKey || null });
      setEdit(null);
      setKey("");
      setMsg("Сохранено");
      await load();
    } catch (e) {
      setMsg(String(e));
    }
  };

  const remove = async (p: Plugin) => {
    if (!window.confirm(`Удалить «${p.name}»?`)) return;
    await invoke("plugin_delete", { id: p.id });
    await load();
  };

  const showTools = async (p: Plugin) => {
    setTools((o) => ({ ...o, [p.id]: [] }));
    const t = await invoke<Tool[]>("plugin_tools", { id: p.id });
    setTools((o) => ({ ...o, [p.id]: t }));
  };

  return (
    <div className="modal" onClick={onClose}>
      <div role="dialog" aria-modal="true" className="dialog" onClick={(e) => e.stopPropagation()}>
        <div className="row"><b>Плагины</b><button onClick={onClose}>Закрыть</button></div>
        <small>
          Навык Claude (SKILL.md), описание API (OpenAPI), старый манифест плагина ChatGPT или конфигурация GPT с полем instructions.
          Вставьте текст, путь к папке или архиву, либо ссылку. Скрипты из навыков не запускаются: берутся только инструкции.
        </small>
        {msg && <div className="note">{msg}</div>}
        {!edit && (
          <>
            <textarea rows={3} value={src} onChange={(e) => setSrc(e.target.value)} placeholder="Текст, путь (C:\Навыки\мой-навык) или https://…" />
            <button className="primary" disabled={!src.trim()} onClick={() => void doImport()}>Импортировать</button>
            {list.map((p) => (
              <div key={p.id} className="card">
                <div className="row"><b>{p.name}</b><span>{KIND[p.kind]} · {p.enabled ? "включён" : "выключен"}</span></div>
                <small>{p.description || "без описания"}</small>
                {p.kind === "openapi" && <small>{p.base_url || "адрес API не задан"} · ключ {p.has_key ? "сохранён" : "не задан"} · {p.approve === "auto" ? "без подтверждения" : "с подтверждением"}</small>}
                {tools[p.id]?.map((t) => <small key={t.name}>• {t.name}: {t.description?.slice(0, 100)}</small>)}
                <div className="row">
                  {p.kind === "openapi" && <button onClick={() => void showTools(p)}>Операции</button>}
                  {p.kind === "openapi" && <button onClick={() => { setEdit(p); setKey(""); setMsg(null); }}>Настроить</button>}
                  <button onClick={() => void save({ ...p, enabled: !p.enabled })}>{p.enabled ? "Выключить" : "Включить"}</button>
                  <button onClick={() => void remove(p)}>Удалить</button>
                </div>
              </div>
            ))}
            {list.length === 0 && <div>Плагинов пока нет</div>}
          </>
        )}
        {edit && (
          <div className="form">
            <b>{edit.name}</b>
            <label>Адрес API<input value={edit.base_url} onChange={(e) => setEdit({ ...edit, base_url: e.target.value })} placeholder="https://api.example.com/v1" /></label>
            <label>Заголовок с ключом<input value={edit.auth_header} onChange={(e) => setEdit({ ...edit, auth_header: e.target.value })} placeholder="Authorization или X-API-Key" /></label>
            <label>Приставка к ключу<input value={edit.auth_prefix} onChange={(e) => setEdit({ ...edit, auth_prefix: e.target.value })} placeholder="Bearer " /></label>
            <label>Ключ<input type="password" autoComplete="off" value={key} onChange={(e) => setKey(e.target.value)} placeholder={edit.has_key ? "сохранён (пусто — не менять)" : "вставьте ключ"} /></label>
            <label>Разрешения
              <select value={edit.approve} onChange={(e) => setEdit({ ...edit, approve: e.target.value })}>
                <option value="ask">Спрашивать перед каждым запросом</option>
                <option value="auto">Выполнять без вопросов</option>
              </select>
            </label>
            <small>Ключ хранится в хранилище Windows. Каждый запрос уходит на указанный адрес.</small>
            <div className="row">
              <button className="primary" onClick={() => void save(edit, key)}>Сохранить</button>
              {edit.has_key && <button onClick={() => void invoke("plugin_clear_key", { id: edit.id }).then(() => { setEdit(null); return load(); })}>Удалить ключ</button>}
              <button onClick={() => setEdit(null)}>Отмена</button>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
