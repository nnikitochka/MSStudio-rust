# Локальный аудит анализаторов, декларативных расширений и поиска

База `1f89b18`, Linux nn-ws, рабочая ветка `audit/languages-search`. Область: languages, extensions, config_search в projects, отслеживаемый публичный SDK. Приватные плагины, реальные серверные конфиги и незакоммиченные файлы не читались. Документ различает проверку исходников, запуск тестов, расчёт размера и то, что не подтверждено.

## Исправленные случаи

| Пользовательский сценарий / исходник до правки | Доказательство и результат |
|---|---|
| Панель настроек → Paper → несколько полей из одной YAML-карты; `yaml/completion.rs:323–439` | `scalar_pair` на каждый путь проверял все ключи с одним бюджетом 4096. В синтетике из пяти **действительных путей панели** и 1100 дополнительных ключей: вместо пяти полных обходов корня по 1103 узла теперь один; выбранная ветвь разбирается один раз. При окончании бюджета не публикуются значения непроверенной карты. Повторный ключ в конце корня скрывает все поля, дубль внутри вложенной секции не мешает независимым секциям. Тест `paper_settings_share_the_root_scan_and_never_accept_an_ambiguous_mapping` прошёл. Время/память всего приложения до и после не измерялись. |
| Markdown Live Preview → повторный разбор CRLF; `markdown.rs:266` | Состояние из `edited_line` включало CR в ширину строки, а `Document::parse` не включало. Для исходного CRLF теперь одинаковы колонки и диапазоны после ввода и при повторном открытии. Регрессия `crlf_preview_after_typing_has_the_same_columns_and_ranges_as_reopening` прошла. Обычный редактируемый буфер IDE нормализует CRLF; расхождение подтверждено именно на API Markdown, мерцание в нативном окне не воспроизводилось. |
| Открытие Markdown, даже без таблиц; `markdown.rs:570` | До исправления повторный разбор таблиц создавал `Vec<&str>` всех строк. Используется уже существующий индекс смещений; диапазоны одинаково вычисляются для таблиц и складок. При 25 000 строк исключено минимум **0,40 МБ** полезной ёмкости временного массива на x86-64 (25 000 × 16 байт); это расчёт размера удалённой структуры, **не замер RSS**. Если документ не начинается с `---`, не выполняется и предварительный поиск конца front matter. Результаты эталонов таблиц и fold-тесты прошли. |
| Учёт RAM таблиц Markdown; `markdown.rs:206–215` | Массив колонок один на таблицу (`Arc`), но в `Document::bytes` учитывался на каждую строку. Теперь он учитывается один раз при публикации таблицы. Это исправление расчёта бюджета, не обещание уменьшить память самих колонок. |
| Глобальный поиск → «Текст» → переход к совпадению в первой строке UTF-8 c BOM | Поиск работает по сырому дисковому тексту, а загрузчик обычной вкладки убирает BOM. Переход на первую строку сдвигался на символ вправо. Навигация теперь учитывает кодировку **уже открытого документа**, не меняет байтовые границы/фрагмент результата; смешанный read-only сохраняет BOM, вторая строка и диагностика не меняются. Тест действий приложения: `presentation::search::tests::opening_disk_match_accounts_for_bom_only_in_a_decoded_first_line`; на момент этого отчёта он подготовлен, выполнение в общем интеграционном прогоне. |

Декомпозиция не меняет публичный Rust API: 1029 строк YAML completion → 730 строк completion, 186 строк общих правил CST и 189 строк чтения настроек (с тестом). Самая крупная Markdown-модель: 1003 → 844 строки, отдельный модуль таблиц 180 строк. Новых зависимостей или потоков нет.

## Другие гипотезы и границы

| Подсистема | Что проверялось | Результат |
|---|---|---|
| YAML highlights, Saphyr, completion | Отдельный валидатор и подсветка — повтор одного и того же? Дубль ключа/alias/недописанная строка/сложное имя/байтовые границы после BOM. | Валидатор и CST отвечают за разное. Бюджет alias/глубины и промежуточный статус не удалялись; действующие языковые регрессии прошли. Код обработки материала не подменяли и приватные данные не использовали. |
| JSON/TOML | Строгая валидность и цвета в неполном файле, UTF-8, знаки чисел, недопустимые escape, расходы двух стадий. | Авторитетная проверка не заменяется эвристическим лексером. Существующие проверки границ, syntax reasons и эталоны прошли; новых замеров отдельных парсеров не было. |
| HOCON / Properties | Не происходит ли I/O при include; вложенность, продолжение логической строки, дубли/Java Unicode, ограничение сканера. | HOCON обрабатывает структуру без разрешения внешних ссылок; Properties использует сканер локальных строк. Проверки с синтетическим корпусом Lightbend и записанным OpenJDK-эталоном прошли; внешние JVM для корпусной генерации не запускались. |
| SH / BAT / SNBT | Лишняя повторная CST, отображение диапазонов после CRLF/BOM/виртуального LF, ложное обещание полной семантики BAT. | SH/BAT inspection и подсветка используют одно дерево с ограничениями, SNBT получает типизированный анализ из codecs; целевые регрессии в пакете прошли. Актуального замера старта/heap этих форматов не делали. |
| Проекции, структуры, sticky, скобки и подсказки | Не присваивается ли временному снимку статус валидного, не пропадают ли диапазоны при правке, не подсвечиваются ли строки/комментарии как скобки. | Отдельные семантический индекс и визуальная проекция уже реализованы. На синтетических тестах sticky/folds/braces и UTF-8 ranges регрессии не получено; сравнения кадров IDEA/MS Studio этим аудитом не проводилось. |
| Minecraft color preview | Безграничный кэш декодированных значений? Сохранение соответствия исходнику при Unicode escapes. | Декодирование на стороне languages ограничено длиной одного значения, lookup по точным исходным границам; групповой тест offsets прошёл. Время рендера и кэш в UI вне этой проверки. |
| Поток глобального поиска | Повторный скан всего сервера в простое, чтение неподходящих каталогов, потеря отмены/публикация устаревшего поколения, Unicode lowercase. | По коду: ленивый worker, condition variable, поколение, bounded чтение и количество результатов; локальное чтение выполняется между проверками отмены, медленное чтение с диска не прерывается посередине. Case folding создаёт временную строку на строку ввода; CPU/RSS и определяющее влияние на реальную задержку не измерялись, замена алгоритма не обоснована. Тесты пакета projects в выделенное окно не запускались. |
| Расширения / Java SDK | Не исполняется ли JAR в runtime; повторный YAML-разбор; ограничения глубины/правил/элементов; является ли Java частью процесса IDE. | В рассмотренном Rust-коде декларативный JSON, валидация по уже разобранной модели, ограниченные посещения/объём. Kotlin DSL запускает Java только для сборки манифеста; упаковка публичного примера включает манифест, а не классы. Не проверяли установку пользовательского расширения, не собирали SDK Gradle, не прогоняли отдельный пакет extensions. Работа загрузчика JAR и чтения каталога материалов ядра в projects вне заявленной зоны. |

## Выполненные проверки

- `cargo test -p msstudio-languages --release --locked --offline -j1` на nn-ws: **108 прошли, 0 упали, 0 проигнорированы**; 0 doc-tests. Сборка 71 с, сами тесты 0,03 с. В числе проверок синтетический широкий YAML, дубль в конце, вложенный дубль, CRLF и существующие workload/граничные тесты. Это не внешняя серия нагрузочных замеров.
- Выполнены rustfmt для затронутых Rust-файлов и `git diff --cached --check` перед коммитами. Проверки всего workspace, фактического RSS, компиляции Windows/macOS и реального нажатия кнопок в GUI в этом независимом проходе **не выполнялись**. Нативный интерфейс/геометрия не менялись.
- Ограничение аудита: проведена структурная инвентаризация всех перечисленных ниже путей, углублённая проверка разобранных выше механизмов и запуск всего пакета languages, **не** построчное доказательство отсутствия всех дефектов.

## Файловое покрытие

Ниже — отслеживаемые пути базовой ревизии в этой зоне (в том числе манифесты, сохранённые эталоны и тесты). Число строк — на базе, до рефакторинга. Файлы данных учитываются отдельно от исполняемого кода. Новые файлы в соответствующих исправлениях: `crates/languages/src/yaml/{cst,scalars}.rs`, `crates/languages/src/markdown/tables.rs`. Точка обращения из формы — `crates/app/src/configuration.rs`; точка перехода из поиска — `crates/app/src/presentation{.rs,/projects.rs,/search.rs}`.

- `crates/extensions/Cargo.toml` (10)
- `crates/extensions/src/lib.rs` (11)
- `crates/extensions/src/manifest.rs` (406)
- `crates/extensions/src/preferences.rs` (47)
- `crates/extensions/src/validation.rs` (156)
- `crates/languages/Cargo.toml` (23)
- `crates/languages/src/color_preview.rs` (275)
- `crates/languages/src/color_preview/offsets.rs` (145)
- `crates/languages/src/hocon.rs` (191)
- `crates/languages/src/hocon/fixtures/lightbend-1.4.9.json` (322)
- `crates/languages/src/hocon/grammar.rs` (481)
- `crates/languages/src/hocon/lexer.rs` (351)
- `crates/languages/src/hocon/tests.rs` (319)
- `crates/languages/src/json.rs` (173)
- `crates/languages/src/json/diagnostic.rs` (121)
- `crates/languages/src/json/fixtures/fixture.colors` (66)
- `crates/languages/src/json/fixtures/fixture.json` (9)
- `crates/languages/src/json/highlight.rs` (56)
- `crates/languages/src/json/lexical.rs` (204)
- `crates/languages/src/json/tests.rs` (350)
- `crates/languages/src/lib.rs` (12)
- `crates/languages/src/markdown.rs` (1003)
- `crates/languages/src/markdown/folds.rs` (270)
- `crates/languages/src/properties.rs` (100)
- `crates/languages/src/properties/fixtures/VerifyJdk.java` (28)
- `crates/languages/src/properties/fixtures/idea.colors` (75)
- `crates/languages/src/properties/fixtures/idea.properties` (22)
- `crates/languages/src/properties/fixtures/invalid.colors` (14)
- `crates/languages/src/properties/fixtures/invalid.properties` (5)
- `crates/languages/src/properties/fixtures/jdk25.tsv` (133)
- `crates/languages/src/properties/scanner.rs` (426)
- `crates/languages/src/properties/tests.rs` (364)
- `crates/languages/src/script.rs` (187)
- `crates/languages/src/script/batch.rs` (264)
- `crates/languages/src/script/batch.scm` (10)
- `crates/languages/src/script/inspection.rs` (149)
- `crates/languages/src/script/shell.rs` (33)
- `crates/languages/src/script/shell.scm` (47)
- `crates/languages/src/script/source.rs` (60)
- `crates/languages/src/script/tests.rs` (236)
- `crates/languages/src/snbt.rs` (135)
- `crates/languages/src/syntax.rs` (325)
- `crates/languages/src/syntax/braces.rs` (233)
- `crates/languages/src/syntax/folding_tests.rs` (196)
- `crates/languages/src/syntax/folds.rs` (350)
- `crates/languages/src/syntax/numeric.rs` (73)
- `crates/languages/src/syntax/projection.rs` (519)
- `crates/languages/src/syntax/selection.rs` (230)
- `crates/languages/src/syntax/sticky_tests.rs` (95)
- `crates/languages/src/toml.rs` (161)
- `crates/languages/src/toml/diagnostic.rs` (213)
- `crates/languages/src/toml/fixtures/fixture.colors` (77)
- `crates/languages/src/toml/fixtures/fixture.toml` (33)
- `crates/languages/src/toml/highlight.rs` (111)
- `crates/languages/src/toml/lexical.rs` (238)
- `crates/languages/src/toml/tests.rs` (323)
- `crates/languages/src/yaml.rs` (122)
- `crates/languages/src/yaml/completion.rs` (1029)
- `crates/languages/src/yaml/fixtures/idea-islands.colors` (39)
- `crates/languages/src/yaml/fixtures/idea-islands.yml` (39)
- `crates/languages/src/yaml/highlight.rs` (167)
- `crates/languages/src/yaml/reason.rs` (166)
- `crates/languages/src/yaml/tests.rs` (383)
- `crates/languages/src/yaml/validate.rs` (238)
- `crates/projects/src/config_search.rs` (539)
- `crates/projects/src/config_search/tests.rs` (409)
- `sdk/java/.gitignore` (2)
- `sdk/java/README.md` (100)
- `sdk/java/build.gradle.kts` (98)
- `sdk/java/examples/ExampleExtension.java` (27)
- `sdk/java/extension.gradle.kts` (57)
- `sdk/java/settings.gradle.kts` (1)
- `sdk/java/src/main/java/su/nnedition/msstudio/extensions/ExtensionBuilder.java` (120)
