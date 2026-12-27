import java.io.DataInputStream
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

val exampleManifest = layout.buildDirectory.file("example.json")

val generateExample = tasks.register<JavaExec>("generateExample") {
    dependsOn(tasks.named(example.classesTaskName))
    classpath = example.runtimeClasspath
    mainClass.set("ExampleExtension")
    args(exampleManifest.get().asFile.absolutePath)
}

// Установочный JAR содержит только декларативное описание, а не зависимость на JVM.
tasks.register<Jar>("packageExample") {
    dependsOn(generateExample)
    archiveBaseName.set("example-msstudio-extension")
    from(exampleManifest) {
        into("META-INF")
        rename { "msstudio-extension.json" }
    }
}
