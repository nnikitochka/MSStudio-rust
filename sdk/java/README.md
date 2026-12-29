# Java SDK расширений MS Studio (API v1, первый этап)

SDK, его публичный пример и runtime-зависимости совместимы с Java 8
(classfile major 52 или ниже). На этапе разработки расширения можно
использовать Java 8 или более новый JDK, а также Kotlin с JVM target 1.8.
Версию JVM для запуска Gradle выбирайте по требованиям самого Gradle:
например, Gradle 9.6.1 требует JDK 17 или новее, хотя создаёт байткод для Java 8.
В Rust ничего писать не нужно. Декларативное расширение — ZIP-пакет `.msse` с JSON-описанием,
генерируемым SDK; установленная IDE не запускает JVM и не выполняет Java-код.

## Подключение к существующему проекту Minecraft-плагина

Не создавайте отдельный Gradle-проект или подмодуль. Один раз установите
публичный SDK в локальный Maven-кэш из `sdk/java`:

```sh
gradle publishToMavenLocal
```

В существующем `build.gradle.kts` добавьте:

```kotlin
apply(from = "/path/to/MSStudio-rust/sdk/java/extension.gradle.kts")
```

Сценарий добавляет source set `msstudioExtension`, зависимость от SDK и задачи
Gradle группы `msstudio`. Основной `main`, серверные JAR и их зависимости
не меняются. Maven Central используется для обычных зависимостей SDK;
локальный Maven-репозиторий ограничен координатами самого SDK.

## Объекты конфигурации (SDK 0.2.0)

Создайте `Config` для одного YAML-файла и опишите секции и поля обычными
Java-объектами. Тип ключа задаётся при создании, поэтому IDE разработчика
подсказывает только подходящие методы: например, диапазон есть у числовых
ключей, но не у boolean. Пути дочерних полей выводятся из дерева.

В Java-проекте создайте `src/msstudioExtension/java/MsStudioExtension.java`:

```java
import su.nnedition.msstudio.extensions.Config;
import su.nnedition.msstudio.extensions.Extension;
import su.nnedition.msstudio.extensions.Section;
import java.nio.file.Paths;

public final class MsStudioExtension {
    enum Mode {
        FAST, CAREFUL
    }

    public static void main(String[] args) throws Exception {
        Config config = new Config("plugins/ExamplePlugin/items.yml");
        Section items = config.section("items").required().materialKeys(true);
        Section item = items.eachSection();
        Section attribute = item.section("attribute").optional();

        attribute.intKey("amount").required().range(1, 64).autocomplete(1, 16, 64);
        attribute.booleanKey("enabled").required().autocomplete(true, false);
        item.floatKey("ratio").range(0.1f, 1.0f).autocomplete(0.1f, 0.5f, 1.0f);
        item.enumKey("mode", Mode.class).autocomplete(Mode.FAST, Mode.CAREFUL);
        item.stringKey("description");

        new Extension("org.example.myplugin", config).write(Paths.get(args[0]));
    }
}
```

В Kotlin-проекте тот же API используется в
`src/msstudioExtension/kotlin/MsStudioExtension.kt`:

```kotlin
import su.nnedition.msstudio.extensions.Config
import su.nnedition.msstudio.extensions.Extension
import java.nio.file.Paths

object MsStudioExtension {
    @JvmStatic
    fun main(args: Array<String>) {
        val config = Config("plugins/ExamplePlugin/items.yml")
        val items = config.section("items").required().materialKeys(true)
        val attribute = items.eachSection().section("attribute").optional()
        val amount = attribute.intKey("amount").required().range(1, 64)
        amount.autocomplete(1, 16, 64)
        attribute.booleanKey("enabled").required().autocomplete(true, false)
        Extension("org.example.myplugin", config).write(Paths.get(args[0]))
    }
}
```

При необходимости точку входа можно указать свойством Gradle
`msstudioExtensionMainClass`. Путь задаётся относительно корня сборки через `/`
либо отдельными аргументами `Config("plugins", "ExamplePlugin", "items.yml")`.
В именах полей точка остаётся обычным символом; `eachSection()` обозначает
ровно один произвольный ключ mapping, не элемент списка. Повторное объявление
одного ключа или несовместимого узла отклоняется. Ровно один `Config` на
`Extension`, объекты имеют одного неизменяемого владельца, исходные коллекции
не изменяют уже объявленные значения.

### Типы, ограничения и автодополнение

| Метод секции | Тип значения | Дополнительные ограничения |
| --- | --- | --- |
| `booleanKey(name)` | Boolean | `autocomplete(true, false)` |
| `intKey(name)` | Целое 32-битное | `range(int, int)`; `autocomplete(int...)` |
| `longKey(name)` | Целое 64-битное | `range(long, long)`; `autocomplete(long...)` |
| `floatKey(name)` | Число YAML | Конечный `range(float, float)`; `autocomplete(float...)` |
| `doubleKey(name)` | Число YAML | Конечный `range(double, double)`; `autocomplete(double...)` |
| `stringKey(name)` | Строка | `oneOf(String...)`, затем `ignoreCase(boolean)`; `autocomplete(String...)` либо `autocomplete(CatalogSource)` |
| `enumKey(name, MyEnum.class)` | Имя константы enum | `ignoreCase(boolean)`; `autocomplete(MyEnum...)` |
| `listKey(name)` | YAML sequence | Проверка структуры списка, не элементов |
| `section(name)` / `eachSection()` | YAML mapping | Вложенные узлы, `suggestKeys(CatalogSource)`, `materialKeys(boolean)` |

Числовые ключи без `range` используют весь конечный диапазон соответствующего
Java-типа; YAML-число принимает и целые, и дробные значения (точность float/double
не является отдельным синтаксисом YAML). Имена enum берутся через `name()`,
не `toString()`/`ordinal()`. `oneOf` ограничивает значения, но само по себе
не включает автодополнение. `ignoreCase` использует ASCII-регистр.

По умолчанию каждый ключ необязателен. `.required()` относится только к
конкретному именованному ключу; `.optional()` (или `setRequired(false)`)
снимает обязательность. Если `attribute` отсутствует, обязательные `amount`
и `enabled` не требуются. Если `attribute` есть (включая пустую секцию),
они проверяются внутри каждого существующего объекта `items.<ключ>`.
Сам wildcard не может быть обязательным именем. У корня и ключей нет
автоматической генерации значений, заполнения defaults или исправления файла.

MS Studio предлагает **имена** объявленных полей и вложенных секций на
Ctrl+Space в их YAML-карте. Например, после `items.diamond:` на следующей
вложенной строке появится `attribute`, а внутри `attribute` — `amount` и
`enabled`, если их ещё нет среди соседних ключей. Для этого не нужно
вызывать дополнительный метод SDK или пересобирать существующий `.msse`.
Явно подключённый через `suggestKeys` каталог в той же карте имеет приоритет.

`autocomplete(...)` — явные варианты **значения** конкретного скалярного ключа
в редакторе MS Studio (Ctrl+Space); пустой вызов снимает подсказки. Варианты
типизированы, не меняют ограничение и не могут ему противоречить. До 128
уникальных вариантов на ключ. Строки вставляются как строки YAML, даже если
внешне похожи на `true`, число или содержат кавычки/двоеточие; материал в
`materialKeys` — другой источник, для имён дочерних ключей секции.

Существующий `ExtensionBuilder` поддерживается как устаревший адаптер к той же
объектной модели, без дополнительного формата или загрузчика. Для нового кода
используйте `Config`, `Section` и типизированные узлы. Версия SDK — **0.2.0**;
скрипт подключения использует её координаты, поэтому при переходе установите
новую библиотеку в локальный Maven-кэш. Формат манифеста остаётся v1; пакеты
без новых полей работают как прежде. Пакеты с обязательностью, статическими подсказками или новыми справочниками
требуют новой версии MS Studio.

В обычном проекте выполните `gradle packageMsStudioExtension`. Готовый файл
`<имя-проекта>-msstudio-extension.msse` лежит в `build/msstudio-extension/`,
отдельно от серверных JAR `build/libs/`. Промежуточный JSON нужен только для
сборки и остаётся в `build/generated/msstudioExtension/extension.json`.
Чтобы установить пакет, используйте задачу `installMsStudioExtension` с явно
указанным каталогом настроек MS Studio, например на Linux:

```sh
gradle installMsStudioExtension -PmsstudioExtensionsDir="$HOME/.config/msstudio/extensions"
```

При XDG override укажите соответствующий каталог. Для установки или
перечитывания расширения перезапустите MS Studio. IDE принимает только `.msse`:
обычный ZIP размером до 1 048 576 байт с единственным файлом `extension.json`
в корне (до 65 536 байт после распаковки), без классов, каталогов и других
записей. Описание можно упаковать вручную стандартным ZIP и изменить
расширение файла на `.msse`; генератор и Gradle делают это автоматически.
Старые `.json` и `.jar` больше не устанавливаются: пересоберите пакет и
установите новый `.msse`. Старые файлы автоматически не удаляются.
Регистр точного относительного пути конфига учитывается. Конфликт ID или пути
запрещён, ошибки загрузки отображаются в уведомлениях. Код сервера и расширения
внутри IDE не исполняется.

Синтетический [пример](examples/ExampleExtension.java) генерирует проверенный манифест,
который распространяется отдельно от ядра MS Studio. Из каталога SDK: `gradle generateExample`.
Готовый установочный пакет: `gradle packageExample`, файл
`build/msstudio-extension/example-msstudio-extension-0.2.0.msse`.
В архиве один файл `extension.json`; промежуточный JSON из
`build/generated/msstudioExample/extension.json` можно сравнить с
`../../extensions/example/extension.json` (публичный пример исходного описания,
не установочный файл). Gson используется только автором
при сборке описания. `gradle check` проверяет в том числе совместимость
обычных classfile SDK и всех разрешённых runtime-зависимостей с Java 8,
а также точное содержимое установочного примера `.msse`.
Второй синтетический [пример](examples/NestedExampleExtension.java) включает
вложенные необязательные секции, обязательные поля и все типы статических
подсказок. `gradle packageNestedExample` создаёт
`build/msstudio-extension/nested-msstudio-extension-0.2.0.msse`.
Проверки `gradle check` включают также регрессии объектной модели и адаптера.

### Справочники автодополнения

Тип `CatalogSource` — явный выбор источника из текущей серверной сборки, не
список, встроенный в SDK. Для имён ключей используйте `suggestKeys` у секции,
для скалярных значений — `autocomplete` у строкового ключа:

```java
import su.nnedition.msstudio.extensions.CatalogSource;

config.section("items").suggestKeys(CatalogSource.BUKKIT_MATERIALS, true);
Section settings = config.section("settings");
settings.stringKey("material").autocomplete(CatalogSource.BUKKIT_MATERIALS);
settings.stringKey("sound").autocomplete(CatalogSource.MINECRAFT_SOUNDS);
settings.stringKey("bukkit_sound").autocomplete(CatalogSource.BUKKIT_SOUNDS);
settings.stringKey("particle").autocomplete(CatalogSource.BUKKIT_PARTICLES);
settings.stringKey("effect").autocomplete(CatalogSource.BUKKIT_POTION_EFFECTS);
```

| Источник | Варианты |
| --- | --- |
| `BUKKIT_MATERIALS` | Точные имена Bukkit Material из API ядра, адаптивный регистр |
| `MINECRAFT_SOUNDS` | Идентификаторы событий Minecraft со своим namespace, например `minecraft:entity.generic.eat` |
| `BUKKIT_SOUNDS` | Точные имена констант Bukkit Sound, например `ENTITY_GENERIC_EAT`, если есть в этой версии |
| `BUKKIT_PARTICLES` | Точные имена констант Bukkit Particle |
| `BUKKIT_POTION_EFFECTS` | Точные имена констант Bukkit PotionEffectType |

Имена берутся из подтверждённых источников текущей версии; Bukkit Sound и
Minecraft sound event — отдельные форматы, не преобразуемые догадкой.
Подсказки идентификаторов звуков используют метаданные, а не аудиофайлы:
они не запускают проигрывание и не скачивают звук. При отсутствии
подтверждённого справочника нет подстановки данных другой версии.

Только у материалов допускается второй параметр `lowercase`: `true` означает
нижний регистр, `false` — исходный, пока нет ASCII-букв в префиксе. Если буква
появилась, регистр всей подсказки и вставляемого имени определяется последней
ASCII-буквой; цифры и `_` не меняют регистр. `materialKeys(true)` — совместимый
способ указать тот же источник. Остальные справочники сохраняют канонические
имена и не принимают настройку регистра.

Для `StringKey` справочник и статический список `autocomplete("fast", "careful")`
являются взаимоисключающими назначениями: последнее заменяет предыдущее,
`autocomplete()` снимает подсказки. Источник не делает его автоматически
валидатором принадлежности каталогу; для ограниченного набора `oneOf` используйте
явные статические варианты. Справочник для ключей секции заменяется новым
`suggestKeys`, `clearKeySuggestions()` отключает подсказки. Порядок объявлений
сохраняется, более конкретный путь имеет приоритет; при равной конкретности
используется первое объявление. У корня `config.suggestKeys(source)` нет
фантомного правила mapping.

Третий синтетический [пример](examples/CatalogExampleExtension.java) объявляет
все пять источников как для имён дочерних ключей, так и для значений полей.
`gradle packageCatalogExample` создаёт
`build/msstudio-extension/catalog-msstudio-extension-0.2.0.msse`.
В архиве только декларации источников, без каталогов, звуковых файлов и JVM.

Динамический Java API пока не реализован; см. [проектирование](../../docs/design/extensions.md).

Частные исходники хранятся вне публичных Git-репозиториев и могут быть
подключены к source set локальными игнорируемыми путями. Не добавлять
их в историю Git или публичные артефакты.
