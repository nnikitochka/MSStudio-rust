# Автопрокрутка выделения и I-beam — проверка

Продуктовый снимок: `d5cbcb0d514fa4c9749c43c48e4b8b8adbe2cbee` (ветка fix/editor-selection-autoscroll; объединённые родители `48bdcf0`, `3383fd2` в `512cf326`). Работа в отдельном worktree на nn-ws, локальные dev/main/remote не менялись. Референс: установленные IDEA IU-262.10315.125, bytecode `EditorImpl$ScrollingTimer`, и локальные исходники `EditorImpl.java:3278–3324,3400–3550,3809–3880`, `EditorRegistry.kt:176,239`, registry.properties:510–511, `ScrollPositionCalculatorImpl.kt`. [Проектный контракт](../design/editor-selection.md#автопрокрутка-при-выделении).

## Точный релиз

Внешний выделенный Cargo target, один job, RUST_TEST_THREADS=1, без сети:
- `cargo fmt --all --check` — PASS.
- `cargo clippy --release --locked --offline --all-targets -- -D warnings` — PASS (после замены двух устаревших Id в тестах).
- `cargo test --release --locked --offline` — 678/678 прошли (294 lib + 384 bin; 5 прежних mount-only тестов ignored, не запускались в этой UI-задаче).
- `cargo build --release --locked --offline` — PASS, 53,27 с.
- Бинарник exact в отдельном target: `selection-autoscroll-f1ccaa2/msstudio-final`; SHA256 `d4262afa71788b2b9f5c14857375b8df1f7e5471eb2bb7e7fb33952e0ab6299b`. Логи `clippy-final.log`, `test.log`, `build.log`, `binary.sha256`. Astra Max независимое scoped review: config 2ea9271, I-beam 48bdcf0, read-only 3383fd2 — approve.

Регрессии: независимые X/Y, задержка первого шага и coalescing, выход/повторный вход, предельные адреса, направленные слово/строка, непустой UTF-8/широкий символ, фактические wrapped rows Markdown, relative reveal, RawInput последовательность неподвижного указателя и release между принятым шагом и следующим кадром, пустой IME, потеря владельца, I-beam/границы/приоритет explicit cursor, read-only CCursor и точная видимая копия.

## Нативная синтетика

Отдельный KWin virtual 1600×1100 + XWayland, клиент 1180×760, новый HOME/XDG/DBus/каталог с синтетическими YAML (500 длинных строк), большим обычным текстом >1 МиБ и цветным логом, реальный fake-input и X11 clipboard/XFixes. Никаких настоящих конфигов или процессов сервера. `actual2.log`, кадры в `actual2/`:
- `config-open.png`: XFixes фактический курсор над редактируемым текстом `text`, 32×32 hotspot (16,15), над номерами `default`, hotspot (4,4), разные hash.
- Quick outside release до таймера: ровно 2 LF / 382 символа; неподвижный указатель снаружи 1,08 с: 22 LF / 4162 символа (не скачок к крайней строке); последующее отпускание и копирование дают тот же диапазон. `config-down.png`.
- Справа: 28 символов / 0 LF; вверх: 42 LF / 7938 символов. `config-right.png`, `config-up.png`. Проверена принадлежность каждого результата точной подстроке исходного файла.
- Экономный просмотр: 1896 символов / 22 LF из текущей страницы, `economic-selected.png`, копия до/после ожидания одинаковая.
- Цветной лог: 1455 символов / 22 LF из текущего видимого текста, без legacy-маркеров; `log-selected.png`. Все три SHA256 исходных файлов остались точными. Первый probe случайно начал жест по номерам строк (x395), показал штатное line-granular выделение 3/33 LF; координата исправлена на x415 в итоговом тесте actual2, продуктовый бинарник не менялся.
- После прекращения жеста 2 с: 1 CPU tick у активного конфигурационного редактора (в т.ч. возможное обычное мигание каретки), 0 у лога. Это выборка idle на этой системе, не общая гарантия нулевой CPU.

Не проверены нативные macOS/Windows, физический IME и каждый возможный Markdown-документ/вариант экрана; геометрия soft-wrap покрыта автоматическими тестами. IDEA не запускалась на данных владельца: источник и установленный байткод проверены, нативные жесты проверены в MS Studio, не заявляем пиксельную идентичность Swing.
