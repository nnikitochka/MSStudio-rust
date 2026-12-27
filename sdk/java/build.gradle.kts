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
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
}

tasks.withType<JavaCompile>().configureEach {
    options.release.set(17)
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
