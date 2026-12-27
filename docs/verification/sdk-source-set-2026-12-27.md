# SDK без отдельного Gradle-проекта — 27.12.2026

nn-ws, локально. Публичный сценарий `extension.gradle.kts` регистрирует отдельный
source set, три задачи генерации/упаковки/установки и только его зависимость
на Java 8 SDK. Gradle 9.6.1 offline `check generateExample packageExample
publishToMavenLocal` успешно; classfile Java 8 подтверждён, публичный манифест
побайтно прежний. SDK опубликован исключительно в локальный Maven-кэш.

Синтетический однопроектный Java-потребитель на Gradle 9.7.0 offline,
`--warning-mode fail --configuration-cache`: `packageMsStudioExtension jar
installMsStudioExtension` успешно. Проверено содержимое обоих JAR: серверный
содержит только собственный класс, JAR расширения — описание без классов.
В реальном локальном Kotlin-проекте с Gradle 9.7.0 также подтверждена компиляция
отдельного Kotlin source set, прежнее описание байт-в-байт, отсутствие задач
расширения в dry-run shadowJar и повторное использование configuration cache.
Приватные файлы и названия в публичный Git не включены. Rust-код не изменён.
