import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Provider } from "./Providers";

const DEFAULT_ALLOW = "npm test\nnpm run build\ncargo test\ncargo check\npytest\npython -m pytest\ngit status\ngit diff\ngit log";

export default function Settings({ theme, setTheme, onClose }: { theme: string; setTheme: (t: string) => void; onClose: () => void }) {
  const [v, setV] = useState<Record<string, string>>({});
  const [providers, setProviders] = useState<Provider[]>([]);
  const [msg, setMsg] = useState<string | null>(null);

  useEffect(() => {
    void Promise.all(["default_effort", "default_length", "gpu_mode", "auto_cloud", "ctx_size", "agent_allow"].map(async (k) => [k, await invoke<string>("setting_get", { key: k })] as const)).then((r) => setV(Object.fromEntries(r)));
    void invoke<Provider[]>("provider_list").then(setProviders);
  }, []);

  const put = async (key: string, value: string) => {
    try {
      await invoke("setting_set", { key, value });
      setV((o) => ({ ...o, [key]: value }));
      setMsg(null);
    } catch (e) {
      setMsg(String(e));
    }
  };

  const pickCloud = async (value: string) => {
    const p = providers.find((x) => String(x.id) === value);
    if (p && !p.cloud_consent) {
      const host = new URL(p.base_url).host;
      if (!window.confirm(`Сложные запросы Auto Select будут отправляться на внешний сервис ${host}. Условия, цена и хранение данных зависят от провайдера. Продолжить?`)) return;
      await invoke("provider_consent", { id: p.id });
      setProviders(await invoke<Provider[]>("provider_list"));
    }
    await put("auto_cloud", value);
  };

  return (
    <div className="modal" onClick={onClose}>
      <div className="dialog" onClick={(e) => e.stopPropagation()}>
        <div className="row"><b>Настройки</b><button onClick={onClose}>Закрыть</button></div>
        {msg && <div className="err">{msg}</div>}
        <div className="form">
          <label>Тема
            <select value={theme} onChange={(e) => setTheme(e.target.value)}>
              <option value="system">системная</option>
              <option value="light">светлая</option>
              <option value="dark">тёмная</option>
            </select>
          </label>
          <label>Усилие ИИ для новых чатов
            <select value={v.default_effort || "3"} onChange={(e) => void put("default_effort", e.target.value)}>
              {[1, 2, 3, 4, 5].map((n) => <option key={n} value={n}>{n}</option>)}
            </select>
          </label>
          <label>Длина ответа для новых чатов
            <select value={v.default_length || "standard"} onChange={(e) => void put("default_length", e.target.value)}>
              <option value="short">Кратко</option>
              <option value="standard">Обычно</option>
              <option value="detailed">Подробно</option>
              <option value="max">Максимально</option>
            </select>
          </label>
          <label>Запуск модели
            <select value={v.gpu_mode || "auto"} onChange={(e) => void put("gpu_mode", e.target.value)}>
              <option value="auto">Автоматически (видеокарта, гибрид или процессор)</option>
              <option value="cpu">Только процессор</option>
            </select>
          </label>
          <small>Применится при следующем запуске модели.</small>
          <label>Размер контекста локальной модели
            <select value={v.ctx_size || "8192"} onChange={(e) => void put("ctx_size", e.target.value)}>
              {[2048, 4096, 8192, 16384, 32768].map((n) => <option key={n} value={n}>{n} токенов</option>)}
            </select>
          </label>
          <small>Больше контекст — длиннее память чата, но больше оперативной памяти. Старые сообщения, которые не влезли, не отправляются модели. Применится при следующем запуске модели.</small>
          <label>Команды, которые автономный агент выполняет сам
            <textarea rows={4} value={v.agent_allow || DEFAULT_ALLOW} onChange={(e) => setV({ ...v, agent_allow: e.target.value })} onBlur={(e) => void put("agent_allow", e.target.value)} />
          </label>
          <small>Одна команда в строке; подходит команда целиком или с аргументами. Цепочки (; && | &gt;) не разрешаются никогда. Работает только на уровне «Автономно».</small>
          <label>Облако для сложных запросов в Auto Select
            <select value={v.auto_cloud ?? ""} onChange={(e) => void pickCloud(e.target.value)}>
              <option value="">Нет, только локально</option>
              {providers.filter((p) => p.enabled).map((p) => <option key={p.id} value={p.id}>{p.name} · {p.model}</option>)}
            </select>
          </label>
          <small>Простые запросы и всё остальное остаётся на этом компьютере.</small>
        </div>
      </div>
    </div>
  );
}
