# Следующий аудит платформенных адаптеров — 26.12.2026

Исходная ветка `feature/portable-windows`, `a81f66a`, проверка на локальном Arch Linux. Цель: использовать общие API, если они не нарушают уже проверенные свойства поведения и безопасности. Сторонние backend не подключаются только ради уменьшения числа строк.

## Открытие файлов и папок

`cargo tree -e normal,build` сравнивался на целевых Linux x86_64 / Windows x86_64 MSVC / macOS aarch64. Это активные целевые графы, не перечень всего lockfile и не измерение Windows/macOS RAM.

| Кандидат | Дополнительные пакеты Linux / Windows / macOS | Итог |
| --- | ---: | --- |
| [`open 5.4.5`](https://docs.rs/open/5.4.5/open/) | +3 / +1 / +1 (с ShellExecute feature +3/+2/+1) | Не подключать: выбор Linux launcher и встроенный fallback не позволяют повторно проверить путь; xdg-open может жить вместе с GUI, detached hand-off не даёт прежнего контракта; особые Windows пути/STA требуют дополнительных гарантий. |
| [`opener 0.9.0`](https://docs.rs/opener/0.9.0/opener/) + reveal | +38 / +2 / +1 (без reveal +1/+2/+1) | Не подключать: Linux reveal использует D-Bus→портал→fallback без контролируемой повторной проверки назначения, не различает OpenedParent, detached launcher не гарантирует статус; Windows нормализует путь при retry. |
| [`showfile 0.1.1`](https://docs.rs/showfile/0.1.1/showfile/) + rustbus | +9 / +3 / +3 (Linux zbus +69, gio +14) | Не подключать: API не возвращает результат раскрытия и не позволяет безопасно выбрать наш fallback; на Windows удаляет verbatim/UNC prefix. |
| [`dunce 1.0.5`](https://docs.rs/dunce/1.0.5/dunce/fn.simplified.html) | Не принят | Для безопасного запуска пришлось бы оставить собственную проверку всех компонентов: встроенный список reserved names не покрывает все случаи `COM¹`/`LPT¹`, `CONIN$`/`CONOUT$`; `file_stem` для многоточечных расширений не эквивалентен существующей строгой проверке. Кроме того, не-Unicode путь не преобразуется, а собственный UTF-16 код умеет это. Не заменяем закреплённые пути на упрощённые. |

Уже используемые `windows-sys` Win32_System_Com, Win32_UI_Shell и глобализация позволяют заменить вручную объявленные FFI-функции штатными сигнатурами без добавления crate. Linux launcher и контролируемая повторная проверка перед отдельным выполнением сохраняются.

## Терминал, процессы и оконные события

| Кандидат | Дополнительные пакеты Linux / Windows / macOS | Итог |
| --- | ---: | --- |
| [`process-wrap` 11.1.0](https://docs.rs/process-wrap/11.1.0/process_wrap/) с необходимыми std/session/job/kill/creation | +2 / +13 / +2 | Не подходит для ConPTY: `std::process::Command` не предоставляет требуемый STARTUPINFOEXW/атрибут pseudoconsole. Unix fchdir/TIOCSCTTY всё равно нужны. |
| [`command-group` 5.0.1](https://docs.rs/command-group/5.0.1/command_group/) | +2 / +2 / +2 | Создаёт группу, не controlling terminal/session; не заменяет точное владение ConPTY и запуск в закреплённом cwd. |
| [`which` 8.0.7](https://docs.rs/which/8.0.7/which/) | +1 / +1 / +1 | Наш bounded absolute PATH + исключение root/pin и повторная проверка JAR должны остаться; стандартная семантика поиска отличается, код не упрощает. |
| [`conpty` 0.7.0](https://docs.rs/conpty/0.7.0/conpty/) (только Windows) | 0 / +4 / 0 | Нет нужной последовательности explicit executable, suspended → Job → resume. |
| [`winpty-rs` 1.0.8](https://docs.rs/winpty-rs/1.0.8/winpty_rs/) (только Windows, ConPTY) | 0 / +5 / 0 | Та же проблема владения процессом; Windows native build имеет дополнительные build prerequisites. |

У текущего `rustix-openpty` уже включён `rustix/termios`, а `rustix/fs` — прямо. Можно заменить ручные `fcntl` и `TIOCSWINSZ` безопасными обёртками с прежними status flags и вычислением всех четырёх полей winsize. Не менять закреплённый cwd, создание session/controlling tty, завершение и reaping детей. В Windows ConPTY оставить текущий нативный запуск. `egui-winit` уже обеспечивает clipboard, но RequestPaste не связывает deferred result с владельцем PTY и не сообщает пустой буфер; текущий ограниченный терминальный ввод не заменяем. `winit 0.30.13` не выдаёт эквивалентные Wayland DnD events, а X11 DroppedFile не содержит нужной позиции. Не ломаем существующие native drop adapters.

## Общий recovery-протокол (отложено до интеграции raw v2)

Не смешивать сделанный независимо черновой рефакторинг v1 с отдельными ветками увеличения размера редактора/журнала. Новый raw v2 хранит потоковые данные, и общий протокол следует извлекать после объединения этих изменений: общий format/Identity/hash/лимиты и операции перечисления/валидации; платформенные pinned handles, ACL, CAS и гарантии commit/remove/sync оставить в backend. Не материализовать два больших текста, не менять формат на диске и отдельно проверить Windows-потоковое сравнение перед поддержкой больших черновиков.

## Файловые операции и корзина

Для этой группы проверены официальные манифесты и исходники относительно графов исходной сборки; оценки ниже — нижние границы дополнительных normal-пакетов из манифестов, не полная сборка кандидатов и не замер рантайма. Ни одна новая файловая зависимость не принимается.

| Библиотека | Linux / Windows / macOS (минимум) | Причина отказаться |
| --- | ---: | --- |
| [`cap-std 4.0.3` + cap-fs-ext](https://docs.rs/crate/cap-primitives/4.0.3/source/) | ≥10/10/9 | Путь beneath-root недостаточен: разрешение внутриконтурных ссылок не эквивалентно запрету ссылок всех компонентов; нет нужного NOREPLACE/identity/CAS/ACL/ADS/Undo. |
| [`file-id 0.2.3`](https://docs.rs/crate/file-id/0.2.3/source/src/lib.rs) / `same-file 1.0.6` | ≥1/2/1 для file-id | ID по имени или упрощённый дескриптор не заменяет закрепление открытого объекта, mount/parent/revision и гарантии записи. |
| [`tempfile 3.27.0`](https://docs.rs/crate/tempfile/3.27.0/source/src/file/mod.rs) | ≥2/1/2 | persist/cleanup по имени, нет требуемого sync и закрепления объекта. Не заменять временные файлы autosave/cache/recovery/copy; для тестов не требуется новую зависимость. |
| `atomicwrites 0.4.4` / [`atomic-write-file 0.3.1`](https://docs.rs/crate/atomic-write-file/0.3.1/source/src/lib.rs) | ≥3/2/4 и ≥3/2/2 | rename/sync сами по себе не сохраняют ACL/ADS/xattr/версию и условия безопасной замены. |
| `fs4 1.1.1`, `fd-lock`, `fs2` | дополнительные пакеты | `std::fs::File::{lock,lock_shared,try_lock,try_lock_shared}` уже решает текущие задачи. |
| [`trash 5.4.2`](https://docs.rs/crate/trash/5.4.2) и альтернативы | Не принят | Unmaintained; основной delete не возвращает подтверждённый receipt, Linux допускает copy/unlink между томами, не соблюдает текущие требования физической идентичности/Undo. |

Отдельный потенциальный риск Windows: существующий `IFileOperation::DeleteItem` запрашивает recycle и предупреждение о необратимом удалении, но не доказывает невозможность такого fallback до мутации. Выделенный [`ITransferSource::RecycleItem`](https://learn.microsoft.com/windows/win32/api/shobjidl_core/nf-shobjidl_core-itransfersource-recycleitem) возвращает объект в месте корзины, а `RemoveItem` является другой операцией. Это перспективное отдельное исправление с использованием уже имеющихся Windows bindings; нельзя менять удаление файлов без отдельного согласования и нативной проверки на Windows (исключительно синтетические файлы, в том числе недоступная корзина, подмена имени, сохранение receipt/Undo). Не изменено на этом этапе. Риск выявлен по исходникам, не воспроизведён нативно.
