# План разработки (по порядку из исходного промта)

Правило: функция считается готовой только когда реализована и проверена. Статусы честные.

- [x] **Этап 1** Архитектура: каркас Tauri 2 + React, SQLite, сборка установщика, обновление приложения кнопкой
- [x] **Этап 2-3** (базово) Runtime и чат: анализ железа и класс A-F, llama.cpp (Vulkan/CPU), загрузка моделей Qwen2.5, чат со стримингом, история, темы
- [ ] **Этап 3.5** Адаптация под железо: гибридный inference, профили GPU-HIGH..MINIMAL, пересчёт класса при смене железа, предупреждения о скорости
- [x] **Этап 4** (базово) AI Provider Manager: OpenAI/Anthropic-совместимые API, ключи в Credential Manager, согласие на отправку, выбор модели в сессии, отключение внешних API
  - [ ] осталось: подсчёт токенов/стоимости и бюджет, адаптеры Custom REST, проверки vision/tool calling/structured output, список моделей из API в форме
- [ ] **Этап 5** Model Manager: каталог, пауза/возобновление, checksum, профили; Auto Select (Local First) и Model Router; AI Effort; длина ответа
- [ ] **Этап 5.5** MCP: хост (stdio/HTTP), каталог, разрешения, журнал вызовов
- [ ] **Этап 5.6** Плагины: Compatibility Layer, Claude Skills, ChatGPT GPTs, OpenAPI Actions, Tool Calling Adapter
- [ ] **Этап 6** Чат: Markdown и подсветка, поиск/экспорт/переименование, редактирование, контроль контекста, страница настроек
- [ ] **Этап 7** Model Benchmark
- [ ] **Этап 8** Coding: редактор, терминал, Git, diff, Coding Agent
- [ ] **Этап 9** Autonomous Agent: план, инструменты, ASSISTED/SUPERVISED/AUTONOMOUS, STOP, журнал
- [ ] **Этап 10** Unified Workspace: проекты, split-панели, единый контекст
- [ ] **Этап 11** Computer Control (Windows)
- [ ] **Этап 12** File Intelligence: PDF/DOCX/XLSX..., локальный RAG, память
- [ ] **Этап 13** Vision, Voice (Whisper/Piper), Image Studio
- [ ] **Этап 14** Smart Resource Engine: мониторинг, профили ECO..MAX, выгрузка моделей
- [ ] **Этап 15** Финальная оптимизация, безопасность, размер
- [ ] **Этап 15.5** Update System: обновление моделей и AI Runtime, каналы Stable/Beta/Nightly, откат
- [ ] **Этап 16** Итоговая сборка NEXUS_AI_Setup.exe и тестирование установки/удаления на чистых Windows 10/11

Известные долги: пауза загрузки и checksum моделей, закрепление версии llama.cpp, портативная версия, телеметрии нет (и не планируется).
