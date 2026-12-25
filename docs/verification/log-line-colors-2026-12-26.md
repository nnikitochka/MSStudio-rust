# Цветовые границы записей и продолжения исключений — 26.12.2026

База локального dev `e21a326`; точный product `7db8e790bb90b27764a17a18b7783a7c7ad3a62b` с родителями `ef580b6` и `d1d7aec`. Независимое Astra Max review — APPROVE обоих изменений и точного merge. Правило AGENTS: тематические ветки интегрируются только в локальный dev; main/remote не изменялись.

Причина пользовательского дефекта: незавершённая legacy/ANSI/MiniMessage разметка предыдущей записи продолжала создавать явные spans, перекрывающие собственный уровень следующих записей. Проверка ограниченной выборки реальных журналов другой задачей обнаружила: все 49 явных ERROR-заголовков соответствовали поддержанному формату, в одной текущей выборке 33 из 34 ERROR следовали за unreset legacy markers; также есть строки stack trace после реальных ERROR. Не воспроизводим содержимое пользовательского лога в тестах. Исправление обрывает все записанные scopes на физическом LF/CRLF исключительно в политике Logs. Проверенный цветной `Line` wrapper полного throwable даёт цвет только строгим строкам Java stack trace до нового заголовка или постороннего текста; fallback/неподтверждённый wrapper не угадывает продолжение. На новой странице контекст неизвестен. Исходные данные, raw offsets, visible Find/clipboard и generic multiline режим сохранены.

## Автоматические и нативные проверки

- `cargo fmt --all --check`, `cargo clippy --release --locked --offline --all-targets -j1 -- -D warnings`, `cargo test --release --locked --offline -j1` — **637/637** (276 библиотечных, 361 бинарных; 5 прежних ignored), `cargo build --release --locked --offline -j1` — PASS. Новые регрессии: LF/CRLF и полный reset legacy, ANSI и MiniMessage/градиента; Unicode, настоящий delimiter vs visual wrap/inserted newline, plain borrowed memory path, generic continuous mode; actual INFO/WARN/ERROR vs raw слова; доказанный throwable-wrapper, исключения/кадры/causes/elisions и отрицательные случаи.
- Точный release SHA256 `dffff6ccc10288d69ef9294b172af95020800b4d5dbeedf02c7c5442e65dbe8f`. Сохранённый `msstudio-final`, логи и native captures в отдельном target `log-line-color-e21a326`.
- Arch Linux, isolated KWin Wayland/XWayland, Vulkan, окно 1180×760, только синтетический профиль, лог и JAR с проверенной TCA `%highlightError{…%n%xEx{full}}`; сервер/Java не запускали. **Before** старый release SHA256 `6e12f32f485152ca04a0b1a6380b7bfe0f9bf19863262dab448cedda30b9e3a3`; **after** точный новый release. Обе native проверки exit0. Фактические пиксели заданного цвета (±5 RGB, по области ряда), не OCR:

| Ряд | До | После |
| --- | ---: | ---: |
| MenaR (записанный gold/cyan) | 80/141 | 80/141 |
| Следующий INFO: gold / normal | 375/0 | 0/400 |
| Следующий WARN: gold / yellow | 319/0 | 0/505 |
| Следующий ERROR: gold / red | 356/0 | 0/550 |
| Исключение, frame, cause, elision: red | 0/0/0/0 | 694/554/590/100 |
| Посторонний текст с ERROR: red / normal | 0/0 (gold 257) | 0/263 |
| INFO после unclosed ANSI / MiniMessage (normal) | 0/0 | 303/262 |

Последний WARN снова жёлтый (462 px), исходный явно записанный цвет при этом остаётся на своей записи. Ctrl+C реального выделения через inline legacy marker вернул ровно `LEFTRIGHT`. SHA256 исходных synthetic log/JAR/файлов не изменились. `before/log-boundary-crop.png`, `after/log-boundary-crop.png`, `before.log`, `after.log`. Другие ОС и реальные запущенные серверы не проверялись.
