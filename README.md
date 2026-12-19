# NEXUS AI

Локальная AI-платформа для Windows (Tauri 2 + Rust + React + SQLite).

## Статус
Этап 1 (каркас): окно приложения, база SQLite с миграциями, сборка `NEXUS_AI_Setup.exe` в GitHub Actions.
Нейросети, чат и остальные модули ещё **не реализованы** — см. TODO.md.

## Установщик
GitHub → Actions → последний запуск «Build Windows installer» → Artifacts → `NEXUS_AI_Setup`.
Установка без прав администратора (в профиль пользователя).

## Разработка
Нужны Node 22 и Rust. `npm install`, затем `npx tauri dev`.
