import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

type Target = { id: string; label: string; kind: string; note: string };
type Sum = {
  run_id: number; ts: number; kind: string; target: string; label: string; passed: number; total: number; errors: number;
  by_cat: Record<string, [number, number]>; tps: number | null; ttft_ms: number | null; total_ms: number; cost: number; ram_mb: number | null;
};
type Rec = { title: string; label: string; why: string };
const CATS: [string, string][] = [
  ["general", "Знания"], ["reasoning", "Логика"], ["math", "Математика"], ["coding", "Код"],
  ["instructions", "Инструкции"], ["document", "Документ"], ["context", "Контекст"], ["speed", "Длинный ответ"],
];
const date = (t: number) => new Date(t * 1000).toLocaleString("ru-RU", { dateStyle: "short", timeStyle: "short" });
const pct = (s: Sum) => Math.round((s.passed / Math.max(s.total, 1)) * 100);

export default function Benchmark({ onClose }: { onClose: () => void }) {
  const [targets, setTargets] = useState<Target[]>([]);
  const [chosen, setChosen] = useState<string[]>([]);
  const [hist, setHist] = useState<Sum[]>([]);
  const [recs, setRecs] = useState<Rec[]>([]);
  const [busy, setBusy] = useState(false);
  const [text, setText] = useState("");
  const [err, setErr] = useState<string | null>(null);

  const load = useCallback(async () => {
    const [h, r] = await invoke<[Sum[], Rec[]]>("bench_history");
    setHist(h);
    setRecs(r);
  }, []);
  useEffect(() => {
    void invoke<Target[]>("bench_targets").then(setTargets);
    void load();
    const un = listen<{ text: string }>("bench-progress", (e) => setText(e.payload.text));
    return () => void un.then((f) => f());
  }, [load]);

  const run = async () => {
    if (chosen.some((c) => c.startsWith("cloud:")) && !window.confirm("Тест отправит провайдеру фиксированные короткие задания. Это спишет токены с вашего счёта. Продолжить?")) return;
    setBusy(true);
    setErr(null);
    try {
      await invoke("bench_run", { targets: chosen });
    } catch (e) {
      setErr(String(e));
    }
    setBusy(false);
    await load();
  };

  // newest run per model for the table, older runs of the same model for comparison
  const latest = hist.filter((s, i) => hist.findIndex((x) => x.target === s.target) === i);
  const prev = (s: Sum) => hist.find((x) => x.target === s.target && x.run_id < s.run_id);

  return (
    <div className="modal" onClick={busy ? undefined : onClose}>
      <div role="dialog" aria-modal="true" className="dialog wide" onClick={(e) => e.stopPropagation()}>
        <div className="row"><b>Model Benchmark</b><button disabled={busy} onClick={onClose}>Закрыть</button></div>
        <small>
          16 фиксированных заданий с автоматической проверкой: знания, логика, математика, чтение кода, инструкции, документ, длинный контекст.
          Одинаковые условия для всех (температура 0, до 300 токенов). Не измеряются: видеопамять, нагрузка CPU/GPU, качество письма и зрение.
          Тест запускается только вами и занимает несколько минут на модель.
        </small>
        {err && <div className="err">{err}</div>}
        <div className="form">
          {targets.map((t) => (
            <label key={t.id} className="check" title={t.note}>
              <input type="checkbox" disabled={busy || t.note.startsWith("недоступно")} checked={chosen.includes(t.id)} onChange={(e) => setChosen(e.target.checked ? [...chosen, t.id] : chosen.filter((x) => x !== t.id))} />
              {t.label} <small>· {t.note}</small>
            </label>
          ))}
          {targets.length === 0 && <small>Нет установленных моделей и подключённых API.</small>}
        </div>
        <div className="row">
          {busy ? <button onClick={() => void invoke("bench_stop")}>Остановить</button> : <button className="primary" disabled={chosen.length === 0} onClick={() => void run()}>Запустить тест ({chosen.length})</button>}
          <small>{text}</small>
        </div>
        {recs.length > 0 && (
          <div>
            <b>Рекомендации по результатам тестов</b>
            <ul className="recs">{recs.map((r) => <li key={r.title}><b>{r.title}:</b> {r.label} <small>— {r.why}</small></li>)}</ul>
            <small>Основано на одном прогоне небольшого набора заданий: это ориентир, а не рейтинг. Повторите тест для надёжности.</small>
          </div>
        )}
        {latest.length > 0 && (
          <div className="scroll">
            <table className="bench">
              <thead>
                <tr><th>Модель</th><th>Итог</th>{CATS.map(([, n]) => <th key={n}>{n}</th>)}<th>ток/с</th><th>1-й токен</th><th>Время</th><th>ОЗУ</th><th>Цена</th><th>Дата</th></tr>
              </thead>
              <tbody>
                {latest.map((s) => {
                  const p = prev(s);
                  const d = p ? pct(s) - pct(p) : null;
                  return (
                    <tr key={s.target}>
                      <td>{s.label}<br /><small>{s.kind === "local" ? "локально" : "облако"}{s.errors > 0 && ` · ошибок: ${s.errors}`}</small></td>
                      <td>
                        <div className="bar"><i style={{ width: `${pct(s)}%` }} /></div>
                        {s.passed}/{s.total} · {pct(s)}%{d !== null && <small className={d >= 0 ? "up" : "down"}> {d >= 0 ? "+" : ""}{d} п.п.</small>}
                      </td>
                      {CATS.map(([k]) => <td key={k}>{s.by_cat[k] ? `${s.by_cat[k][0]}/${s.by_cat[k][1]}` : "—"}</td>)}
                      <td>{s.tps?.toFixed(1) ?? "—"}</td>
                      <td>{s.ttft_ms !== null ? `${(s.ttft_ms / 1000).toFixed(1)} с` : "—"}</td>
                      <td>{(s.total_ms / 1000).toFixed(0)} с</td>
                      <td>{s.ram_mb ? `${(s.ram_mb / 1000).toFixed(1)} ГБ` : "—"}</td>
                      <td>{s.kind === "cloud" ? `${s.cost.toFixed(4)} $` : "0"}</td>
                      <td>{date(s.ts)}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
            <small>ОЗУ — занято во всей системе после ответа, не только моделью. Цена облака — оценка по ~4 символа на токен. «п.п.» — изменение относительно предыдущего прогона этой модели.</small>
          </div>
        )}
        {hist.length > latest.length && (
          <details>
            <summary>История прогонов ({hist.length})</summary>
            <ul>{hist.map((s) => <li key={s.run_id + s.target}>{date(s.ts)} · {s.label}: {s.passed}/{s.total}{s.tps ? `, ${s.tps.toFixed(1)} ток/с` : ""}</li>)}</ul>
          </details>
        )}
        {hist.length > 0 && <button disabled={busy} onClick={() => window.confirm("Удалить всю историю тестов?") && void invoke("bench_clear").then(load)}>Очистить историю</button>}
      </div>
    </div>
  );
}
