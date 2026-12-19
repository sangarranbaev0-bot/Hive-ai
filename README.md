# NEXUS AI

Локальная AI-платформа для Windows (Tauri 2 + Rust + React + SQLite).

## Статус
Готово: каркас, SQLite, установщик, определение железа, скачивание llama.cpp и модели, локальный чат.
Остальные модули ещё **не реализованы**, см. TODO.md.

## Установщик
GitHub → Actions → последний запуск «Build Windows installer» → Artifacts → `NEXUS_AI_Setup`.
Установка без прав администратора (в профиль пользователя).

## Разработка
Нужны Node 22 и Rust. `npm install`, затем `npx tauri dev`.
