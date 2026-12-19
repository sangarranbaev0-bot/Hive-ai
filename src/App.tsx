import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import Chat from "./Chat";
import UpdateButton from "./UpdateButton";

export type Status = { installed: string[]; active: string | null; running: boolean };
type Model = { id: string; name: string; size_gb: number; ram_gb: number };
type Gpu = { name: string; vram_mb: number | null };
type Hw = { cpu: string; cores: number; ram_gb: number; free_disk_gb: number; avx2: boolean; gpu: Gpu | null; class: string };
type Setup = { hw: Hw; models: Model[]; recommended: string };

function applyTheme(t: string) {
  if (t === "system") document.documentElement.removeAttribute("data-theme");
  else document.documentElement.dataset.theme = t;
}

export default function App() {
  const [status, setStatus] = useState<Status | null>(null);
  const [theme, setTheme] = useState(() => localStorage.getItem("theme") ?? "system");

  useEffect(() => {
    applyTheme(theme);
    localStorage.setItem("theme", theme);
  }, [theme]);

  const refresh = useCallback(() => invoke<Status>("status").then(setStatus), []);
  useEffect(() => {
    void refresh();
  }, [refresh]);

  if (!status) return <main className="center">Загрузка…</main>;
  const ready = status.active && status.installed.includes(status.active);
  return ready ? (
    <Chat theme={theme} setTheme={setTheme} />
  ) : (
    <Onboarding onDone={refresh} />
  );
}

function Onboarding({ onDone }: { onDone: () => void }) {
  const [info, setInfo] = useState<Setup | null>(null);
  const [pick, setPick] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [prog, setProg] = useState<{ label: string; done: number; total: number } | null>(null);

  useEffect(() => {
    invoke<Setup>("setup_info").then((s) => {
      setInfo(s);
      setPick(s.recommended);
    }).catch((e) => setError(String(e)));
    const un = listen<{ label: string; done: number; total: number }>("progress", (e) => setProg(e.payload));
    return () => void un.then((f) => f());
  }, []);

  const install = async () => {
    setBusy(true);
    setError(null);
    try {
      await invoke("install_model", { id: pick });
      onDone();
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };

  if (!info) return <main className="center">{error ?? "Определяю оборудование…"}</main>;
  const { hw } = info;
  const chosen = info.models.find((m) => m.id === pick);
  const pct = prog && prog.total ? Math.round((prog.done / prog.total) * 100) : 0;
  return (
    <main className="onboard">
      <h1>NEXUS AI</h1>
      <h2>Первая настройка</h2>
      <UpdateButton />
      <section className="card">
        <b>Ваш компьютер: класс {hw.class}</b>
        <div>Процессор: {hw.cpu} ({hw.cores} ядер{hw.avx2 ? ", AVX2" : ", без AVX2"})</div>
        <div>Память: {hw.ram_gb.toFixed(1)} ГБ · свободно на диске: {hw.free_disk_gb.toFixed(0)} ГБ</div>
        <div>
          Видеокарта:{" "}
          {hw.gpu ? `${hw.gpu.name}${hw.gpu.vram_mb ? `, ${(hw.gpu.vram_mb / 1024).toFixed(0)} ГБ` : ""}` : "не найдена, будет работать процессор"}
        </div>
      </section>
      <section className="card">
        <b>Выберите нейросеть</b>
        {info.models.map((m) => (
          <label key={m.id} className="opt">
            <input type="radio" checked={pick === m.id} disabled={busy} onChange={() => setPick(m.id)} />
            <span>
              {m.name} · ≈{m.size_gb} ГБ, нужно ≈{m.ram_gb} ГБ памяти{m.id === info.recommended && " · рекомендуется"}
            </span>
          </label>
        ))}
        <small>
          Скорость зависит от вашего оборудования и на слабых ПК будет небольшой. Будут скачаны: движок llama.cpp и
          выбранная модель, всего примерно {chosen ? (chosen.size_gb + 0.1).toFixed(1) : "?"} ГБ.
        </small>
      </section>
      {busy ? (
        <div className="card">
          <div>{prog ? `Скачивание: ${prog.label} — ${pct}%` : "Подготовка…"}</div>
          <progress value={pct} max={100} />
        </div>
      ) : (
        <button className="primary" onClick={install}>Скачать и установить</button>
      )}
      {error && <div className="err">{error}</div>}
    </main>
  );
}
