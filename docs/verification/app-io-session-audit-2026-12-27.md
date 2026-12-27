# Аудит слоя приложения и восстановления сессии, 27.12.2026

База `1f89b18`, Linux, только локальная рабочая копия. Не использовались реальные проекты, серверные данные, сетевые сервисы или облачные сборки. Область: исходники и тесты `msstudio-app` (кроме color_workbench), `projects/src/session*`, а также точки интеграции с нативным приложением. Это **не** утверждение, что в перечисленных файлах больше нет ошибок.

## Результаты и границы

| Сценарий | Статус и доказательство |
|---|---|
| Открытие проекта с черновиками восстановления | **Исправлено.** Раньше каждый путь из `Workspace::restore_recovery` искался отдельным `.files.iter().find_map()`: для 32 отсутствующих путей и 60 000 записей это до 1 920 000 проверок. Теперь один проход, максимум 60 000 проверок, досрочный выход после нахождения всех путей, ноль проходов для пустого списка. Временная карта заимствует только запрошенные пути; постоянной карты на все файлы нет. Один и тот же алгоритм сопоставляет вкладки сессии. Сохраняются исходный порядок восстановления, привязка к root, резервирование метаданных и обработка отсутствующих файлов. Это оценка числа посещений, а не замер времени запуска или RAM. |
| Запись и ресайз окна | **Исправлено.** Раньше `queue_session_snapshot` после сравнения создавал ещё одну глубокую копию всего `SessionState` (пути вкладок, групповые выделения, пресеты) для очереди. Теперь новый неизменяемый снимок разделён UI и worker через `Arc`; равный снимок по-прежнему не отправляется. При превышении лимита размера worker изменяет только свою копию. Сериализация, ограничение очереди, атомарность, выбор последнего снимка и поведение закрытия прежние. Разовая копия при **загрузке** и построение самого снимка остались; общий расход RSS/ускорение не измерялись. |
| Паника autosave worker | **Исправлено.** При unwind в `execute_save` результат раньше отключался, а вызов wake пропускался. В событийном UI получатель замечал это только в одном из следующих случайных кадров. Теперь канал отключён до единственного wake, тот же `take_saved` возвращает ошибку, поднимается обычное оповещение, отложенная операция проекта продолжает работу. Проверки root/revision и записи на диск не обходятся; работа при `panic=abort` этим не обещается. |
| Монолит `project_io.rs` | **Разобран.** 8529 строк объединяли диспетчер потоков, операции с проектами, декодирование файлов, сохранение, публичные тестовые фикстуры и сценарии. Остались диспетчер/подписки; `operations.rs` управляет открытием/операциями проекта, `documents.rs` выбирает формат/источник и сохраняет, `fixtures.rs` отделён от production. Тесты распределены по 12 предметным группам: запуск, навигация, деревья, конфиги, текст, анализ/восстановление, сессии/кэш, большие файлы, бинарные предпросмотры, перепривязки и файловые транзакции. Публичный путь `project_io::fixtures` прежний. Изменились полные имена тестов (подмодули); фильтр по имени функции сохраняется. |
| Клонирование текста каждым SaveJob | **Опровергнуто как причина полной копии текста в submit.** Снимок/базовая версия и ранее записанный текст имеют разделённое владение, `SaveJob::clone()` не делает копию содержимого. Нормализация CRLF и подготовка записываемых байтов сами по себе требуют буфера; сохранены. |
| Повторный запуск собственного парсера при каждом кадре | **Не подтверждено просмотренными маршрутами.** Вкладка хранит текущий снимок, обновление привязано к ревизии; поиск по содержимому отменяет устаревшие работы. Каталог material разрешается worker при запросе, пересортировка подсказок в UI происходит при смене списка/префикса, а не для каждого движения мыши. Это не профиль всех UI-сценариев. |
| Фоновая конфигурация / вкладки | **Не ошибка.** Фоновый документ может присутствовать в полосе вкладок как неактивный. Смена активной вкладки, восстановление сессии и MRU не должны автоматически раскрывать его содержимое. Не скрывали вкладки из модели и не отключали их сохранение. Ошибкоопасный путь с регистрацией черновиков сохранён. |
| Файловые операции/наблюдение | **Защиты сохранены.** Одна очередь операций проекта удерживает барьер на время записи, watcher — знак изменения, не путь к файлу. Диспетчер доставляет типизированный итог; проверка project/binding/версии остаётся в repository. Открытие файлов и запись внутри штатной операции не переносились на UI-поток. |
| Центр уведомлений и обработка каналов | **Без изменения бизнес-правил.** Отмеченные ошибки попадают в общую панель. История ограничена, повторные события объединяются, `Arc` делит снимок с UI; часы не обновляются таймером. Отсутствие повторной перерисовки по failed save исправлено независимо от политики категорий уведомлений. |
| Время/память при открытой вкладке «Плагины» | **Кандидат, не заявлен как исправленный.** Модель строит inventory и сравнивает `.to_lowercase()` в сортировке (`presentation/plugins.rs:58–90`); нужно измерить на большом количестве настоящих манифестов или реалистичной синтетике, отделяя стоимость построения строк от чтения JAR. Глобальный кэш без строгой инвалидации и замера не вводили. Вывод про квадратичное меню на каждом кадре **не подтвердился**: `project_row_menu` вызывается для открытого popup, не для каждой строки дерева. |
| Разделение остальных файлов | **Не дробили вслепую.** `localization.rs` содержит декларативный каталог ключей, не сложный контроллер. Кандидаты по обязанностям: `workspace/edit/buffer.rs` (команды ввода/владение буфером), `workspace/project.rs` (реестр/инвалидация), `presentation/projects.rs` и `presentation/projects/batch.rs` (машины состояний), `presentation/panels.rs` (геометрия модели / команды), `presentation/logs.rs` (модель / тесты). Максимум среди них — 1864 строки по базовому снимку. Выделение 12 модулей сделано для файла 8529 строк, а не механически по произвольным числам. |
| Настоящая Windows/macOS, размер всего приложения и кадры нативного UI | **Не проверено в этой ветке.** Поведение UI не меняли намеренно. Локальная функциональная оснастка и контроль посещений — не сравнение FPS/RSS и не заменяют измерения реального desktop. |

## Проверки

- `rustfmt --edition 2024` для изменённых файлов, `git diff --cached --check` успешно.
- Имена всех прежних 71 интеграционных тестов `project_io` сохранены автоматически проверенным сопоставлением с базовым снимком. Доступность платформенных тестов по cfg не расширялась.
- Новые регрессии: `autosave_worker_failure_wakes_and_releases_waiting_project_operation` (инъекция unwind, уведомление, сохранность прежних байтов, разблокировка); `recovery_lookup_scans_sixty_thousand_entries_at_most_once_for_thirty_two_paths` (число посещений, совпадение полного root+path, пропуски и дубликаты); `worker_retains_only_the_latest_shared_snapshot_during_resize` (реальный worker, Arc::ptr_eq, старый снимок освобождён, последнее состояние на диске).
- Команды интеграционной проверки: `cargo test --locked --offline -j1 -p msstudio-app --lib`, `cargo check --locked --offline -j1 --workspace --all-targets`. На момент записи отчёта только подготовлены в этой ветке; результат отмечается проходом по интегрированному дереву. Проверка не требует отключения антивируса/защит или реального сервера.

## Карта статического просмотра

Файлы базового дерева: 89. **Прицельный** — вручную прослежена конкретная цепочка выполнения, проводилось сравнение/исправление; **обзор** — просмотрена область ответственности, состав функций, импорты и/или связанные тестовые сценарии; не заявление о построчном независимом доказательстве корректности каждого метода. Числа отражают объём в строках и число объявлений `#[test]`, а не результаты их запуска.

| Путь | Строк | Тестовых объявлений | Вид проверки |
|---|---:|---:|---|
| `crates/app/Cargo.toml` | 28 | 0 | обзор |
| `crates/app/src/configuration.rs` | 1056 | 6 | обзор |
| `crates/app/src/extensions.rs` | 161 | 3 | прицельный |
| `crates/app/src/lib.rs` | 34 | 0 | обзор |
| `crates/app/src/localization.rs` | 1236 | 3 | обзор |
| `crates/app/src/presentation.rs` | 1779 | 7 | прицельный |
| `crates/app/src/presentation/build_live.rs` | 373 | 0 | обзор |
| `crates/app/src/presentation/colors.rs` | 112 | 2 | обзор |
| `crates/app/src/presentation/completion.rs` | 758 | 4 | прицельный |
| `crates/app/src/presentation/configuration.rs` | 937 | 0 | прицельный |
| `crates/app/src/presentation/diagnostic.rs` | 243 | 5 | обзор |
| `crates/app/src/presentation/diagnostic_reason.rs` | 165 | 0 | обзор |
| `crates/app/src/presentation/editing.rs` | 296 | 0 | прицельный |
| `crates/app/src/presentation/editor_popup.rs` | 377 | 0 | обзор |
| `crates/app/src/presentation/folding_tests.rs` | 399 | 5 | обзор |
| `crates/app/src/presentation/logs.rs` | 1537 | 4 | обзор |
| `crates/app/src/presentation/logs/display.rs` | 510 | 7 | обзор |
| `crates/app/src/presentation/notifications.rs` | 463 | 3 | прицельный |
| `crates/app/src/presentation/panels.rs` | 1408 | 2 | прицельный |
| `crates/app/src/presentation/plugins.rs` | 521 | 0 | прицельный |
| `crates/app/src/presentation/problems.rs` | 374 | 5 | обзор |
| `crates/app/src/presentation/projects.rs` | 1864 | 0 | прицельный |
| `crates/app/src/presentation/projects/batch.rs` | 1404 | 0 | прицельный |
| `crates/app/src/presentation/projects/deletion.rs` | 369 | 0 | обзор |
| `crates/app/src/presentation/projects/file_copy.rs` | 364 | 0 | обзор |
| `crates/app/src/presentation/projects/large_text.rs` | 413 | 0 | обзор |
| `crates/app/src/presentation/projects/materials.rs` | 315 | 1 | обзор |
| `crates/app/src/presentation/projects/movement.rs` | 449 | 0 | обзор |
| `crates/app/src/presentation/projects/naming.rs` | 530 | 0 | обзор |
| `crates/app/src/presentation/projects/path_display.rs` | 75 | 1 | обзор |
| `crates/app/src/presentation/projects/path_picker.rs` | 195 | 0 | обзор |
| `crates/app/src/presentation/projects/run_settings.rs` | 554 | 1 | обзор |
| `crates/app/src/presentation/projects/undo.rs` | 569 | 0 | обзор |
| `crates/app/src/presentation/search.rs` | 603 | 3 | обзор |
| `crates/app/src/presentation/search/content.rs` | 194 | 0 | прицельный |
| `crates/app/src/presentation/server_run.rs` | 136 | 0 | обзор |
| `crates/app/src/presentation/session.rs` | 569 | 5 | прицельный |
| `crates/app/src/presentation/settings.rs` | 715 | 5 | обзор |
| `crates/app/src/project_io.rs` | 8529 | 71 | прицельный |
| `crates/app/src/project_io/batch.rs` | 130 | 0 | обзор |
| `crates/app/src/project_io/deletion.rs` | 96 | 0 | обзор |
| `crates/app/src/project_io/file_copy.rs` | 73 | 0 | обзор |
| `crates/app/src/project_io/movement.rs` | 84 | 0 | обзор |
| `crates/app/src/project_io/naming.rs` | 73 | 0 | обзор |
| `crates/app/src/project_io/nbt.rs` | 67 | 0 | обзор |
| `crates/app/src/project_io/undo.rs` | 60 | 0 | обзор |
| `crates/app/src/server_lifecycle.rs` | 193 | 3 | обзор |
| `crates/app/src/session_io.rs` | 252 | 2 | прицельный |
| `crates/app/src/workspace.rs` | 1428 | 7 | прицельный |
| `crates/app/src/workspace/analysis.rs` | 866 | 3 | обзор |
| `crates/app/src/workspace/cache.rs` | 209 | 0 | прицельный |
| `crates/app/src/workspace/color_preview_value.rs` | 598 | 9 | обзор |
| `crates/app/src/workspace/demo.rs` | 249 | 0 | обзор |
| `crates/app/src/workspace/edit.rs` | 938 | 0 | прицельный |
| `crates/app/src/workspace/edit/buffer.rs` | 1799 | 1 | обзор |
| `crates/app/src/workspace/edit/buffer/command_tests.rs` | 355 | 6 | обзор |
| `crates/app/src/workspace/edit/buffer/drag_tests.rs` | 173 | 6 | обзор |
| `crates/app/src/workspace/edit/buffer/folding.rs` | 228 | 0 | обзор |
| `crates/app/src/workspace/edit/buffer/ime_surrounding_tests.rs` | 147 | 5 | обзор |
| `crates/app/src/workspace/edit/buffer/link_tests.rs` | 66 | 1 | обзор |
| `crates/app/src/workspace/edit/buffer/long_row_tests.rs` | 44 | 2 | обзор |
| `crates/app/src/workspace/edit/buffer/pair_and_navigation_tests.rs` | 359 | 7 | обзор |
| `crates/app/src/workspace/edit/buffer/primary_tests.rs` | 85 | 3 | обзор |
| `crates/app/src/workspace/edit/buffer/readonly_tests.rs` | 205 | 4 | обзор |
| `crates/app/src/workspace/edit/buffer/structure.rs` | 41 | 0 | обзор |
| `crates/app/src/workspace/edit/buffer/structure_tests.rs` | 212 | 4 | обзор |
| `crates/app/src/workspace/edit/buffer/vertical_tests.rs` | 160 | 5 | обзор |
| `crates/app/src/workspace/edit/buffer/word_delete_tests.rs` | 85 | 3 | обзор |
| `crates/app/src/workspace/editor_commands.rs` | 360 | 0 | обзор |
| `crates/app/src/workspace/editor_commands/comment.rs` | 194 | 1 | обзор |
| `crates/app/src/workspace/editor_commands/diagnostic.rs` | 65 | 1 | обзор |
| `crates/app/src/workspace/editor_commands/drag.rs` | 28 | 0 | обзор |
| `crates/app/src/workspace/editor_commands/enter.rs` | 318 | 0 | обзор |
| `crates/app/src/workspace/editor_commands/lexical.rs` | 346 | 0 | обзор |
| `crates/app/src/workspace/editor_commands/pairs.rs` | 408 | 0 | обзор |
| `crates/app/src/workspace/guides.rs` | 1013 | 13 | обзор |
| `crates/app/src/workspace/guides/roles.rs` | 96 | 0 | обзор |
| `crates/app/src/workspace/image.rs` | 120 | 0 | обзор |
| `crates/app/src/workspace/large_text.rs` | 83 | 0 | обзор |
| `crates/app/src/workspace/navigation.rs` | 139 | 1 | обзор |
| `crates/app/src/workspace/nbt.rs` | 408 | 0 | прицельный |
| `crates/app/src/workspace/project.rs` | 1608 | 3 | прицельный |
| `crates/app/src/workspace/selection.rs` | 478 | 3 | обзор |
| `crates/app/src/workspace/session.rs` | 885 | 0 | прицельный |
| `crates/app/src/workspace/tree_selection.rs` | 198 | 2 | обзор |
| `crates/projects/src/session.rs` | 717 | 0 | обзор |
| `crates/projects/src/session/color_presets.rs` | 121 | 1 | обзор |
| `crates/projects/src/session/repository.rs` | 190 | 1 | прицельный |
| `crates/projects/src/session/tests.rs` | 612 | 17 | обзор |
