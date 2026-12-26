// Browser smoke test of the interface with a fake Tauri backend. Run: npm run build && node tests/ui-smoke.mjs
// Uses Chrome from CHROME_PATH or the installed "chrome" channel. Exits 1 on the first failed check.
import { chromium } from "playwright-core";
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";

const PORT = 4173;
const server = spawn("npx", ["vite", "preview", "--port", String(PORT), "--strictPort"], { shell: true, stdio: "ignore" });
const stop = () => { try { server.kill(); } catch { /* already gone */ } if (process.platform === "win32") spawn("taskkill", ["/pid", String(server.pid), "/T", "/F"], { shell: true }); };
let failed = 0;
const check = (ok, name) => { console.log((ok ? "ok   " : "FAIL ") + name); if (!ok) failed++; };

try {
  for (let i = 0; i < 40; i++) { try { if ((await fetch(`http://localhost:${PORT}/`)).ok) break; } catch { /* not up yet */ } await new Promise((r) => setTimeout(r, 500)); }
  const browser = await chromium.launch(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH, args: ["--no-sandbox"] } : { channel: "chrome" });
  const page = await browser.newPage({ viewport: { width: 1300, height: 800 }, colorScheme: "dark" });
  const errors = [];
  page.on("pageerror", (e) => { if (!String(e).includes("unregisterListener")) errors.push(String(e)); });
  await page.addInitScript(readFileSync(new URL("./tauri-mock.js", import.meta.url), "utf8"));
  await page.goto(`http://localhost:${PORT}/`);
  await page.waitForSelector(".hello", { timeout: 15000 });

  check(await page.locator(".hello").innerText() === "Чем могу помочь?", "пустой чат с приветствием");
  check((await page.locator(".grp").allInnerTexts()).join("|").includes("Закреплённые|Сегодня|Вчера"), "чаты сгруппированы по датам");
  check(await page.locator(".suggest button").count() === 4, "четыре подсказки");

  await page.keyboard.press("Control+k");
  check(await page.evaluate(() => document.activeElement?.className === "search"), "Ctrl+K открывает поиск");

  await page.locator(".item").first().click();
  await page.waitForSelector(".msg.assistant");
  check(await page.locator(".msg.assistant table td").count() === 2 && await page.locator(".msg.assistant td b").count() === 1, "Markdown: таблица с выделением в ячейке");
  check(await page.locator('.msg.assistant a[href="https://example.com"]').count() === 1 && await page.locator('.msg.assistant a[href^="javascript"]').count() === 0, "Markdown: ссылка http есть, javascript: нет");
  await page.click(".toprow .primary");
  await page.fill(".composer textarea", "черновик");
  await page.reload();
  await page.waitForSelector(".composer textarea");
  check(await page.inputValue(".composer textarea") === "черновик", "черновик переживает перезапуск");

  await page.click(".acct summary");
  await page.click(".acct >> text=Настройки");
  await page.waitForSelector(".settings .tabs");
  check(await page.locator(".settings .tabs button").count() === 4, "в настройках четыре вкладки");
  await page.click(".settings .tabs >> text=Система");
  check(await page.locator("text=Центр обновлений").count() === 1, "вкладка «Система» показывает центр обновлений");
  // live switch from Settings, both ways
  await page.click(".settings .tabs >> text=Общие");
  await page.selectOption("label:has-text('Interface language') select", "en");
  check(await page.locator(".settings .tabs button").first().innerText() === "General", "переключение языка на лету: вкладка General");
  await page.selectOption("label:has-text('Interface language') select", "ru");
  check(await page.locator(".settings .tabs button").first().innerText() === "Общие", "переключение обратно на лету: вкладка Общие");
  await page.click("text=Закрыть");

  // a new chat keeps the sent message and the indicator on screen while the answer is loading
  await page.click(".toprow .primary");
  await page.fill(".composer textarea", "долгий вопрос");
  await page.keyboard.press("Enter");
  await page.waitForTimeout(500);
  check(await page.locator(".msg.user").count() === 1 && await page.locator(".msg.assistant .typing").count() === 1, "новый чат: сообщение и индикатор видны, пока модель отвечает");
  await page.reload();
  await page.waitForSelector(".composer textarea");

  // "make a game" in the plain chat goes to the agent; a question stays in the chat
  await page.click(".toprow .primary");
  await page.fill(".composer textarea", "Создай игру про змейку с рекордами");
  await page.keyboard.press("Enter");
  await page.waitForSelector("text=Передал задачу агенту", { timeout: 5000 }).then(() => check(true, "чат передаёт «создай игру» агенту"), () => check(false, "чат передаёт «создай игру» агенту"));
  check(await page.locator(".agent").count() > 0, "панель агента открылась сама");
  check(await page.locator(".agent input[type=file]").count() === 1, "в панели агента есть кнопка «Референсы»");
  await page.click(".sbtoggle");
  check(await page.locator("aside").isHidden(), "боковая панель сворачивается");
  // English: switch in the page, texts change, switching back restores Russian
  await page.evaluate(() => { localStorage.setItem("ui_lang", "en"); });
  await page.reload();
  await page.waitForSelector(".hello");
  check(await page.locator(".hello").innerText() === "How can I help?", "английский интерфейс: приветствие");
  check((await page.locator(".grp").allInnerTexts()).join("|").includes("Pinned|Today|Yesterday"), "английский интерфейс: группы чатов");
  check((await page.getAttribute(".search", "placeholder")) === "Search chats", "английский интерфейс: подсказка поиска");
  await page.evaluate(() => { localStorage.setItem("ui_lang", "ru"); });
  await page.reload();
  await page.waitForSelector(".hello");
  check(await page.locator(".hello").innerText() === "Чем могу помочь?", "русский интерфейс возвращается");
  check(errors.length === 0, "нет ошибок страницы" + (errors.length ? ": " + errors[0] : ""));
  await browser.close();
} catch (e) {
  console.log("FAIL исключение:", e);
  failed++;
} finally {
  stop();
}
process.exit(failed ? 1 : 0);
