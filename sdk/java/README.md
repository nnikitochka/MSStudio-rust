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

В Kotlin-проекте создайте файл `src/msstudioExtension/kotlin/MsStudioExtension.kt`:

```kotlin
import su.nnedition.msstudio.extensions.ExtensionBuilder
import java.nio.file.Paths

object MsStudioExtension {
    @JvmStatic
    fun main(args: Array<String>) {
        ExtensionBuilder("org.example.myplugin", "plugins", "MyPlugin", "config.yml")
            .integer(1, 50, "groups", "*", "max_connections")
            .bool("enabled")
            .write(Paths.get(args[0]))
    }
}
```

В Java-проекте тот же класс с `public static void main(String[] args)`
размещается в `src/msstudioExtension/java/`. При необходимости точку входа
можно указать свойством Gradle `msstudioExtensionMainClass`.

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
`build/msstudio-extension/example-msstudio-extension-0.1.0.msse`.
В архиве один файл `extension.json`; промежуточный JSON из
`build/generated/msstudioExample/extension.json` можно сравнить с
`../../extensions/example/extension.json` (публичный пример исходного описания,
не установочный файл). Gson используется только автором
при сборке описания. `gradle check` проверяет в том числе совместимость
обычных classfile SDK и всех разрешённых runtime-зависимостей с Java 8,
а также точное содержимое установочного примера `.msse`.
### Контекстное дополнение ключей YAML

В SDK доступен декларативный метод `materialKeys(lowercase, ...mappingPath)`:

```kotlin
ExtensionBuilder("org.example.myplugin", "plugins", "ExamplePlugin", "config.yml")
    .materialKeys(true, "groups", "*", "items")
    .write(Paths.get(args[0]))
```

Он регистрирует дополнение ключей внутри указанной mapping из имён Bukkit
Material, подтверждённых для текущей серверной сборки; `true` означает нижний
регистр по умолчанию, `false` — исходный. Если набрана хотя бы одна
ASCII-буква, регистр всей подсказки и вставляемого имени определяется последней
такой буквой в текущем префиксе у каретки; цифры и `_` не меняют регистр.
`*` соответствует
одному сегменту пути, пустой путь — корневой mapping. Более конкретный путь
имеет приоритет; при равной конкретности используется первое объявление.
Допускается описание только подсказок, без правил проверки. На старые
описания, не использующие метод, это дополнение не влияет.

Динамический Java API пока не реализован; см. [проектирование](../../docs/design/extensions.md).

Частные исходники хранятся вне публичных Git-репозиториев и могут быть
подключены к source set локальными игнорируемыми путями. Не добавлять
их в историю Git или публичные артефакты.
