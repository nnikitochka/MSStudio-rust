# Локальный аудит №6: оболочка MS Studio, терминал, запуск и инструменты

База `1f89b18`, Linux, только изолированная локальная ветка. Результат включает отрицательные проверки и границы доказательства. Состояние других зон и общий финальный прогон учитываются отдельно.

## Подтверждено и исправлено

1. **Копирование в терминале удерживало полную строку истории под блокировкой VT**, хотя IDE возвращала отказ после 65 536 байт. Путь пользователя: Ctrl+Shift+C/контекстное меню → Pane::copy → Session::selection. Копирование было устроено через `selection_to_string()`, а проверка стояла после него; прежняя `bounds_to_string` при удалении последнего LF также могла скопировать строку. Теперь цели с лимитом и без него используют один проход по ячейкам. С учётом удаляемого последнего LF в результате накапливается не более `limit + 1` байт до отказа. Это ограничение длины, **не** заявление о точном RSS или capacity аллокатора. Unicode, табуляция, перенос и trim пробелов в блочном режиме считаются по готовому тексту. Отказ не меняет историю и не отдаёт пользователю усечённый текст. Синтетическая история: 3008 строк по 299 букв «я», 3000 физических строк истории; отказ и последующий успешный выбор трёх символов проверены через `Session::selection`.
2. **Последняя колонка перед переносом широкого символа брала посторонний ряд.** На VT 4×3 ввод `abc界` плюс комбинирующий знак; при выделении заполнителя в правой колонке прежний код обращался к `line - 1`. Алгоритм записи ставит настоящий символ в первый столбец следующего ряда. Новая проверка берёт только реально существующий следующий широкий символ с его диакритикой. Покрыты точная граница 5 байт и отказ на 4. Обе правки используют vendored VT-сериализатор: upstream отдавал только полностью готовую строку, а повторение алгоритма сетки в GUI создало бы два несовместимых сериализатора.
3. **Наведение на длинную ссылку:** renderer искал ссылку для каждой ячейки диапазона и сравнивал `TerminalLink`, включая строку адреса. Теперь принадлежность ссылки текущему снимку проверяется один раз, границы видимых фрагментов зависят лишь от номера ряда и флагов ячеек; сравнения адреса при подчёркивании отсутствуют. Исходная проверка стабильности ссылки при клике сохранена. Тест: ссылка через два ряда, скрытая ячейка разделяет фрагмент, ссылка от прошлого снимка не подсвечивается. Время целого кадра/GPU не измерялось.

## Границы ответственности

- `src/ui.rs`: было 2957 строк, стало 1104. В `ui/workbench.rs` (741) один ход кадра, маршрутизация действий и завершение переданного редактором пакета; интеграционные тесты в `ui/tests.rs` (1122), их модульные пути сохранены. Сессия, запуск и eframe::App остаются в оболочке.
- `src/ui/terminal.rs`: было 2204, стало 756. В `interaction.rs` (609) клавиатура, ввод, IME и захват мыши, в `viewport.rs` (512) геометрия, layout и рисование, в `tests.rs` (344) интеграционные регрессии. Строки не сокращались за счёт удаления проверок или смены поведения.
- Другие крупные файлы базы: `logs/selection.rs` 1355 строк, из них свыше 550 строки тестов; `chrome.rs` 1148; `terminal/unix.rs` 1001 со строками платформенных интеграционных тестов. Не выявлена новая необходимость в ещё одном архитектурном барьере ради числа 1000. При декомпозиции сохраняем связи между состоянием кадра, input owner и рабочим потоком; не выносим их в глобальный сервис.

## Остальные гипотезы и ограничения

| Область | Проверка и вывод |
|---|---|
| RAM/CPU терминала | `Session::screen` использует dirty + try_lock, capture хранит только видимую сетку, поиск ссылок запускается после снятия lock. В скрытой вкладке не запрашивается кадр на каждый вывод; альтернативный экран не подсвечивает ссылки. Добавлять постоянный таймер или урезать 3000 строк не нужно. Насыщенный вывод всё ещё может создавать снимки и расходовать CPU; оценка всей программы в МБ/сек и FPS не выполнялась. |
| Сеансы/процессы | Проверены ветви open/stop/force_stop/finished/Drop, очереди, пробуждение и встроенные POSIX-тесты. Найден ограниченный fallback ожидания при аварийном teardown, до 2 с на незаконченный worker; обычное UI-закрытие асинхронно. Это обмен гарантии завершения своего процесса на время выхода, а не повод отключать reaping. Внешний Java/Minecraft сервер не запускался. Windows ConPTY/macOS просмотрены по исходникам, нативно не выполнялись. |
| Серверные метрики | Sampler отключает deadline при скрытом сервере; heap-проба привязана к своему процессу, чтение maps с лимитами и повтор 1–16 с до определения. Порт отслеживается на ограниченном окне начала вывода. Измерение обычной оболочки вместо своего Java не вводилось. |
| Путь запуска и графика | WGPU создаётся один раз; Linux fallback только при первоначальной ошибке и без пользовательского выбора backend. Smoke не читает и не пишет пользовательскую сессию; обычный проект и сервер не стартуют из терминала автоматически. «Медленный запуск WGPU» не подтверждён парными замерами; режимы не менялись. |
| DnD, внешние программы, диалоги | Native Wayland pipe имеет отмену и 8-секундный дедлайн, 4 передачи, 32 события, лимит 4 194 304 байта и 4096 путей. Загрузка/парсинг в worker, недостоверный набор отклоняется целиком; teardown будит pipe до join. Folder picker выполняется на worker; внешний opener проверяет каноническую цель. Не делаем новый fallback и не открываем системные приложения пользователя ради аудита. |
| Журнал IDE | `application_log::append` действительно атомарно перечитывает/заменяет файл до 1 048 576 байт при записи предупреждения, т.е. возможны повторные I/O, но это отдельный лог редкого события, а не UI render loop. Замена на голый append ослабила бы существующие гарантии записи/замены; измеренной проблемы у пользователя нет. |
| Логи/панели/шрифты | Просмотрщик использует ограниченное окно, owner + stamp, а не весь архив целиком; окраска применяется к этому окну. Глобального поллинга при закрытой панели не обнаружено. Nerd Font ищется по появлению PUA в отдельном одноразовом worker; смена основных шрифтов в `apply_appearance` сохраняет уже добавленные семейства: гипотеза о повторной полной загрузке на каждый ASCII/кадр не подтвердилась. |
| Поведение интерфейса | Изменены организация рабочего окна и вычисление подчёркивания терминала, но не раскладка других панелей, текстовые команды или hit-regions. В локальных целевых тестах проверены данные видимых фрагментов, **не весь нативный экран**; screenshot-паритет всех сценариев и ОС не заявляется. |
| Инструменты и manifests | У всех 9 Cargo.toml и Cargo.lock проверен синтаксис TOML; lock v4, 493 пакета. Python-скрипты разобраны AST без их запуска, JSON-реестр UI Lab разобран; просмотрены пути внешних инструментов, выбор каталога, тестового процесса и создание результатов. Ничего не установлено, dependency graph и release-профиль не менялись. Условные unimplemented в изменённом upstream storage — методы вспомогательного типа под cfg(test), не runtime. |
| Независимое ревью | Разбор ограничителя и границ Unicode/OSC выполнил другой участник. Также выполнено взаимное чтение другой зоны: отмена индексации и виртуализация Plugins. Там остаются линейные проверки ключей ширины/выделения; само рисование ограничено видимой частью. |
| Что не доказано | Реальное сокращение RSS всего IDE, время cold startup, отсутствие всех багов/гонок, native Windows/macOS и реальный сценарий Minecraft — не проверены этим прогоном. |

## Выполненные проверки

- Локально `cargo test -p msstudio-terminal --release --locked --offline -j1 -- --test-threads=2`: **47 passed, 0 failed, 0 ignored**, исполнение 1,80 с, подготовка release-пакета 74 с. Включает регрессии выше и существующие реальные POSIX PTY: не блокирующие ввод/вывод, размеры, cwd и хвост вывода, завершение синтетического процесса, очистку ошибок/метрик. Профиль владельца и рабочие сборки не использовались.
- Форматирование изменённых Rust-файлов (включая исключённый из workspace vendor) и `git diff --check` проверены. Отдельная линковка графической оболочки и полное workspace-тестирование оставлены общему интеграционному прогону (артефакты этой ветки сами по себе не доказывают запуск нового UI).

## Инвентарь исходного среза

Ниже полный реестр путей, вошедших в статический проход этой зоны (включая код под cfg(test), инструменты и поддерживаемую часть vendor). Для каждого файла проверен состав и маркеры потенциально дорогих/блокирующих операций; целевой ручной разбор сделан по сценариям выше. Реестр не означает ручного доказательства корректности каждой строки и не означает запуск каждой платформы. Общий `continuous_text` рассмотрен на стыке Logs с предпросмотрами; редактирование/search/project tree/кодеки проверяют смежные зоны.

### PTY, запуск, метрики, снимок терминала (20)

`crates/terminal/src/lib.rs`, `crates/terminal/src/terminal.rs`, `crates/terminal/src/terminal/ingress.rs`, `crates/terminal/src/terminal/java.rs`, `crates/terminal/src/terminal/metrics.rs`, `crates/terminal/src/terminal/metrics/heap.rs`, `crates/terminal/src/terminal/metrics/heap/linux.rs`, `crates/terminal/src/terminal/metrics/heap/perfdata.rs`, `crates/terminal/src/terminal/metrics/linux.rs`, `crates/terminal/src/terminal/metrics/macos.rs`, `crates/terminal/src/terminal/metrics/port.rs`, `crates/terminal/src/terminal/screen.rs`, `crates/terminal/src/terminal/screen_links.rs`, `crates/terminal/src/terminal/tabs.rs`, `crates/terminal/src/terminal/tests.rs`, `crates/terminal/src/terminal/unix.rs`, `crates/terminal/src/terminal/windows.rs`, `crates/terminal/src/terminal/windows/launch.rs`, `crates/terminal/src/terminal/windows/pty.rs`, `crates/terminal/src/terminal/windows/tests.rs`.

### Файловая часть запуска и журнал приложения (2)

`crates/projects/src/application_log.rs`, `crates/projects/src/launch.rs`.

### Запуск GUI, палитра и OS-адаптеры (12)

`src/directory_picker.rs`, `src/lib.rs`, `src/linux_file_drop.rs`, `src/linux_graphics.rs`, `src/main.rs`, `src/platform_open.rs`, `src/platform_open/tests.rs`, `src/platform_open/windows.rs`, `src/theme.rs`, `src/wayland_file_drop.rs`, `src/wayland_file_drop/payload.rs`, `src/wayland_file_drop/protocol.rs`.

### Рабочее окно, панели, общие виджеты и UI Lab (57)

`src/ui.rs`, `src/ui/action_popup.rs`, `src/ui/action_popup/editor_icons.rs`, `src/ui/chrome.rs`, `src/ui/clipboard.rs`, `src/ui/configuration.rs`, `src/ui/double_shift.rs`, `src/ui/download_progress.rs`, `src/ui/download_progress/model.rs`, `src/ui/file_drop.rs`, `src/ui/font_file.rs`, `src/ui/icons.rs`, `src/ui/layout.rs`, `src/ui/logs.rs`, `src/ui/logs/selection.rs`, `src/ui/logs/text.rs`, `src/ui/materials.rs`, `src/ui/modal_action.rs`, `src/ui/naming.rs`, `src/ui/notifications.rs`, `src/ui/problems.rs`, `src/ui/run_settings.rs`, `src/ui/save.rs`, `src/ui/scroll.rs`, `src/ui/scroll/hover.rs`, `src/ui/scroll/tabs.rs`, `src/ui/scroll/tabs/tests.rs`, `src/ui/scroll/tests.rs`, `src/ui/selection_scroll.rs`, `src/ui/server_panel.rs`, `src/ui/server_preflight.rs`, `src/ui/server_run.rs`, `src/ui/settings.rs`, `src/ui/switcher.rs`, `src/ui/switcher/tests.rs`, `src/ui/terminal.rs`, `src/ui/terminal/input.rs`, `src/ui/terminal/links.rs`, `src/ui/terminal/nerd_font.rs`, `src/ui/terminal/nerd_font/discovery.rs`, `src/ui/terminal/nerd_font/discovery/tests.rs`, `src/ui/terminal/scrollbar.rs`, `src/ui/terminal/selection_scroll.rs`, `src/ui/terminal/servers.rs`, `src/ui/terminal/tabs.rs`, `src/ui/test_support.rs`, `src/ui/test_support/ui_lab/check.rs`, `src/ui/test_support/ui_lab/compare.rs`, `src/ui/test_support/ui_lab/crop.rs`, `src/ui/test_support/ui_lab/fixture.rs`, `src/ui/test_support/ui_lab/mod.rs`, `src/ui/test_support/ui_lab/observe.rs`, `src/ui/test_support/ui_lab/registry.rs`, `src/ui/test_support/ui_lab/render.rs`, `src/ui/tool_windows.rs`, `src/ui/widgets.rs`, `src/ui/window.rs`.

### Манифесты и вспомогательные инструменты (14)

`Cargo.toml`, `crates/app/Cargo.toml`, `crates/codecs/Cargo.toml`, `crates/editor/Cargo.toml`, `crates/extensions/Cargo.toml`, `crates/languages/Cargo.toml`, `crates/projects/Cargo.toml`, `crates/terminal/Cargo.toml`, `tools/editor-benchmark/benchmark.py`, `tools/editor-benchmark/fake_input.c`, `tools/render-editor-menu-icons.py`, `tools/ui-lab.py`, `tools/ui-lab/cases.json`, `vendor/alacritty_terminal/Cargo.toml`.

### Поддерживаемые изменения Alacritty (9)

`vendor/alacritty_terminal/MSSTUDIO-PATCH.md`, `vendor/alacritty_terminal/src/grid/mod.rs`, `vendor/alacritty_terminal/src/grid/resize.rs`, `vendor/alacritty_terminal/src/grid/row.rs`, `vendor/alacritty_terminal/src/grid/storage.rs`, `vendor/alacritty_terminal/src/selection.rs`, `vendor/alacritty_terminal/src/term/cell.rs`, `vendor/alacritty_terminal/src/term/mod.rs`, `vendor/alacritty_terminal/tests/ref.rs`.
