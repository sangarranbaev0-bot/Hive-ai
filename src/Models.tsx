import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Status } from "./App";

type Model = { id: string; name: string; size_gb: number; ram_gb: number };

export default function Models({ onClose }: { onClose: () => void }) {
  const [list, setList] = useState<Model[]>([]);
  const [st, setSt] = useState<Status | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [pct, setPct] = useState(0);
  const [err, setErr] = useState<string | null>(null);

  const load = useCallback(async () => {
    setList(await invoke<Model[]>("catalog"));
    setSt(await invoke<Status>("status"));
  }, []);
  useEffect(() => {
    void load();
    const un = listen<{ done: number; total: number }>("progress", (e) => setPct(e.payload.total ? Math.round((e.payload.done / e.payload.total) * 100) : 0));
    return () => void un.then((f) => f());
  }, [load]);

  const run = async (id: string, cmd: string, ask?: string) => {
    if (ask && !window.confirm(ask)) return;
    setBusy(id);
    setErr(null);
    setPct(0);
    try {
      await invoke(cmd, { id });
    } catch (e) {
      setErr(String(e));
    }
    setBusy(null);
    await load();
  };

  return (
    <div className="modal" onClick={onClose}>
      <div className="dialog" onClick={(e) => e.stopPropagation()}>
        <h2>Модели</h2>
        {list.map((m) => {
          const have = st?.installed.includes(m.id);
          const on = st?.active === m.id;
          return (
            <div className="card" key={m.id}>
              <b>{m.name}</b> {on && "· основная"}
              <div>Файл {m.size_gb} ГБ, нужно ~{m.ram_gb} ГБ ОЗУ</div>
              {busy === m.id ? <div>Подождите… {pct ? pct + "%" : ""}</div> : have ? (
                <>
                  {!on && <button onClick={() => void run(m.id, "activate_model")}>Сделать основной</button>}
                  <button onClick={() => void run(m.id, "delete_model", `Удалить ${m.name} с диска?`)}>Удалить</button>
                </>
              ) : (
                <button className="primary" disabled={busy !== null} onClick={() => void run(m.id, "install_model", `Скачать ${m.name} (${m.size_gb} ГБ) с Hugging Face?`)}>Скачать</button>
              )}
            </div>
          );
        })}
        {err && <div className="err">{err}</div>}
        <button onClick={onClose}>Закрыть</button>
      </div>
    </div>
  );
}
