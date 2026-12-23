import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Provider } from "./Providers";
import Preview from "./Preview";

type Line = { kind: string; text: string };
type Run = [number, number, string, string];
const LEVELS: [string, string][] = [
  ["assisted", "Помощник: подтверждаю каждое действие"],
  ["supervised", "Под контролем: безопасное само, важное с подтверждением"],
  ["autonomous", "Автономно: файлы проекта и разрешённые команды сами"],
];
/** A task handed over from the chat: AgentPanel picks it up when it opens (or at once if it is already open). */
export const handoff: { v: { task: string; game: boolean } | null } = { v: null };
/** Does the chat message ask to build something? Imperative "create/make ..." only, so questions stay in the chat. */
export function intentOf(text: string): "game" | "task" | null {
  const t = text.trim();
  if (t.length < 12 || t.endsWith("?") || t.startsWith("/")) return null;
  const make = "(?:подключись|создай|сделай|напиши|разработай|сгенерируй|построй|собери|смоделируй|нарисуй)";
  if (new RegExp(`${make}[^.!?\\n]{0,40}(?:игр|game)`, "i").test(t)) return "game";
  if (new RegExp(`${make}[^.!?\\n]{0,30}(?:3d|3д|модел|сайт|приложени|программ|скрипт|лендинг|бот|страниц|персонаж|анимаци)`, "i").test(t)) return "task";
  return null;
}
const LABEL: Record<string, string> = { say: "Агент", tool: "Инструмент", result: "Результат", error: "Ошибка", note: "Вы", start: "", status: "", done: "", plan: "" };

export function AgentPanel({ onChanged }: { onChanged?: () => void }) {
  const [task, setTask] = useState("");
  const [level, setLevel] = useState("supervised");
  const [prov, setProv] = useState("");
  const [effort, setEffort] = useState(3);
  const [providers, setProviders] = useState<Provider[]>([]);
  const [log, setLog] = useState<Line[]>([]);
  const [live, setLive] = useState("");
  const [plan, setPlan] = useState<[string, boolean][]>([]);
  const [busy, setBusy] = useState(false);
  const [paused, setPaused] = useState(false);
  const [note, setNote] = useState("");
  const [runs, setRuns] = useState<Run[]>([]);
  const [viewRun, setViewRun] = useState<number | null>(null);
  const [msg, setMsg] = useState<string | null>(null);
  const [pcLog, setPcLog] = useState<[number, string, string, boolean, boolean, string][]>([]);
  const cb = useRef(onChanged);
  cb.current = onChanged;
  const first = useRef("");
  const takeHandoff = () => {
    const h = handoff.v;
    if (!h || busyRef.current) return;
    handoff.v = null;
    setTask(h.task);
    void runRef.current(h.game, h.task, first.current || undefined);
  };
  const take = useRef(takeHandoff);
  take.current = takeHandoff;
  const busyRef = useRef(false);
  const runRef = useRef<(g: boolean, t: string, p?: string) => Promise<void>>(async () => undefined);

  const loadRuns = useCallback(() => invoke<Run[]>("agent_runs").then(setRuns).catch(() => undefined), []);
  useEffect(() => {
    void invoke<Provider[]>("provider_list").then((l) => {
      const ok = l.filter((p) => p.enabled && p.cloud_consent);
      setProviders(ok);
      // an API key is usually a stronger model than the local one; the user can still pick the local model here
      if (ok.length) setProv((o) => o || String(ok[0].id));
      first.current = ok.length ? String(ok[0].id) : "";
      take.current();
    });
    void invoke<[boolean, boolean, [string, boolean][]]>("agent_state").then(([r, p, pl]) => { setBusy(r); setPaused(p); setPlan(pl); });
    void loadRuns();
    const onHandoff = () => take.current();
    window.addEventListener("agent-handoff", onHandoff);
    const un = listen<{ run_id: number; kind: string; text: string }>("agent", (e) => {
      const { kind, text } = e.payload;
      if (kind === "plan") return setPlan(JSON.parse(text));
      if (kind === "partial") return setLive(text);
      setLive("");
      setLog((o) => (kind === "status" ? o.filter((x) => x.kind !== "status") : o).concat({ kind, text }));
      if (kind === "result") cb.current?.();
    });
    return () => {
      window.removeEventListener("agent-handoff", onHandoff);
      void un.then((f) => f());
    };
  }, [loadRuns]);

  const [game, setGame] = useState(false);
  const [pv, setPv] = useState(0);
  const run = async (asGame = false, text = task, pid?: string) => {
    if (asGame) {
      try {
        await invoke("game_new", { name: text });
      } catch (e) {
        return setMsg(String(e));
      }
    }
    setGame(asGame);
    setBusy(true);
    setPaused(false);
    setLog([]);
    setPlan([]);
    setViewRun(null);
    setMsg(null);
    let already = false;
    await invoke("agent_run", { task: asGame ? `Создай игру: ${text}` : text, autonomy: asGame ? "autonomous" : level, providerId: (pid ?? prov) ? Number(pid ?? prov) : null, effort: asGame ? Math.max(effort, 4) : effort, mode: asGame ? "game" : null }).catch((e) => {
      // a run that is already going keeps its STOP button
      already = String(e).includes("уже работает");
      setLog((o) => [...o, { kind: "error", text: String(e) }]);
    });
    if (already) return;
    setBusy(false);
    setPaused(false);
    await loadRuns();
    setPv((n) => n + 1);
    cb.current?.();
  };
  runRef.current = run;
  busyRef.current = busy;
  const reconfigure = (p: string, e: number) => {
    setProv(p);
    setEffort(e);
    if (busy) void invoke("agent_config", { providerId: p ? Number(p) : null, effort: e });
  };
  const open = async (id: number) => {
    setViewRun(id);
    setPlan([]);
    setLog((await invoke<[string, string][]>("agent_log", { runId: id })).map(([kind, text]) => ({ kind, text })));
  };
  const undo = async (id: number) => {
    if (!window.confirm("Отменить все изменения файлов, сделанные агентом в этом запуске?")) return;
    try {
      const n = await invoke<number>("agent_undo", { runId: id });
      setMsg(`Отменено изменений: ${n}`);
      cb.current?.();
    } catch (e) {
      setMsg(String(e));
    }
  };
  // reference photos and video frames go to refs/ of the project; the agent looks at them with the "look" tool
  const addRefs = async (files: FileList | null) => {
    if (!files?.length) return;
    const shot = (src: CanvasImageSource, w: number, h: number) => {
      const k = Math.min(1, 1024 / Math.max(w, h));
      const cv = document.createElement("canvas");
      cv.width = Math.round(w * k);
      cv.height = Math.round(h * k);
      cv.getContext("2d")?.drawImage(src, 0, 0, cv.width, cv.height);
      return cv.toDataURL("image/jpeg", 0.85);
    };
    const saved: string[] = [];
    try {
      for (const [i, f] of Array.from(files).entries()) {
        const base = f.name.replace(/\.[^.]+$/, "").replace(/[^\p{L}\p{N}_-]/gu, "").slice(0, 24) || "ref";
        const url = URL.createObjectURL(f);
        if (f.type.startsWith("video/")) {
          const v = document.createElement("video");
          v.muted = true;
          v.src = url;
          await new Promise((ok, no) => { v.onloadedmetadata = ok; v.onerror = () => no(new Error("Видео не открывается")); });
          const n = 8;
          for (let k = 0; k < n; k++) {
            v.currentTime = (v.duration * (k + 0.5)) / n;
            await new Promise((ok) => { v.onseeked = ok; });
            saved.push(await invoke<string>("agent_add_reference", { name: `${base}-${i + 1}-${k + 1}`, dataUrl: shot(v, v.videoWidth, v.videoHeight) }));
          }
        } else {
          const im = new Image();
          im.src = url;
          await im.decode();
          saved.push(await invoke<string>("agent_add_reference", { name: `${base}-${i + 1}`, dataUrl: shot(im, im.naturalWidth, im.naturalHeight) }));
        }
        URL.revokeObjectURL(url);
      }
      setMsg(`Референсы сохранены (${saved.length}): ${saved.slice(0, 3).join(", ")}${saved.length > 3 ? "…" : ""}. Агент посмотрит их сам. Нужна модель с поддержкой изображений (Gemini, GPT-4o, Claude; FreeLLMAPI подбирает сам).`);
    } catch (e) {
      setMsg(String(e));
    }
  };
  const lastRun = viewRun ?? (!busy && runs.length ? runs[0][0] : null);

  return (
    <div className="panel agent">
      <div className="row">
        <select value={level} disabled={busy} onChange={(e) => setLevel(e.target.value)} aria-label="Уровень автономности" title="Уровень автономности">
          {LEVELS.map(([v, t]) => <option key={v} value={v}>{t}</option>)}
        </select>
        <select value={prov} onChange={(e) => reconfigure(e.target.value, effort)} aria-label="Модель агента">
          <option value="">Локальная модель</option>
          {providers.map((p) => <option key={p.id} value={p.id}>{p.name} · {p.model} (облако)</option>)}
        </select>
        <select value={effort} onChange={(e) => reconfigure(prov, Number(e.target.value))} aria-label="AI Effort агента" title="AI Effort: чем выше, тем больше шагов (6 / 10 / 15 / 25 / 40)">
          {[1, 2, 3, 4, 5].map((n) => <option key={n} value={n}>Effort {n}</option>)}
        </select>
      </div>
      {plan.length > 0 && (
        <ol className="plan">{plan.map(([t, d], i) => <li key={i} className={d ? "done" : ""}>{d ? "✓ " : ""}{t}</li>)}</ol>
      )}
      <div className="out">
        {log.length === 0 && "Опишите задачу. Агент составит план, выберет инструменты (файлы проекта, команды, MCP, навыки, плагины), будет проверять результат и исправлять ошибки. Журнал сохраняется, изменения файлов можно отменить."}
        {log.map((l, i) => (l.kind === "status" || l.kind === "start" || l.kind === "done" ? <div key={i} className="alog"><small>{l.text}</small></div> : <div key={i} className={"alog " + l.kind}><small>{LABEL[l.kind]}</small><pre>{l.text}</pre></div>))}
        {live && <div className="alog say"><small>Агент пишет…</small><pre>{live.slice(-3000)}</pre></div>}
      </div>
      {msg && <div className="note" onClick={() => setMsg(null)}>{msg}</div>}
      {busy && (
        <div className="row">
          <input className="grow" value={note} onChange={(e) => setNote(e.target.value)} placeholder="Уточнить или изменить задачу на ходу" onKeyDown={(e) => { if (e.key === "Enter" && note.trim()) { void invoke("agent_note", { text: note.trim() }); setNote(""); } }} />
          <button onClick={() => { void invoke("agent_note", { text: note.trim() }); setNote(""); }} disabled={!note.trim()}>Отправить</button>
          <button onClick={() => { void invoke("agent_pause", { on: !paused }); setPaused(!paused); }}>{paused ? "Продолжить" : "Пауза"}</button>
          <button className="stop" onClick={() => void invoke("agent_stop")}>STOP</button>
        </div>
      )}
      {!busy && (
        <div className="row">
          <input className="grow" value={task} onChange={(e) => setTask(e.target.value)} placeholder="Задача, например: найди причину падения тестов и исправь" onKeyDown={(e) => e.key === "Enter" && task.trim() && void run()} />
          <button className="primary" disabled={!task.trim()} onClick={() => void run()}>Запустить</button>
          <label className="btn" title="Фото или видео для 3D-моделирования: видео режется на 8 кадров">
            Референсы
            <input type="file" accept="image/*,video/*" multiple hidden onChange={(e) => { void addRefs(e.target.files); e.target.value = ""; }} />
          </label>
          <button disabled={!task.trim()} onClick={() => void run(true)} title="Агент сам создаст папку проекта, напишет игру и покажет её здесь">Создать игру</button>
          {lastRun !== null && <button onClick={() => void undo(lastRun)} title="Отменить изменения файлов выбранного запуска">Отменить изменения</button>}
        </div>
      )}
      {!busy && (game ? pv > 0 : log.some((l) => l.kind === "tool" && l.text.includes("index.html"))) && (
        <div style={{ height: 420, display: "flex", flexDirection: "column" }}>
          <Preview key={pv} />
        </div>
      )}
      <details onToggle={(e) => (e.currentTarget as HTMLDetailsElement).open && void invoke<typeof pcLog>("pc_log").then(setPcLog)}>
        <summary>Журнал управления компьютером</summary>
        <div className="out">
          {pcLog.length === 0 && "Записей нет"}
          {pcLog.map(([ts, op, args, ok, done, res], i) => <div key={i}><small>{new Date(ts * 1000).toLocaleString("ru-RU", { dateStyle: "short", timeStyle: "short" })} · {op} · {ok ? (done ? "выполнено" : "ошибка") : "отклонено"}</small><pre>{args} → {res.slice(0, 200)}</pre></div>)}
        </div>
      </details>
      {runs.length > 0 && (
        <details>
          <summary>Журнал запусков ({runs.length})</summary>
          <div className="out">{runs.map(([id, ts, t, a]) => <div key={id} className={"hit" + (viewRun === id ? " on" : "")} onClick={() => void open(id)}>{new Date(ts * 1000).toLocaleString("ru-RU", { dateStyle: "short", timeStyle: "short" })} · {a} · {t.slice(0, 80)}</div>)}</div>
        </details>
      )}
    </div>
  );
}

export default function Agent({ onClose }: { onClose: () => void }) {
  return (
    <div className="modal">
      <div role="dialog" aria-modal="true" className="dialog code" style={{ gridTemplateRows: "auto 1fr" }}>
        <div className="row"><b>Автономный агент</b><button onClick={onClose}>Закрыть (агент продолжит работу)</button></div>
        <AgentPanel />
      </div>
    </div>
  );
}
