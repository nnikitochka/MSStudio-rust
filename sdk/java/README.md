# Java SDK расширений MS Studio (API v1, первый этап)

SDK, его публичный пример и runtime-зависимости совместимы с Java 8
(classfile major 52 или ниже). На этапе разработки расширения можно
использовать Java 8 или более новый JDK, а также Kotlin с JVM target 1.8.
Версию JVM для запуска Gradle выбирайте по требованиям самого Gradle:
например, Gradle 9.6.1 требует JDK 17 или новее, хотя создаёт байткод для Java 8.
В Rust ничего писать не нужно. Декларативное расширение — JSON-описание,
генерируемое SDK; установленная IDE не запускает JVM и не выполняет Java-код.

## Подключение локального SDK

В `settings.gradle.kts` собственного проекта:

```kotlin
includeBuild("/path/to/MSStudio-rust/sdk/java")
```

В `build.gradle.kts`:

```kotlin
plugins { application }
repositories { mavenCentral() }
dependencies { implementation("su.nnedition.msstudio:msstudio-extension-sdk:0.1.0") }
application { mainClass.set("MyExtension") }
java {
    sourceCompatibility = JavaVersion.VERSION_1_8
    targetCompatibility = JavaVersion.VERSION_1_8
}
tasks.withType<JavaCompile>().configureEach {
    options.release.set(javaCompiler
        .filter { it.metadata.languageVersion.asInt() >= 9 }
        .map { 8 })
}
```

Пример Java-класса:

```java
import su.nnedition.msstudio.extensions.ExtensionBuilder;
import java.nio.file.Paths;

public class MyExtension {
    public static void main(String[] args) throws Exception {
        new ExtensionBuilder("org.example.myplugin", "plugins", "MyPlugin", "config.yml")
            .integer(1, 50, "groups", "*", "max_connections")
            .bool("enabled")
            .write(Paths.get(args[0]));
    }
}
```

`gradle run --args=extension.json` создаёт декларативный файл. Скопируйте
его в `extensions` внутри каталога настроек MS Studio (Linux:
`~/.config/msstudio/extensions/`, при XDG override — соответствующий каталог).
Перезапустите MS Studio. Поддерживаются `.json` и обычные JAR, в которых описание лежит по фиксированному пути `META-INF/msstudio-extension.json`. Для упаковки JAR добавьте задачу `Jar` в Gradle, копирующую сгенерированный JSON под этим именем. Лимит декларативного JAR — 1 МБ, описания — 64 КБ. Директория создаётся
пользователем. Префикс пути задаётся относительно корня сборки, регистр точный.
Конфликт идентификатора или пути с другим описанием запрещён. Ошибки загрузки
появляются в уведомлениях. Сторонний код и JAR сервера не выполняются.

Синтетический [пример](examples/ExampleExtension.java) генерирует проверенный манифест,
который распространяется отдельно от ядра MS Studio. Из каталога SDK: `gradle generateExample`.
Готовый установочный JAR: `gradle packageExample`, файл `build/libs/example-msstudio-extension-0.1.0.jar`.
Результат `build/example.json` можно сравнить с
`../../extensions/example/extension.json`. Gson используется только автором
при сборке описания. `gradle check` проверяет в том числе совместимость
обычных classfile SDK и всех разрешённых runtime-зависимостей с Java 8.
Динамический Java API, подсказки и UI менеджера расширений
не входят в этот первый этап; см. [проектирование](../../docs/design/extensions.md).

Частные расширения разрабатываются в отдельных локальных проектах через `includeBuild`,
не добавляются в дерево и историю публичного репозитория MS Studio.
