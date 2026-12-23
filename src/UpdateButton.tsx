import { useEffect, useState } from "react";
import { check, Update } from "@tauri-apps/plugin-updater";

export default function UpdateButton({ onUpdate }: { onUpdate?: (has: boolean) => void }) {
  const [text, setText] = useState("Проверить обновления");
  const [upd, setUpd] = useState<Update | null>(null);
  const [busy, setBusy] = useState(false);
  // own update screen instead of the installer's window: download, install, restart
  const [ov, setOv] = useState<{ pct: number | null; phase: string } | null>(null);

  // Silent check at startup; installing always needs a click.
  useEffect(() => {
    check().then((u) => {
      if (u) {
        setUpd(u);
        onUpdate?.(true);
        setText(`Обновить до ${u.version}`);
      }
    }).catch(() => {});
  }, []);

  const run = async () => {
    setBusy(true);
    try {
      if (!upd) {
        setText("Проверяю…");
        const u = await check();
        setUpd(u);
        onUpdate?.(!!u);
        setText(u ? `Обновить до ${u.version}` : "Установлена последняя версия");
      } else {
        let total = 0, done = 0;
        setOv({ pct: 0, phase: `Загружаю Hive-ai ${upd.version}` });
        await upd.downloadAndInstall((e) => {
          if (e.event === "Started") total = e.data.contentLength ?? 0;
          if (e.event === "Progress") {
            done += e.data.chunkLength;
            const pct = total ? Math.round((done / total) * 100) : null;
            setText(pct !== null ? `Загрузка ${pct}%` : "Загрузка…");
            setOv({ pct, phase: `Загружаю Hive-ai ${upd.version}` });
          }
          if (e.event === "Finished") {
            setText("Устанавливаю, приложение перезапустится…");
            setOv({ pct: null, phase: "Устанавливаю. Hive-ai сам запустится через несколько секунд" });
          }
        });
      }
    } catch (e) {
      setText("Ошибка: " + String(e).slice(0, 80));
      setUpd(null);
      setOv(null);
    }
    setBusy(false);
  };

  return (
    <>
      <button className={upd ? "upd" : ""} disabled={busy} onClick={run} title="Обновление приложения Hive-ai">{text}</button>
      {ov && (
        <div className="upd-screen" role="alertdialog" aria-live="polite">
          <div className="upd-card">
            <svg width="76" height="64" viewBox="0 0 76 64" aria-hidden="true">
              <polygon points="38,6 55,16 55,36 38,46 21,36 21,16" fill="#f2b134" />
              <polygon points="10,26 27,36 27,56 10,66 -7,56 -7,36" fill="none" stroke="#f2b134" strokeOpacity=".6" strokeWidth="2" transform="translate(0,-6)" />
              <polygon points="66,26 83,36 83,56 66,66 49,56 49,36" fill="none" stroke="#f2b134" strokeOpacity=".6" strokeWidth="2" transform="translate(0,-6)" />
            </svg>
            <h2>Обновление</h2>
            <p>{ov.phase}</p>
            <div className={"upd-bar" + (ov.pct === null ? " busy" : "")}><i style={{ width: ov.pct === null ? "35%" : ov.pct + "%" }} /></div>
          </div>
        </div>
      )}
    </>
  );
}
