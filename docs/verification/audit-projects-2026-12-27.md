# Аудит: проекты, дерево сборки и панель Plugins, 27.12.2026

База `1f89b18`, рабочая машина nn-ws, Arch Linux. Объект проверки — собственный код MS Studio, не конфигурации реального сервера. Тестовые файлы временные. Новых зависимостей, потоков, фонового опроса, изменений форматов диска и сетевых запросов нет.

## Подтвердилось

1. **Отмена обхода при смене сборки.** В исходной `projects/repository.rs:326` между проверками флага стоял целый `scan_root`. На вложенной сборке старая работа могла дочитать до 20 000 записей, даже когда результат уже не нужен, и держала общую блокировку каталога проектов. Теперь проход дерева проверяет отмену **до очередного чтения каталога**, распространяет `Interrupted` через всю рекурсию и не публикует усечённый снимок. Обычная ошибка дочернего каталога, как раньше, остаётся локальной проблемой доступности. Регрессия: 256 YAML в одном вложенном каталоге, сигнал посередине, затем нормальный повторный проход.
2. **Отмена до хеширования JAR.** SHA-256 уже проверял отмену на блоках по 32 КБ; прежде сам список кандидатов в `server_artifacts.rs:377` не прерывался. Вплоть до 4096 элементов одной директории и 512 открытий для получения признаков JAR могли остаться после отмены. Теперь отмена учитывается при перечислении и перед каждым открытием кандидата, включая финальную повторную проверку каталога. Нельзя прервать уже исполняющийся системный вызов. Хеш, пределы размеров, файловая идентичность и проверки замены не ослаблены.
3. **Полный проход Plugins при каждой отрисовке.** Исходные `src/ui/project/plugins.rs:72,206,264`: попадание в кэш ширины копировало Arc имени и версии с обеих сторон для сравнения, высота считалась проходом, а цикл отрисовки рассчитывал прямоугольники даже у невидимых строк. Поиск ключа ширины всё ещё точный и линейный (вводить ненадёжное поколение не стали), но **без копирования Arc каждой строки** на попадании. Геометрия хранит только позиции разделителей; общая высота вычисляется от числа строк. Два двоичных поиска отбирают пересекающиеся с окном строки. Координата выбранной строки для прокрутки к ней вычисляется независимо от видимости. Прежняя последовательность heights, отступ и включение границ сохранены. Для 20 000 строк сравниваются реальные индексы с линейным эталоном у обоих разделителей, дна и точных границ; это не замер кадров в секунду.
4. **Три файла больше 1000 строк, содержавшие разные задачи.** Из `projects/logs.rs` (1264 строки) выделены перечисление/сортировка безопасного списка логов и тесты; чтение открытого снимка и окна осталось в репозитории. Из `src/ui/project.rs` (1130) и `projects/trash/linux.rs` (1056) выделены тестовые сценарии UI и файловых транзакций, не меняя границ прав доступа или рабочих API. Записи в Linux-корзину и Undo не переписывались.

## Что проверено и почему не менялось

| Гипотеза | Результат и граница доказательства |
|---|---|
| Обработчик watcher постоянно крутит CPU, заводится по одному на каждую панель | В домене один контроллер scope; native блокируется на condition variable, обрабатывает события/конечные сроки восстановления. Linux имеет разные роли события и ограничение регистрации дочерних директорий, а не постоянно обходит файлы. Сам по себе исходник не является измерением idle CPU на Windows/macOS. |
| Можно пропускать чтение JAR по имени, размеру и времени | Нет: файл может быть заменён другим содержимым той же длины и с тем же mtime. Проверки открытого объекта и SHA-256 сохраняются. Полная распаковка не используется: `artifact_zip::read_selected` читает выборочные записи с бюджетом и не извлекает архив на диск. См. тест замены `deletion_rename_same_size_replacement_and_changed_core_refresh_only_facts`. |
| Каталог материалов загружается целиком на каждый кадр | `materials::load_from_core` проверяет привязку и источник; чтение `Material.class`, метаданных и объявленного контрольного значения ограничено. В просмотренном рендере файловых панелей не вызывается. Новые кэши путей/отключение SHA не обоснованы. Не измерялось время Ctrl+Space/рендера редактора. |
| Упрощение группового переноса и Undo даст «бесплатное» ускорение | Старые привязки и идентичности, нормализация вложенных операндов, запрет подмены симлинком/перехода между томами, фиксированная граница числа открытых доказательств — часть обещаний о сохранности файлов. Нет основания заменять их копированием и удалением. В проекте синтетические проверки замены и восстановления. |
| Не нужен повторный проход по возвращаемым именам / probes JVM и проекта | Состояние дерева и метаданные JAR — снимки, не права доступа. Подтверждение на открытом дескрипторе и проверка привязки остаются при работе с файлами. Не сокращалась проверка caller-а и не вводился глобальный кэш «путь -> разрешено». |
| Все источники всплесков нагрузки Plugins исчезли | Нет: `crates/app/src/presentation/plugins.rs` всё ещё создаёт проекцию из инвентаря/видимых узлов; фильтрация при построении модели, проверка ключа ширины и поиск lead не получили O(1). Этот отчёт не приписывает панели O(видимые строки) **целиком** и не обещает снижения общей RSS/времени старта. |
| Сканер теперь всегда завершится мгновенно | Нет: проверка выполняется между системными вызовами. Заблокированный сетевой том, блокировка каталога, одна уже запущенная ZIP-декомпрессия или сортировка не могут быть отменены данным изменением изнутри. |
| Реальные папки пользователя или специальный контейнер нужны для проверки | Нет: проектные тесты создают синтетические временные корни, а проверка геометрии использует модель и реальные размеры строки и разделителя. Никаких внешних серверов. |

## Покрытие по исходникам

Инвентаризация всех путей по Git на исходном коммите; проверка структуры, размеров, точек входа и повторяющихся операций не равна построчной аттестации каждого ОС-бэкенда. Глубокие трассировки в этой работе: `inspect_build_cancellable -> scan_registered_root -> read_children`, `refresh_cancellable -> listing -> Candidate::inspect`, `plugins_panel -> content_layout/visible -> tree_row`, а также обособленные listing и тесты. Для соседних адаптеров `projects/images.rs` и `projects/nbt.rs` проверены пути пробного чтения и ограничение входа до передачи в декодер; в NBT — проверка stamp повторно открытого файла и привязки при записи. Это не независимая проверка декодеров, изменений там не вносилось. Новые файлы — `projects/logs/{listing,tests}.rs`, `projects/trash/linux/tests.rs`, `ui/project/tests.rs`, `ui/project/plugins/layout.rs`.

В исходном списке 114 файла. Пути внутри пакета ниже указаны от `crates/projects/src/`, UI — от корня репозитория.

- **crates/projects/src/local_metadata**: `local_metadata.rs`.
- **crates/projects/src/project_files**: `project_files.rs`, `project_files/directory.rs`, `project_files/file_identity.rs`, `project_files/file_identity/tests.rs`, `project_files/file_identity/windows.rs`, `project_files/safe_open.rs`, `project_files/safe_open/windows.rs`, `project_files/safe_open/windows/entries.rs`, `project_files/tests.rs`.
- **crates/projects/src/projects**: `projects.rs`.
- **crates/projects/src/user_paths**: `user_paths.rs`, `user_paths/tests.rs`.
- **projects/artifact_stamp**: `projects/artifact_stamp.rs`.
- **projects/artifact_zip**: `projects/artifact_zip.rs`.
- **projects/deletion**: `projects/deletion.rs`, `projects/deletion/tests.rs`.
- **projects/directory_watch**: `projects/directory_watch.rs`, `projects/directory_watch/linux.rs`, `projects/directory_watch/macos.rs`, `projects/directory_watch/native.rs`, `projects/directory_watch/source.rs`, `projects/directory_watch/tests.rs`, `projects/directory_watch/timing.rs`, `projects/directory_watch/windows.rs`.
- **projects/edit**: `projects/edit.rs`, `projects/edit/windows.rs`, `projects/edit/windows/security.rs`, `projects/edit/windows/tests.rs`.
- **projects/edit_tests**: `projects/edit_tests.rs`.
- **projects/file_copy**: `projects/file_copy.rs`, `projects/file_copy/linux.rs`, `projects/file_copy/tests.rs`, `projects/file_copy/windows.rs`.
- **projects/file_entry**: `projects/file_entry.rs`, `projects/file_entry/linux.rs`, `projects/file_entry/linux_mounts.rs`, `projects/file_entry/windows.rs`.
- **projects/images**: `projects/images.rs`, `projects/images/tests.rs`.
- **projects/import**: `projects/import.rs`, `projects/import/tests.rs`, `projects/import/unix.rs`, `projects/import/unix_tests.rs`, `projects/import/windows.rs`.
- **projects/large_text**: `projects/large_text.rs`.
- **projects/logger_profile**: `projects/logger_profile.rs`, `projects/logger_profile/config.rs`, `projects/logger_profile/header.rs`, `projects/logger_profile/source.rs`, `projects/logger_profile/tests.rs`.
- **projects/logs**: `projects/logs.rs`, `projects/logs/duration.rs`, `projects/logs/duration_cache.rs`, `projects/logs/search.rs`.
- **projects/materials**: `projects/materials.rs`, `projects/materials/class.rs`, `projects/materials/sources.rs`, `projects/materials/tests.rs`.
- **projects/movement**: `projects/movement.rs`, `projects/movement/linux.rs`, `projects/movement/tests.rs`, `projects/movement/windows.rs`.
- **projects/naming**: `projects/naming.rs`, `projects/naming/linux.rs`, `projects/naming/tests.rs`, `projects/naming/windows.rs`.
- **projects/nbt**: `projects/nbt.rs`, `projects/nbt/tests.rs`.
- **projects/recovery**: `projects/recovery.rs`, `projects/recovery/linux.rs`, `projects/recovery/linux/format.rs`, `projects/recovery/windows.rs`.
- **projects/repository**: `projects/repository.rs`.
- **projects/root_management**: `projects/root_management.rs`.
- **projects/run_settings**: `projects/run_settings.rs`.
- **projects/server_artifacts**: `projects/server_artifacts.rs`, `projects/server_artifacts/cache_io.rs`, `projects/server_artifacts/cache_windows.rs`, `projects/server_artifacts/tests.rs`.
- **projects/server_core**: `projects/server_core.rs`, `projects/server_core/jar.rs`, `projects/server_core/signatures.rs`, `projects/server_core/tests.rs`.
- **projects/server_launch**: `projects/server_launch.rs`.
- **projects/server_plugins**: `projects/server_plugins.rs`, `projects/server_plugins/descriptor.rs`, `projects/server_plugins/tests.rs`.
- **projects/server_preflight**: `projects/server_preflight.rs`, `projects/server_preflight/properties.rs`, `projects/server_preflight/settings.rs`, `projects/server_preflight/tcp.rs`, `projects/server_preflight/tcp/linux.rs`, `projects/server_preflight/world.rs`.
- **projects/stored_path**: `projects/stored_path.rs`.
- **projects/tests**: `projects/tests.rs`.
- **projects/trash**: `projects/trash.rs`, `projects/trash/linux.rs`, `projects/trash/windows.rs`, `projects/trash/windows_native.rs`.
- **projects/tree_batch**: `projects/tree_batch.rs`, `projects/tree_batch/implementation.rs`, `projects/tree_batch/tests.rs`.
- **projects/undo**: `projects/undo.rs`, `projects/undo/tests.rs`.
- **src/ui/project***: `src/ui/project.rs`, `src/ui/project/clipboard.rs`, `src/ui/project/drag.rs`, `src/ui/project/glyphs.rs`, `src/ui/project/interaction.rs`, `src/ui/project/menu.rs`, `src/ui/project/plugins.rs`, `src/ui/project_editor_tests.rs`, `src/ui/projects.rs`.


## Проверки и ограничения

Контракт нативного визуального поведения не изменялся намеренно. Отдельно указываем, какие проверки выполнены на этом коммите, а какие относятся к прежним версиям. Автотесты геометрии и UI Lab не являются проверкой нативных окон на всех ОС.


- `cargo test -p msstudio-projects --lib --release --locked --offline -j1 -- --test-threads=2`: **257 прошли, 0 упали, 6 проигнорированы**; 7,09 с исполнения, 1 мин 40 с сборки/подготовки. Это пакет, включая настоящие операции синтетических временных репозиториев и покрытие Linux watcher/файловых разрешений, не полный workspace.
- Стресс-тест `clipped_rows_match_full_layout_at_group_edges_and_end_of_large_tree` дополнительно выполнен напрямую через системный `rustc --edition=2024 -O --test` с импортом **фактического** `src/ui/project/plugins/layout.rs` и трёх констант из `src/theme.rs`: **1/1**. Он сравнивает набор пересекающихся строк с линейным эталоном при 20 000 строках, у границ обеих групп, на последней строке и за ней.
- Отдельный release-микрозамер **только вычисления координат**, не всего GUI: 20 000 строк (24 логических px), разделители #200 и #18001 (9 px), внутренний отступ 4 px. 1000 различных viewport высотой 640 px, верх `(номер × 1379) % 479800 + 0.25`. Старый путь суммирует высоту, затем суммирует пересекающиеся индексы/координаты линейным обходом; новый считает высоту через `edge(len)` и посещает `layout.visible`. Одинаковая сумма `7824665030`; тривиальное исключение работы компилятором предотвращено `black_box`. После прогрева в пяти чередующихся раундах: **45,270–48,590 мс → 0,266–0,302 мс на 1000 viewport**, медиана 48,151 → 0,293 мс. Это экономия **около 0,048 мс на один такой пересчёт**, не ускорение всей IDE во столько же раз. Атомарные счётчики Arc, работа с моделью, аллокации/память всего процесса, GPU, реальная частота кадров и холодный старт отдельно не замерялись.
- Исходники независимо просмотрены вторым участником аудита: отмена до следующего чтения и проверки кандидата, границы экрана, внеэкранный reveal, пустая панель, разделители. Вызов, уже находящийся в ядре ОС, не прерывается. Публикация кэша не является отзывной после уже начавшейся фиксации.
- Для внешней проверки интегрированного приложения: UI Lab `workbench/server-many-plugins` и `workbench/plugins`, горизонтальная и вертикальная прокрутка, Home/End и стрелки с уходом за пределы viewport. Результат интеграционной/нативной проверки не предвосхищается. Не использовались настоящие серверные данные, Windows-VM, macOS, замеры idle процессора либо RSS.
