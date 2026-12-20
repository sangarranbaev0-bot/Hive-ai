import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

type Project = { id: number; name: string; description: string; root: string; memory: string; chats: number; open_tasks: number };
type Task = { id: number; text: string; done: boolean };
type Run = [number, number, string, string];

export default function Projects({ onClose }: { onClose: () => void }) {
  const [list, setList] = useState<Project[]>([]);
  const [sel, setSel] = useState<number | null>(null);
  const [f, setF] = useState({ name: "", description: "", root: "", memory: "" });
  const [tasks, setTasks] = useState<Task[]>([]);
  const [runs, setRuns] = useState<Run[]>([]);
  const [t, setT] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const [active, setActive] = useState<number | null>(null);

  const load = useCallback(async () => {
    setList(await invoke<Project[]>("project_list"));
    setActive(await invoke<number | null>("project_active"));
  }, []);
  useEffect(() => { void load(); }, [load]);

  const choose = async (p: Project | null) => {
    setSel(p?.id ?? null);
    setF(p ? { name: p.name, description: p.description, root: p.root, memory: p.memory } : { name: "", description: "", root: "", memory: "" });
    setTasks(p ? await invoke<Task[]>("project_tasks", { id: p.id }) : []);
    setRuns(p && p.root ? await invoke<Run[]>("project_runs", { id: p.id }) : []);
    setErr(null);
  };
  const save = async () => {
    try {
      const id = await invoke<number>("project_save", { id: sel, ...f });
      await load();
      setSel(id);
      setErr(null);
    } catch (e) {
      setErr(String(e));
    }
  };
  const reloadTasks = async () => sel !== null && setTasks(await invoke<Task[]>("project_tasks", { id: sel }));
  const act = (p: () => Promise<unknown>) => p().then(() => { setErr(null); }).catch((e) => setErr(String(e)));

  return (
    <div className="modal" onClick={onClose}>
      <div role="dialog" aria-modal="true" className="dialog wide" onClick={(e) => e.stopPropagation()}>
        <div className="row"><b>Проекты</b><button onClick={onClose}>Закрыть</button></div>
        <small>Проект объединяет чаты, папку с файлами, заметки (память проекта) и задачи. Модель видит только заметки и задачи открытого проекта, контексты разных проектов не смешиваются.</small>
        {err && <div className="err">{err}</div>}
        <div className="pj">
          <div className="pjl">
            <button onClick={() => void choose(null)}>+ Новый проект</button>
            {list.map((p) => (
              <div key={p.id} className={"hit" + (sel === p.id ? " on" : "")} onClick={() => void choose(p)}>
                {active === p.id && "● "}{p.name}<br /><small>чатов: {p.chats} · задач: {p.open_tasks}</small>
              </div>
            ))}
          </div>
          <div className="form">
            <label>Название<input value={f.name} onChange={(e) => setF({ ...f, name: e.target.value })} /></label>
            <label>Описание<textarea rows={2} value={f.description} onChange={(e) => setF({ ...f, description: e.target.value })} /></label>
            <label>Папка проекта (для редактора и агента)<input value={f.root} onChange={(e) => setF({ ...f, root: e.target.value })} placeholder="C:\Проекты\сайт" /></label>
            <label>Заметки проекта (память, их видит модель)<textarea rows={5} value={f.memory} onChange={(e) => setF({ ...f, memory: e.target.value })} /></label>
            <div className="row">
              <button className="primary" disabled={!f.name.trim()} onClick={() => void save()}>Сохранить</button>
              {sel !== null && <button onClick={() => void act(async () => { await invoke("project_open", { id: sel }); await load(); })}>{active === sel ? "Проект открыт" : "Открыть проект"}</button>}
              {sel !== null && <button onClick={() => window.confirm("Удалить проект вместе с заметками и задачами? Чаты останутся, но выйдут из проекта.") && void act(async () => { await invoke("project_delete", { id: sel }); await choose(null); await load(); })}>Удалить</button>}
            </div>
            {sel !== null && (
              <>
                <b>Задачи</b>
                {tasks.map((k) => (
                  <label key={k.id} className="check">
                    <input type="checkbox" checked={k.done} onChange={(e) => void act(async () => { await invoke("project_task_set", { id: k.id, done: e.target.checked }); await reloadTasks(); await load(); })} />
                    <span style={k.done ? { textDecoration: "line-through", opacity: 0.6 } : undefined}> {k.text}</span>{" "}
                    <button onClick={() => void act(async () => { await invoke("project_task_delete", { id: k.id }); await reloadTasks(); await load(); })}>×</button>
                  </label>
                ))}
                <div className="row">
                  <input className="grow" value={t} onChange={(e) => setT(e.target.value)} placeholder="Новая задача" onKeyDown={(e) => e.key === "Enter" && t.trim() && void act(async () => { await invoke("project_task_add", { id: sel, text: t }); setT(""); await reloadTasks(); await load(); })} />
                  <button disabled={!t.trim()} onClick={() => void act(async () => { await invoke("project_task_add", { id: sel, text: t }); setT(""); await reloadTasks(); await load(); })}>Добавить</button>
                </div>
                {runs.length > 0 && (
                  <>
                    <b>Результаты работы агентов</b>
                    {runs.map(([id, ts, task, a]) => <small key={id}>{new Date(ts * 1000).toLocaleString("ru-RU", { dateStyle: "short", timeStyle: "short" })} · {a} · {task.slice(0, 90)}</small>)}
                    <small>Подробный журнал и отмена изменений — в окне «Автономный агент».</small>
                  </>
                )}
              </>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
