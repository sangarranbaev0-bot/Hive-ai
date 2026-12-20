import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

export type Provider = {
  id: number; name: string; kind: string; base_url: string; model: string; headers: string;
  enabled: boolean; timeout_s: number; cloud_consent: boolean; has_key: boolean;
  price_in: number; price_out: number; budget: number; req_template: string; resp_path: string;
  vision: boolean | null; tools: boolean | null; spent: number; tokens: number; fallbacks: string;
};
const yn = (v: boolean | null) => (v === null ? "не проверено" : v ? "да" : "нет");

const blank: Provider = {
  id: 0, name: "", kind: "openai", base_url: "https://api.openai.com/v1", model: "", headers: "{}",
  enabled: true, timeout_s: 120, cloud_consent: false, has_key: false,
  price_in: 0, price_out: 0, budget: 0, req_template: '{"model": "{{model}}", "prompt": "{{prompt}}"}', resp_path: "",
  vision: null, tools: null, spent: 0, tokens: 0, fallbacks: "",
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

  const [quick, setQuick] = useState("");
  const [busy, setBusy] = useState(false);
  const quickAdd = async () => {
    setBusy(true);
    setMsg("Проверяю ключ…");
    try {
      const r = await invoke<{ name: string; model: string; fallbacks: string[] }>("provider_quick_add", { apiKey: quick });
      setQuick("");
      setMsg(`Готово: ${r.name}, модель ${r.model}.${r.fallbacks.length ? ` Если она не ответит, включатся запасные: ${r.fallbacks.join(", ")}.` : ""}`);
      await load();
    } catch (e) {
      setMsg(String(e));
    }
    setBusy(false);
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

  const probe = async (id: number) => {
    setMsg("Проверяю изображения и вызов инструментов (несколько коротких запросов)…");
    try {
      await invoke("provider_probe", { id });
      await load();
      setMsg("Проверка завершена");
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
      <div role="dialog" aria-modal="true" className="dialog" onClick={(e) => e.stopPropagation()}>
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
            <div className="card">
              <b>Быстрое подключение</b>
              <small>Вставьте ключ любого из популярных провайдеров (OpenAI, Anthropic, OpenRouter, Gemini, Groq, DeepSeek, xAI, Mistral и др.). Провайдер, модель и запасные модели подберутся сами. Вставляя ключ, вы разрешаете отправлять ваши чаты этому провайдеру.</small>
              {off && (
                <div className="row">
                  <span>Внешние API сейчас отключены (галочка выше).</span>
                  <button onClick={() => { setOff(false); void invoke("external_set", { off: false }); }}>Включить внешние API</button>
                </div>
              )}
              <div className="row">
                <input type="password" value={quick} onChange={(e) => setQuick(e.target.value)} placeholder="вставьте API-ключ" autoComplete="off" aria-label="API-ключ" />
                <button className="primary" disabled={busy || off || !quick.trim()} onClick={quickAdd}>Подключить</button>
              </div>
            </div>
            {list.map((p) => (
              <div key={p.id} className="card">
                <div className="row">
                  <b>{p.name}</b>
                  <span>{p.enabled ? "включён" : "выключен"}</span>
                </div>
                <small>{p.kind === "anthropic" ? "Anthropic" : p.kind === "custom" ? "Custom REST" : "OpenAI-совместимый"} · {p.base_url} · модель {p.model}{p.fallbacks ? ` (запасные: ${p.fallbacks})` : ""} · ключ {p.has_key ? "сохранён" : "не задан"}</small>
                <small>Изображения: {yn(p.vision)} · Инструменты: {yn(p.tools)} · В этом месяце: {p.tokens.toLocaleString("ru")} токенов (оценка), {p.spent.toFixed(2)}{p.budget > 0 ? ` из ${p.budget}` : ""}</small>
                <div className="row">
                  <button onClick={() => test(p.id)}>Проверить</button>
                  {p.kind !== "custom" && <button onClick={() => probe(p.id)}>Проверить vision и tools</button>}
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
                <option value="custom">Custom REST (свой запрос, без стриминга)</option>
              </select>
            </label>
            <label>Base URL<input value={edit.base_url} onChange={(e) => set("base_url", e.target.value)} /></label>
            {edit.kind === "custom" && (
              <>
                <label>Шаблон запроса (JSON, {"{{prompt}}"} и {"{{model}}"})<textarea value={edit.req_template} onChange={(e) => set("req_template", e.target.value)} rows={3} /></label>
                <label>Путь к тексту ответа<input value={edit.resp_path} onChange={(e) => set("resp_path", e.target.value)} placeholder="например choices.0.message.content" /></label>
                <small>Base URL — полный адрес запроса. Ответ приходит целиком, без потоковой печати.</small>
              </>
            )}
            <label>Модель<input value={edit.model} onChange={(e) => set("model", e.target.value)} placeholder="например gpt-4o-mini" /></label>
            <label>Запасные модели (через запятую; включаются, если основная не ответила)<input value={edit.fallbacks} onChange={(e) => set("fallbacks", e.target.value)} /></label>
            <label>API-ключ<input type="password" value={key} onChange={(e) => setKey(e.target.value)} placeholder={edit.has_key ? "сохранён (оставьте пустым, чтобы не менять)" : "вставьте ключ"} autoComplete="off" /></label>
            <label>Доп. заголовки (JSON)<input value={edit.headers} onChange={(e) => set("headers", e.target.value)} /></label>
            <label>Цена за 1 млн входных токенов<input type="number" min={0} value={edit.price_in} onChange={(e) => set("price_in", Number(e.target.value))} /></label>
            <label>Цена за 1 млн выходных токенов<input type="number" min={0} value={edit.price_out} onChange={(e) => set("price_out", Number(e.target.value))} /></label>
            <label>Бюджет на месяц (0 — без лимита)<input type="number" min={0} value={edit.budget} onChange={(e) => set("budget", Number(e.target.value))} /></label>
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
