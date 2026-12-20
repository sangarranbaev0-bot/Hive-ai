import { useEffect, useState } from "react";
import { check, Update } from "@tauri-apps/plugin-updater";

export default function UpdateButton({ onUpdate }: { onUpdate?: (has: boolean) => void }) {
  const [text, setText] = useState("Проверить обновления");
  const [upd, setUpd] = useState<Update | null>(null);
  const [busy, setBusy] = useState(false);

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
        await upd.downloadAndInstall((e) => {
          if (e.event === "Started") total = e.data.contentLength ?? 0;
          if (e.event === "Progress") {
            done += e.data.chunkLength;
            setText(total ? `Загрузка ${Math.round((done / total) * 100)}%` : "Загрузка…");
          }
          if (e.event === "Finished") setText("Устанавливаю, приложение перезапустится…");
        });
      }
    } catch (e) {
      setText("Ошибка: " + String(e).slice(0, 80));
      setUpd(null);
    }
    setBusy(false);
  };

  return <button className={upd ? "upd" : ""} disabled={busy} onClick={run} title="Обновление приложения NEXUS AI">{text}</button>;
}
