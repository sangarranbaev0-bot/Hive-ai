import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

type DbInfo = { schema_version: number; path: string };

export default function App() {
  const [db, setDb] = useState<DbInfo | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    invoke<DbInfo>("db_info").then(setDb).catch((e) => setError(String(e)));
  }, []);

  return (
    <main className="home">
      <h1>NEXUS AI</h1>
      <p className="sub">Локальная AI-платформа. Этап 1: каркас приложения.</p>
      <div className="status">
        {db && <span>База данных: v{db.schema_version} · {db.path}</span>}
        {error && <span className="err">База данных недоступна: {error}</span>}
        {!db && !error && <span>Загрузка…</span>}
      </div>
    </main>
  );
}
