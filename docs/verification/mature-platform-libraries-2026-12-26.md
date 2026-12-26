# Аудит зрелых платформенных библиотек — 26.12.2026

По указанию владельца приоритет — проверенные временем, популярные, активно поддерживаемые библиотеки. Дата первого релиза, суммарные и recent downloads получены из публичного API crates.io на локальном nn-ws. Загрузки — показатель распространённости, не число пользователей и не доказательство отсутствия ошибок. Критерии принятия: соответствие текущим гарантиям, отсутствие лишнего OS-кода и приемлемый целевой graph; после принятия — локальные проверки, Windows/macOS нативно отдельно. Исходный pin `1e22c37`, отдельная ветка `refactor/portable-dynamic-loader`.

## Системное копирование, вставка и перетаскивание

| Пакет | Первый релиз / загрузки (total, recent) | Доп. normal/build пакеты Linux/Win/macOS | Решение |
| --- | --- | --- | --- |
| [`arboard 3.7.0`](https://crates.io/crates/arboard/3.7.0) | 2020-09-06 / 88,7M, 40,2M | 0/0/0 | Уже используется egui-winit. Не создаём второй экземпляр стека. |
| [`smithay-clipboard 0.7.3`](https://crates.io/crates/smithay-clipboard/0.7.3) | 2019-02-14 / 37,1M, 13,2M | уже в графе | Используется интеграцией Wayland. |
| [`wl-clipboard-rs 0.9.5`](https://crates.io/crates/wl-clipboard-rs/0.9.5) | 2019-02-12 / 39,4M, 24,1M | уже в графе | Реализация wayland-data-control, не универсальная замена DnD. |
| [`copypasta 0.10.2`](https://crates.io/crates/copypasta/0.10.2) | 2016 / 7,08M, 1,42M | +2/+1/+1 | Повторяет smithay, Linux alias ориентирован на X11, нужно отдельно выбирать Wayland. |
| [`clipboard-rs 0.3.6`](https://crates.io/crates/clipboard-rs/0.3.6) | 2024 / 1,95M, 1,39M | +1/+2/+5 (без image) | Собственная Wayland-сессия вместо borrowed display, read_to_end без нашего лимита; macOS/Win расширяют графы. |
| [`window_clipboard 0.5.1`](https://crates.io/crates/window_clipboard/0.5.1) | 2019 / 4,56M, 1,27M | +3/+1/+2 | Выбирает display, но дублирует clipboard_wayland/X11 без выигрыша в текущем функционале. |
| [`winit 0.30.13`](https://crates.io/crates/winit/0.30.13) | 2016-03-26 / 79,3M, 24,4M | уже в графе | Общие события окна уже используются. |
| [`tao`](https://crates.io/crates/tao) | 2021 / 62,4M | +51/+3/+7 с default backend 0.38 | Другой window/event-loop; на Linux GTK/D-Bus, несовместимая архитектура; не заменять winit. |

Терминал использует общий `egui_winit::clipboard::Clipboard` только в ответ на paste, сохраняет синхронное владение событием; DnD Wayland использует действующую очередь окна, учитывает цель, лимиты 4 МиБ / 4096 путей / 8 с, 4 transfers / 32 events. `smithay-client-toolkit` уже включён в граф, но не получает state/event queue winit как внешний пользователь. Существующий внутренний буфер копирования файлов проекта намеренный, не системный список файлов. Новый winit `0.31.0-beta.5` (08.12.2026) содержит DragEntered/DragPosition/DragDropped и асинхронный URI-list. Это перспективный реальный путь удалить нативные X11/Wayland/Windows обходы при стабильном релизе и обновлении egui/eframe; до этого не менять event loop и не брать beta.

## Файловые операции и чтение по смещению

Целевые графы рассчитаны `cargo tree -e normal,build --target ...` (x86_64 Linux, x86_64 Windows MSVC и aarch64 macOS) в отдельных временных манифестах и копиях lockfile, без пересборки отвергнутых кандидатов. Сравнение — пары package/version. Результаты не являются измерением их RAM/CPU.

| Пакет | Первый релиз / загрузки (total, recent) | Доп. пакеты Linux/Win/macOS | Решение |
| --- | --- | --- | --- |
| [`walkdir 3.1.1`](https://crates.io/crates/walkdir/3.1.1) | 2015-09-27 / 920,7M, 274,9M | +2/+3/+2 | У новой ветки 3.x есть `cursor::Dir` с OwnedFd/OwnedHandle, относительным открытием и повторно используемым буфером; старый API path-based. Windows перечисление использует FILE_FULL_DIR_INFO, метаданные списка не имеют file_index (это позиция перечисления), не дают наш 128-битный ID файла из FILE_ID_EXTD_DIR_INFO. Для кэша JAR и других доказательств пришлось бы оставить текущий backend либо открывать каждый объект. При исчерпании max_open новый Cursor также открывает root_parent + многокомпонентный путь; open_nofollow относится только к последнему компоненту, поэтому подмена промежуточного каталога на ссылку нарушает наш инвариант. Windows FileType::is_symlink распознаёт только name-surrogate reparse, а мы исключаем любые reparse/device. Простое перечисление с уже проверенным дескриптором возможно, но не удалит собственный DirEntries для кэша. Поэтому сейчас не подключаем; не утверждаем, что новый Cursor полностью path-based. |
| [`ignore 0.4.35`](https://crates.io/crates/ignore/0.4.35) | 2016-10-30 / 249,5M, 70,3M | не разрешался | В манифесте walkdir 2.x, globset и crossbeam-deque; использует gitignore-политику, не дескрипторные прокси проекта. |
| [`fs_at 0.2.1`](https://crates.io/crates/fs_at/0.2.1) | 2022-04-04 / 5,46M, 1,07M | +3/+4/+3 | Наиболее близкая к нашим `*at` семантике библиотека, но Windows NtCreateFile выставляет share READ|WRITE|DELETE без настройки (TODO в исходнике); нельзя удержать исполняемый путь без записи/удаления. `ensure_rootless` не эквивалентен one-component проверке. Нет полного handle-relative CAS/проверок/receipt, NativePath/запрета ADS. Последний релиз 2024-07-23. |
| [`positioned-io 0.3.5`](https://crates.io/crates/positioned-io/0.3.5), без default | 2016-07-06 / 9,76M, 2,14M | +1/+2/+1 | На Windows `ReadAt for File` создаёт file mapping после metadata, что не эквивалентно seek_read при ротации/усечении логов. Наша небольшая обёртка std сохраняет существующий контракт. |
| [`same-file 1.0.6`](https://crates.io/crates/same-file/1.0.6) | 2017-01-08 / 893,7M, 268,6M | см. walkdir | Не заменяет parent, volume, 128-bit ID, revision и проверки замены. |
| [`tempfile 3.27.0`](https://crates.io/crates/tempfile/3.27.0) | 2015-04-14 / 1 174,7M, 335,3M | предыдущий аудит | Зрелый crate, но persist/cleanup по имени не эквивалентен закреплённому объекту и нашему commit/sync/Undo. |
| [`filetime 0.2.30`](https://crates.io/crates/filetime/0.2.30) | 2015-05-04 / 542,5M, 152,2M | не нужен | std FileTimes/set_times уже доступны и используются; change_time/identity не заменяет. |

Нормализация путей: `dunce 1.0.5` (512,1M, с 2017), `normpath 1.5.2` (50,8M, с 2020), `path-clean 1.0.1` (45,3M, с 2018), `os_str_bytes 7.2.1` (221,0M, с 2019) не делают безопасную семантику реального пути из строк и не должны менять формат NativePath (UTF-8 / Unix bytes / Windows UTF-16), проверку reserved names/ADS или идентичность. Для ранее рассмотренных альтернатив `open`, `opener`, `rfd`, `portable-pty`, `notify`, `cap-std`, `trash` см. предыдущие отчёты: распространённость не отменяет конкретные поведенческие различия.

## Дополнительные диалоги и процессы

| Пакет | Первый релиз / загрузки (total, recent) | Ограничение |
| --- | --- | --- |
| [`rfd`](https://crates.io/crates/rfd) | 2020 / 61,15M, 29,41M | Уже исследован: результат не различает cancel и ошибку, на отдельных backend теряется native path. |
| [`tinyfiledialogs 3.9.1`](https://crates.io/crates/tinyfiledialogs/3.9.1) | 2016 / 2,08M, 0,64M | Последний релиз 2022; `Option<String>`, CStr::to_string_lossy, CString::new(...).unwrap; потеря не-UTF8, C build. |
| [`open`](https://crates.io/crates/open) / [`opener`](https://crates.io/crates/opener) | 2015 / 88,96M, 33,23M; 2018 / 52,94M, 17,31M | У прежних выводов нет изменений: встроенные fallback и нормализация пути нарушают проверку назначения и подтверждение результата. |
| [`shared_child 1.1.2`](https://crates.io/crates/shared_child/1.1.2) | 2017 / 67,71M, 14,73M | Принимает std::process::Command/Child, не Windows owned HANDLE + Job + ConPTY. |
| [`duct 1.1.2`](https://crates.io/crates/duct/1.1.2) | 2016 / 49,79M, 9,98M | Обёртка std Command, os_pipe/shared_child/shared_thread и фоновые capture threads; не сохраняет ConPTY старт. |
| [`subprocess 1.2.3`](https://crates.io/crates/subprocess/1.2.3) | 2017 / 22,18M, 2,64M | Не предоставляет ConPTY+Job до resume. |
| [`os_pipe 1.2.4`](https://crates.io/crates/os_pipe/1.2.4) | 147,68M, 44,32M | Автор рекомендует std::io::pipe начиная с Rust 1.87; ни тот ни другой API не сохраняют явно заданный буфер ConPTY 16 KiB. |

## Реализовано: зрелая общая библиотека динамической загрузки

[`libloading`](https://crates.io/crates/libloading) — первый релиз 2015-11-08, 752,3M total / 213,8M recent; стабильная уже используемая версия `0.8.9` (2025-09-21), новая несовместимая серия `0.9.1` (2026-11-13) специально не добавлен. На Linux уже прямая зависимость, Windows/macOS уже присутствует транзитивно. В Windows ConPTY использована `Library::open_already_loaded("kernel32.dll")` (GetModuleHandleExW с refcount; не ищет и не загружает DLL из cwd/PATH) и типизированный `get::<Create/Resize/Close>` вместо ручного `transmute`. Храним RAII Library в Api до Console::drop. Опциональный ConPTY, явное приложение, cwd, suspended → Job → resume и прочие гарантии сохранены. 0 новых пакетов на всех трёх таргетах, lockfile без изменений, удалена только эффективная Windows-feature Win32_System_LibraryLoader. Независимое ревью exact pin `9a83e09e2006132d8bceec41165e62a7f3b5e70a` — PASS. Проверены ABI pin crates и два изолированных host-теста generic Symbol API (missing symbol, вызов getpid); это не runtime-тест ConPTY.

## Общий Linux release-gate

На nn-ws, pin `9a83e09e2006132d8bceec41165e62a7f3b5e70a`: `cargo fmt --all --check`, `cargo clippy --release --locked --offline --all-targets --jobs 4 -- -D warnings`, `cargo test --release --locked --offline --all-targets --jobs 4 --quiet -- --test-threads=1`, `cargo build --release --locked --offline --jobs 4` — PASS. 297 + 370 = 667 тестов, 5 штатно пропущены, 0 падений. Итоговый ELF побайтно идентичен предыдущей проверенной Linux-сборке (27 685 112 байт, обе SHA-256 `b5f4e77dc8e705a09b311bd39ff8d0dfa5f33bf7ae5729252b85a27f6bc13568`). Поэтому не повторяли A/B памяти и CPU на тех же байтах, не заявляем новый runtime замер. Изменения касаются только Windows; нативная Windows и macOS не проверены. Ни dev/main, ни remote не меняли.
