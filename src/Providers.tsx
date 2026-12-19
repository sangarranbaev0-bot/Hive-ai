import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

export type Provider = {
  id: number; name: string; kind: string; base_url: string; model: string; headers: string;
  enabled: boolean; timeout_s: number; cloud_consent: boolean; has_key: boolean;
};

const blank: Provider = {
  id: 0, name: "", kind: "openai", base_url: "https://api.openai.com/v1", model: "", headers: "{}",
  enabled: true, timeout_s: 120, cloud_consent: false, has_key: false,
};

export default function Providers({ onClose }: { onClose: () => void }) {
  const [list, setList] = useState<Provider[]>([]);
  const [edit, setEdit] = useState<Provider | null>(null);
  const [key, setKey] = useState("");
  const [off, setOff] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);

  const load = () => invoke<Provider[]>("provider_list").then(setList);
  useEffect(() => {
    void load();
    invoke<boolean>("external_get").then(setOff);
  }, []);

  const set = <K extends keyof Provider>(k: K, v: Provider[K]) => setEdit((p) => (p ? { ...p, [k]: v } : p));

  const save = async () => {
    if (!edit) return;
    try {
      const id = await invoke<number>("provider_save", { provider: edit, apiKey: key || null });
      setKey("");
      setEdit(null);
      setMsg("Сохранено");
      await load();
      return id;
    } catch (e) {
      setMsg(String(e));
    }
  };

  const test = async (id: number) => {
    setMsg("Проверяю соединение…");
    try {
      const models = await invoke<string[]>("provider_test", { id });
      setMsg(`Соединение работает. Модели API: ${models.slice(0, 15).join(", ") || "список пуст"}`);
    } catch (e) {
      setMsg("Ошибка: " + String(e));
    }
  };

  const remove = async (p: Provider) => {
    if (!window.confirm(`Удалить «${p.name}» и сохранённый ключ?`)) return;
    await invoke("provider_delete", { id: p.id });
    await load();
  };

  return (
    <div className="modal" onClick={onClose}>
      <div className="dialog" onClick={(e) => e.stopPropagation()}>
        <div className="row">
          <b>Провайдеры API</b>
          <button onClick={onClose}>Закрыть</button>
        </div>
        <label className="opt">
          <input
            type="checkbox"
            checked={off}
            onChange={(e) => {
              setOff(e.target.checked);
              void invoke("external_set", { off: e.target.checked });
            }}
          />
          <span>Полностью отключить внешние API (работают только локальные модели)</span>
        </label>
        <small>
          Ключи хранятся в хранилище Windows и не попадают в базу и логи. Сторонние API и их модели могут быть платными, условия
          определяет провайдер.
        </small>
        {msg && <div className="note">{msg}</div>}
        {!edit && (
          <>
            {list.map((p) => (
              <div key={p.id} className="card">
                <div className="row">
                  <b>{p.name}</b>
                  <span>{p.enabled ? "включён" : "выключен"}</span>
                </div>
                <small>{p.kind === "anthropic" ? "Anthropic" : "OpenAI-совместимый"} · {p.base_url} · модель {p.model} · ключ {p.has_key ? "сохранён" : "не задан"}</small>
                <div className="row">
                  <button onClick={() => test(p.id)}>Проверить</button>
                  <button onClick={() => { setEdit(p); setKey(""); setMsg(null); }}>Изменить</button>
                  <button onClick={() => remove(p)}>Удалить</button>
                </div>
              </div>
            ))}
            <button className="primary" onClick={() => { setEdit(blank); setKey(""); setMsg(null); }}>+ Добавить провайдера</button>
          </>
        )}
        {edit && (
          <div className="form">
            <label>Название<input value={edit.name} onChange={(e) => set("name", e.target.value)} /></label>
            <label>Тип API
              <select value={edit.kind} onChange={(e) => set("kind", e.target.value)}>
                <option value="openai">OpenAI-совместимый (OpenAI, DeepSeek, OpenRouter, LM Studio и др.)</option>
                <option value="anthropic">Anthropic</option>
              </select>
            </label>
            <label>Base URL<input value={edit.base_url} onChange={(e) => set("base_url", e.target.value)} /></label>
            <label>Модель<input value={edit.model} onChange={(e) => set("model", e.target.value)} placeholder="например gpt-4o-mini" /></label>
            <label>API-ключ<input type="password" value={key} onChange={(e) => setKey(e.target.value)} placeholder={edit.has_key ? "сохранён (оставьте пустым, чтобы не менять)" : "вставьте ключ"} autoComplete="off" /></label>
            <label>Доп. заголовки (JSON)<input value={edit.headers} onChange={(e) => set("headers", e.target.value)} /></label>
            <label>Тайм-аут, сек<input type="number" value={edit.timeout_s} onChange={(e) => set("timeout_s", Number(e.target.value))} /></label>
            <label className="opt"><input type="checkbox" checked={edit.enabled} onChange={(e) => set("enabled", e.target.checked)} /><span>Включён</span></label>
            <div className="row">
              <button className="primary" onClick={save}>Сохранить</button>
              <button onClick={() => setEdit(null)}>Отмена</button>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
