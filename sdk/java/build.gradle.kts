import java.nio.file.Files
import java.io.DataInputStream
import java.util.zip.ZipEntry
import java.util.zip.ZipFile

plugins {
    `java-library`
    `maven-publish`
}

group = "su.nnedition.msstudio"
version = "0.1.0"

repositories {
    mavenCentral()
}

dependencies {
    implementation("com.google.code.gson:gson:2.13.2")
}

java {
    sourceCompatibility = JavaVersion.VERSION_1_8
    targetCompatibility = JavaVersion.VERSION_1_8
}

tasks.withType<JavaCompile>().configureEach {
    // --release доступен у компиляторов начиная с Java 9; JDK 8 сам
    // ограничивает доступный API.
    options.release.set(javaCompiler
        .filter { it.metadata.languageVersion.asInt() >= 9 }
        .map { 8 })
}

// Gradle metadata не всегда содержит целевую версию Java у Maven-зависимостей.
// Проверяем обычные классы фактического runtime-графа, не только свои исходники.
val sdkJar = tasks.named<Jar>("jar").flatMap { it.archiveFile }
val verifyJava8Bytecode = tasks.register("verifyJava8Bytecode") {
    inputs.files(sdkJar, configurations.runtimeClasspath)
    doLast {
        inputs.files.files.forEach { artifact ->
            ZipFile(artifact).use { jar ->
                jar.entries().asSequence()
                    .filter { entry ->
                        entry.name.endsWith(".class") && entry.name != "module-info.class" &&
                            !entry.name.startsWith("META-INF/versions/")
                    }
                    .forEach { entry ->
                        DataInputStream(jar.getInputStream(entry)).use { header ->
                            check(header.readInt() == 0xCAFEBABE.toInt()) {
                                "Invalid class file: ${artifact.name}!/${entry.name}"
                            }
                            header.readUnsignedShort() // minor version
                            val major = header.readUnsignedShort()
                            check(major <= 52) {
                                "Java 8 incompatible: ${artifact.name}!/${entry.name} (major $major)"
                            }
                        }
                    }
            }
        }
    }
}

tasks.named("check") {
    dependsOn(verifyJava8Bytecode)
}

publishing {
    publications {
        create<MavenPublication>("sdk") {
            from(components["java"])
        }
    }
}

val example = sourceSets.create("example") {
    java.setSrcDirs(listOf("examples"))
    compileClasspath += sourceSets.main.get().output + configurations.runtimeClasspath.get()
    runtimeClasspath += output + compileClasspath
}

val exampleManifest = layout.buildDirectory.file("generated/msstudioExample/extension.json")

val generateExample = tasks.register<JavaExec>("generateExample") {
    dependsOn(tasks.named(example.classesTaskName))
    classpath = example.runtimeClasspath
    mainClass.set("ExampleExtension")
    args(exampleManifest.get().asFile.absolutePath)
    outputs.file(exampleManifest)
    doFirst {
        // Невыведенный манифест не должен неявно переиспользовать старый.
        Files.deleteIfExists(outputs.files.singleFile.toPath())
    }
    doLast {
        check(outputs.files.singleFile.isFile) {
            "Extension generator did not write extension.json"
        }
    }
}

// Пакет IDE — ZIP с одним декларативным описанием, без JVM/классов.
val packageExample = tasks.register<Zip>("packageExample") {
    dependsOn(generateExample)
    destinationDirectory.set(layout.buildDirectory.dir("msstudio-extension"))
    archiveBaseName.set("example-msstudio-extension")
    archiveExtension.set("msse")
    includeEmptyDirs = false
    isPreserveFileTimestamps = false
    isReproducibleFileOrder = true
    from(exampleManifest)
    doFirst {
        val manifest = inputs.files.singleFile
        check(manifest.isFile && manifest.length() in 1L..65_536L) {
            "Extension manifest must contain 1–65536 bytes"
        }
    }
}

// Проверяем фактический установочный ZIP, отдельно от JVM-библиотеки SDK.
val verifyExamplePackage = tasks.register("verifyExamplePackage") {
    inputs.file(packageExample.flatMap { it.archiveFile })
    inputs.file(layout.projectDirectory.file("../../extensions/example/extension.json"))
    doLast {
        val archive = inputs.files.files.single { it.extension == "msse" }
        val expected = inputs.files.files.single { it.name == "extension.json" }
        check(archive.length() in 1L..1_048_576L) {
            "Extension package must contain 1–1048576 bytes"
        }
        ZipFile(archive).use { zip ->
            val entry = zip.entries().asSequence().single()
            check(entry.name == "extension.json" && !entry.isDirectory &&
                entry.size in 1L..65_536L &&
                entry.method in listOf(ZipEntry.STORED, ZipEntry.DEFLATED)) {
                "Expected one root extension.json in MS Studio package"
            }
            check(zip.getInputStream(entry).use { it.readBytes() }.contentEquals(expected.readBytes())) {
                "Packaged example differs from its public source manifest"
            }
        }
    }
}

tasks.named("check") {
    dependsOn(verifyExamplePackage)
}
