// Понятный текст вместо технического. Исходный текст остаётся в «Подробности».
const RULES: [RegExp, string][] = [
  [/failed to create context|model loading error|out of memory|not enough memory|0xc0000409|llama-server[^\n]*exit code/i, "Модель не запустилась, скорее всего не хватило памяти. Закройте лишние программы или уменьшите размер контекста в «Настройки → Общие»."],
  [/401|unauthorized|invalid api key|incorrect api key/i, "Сервис не принял ключ API. Проверьте ключ в разделе «Провайдеры API»."],
  [/429|rate limit|too many requests/i, "Провайдер ограничил число запросов. Подождите минуту и повторите."],
  [/402|insufficient|quota|billing/i, "На счёте провайдера закончились средства или лимит. Проверьте баланс у провайдера."],
  [/error sending request|dns|connect|timed out|timeout|network|unreachable/i, "Нет связи с сервером. Проверьте интернет и адрес провайдера."],
  [/no such file|not found|не найден/i, "Файл или модель не найдены. Проверьте, что модель скачана («Модели»)."],
];

export function friendly(raw: string): { text: string; raw: string | null } {
  for (const [re, text] of RULES) if (re.test(raw)) return { text, raw };
  return { text: raw, raw: null };
}
