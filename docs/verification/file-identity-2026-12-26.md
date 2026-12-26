# Общая физическая идентичность файла — 26.12.2026

Локальный Arch Linux nn-ws, pin до задачи `3361cac`, ветка `feature/portable-windows`. Цель — один API идентичности уже открытого файла, без повторного открытия по имени.

- [file-id 0.2.3](https://docs.rs/file-id/0.2.3/file_id/): просмотр опубликованных исходников. Публичные get_file_id/get_high_res_file_id/get_low_res_file_id принимают путь; на Unix metadata следует по symlink, на Windows выполняется повторное открытие, обычный get_file_id допускает fallback 128→64-bit. Вариант get_file_info_ex(&File) приватный; link count не предоставляется. Не подключать.
- [same-file 1.0.6](https://docs.rs/same-file/1.0.6/same_file/struct.Handle.html): проверено по локальному registry. Handle::from_file(File) потребляет владение, Windows Key хранит только 64-bit index и volume, исходники описывают неуникальность такого ID на ReFS. Не использовать вместо строгого FILE_ID_INFO.

`project_files::file_identity::FileIdentity` состоит из u64 устройства/тома и u128 индекса. Unix metadata/fstat используют физические dev+ino, Linux alias проецирует имеющиеся major/minor statx через rustix makedev, Windows использует все 16 байт FILE_ID_INFO. Получение полного Windows ID и количества hard links перенесено без изменения вызовов; прежние link-sensitive сравнения сохранены через reexport. Это тип для физической идентичности, не версия и не доказательство принадлежности имени: открытые guards, повторная проверка исходных путей, parent, statx mount ID, nofollow и ревизии отдельно. Дисковые форматы stamp, raw listing и recovery не менялись.

Новых пакетов или features нет на любой ОС: Cargo.toml и Cargo.lock не изменены. В изолированном офлайн Rust harness из точного нового модуля 3/3 PASS + Clippy -D warnings:
- открытый File сохраняет id после rename; копия и новый файл по прежнему имени с теми же байтами имеют другие ID;
- реальные Unix metadata/fstat и Linux statx одного дескриптора дают одинаковый физический ID;
- синтетическое изменение старших битов Windows File ID/volume не теряется.
Форматирование и diff-check успешны. Нативный Windows/macOS не запускался; интеграционные тесты полного приложения проводятся отдельно.

Итоговый Linux gate на nn-ws, pin `5fe8730be1cb30f16ab543437a97962271c4f753`, независимое source review PASS: `cargo fmt --all --check`, `cargo clippy --release --locked --offline --all-targets --jobs 4 -- -D warnings`, `cargo test --release --locked --offline --all-targets --jobs 4 --quiet -- --test-threads=1`, `cargo build --release --locked --offline --jobs 4` — PASS. 308 библиотечных + 375 бинарных = 683 теста; 6 штатно ignored (опциональный установленный Nerd Font отдельно ранее проверен), 0 ошибок. Итоговый ELF 28 075 160 Б, SHA-256 `aad1f99492f0f2617e07c05dc15dee0b1be7a038000c07970cc034cb3382008f`, `target/release/msstudio` в `feature/portable-windows`. Windows/macOS нативно не проверялись. User dev/main и remote не изменяли.
