import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

type Entry = { id: number; kind: string; text: string; created: number };
const KINDS: [string, string][] = [["preference", "Предпочтение"], ["style", "Стиль общения"], ["instruction", "Инструкция"], ["project", "Рабочий контекст"], ["other", "Другое"]];

export default function Memory({ onClose, onCleared }: { onClose: () => void; onCleared: () => void }) {
  const [on, setOn] = useState(false);
  const [list, setList] = useState<Entry[]>([]);
  const [kind, setKind] = useState("preference");
  const [text, setText] = useState("");
  const [edit, setEdit] = useState<number | null>(null);
  const [msg, setMsg] = useState<string | null>(null);

  const load = useCallback(async () => {
    const [o, l] = await invoke<[boolean, Entry[]]>("memory_list");
    setOn(o);
    setList(l);
  }, []);
  useEffect(() => { void load(); }, [load]);
  const act = (f: () => Promise<unknown>) => f().then(() => { setMsg(null); return load(); }).catch((e) => setMsg(String(e)));

  return (
    <div className="modal" onClick={onClose}>
      <div role="dialog" aria-modal="true" className="dialog" onClick={(e) => e.stopPropagation()}>
        <div className="row"><b>Память</b><button onClick={onClose}>Закрыть</button></div>
        <small>Здесь только то, что вы записали сами: ничего не сохраняется автоматически. Когда память включена, записи добавляются к каждому вашему запросу к модели, в том числе к облачной. Не записывайте пароли и другие секреты.</small>
        <label className="check"><input type="checkbox" checked={on} onChange={(e) => void act(() => invoke("memory_enable", { on: e.target.checked }))} /> Память включена</label>
        {msg && <div className="err">{msg}</div>}
        <div className="row">
          <select value={kind} onChange={(e) => setKind(e.target.value)}>{KINDS.map(([v, t]) => <option key={v} value={v}>{t}</option>)}</select>
          <input className="grow" value={text} onChange={(e) => setText(e.target.value)} placeholder="Например: отвечай коротко и без вступлений" onKeyDown={(e) => e.key === "Enter" && text.trim() && void act(async () => { await invoke("memory_save", { id: edit, kind, text }); setText(""); setEdit(null); })} />
          <button className="primary" disabled={!text.trim()} onClick={() => void act(async () => { await invoke("memory_save", { id: edit, kind, text }); setText(""); setEdit(null); })}>{edit === null ? "Запомнить" : "Сохранить"}</button>
        </div>
        <div className="out">
          {list.length === 0 && "Записей нет"}
          {list.map((e) => (
            <div key={e.id} className="hit">
              <small>{KINDS.find((k) => k[0] === e.kind)?.[1]}</small> {e.text}{" "}
              <button onClick={() => { setEdit(e.id); setKind(e.kind); setText(e.text); }}>Изменить</button>
              <button onClick={() => void act(() => invoke("memory_delete", { id: e.id }))}>×</button>
            </div>
          ))}
        </div>
        <div className="row">
          <button onClick={() => void act(async () => { const [p] = await invoke<[string, string]>("memory_export"); setMsg(`Сохранено в файл ${p}`); })}>Экспорт</button>
          <button onClick={() => window.confirm("Стереть всю память?") && void act(() => invoke("memory_clear"))}>Стереть память</button>
          <button onClick={() => window.confirm("Удалить ВСЕ чаты со всеми сообщениями? Проекты, память и документы останутся.") && void act(async () => { const n = await invoke<number>("chats_clear_all"); setMsg(`Удалено чатов: ${n}`); onCleared(); })}>Очистить историю чатов</button>
        </div>
      </div>
    </div>
  );
}
