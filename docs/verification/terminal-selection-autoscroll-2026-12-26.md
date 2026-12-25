# Автопрокрутка терминального выделения — 26.12.2026

Локальная машина владельца `nn-ws`, Arch Linux, обычный релизный UI MS Studio, изолированная KWin/XWayland Vulkan сессия; синтетическая обычная оболочка и пронумерованный вывод, без запуска серверов и изменения настоящих конфигураций.

## Источник поведения

Локальный исходник IntelliJ IDEA: `plugins/terminal/frontend/.../TerminalEditorFactory.kt`, `TerminalEventDispatcher.kt`, `TerminalMouseEventsHandlerImpl.kt` (выбор локального editor selection либо mouse-report); `platform/platform-impl/.../EditorImpl.java:3395–3535, 3809–3898, 4885` (`ScrollingTimer`, выход за visible area, прекращение на release); `EditorRegistry.kt:176`, `registry.properties:510` (100 мс); `EditorSettingsExternalizable.java:1146–1147`, `ScrollPositionCalculatorImpl.kt:160–181` (`RELATIVE`, offset 1/jump 0). Копируем 20 px, 100 мс, целочисленные пороги и скорость, сохраняем текущую фазу при движении наружу. Фиксированная VT-сетка использует атомарное продвижение настоящего endpoint на целые строки и соответствующую прокрутку; нет второй истории и фонового polling.

## До исправления

Независимый нативный прогон на свежем до исправления ELF SHA-256 `8d4e275820662b857323d1981bf8c82038af244b16840d7153dc55464502a069` (`8ad3e5b`): 240 строк `ROWxxxx`, удержание LMB с неподвижным указателем выше viewport в течение 1,45 с не меняло thumb (715,5), clipboard содержал только `ROW0235..0237` текущего окна. При удержании ниже viewport в середине истории thumb 648,5 оставался неподвижным, clipboard только `ROW0115..0119`. Compositor screenshots `target/terminal-autoscroll-review-baseline/up-held-compositor.png`, `down-held-compositor.png` лично проверены независимым reviewer; используем compositor, поскольку XGetImage может возвращать устаревшие пиксели XWayland.

## Реализация

`Selection.endpoint()` — точный read-only доступ к движущейся точке уже vendored Alacritty. `ViewOp::AdvanceSelection` передаётся существующему worker и под одним lock продолжает выделение с сохранением anchor и side, использует реальные границы и relative viewport. Сеанс может завершиться и сохранять историю — операция поддерживается без перезапуска оболочки. Очередь не смешивает жест с PTY input; отмена epoch превращает запоздалые шаги в no-op, не удаляет и не переставляет произвольные view-операции. Реальная ротация истории и новый вывод сохраняют направление через данные VT. `Gesture` владеет временем только в активном local LMB capture, состояние привязано к TabId/геометрии/режиму. Перед timed dispatch уже известны события release, reentry и текущий владелец кадра. Нет дополнительных зависимостей, фонового потока или постоянного repaint.

## Проверка после исправления

Точный ELF SHA-256 `ac9c2d143383eb82239656252455a50c41df1aed5165222594024f22fde8843f`, pin `target/terminal-selection-scroll/msstudio-exact` и `target/release/msstudio` совпали после сборки. `cargo fmt --all --check`, `cargo test --release --locked --offline -j1 -- --test-threads=1` (**581 passed: 242 lib + 339 bin, 5 прежних ignored**), `cargo clippy --release --locked --offline --all-targets -- -D warnings`, `cargo build --release --locked --offline -j1` — PASS. Проверены пороги 1/5/19/20/21/39/40/60px в обе стороны, первая полная серия циклов, изменение расстояния без reset и coalescing, owner/geometry/alternate/return/release/bounds, устаревшие шаги, очередь и живое вращение истории с сохранённым endpoint/anchor. Прежние local-selection и TUI/clipboard тесты остаются зелёными.

| Нативный сценарий | До | После |
| --- | --- | --- |
| Неподвижный указатель выше viewport с удержанием LMB | thumb 715,5 без изменений, 3 полные строки | thumb 715,5→707,5→665,5 во время удержания, clipboard ROW0138–0237 (100 последовательных строк) |
| Неподвижный указатель ниже всего окна с удержанием LMB, начат из середины истории | thumb 648,5 без изменений, 5 полных строк | thumb 648,5→655,5→697,5 во время удержания, clipboard ROW0115–0214 (100 последовательных строк) |
| Отпускание после движения вверх/вниз | — | конечные thumb 661,5/701,5, по два compositor sample без дальнейшего движения |
| Возврат внутрь с ещё удерживаемой LMB | — | thumb 648,5→627,5 снаружи; после входа 625,5 в обоих последующих кадрах, ~1,67 с sampling |
| Нормальный VT mouse-reporting (`?1002h`, `?1006h`) | — | thumb 715,5 неизменен; синтетическая оболочка получила только SGR press/move/release, никаких timer-байтов |
| Shift-local override в том же режиме | — | thumb 715,5→683,5, clipboard ROW0170–0237 (68 последовательных строк); новых байтов PTY нет |
| Смена фокуса Alt+1 во время local LMB capture | — | thumb 666,5→666,5 при удержании, новых байтов PTY нет |
| Простой после жеста | — | 0 CPU ticks приложения за 1 с в выбранном изолированном сценарии |

Compositor screenshots во время удержания действительно показывают новые строки истории (например, UP ROW0144…0150 вместо исходных ROW0234…0239). Они лично просмотрены writer и независимым reviewer. Время внешнего захвата `spectacle` входит в wall-clock удержания (пары проб UP ~490 и 2444 мс, DOWN ~457 и 2455 мс); поэтому не выдаём число строк за строгий measured 100ms benchmark IDEA. Exact cadence подтверждён исходником и unit-тестами; нативно доказано продолжение без движения, обе стороны, остановка, отсутствие неожиданных PTY байтов, сохранность синтетического файла. Изолированные порталы могли вывести служебные warnings; оба нативных скрипта завершили проверки. Локальные артефакты: `target/terminal-autoscroll-review-baseline/`, `target/terminal-autoscroll-review-after/{native.log,result.json,*-compositor.png,*-selection.txt}`, `target/terminal-selection-scroll/{native-report.log,*-compositor.png}`. Реальные серверы не запускались, файлы не переносились. Не заявляем пиксельное/тайминговое совпадение Swing и WGPU на всех ОС; source-паритет описан выше, native проверен на этом оборудовании.
