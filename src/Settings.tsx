import { listen } from "@tauri-apps/api/event";
import { canSpeak, speak, voiceCfg, voices } from "./voice";
import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Provider } from "./Providers";
import { getLang, setLang } from "./i18n";

const DEFAULT_ALLOW = "npm test\nnpm run build\ncargo test\ncargo check\npytest\npython -m pytest\ngit status\ngit diff\ngit log";

type Gpu = { name: string; util: number; vram_used_mb: number; vram_total_mb: number; temp_c: number | null };
type Res = { load: { cpu: number; ram_used_mb: number; ram_total_mb: number; cores: number; gpu: Gpu | null }; mode: string; running: boolean; model: string; idle_s: number; idle_limit_s: number };
const MODES: [string, string, string][] = [
  ["eco", "ECO", "половина ядер процессора, контекст до 4096, модель выгружается через 5 минут простоя"],
  ["balanced", "BALANCED", "параметры по умолчанию, выгрузка через 30 минут простоя"],
  ["performance", "PERFORMANCE", "все ядра, модель остаётся в памяти"],
];
function Resources() {
  const [r, setR] = useState<Res | null>(null);
  useEffect(() => {
    const t = () => void invoke<Res>("resource_state").then(setR);
    t();
    const i = setInterval(t, 2000);
    return () => clearInterval(i);
  }, []);
  const bar = (p: number) => <div style={{ background: "#8883", borderRadius: 4, height: 8 }}><div style={{ width: `${Math.min(100, p)}%`, height: 8, borderRadius: 4, background: p > 85 ? "#c44" : "#4a8" }} /></div>;
  if (!r) return null;
  const ramP = (r.load.ram_used_mb / Math.max(1, r.load.ram_total_mb)) * 100;
  return (
    <>
      <b>Ресурсы и режим производительности</b>
      <small>Процессор: {r.load.cpu.toFixed(0)}% ({r.load.cores} потоков)</small>{bar(r.load.cpu)}
      <small>Память: {(r.load.ram_used_mb / 1000).toFixed(1)} из {(r.load.ram_total_mb / 1000).toFixed(1)} ГБ</small>{bar(ramP)}
      {r.load.gpu ? (
        <>
          <small>Видеокарта {r.load.gpu.name}: загрузка {r.load.gpu.util}%{r.load.gpu.temp_c !== null ? `, ${r.load.gpu.temp_c} °C` : ""}; видеопамять {(r.load.gpu.vram_used_mb / 1024).toFixed(1)} из {(r.load.gpu.vram_total_mb / 1024).toFixed(1)} ГБ</small>{bar(r.load.gpu.util)}
        </>
      ) : <small>Видеокарта не показана: мониторинг работает только для NVIDIA с установленным драйвером.</small>}
      <small>{r.running ? `Модель в памяти: ${r.model}${r.idle_limit_s ? `, простой ${Math.floor(r.idle_s / 60)} мин из ${r.idle_limit_s / 60}` : ""}` : "Модель не загружена"}</small>
      <label>Режим
        <select value={r.mode} onChange={(e) => void invoke("setting_set", { key: "perf_mode", value: e.target.value }).then(() => invoke<Res>("resource_state").then(setR))}>
          {MODES.map(([v, n, d]) => <option key={v} value={v}>{n}: {d}</option>)}
        </select>
      </label>
      <small>Режим применяется при следующем запуске модели (потоки, контекст); выгрузка при простое работает сразу.</small>
    </>
  );
}

function Autostart() {
  const [on, setOn] = useState(false);
  const [err, setErr] = useState("");
  useEffect(() => { void invoke<boolean>("autostart_get").then(setOn).catch(() => {}); }, []);
  return (
    <section>
      <label className="check"><input type="checkbox" checked={on} onChange={(e) => { const v = e.target.checked; setErr(""); void invoke("autostart_set", { on: v }).then(() => setOn(v)).catch((x) => setErr(String(x))); }} /> Запускать вместе с Windows (в трее, окно скрыто)</label>
      <p className="hint">Иконка в трее всегда есть: щелчок открывает окно. Сочетание Ctrl+Alt+H тоже открывает окно.</p>
      {err && <p className="err">{err}</p>}
    </section>
  );
}

function Updates() {
  const [u, setU] = useState<{ runtime_installed: string | null; runtime_latest: string | null; models: [string, string, string][] } | null>(null);
  const [msg, setMsg] = useState("");
  const [busy, setBusy] = useState(false);
  const run = async (f: () => Promise<unknown>, ok: string) => {
    setBusy(true); setMsg("");
    try { await f(); setMsg(ok); setU(await invoke("update_check")); } catch (e) { setMsg(String(e)); }
    setBusy(false);
  };
  const [pin, setPin] = useState(false);
  useEffect(() => { void invoke<string>("setting_get", { key: "runtime_pin" }).then((v) => setPin(v === "1")); }, []);
  const newer = u?.runtime_latest && u.runtime_installed && u.runtime_latest !== u.runtime_installed;
  return (
    <>
      <b>Центр обновлений</b>
      <div className="row">
        <button disabled={busy} onClick={() => void run(async () => setU(await invoke("update_check")), "Проверено")}>{busy ? "…" : "Проверить обновления моделей и движка"}</button>
      </div>
      <label className="check"><input type="checkbox" checked={pin} onChange={(e) => { setPin(e.target.checked); void invoke("setting_set", { key: "runtime_pin", value: e.target.checked ? "1" : "0" }); }} /> Закрепить текущую версию движка (не обновлять, даже если вышла новая)</label>
      {u && (
        <>
          <small>Движок llama.cpp: установлен {u.runtime_installed ?? "версия неизвестна (установлен до появления центра обновлений)"}, последний {u.runtime_latest ?? "не удалось узнать"}</small>
          {!pin && (newer || (u.runtime_latest && !u.runtime_installed)) && (
            <button disabled={busy} onClick={() => window.confirm("Скачать новый llama.cpp? Если не получится, вернётся прежняя версия. Модель будет остановлена.") && void run(() => invoke("runtime_update"), "Движок обновлён")}>Обновить движок</button>
          )}
          {u.models.map(([id, name, st]) => (
            <div key={id} className="row">
              <span className="grow">{name}: {st}</span>
              {st === "есть обновление" && <button disabled={busy} onClick={() => window.confirm(`Удалить и заново скачать ${name}?`) && void run(async () => { await invoke("delete_model", { id }); await invoke("install_model", { id }); }, "Модель обновлена")}>Скачать заново</button>}
            </div>
          ))}
        </>
      )}
      {msg && <small className="note">{msg}</small>}
      <small>Проверка только читает GitHub и Hugging Face, ничего не скачивает. Обновление приложения делается кнопкой обновления вверху.</small>
    </>
  );
}

function Stt() {
  const [st, setSt] = useState<{ exe: boolean; models: [string, boolean, string][] } | null>(null);
  const [msg, setMsg] = useState("");
  const [busy, setBusy] = useState(false);
  const [pct, setPct] = useState(0);
  const load = () => void invoke<{ exe: boolean; models: [string, boolean, string][] }>("stt_status").then(setSt);
  useEffect(() => {
    load();
    const un = listen<{ done: number; total: number }>("progress", (e) => setPct(e.payload.total ? Math.round((e.payload.done / e.payload.total) * 100) : 0));
    return () => { void un.then((f) => f()); };
  }, []);
  const install = async (id: string, info: string) => {
    if (!window.confirm(`Скачать whisper.cpp с GitHub и модель Whisper с Hugging Face (${info})? Распознавание потом работает на этом ПК, звук никуда не отправляется.`)) return;
    setBusy(true); setMsg("");
    try { await invoke("stt_install", { model: id }); localStorage.setItem("stt_model", id); } catch (e) { setMsg(String(e)); }
    setBusy(false); load();
  };
  const cur = localStorage.getItem("stt_model") || "base";
  return (
    <>
      <b>Распознавание речи (Whisper)</b>
      {st?.models.map(([id, ok, info]) => (
        <div key={id} className="row">
          <span className="grow">{id}: {info} {ok && st.exe ? "· установлена" : ""}</span>
          {ok && st.exe ? <button disabled={cur === id} onClick={() => { localStorage.setItem("stt_model", id); load(); }}>{cur === id ? "Используется" : "Использовать"}</button>
            : <button disabled={busy} onClick={() => void install(id, info)}>{busy ? `${pct}%` : "Скачать"}</button>}
        </div>
      ))}
      <label>Язык речи
        <select defaultValue={localStorage.getItem("stt_lang") || "auto"} onChange={(e) => localStorage.setItem("stt_lang", e.target.value)}>
          <option value="auto">Определять автоматически</option><option value="ru">Русский</option><option value="en">English</option><option value="kk">Қазақша</option>
        </select>
      </label>
      {msg && <div className="err">{msg}</div>}
      <small>Кнопка 🎤 в чате записывает голос и вставляет текст в поле ввода. Запись обрабатывается локально.</small>
    </>
  );
}

const TABS: [string, string][] = [["general", "Общие"], ["voice", "Голос"], ["agent", "Агент"], ["system", "Система"]];

export default function Settings({ theme, setTheme, onClose }: { theme: string; setTheme: (t: string) => void; onClose: () => void }) {
  const [v, setV] = useState<Record<string, string>>({});
  const [providers, setProviders] = useState<Provider[]>([]);
  const [msg, setMsg] = useState<string | null>(null);
  const [tab, setTab] = useState("general");
  const [dirsCheck, setDirsCheck] = useState<[string, boolean][]>([]);

  useEffect(() => {
    void Promise.all(["default_effort", "default_length", "gpu_mode", "auto_cloud", "ctx_size", "agent_allow", "pc_dirs", "ai_titles"].map(async (k) => [k, await invoke<string>("setting_get", { key: k })] as const)).then((r) => setV(Object.fromEntries(r)));
    void invoke<Provider[]>("provider_list").then(setProviders);
    void invoke<string>("setting_get", { key: "pc_dirs" }).then((t) => invoke<[string, boolean][]>("pc_dirs_check", { text: t }).then(setDirsCheck));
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
      <div role="dialog" aria-modal="true" className="dialog settings" onClick={(e) => e.stopPropagation()}>
        <nav className="tabs">
          <b>Настройки</b>
          {TABS.map(([k, t]) => <button key={k} className={tab === k ? "on" : ""} onClick={() => setTab(k)}>{t}</button>)}
        </nav>
        <div className="pane">
        <div className="row"><b>{TABS.find(([k]) => k === tab)?.[1]}</b><button onClick={onClose}>Закрыть</button></div>
        {msg && <div className="err">{msg}</div>}
        <div className="form">
{tab === "general" && (
<>
          <label>Тема
            <select value={theme} onChange={(e) => setTheme(e.target.value)}>
              <option value="system">системная</option>
              <option value="light">светлая</option>
              <option value="dark">тёмная</option>
            </select>
          </label>
          <label>Язык интерфейса / Interface language
            <select defaultValue={getLang()} onChange={(e) => setLang(e.target.value === "en" ? "en" : "ru")}>
              <option value="ru">Русский</option><option value="en">English</option>
            </select>
          </label>
          <label>Масштаб интерфейса
            <select defaultValue={localStorage.getItem("ui_zoom") ?? "1"} onChange={(e) => { localStorage.setItem("ui_zoom", e.target.value); document.body.style.zoom = e.target.value; }}>
              <option value="0.9">90%</option><option value="1">100%</option><option value="1.1">110%</option><option value="1.25">125%</option><option value="1.5">150%</option>
            </select>
          </label>
          <label>Размер текста в чате: {localStorage.getItem("ui_font") ?? "15.5"} px
            <input type="range" min="13" max="19" step="0.5" defaultValue={localStorage.getItem("ui_font") ?? "15.5"} onChange={(e) => { localStorage.setItem("ui_font", e.target.value); document.documentElement.style.setProperty("--fs", e.target.value + "px"); }} />
          </label>
          <label>Ширина колонки чата: {localStorage.getItem("ui_col") ?? "760"} px
            <input type="range" min="560" max="1100" step="20" defaultValue={localStorage.getItem("ui_col") ?? "760"} onChange={(e) => { localStorage.setItem("ui_col", e.target.value); document.documentElement.style.setProperty("--col", e.target.value + "px"); }} />
          </label>
          <label>Усилие ИИ для новых чатов
            <select value={v.default_effort || "3"} onChange={(e) => void put("default_effort", e.target.value)}>
              {[1, 2, 3, 4, 5].map((n) => <option key={n} value={n}>{n}</option>)}
            </select>
          </label>
          <label className="check"><input type="checkbox" checked={v.ai_titles === "1"} onChange={(e) => void put("ai_titles", e.target.checked ? "1" : "0")} /> Названия чатов пишет модель (после первого ответа, чуть нагружает слабый ПК; только локальная модель)</label>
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
</>
)}
                    {tab === "voice" && canSpeak() && (
            <>
              <label>Голос для озвучивания ответов
                <select defaultValue={voiceCfg.name()} onChange={(e) => voiceCfg.set("voice_name", e.target.value)}>
                  <option value="">Выбирать по языку текста</option>
                  {voices().map((x) => <option key={x.name} value={x.name}>{x.name} ({x.lang})</option>)}
                </select>
              </label>
              <label>Скорость речи
                <input type="range" min="0.6" max="1.6" step="0.1" defaultValue={voiceCfg.rate()} onChange={(e) => voiceCfg.set("voice_rate", e.target.value)} />
              </label>
              <button onClick={() => speak("Проверка голоса. Hello, this is a voice test.")}>Проверить голос</button>
              <small>Используются голоса Windows на этом ПК, звук никуда не отправляется. Других голосов можно добавить в настройках Windows.</small>
            </>
          )}
          {tab === "system" && (<><Autostart /><Updates /><Resources /></>)}
          {tab === "voice" && <Stt />}
{tab === "agent" && (
<>
          <label>Команды, которые автономный агент выполняет сам
            <textarea rows={4} value={v.agent_allow || DEFAULT_ALLOW} onChange={(e) => setV({ ...v, agent_allow: e.target.value })} onBlur={(e) => void put("agent_allow", e.target.value)} />
          </label>
          <small>Одна команда в строке; подходит команда целиком или с аргументами. Цепочки (; && | &gt;) не разрешаются никогда. Работает только на уровне «Автономно».</small>
          <label>Папки для управления компьютером (агент работает только в них)
            <textarea rows={3} value={v.pc_dirs ?? ""} placeholder={"C:\\Users\\Я\\Documents\\Рабочее"} onChange={(e) => setV({ ...v, pc_dirs: e.target.value })} onBlur={(e) => { void put("pc_dirs", e.target.value); void invoke<[string, boolean][]>("pc_dirs_check", { text: e.target.value }).then(setDirsCheck); }} />
          </label>
          {dirsCheck.filter(([, ok]) => !ok).map(([p]) => <small key={p} className="err">Нет такой папки: {p}</small>)}
          <small>По одной в строке. Пока список пуст, агент не трогает файлы вне папки проекта. Файлы только перемещаются и копируются без перезаписи; «удаление» уносит в папку .nexus-trash внутри этой папки. Удаление и запуск программ или ссылок агент всегда подтверждает с вами.</small>
</>
)}
{tab === "general" && (
<>
          <label>Облако для сложных запросов в Auto Select
            <select value={v.auto_cloud ?? ""} onChange={(e) => void pickCloud(e.target.value)}>
              <option value="">Нет, только локально</option>
              {providers.filter((p) => p.enabled).map((p) => <option key={p.id} value={p.id}>{p.name} · {p.model}</option>)}
            </select>
          </label>
          <small>Простые запросы и всё остальное остаётся на этом компьютере.</small>
</>
)}
        </div>
        </div>
      </div>
    </div>
  );
}
