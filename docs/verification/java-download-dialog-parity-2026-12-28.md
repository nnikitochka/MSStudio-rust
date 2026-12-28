# Дочернее окно загрузки Java — 28.12.2026

Локально, nn-ws, Linux, release. Исходная проверка `6a683bd` (программный код `11bfc64`): диалог параметров запуска перемещается, но окно загрузки не принимает drag/resize; родитель заменяется вместо показа под дочерней формой. Проверка исправления:

- `cargo test -p msstudio-projects --release --locked --offline -j1 full_dialog_geometries_are_global_independent_and_legacy_safe` — 1/1; два окна сохраняют независимые размер/позицию, читаются из сессии, сбрасываются отдельно.
- `cargo test -p msstudio --bin msstudio --release --locked --offline -j1 ui::modal_action::tests` — 8/8; новое покрытие двух модалей проверяет передачу Enter только активному окну и слой при закрытии/повторном открытии.
- `cargo fmt --all --check`, `git diff --check`, `cargo build -p msstudio --release --locked --offline -j1` — успешно. SHA-256 release: `dc188fafc2efd845cde6673f7ead7c8bc3f250777decfc6acf25e8204c1041ee`. Нет новых зависимостей.

Повторная нативная проверка родителя, геометрии, фокуса и переходных кадров передана независимому ревью. Windows/macOS нативно не проверялись.
