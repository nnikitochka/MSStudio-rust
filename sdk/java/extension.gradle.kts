import java.io.File
import java.util.Locale
import org.gradle.api.plugins.JavaPluginExtension
import org.gradle.api.tasks.SourceSetContainer
import org.gradle.jvm.toolchain.JavaToolchainService

// Подключается к существующему Java/Kotlin-проекту владельца плагина.
// Отдельный source set не входит в main, jar или shadowJar сервера.
val extensionSdk = "su.nnedition.msstudio:msstudio-extension-sdk:0.1.0"
repositories {
    mavenLocal {
        content {
            includeModule("su.nnedition.msstudio", "msstudio-extension-sdk")
        }
    }
}

val extensionSources = extensions.getByType<SourceSetContainer>().create("msstudioExtension")
dependencies.add(extensionSources.implementationConfigurationName, extensionSdk)

val extensionDirectory = layout.buildDirectory.dir("msstudio-extension")
val extensionManifest = extensionDirectory.map { it.file("extension.json") }
val extensionMainClass = providers.gradleProperty("msstudioExtensionMainClass").orElse("MsStudioExtension")
val extensionLauncher = extensions.getByType<JavaToolchainService>()
    .launcherFor(extensions.getByType<JavaPluginExtension>().toolchain)

val generateMsStudioExtension = tasks.register<JavaExec>("generateMsStudioExtension") {
    group = "msstudio"
    description = "Generate the declarative MS Studio extension manifest"
    dependsOn(tasks.named(extensionSources.classesTaskName))
    classpath = extensionSources.runtimeClasspath
    mainClass.set(extensionMainClass)
    javaLauncher.set(extensionLauncher)
    args(extensionManifest.get().asFile.absolutePath)
    outputs.file(extensionManifest)
}

val packageMsStudioExtension = tasks.register<Jar>("packageMsStudioExtension") {
    group = "msstudio"
    description = "Package only the extension manifest, never the server plugin"
    dependsOn(generateMsStudioExtension)
    destinationDirectory.set(extensionDirectory)
    archiveBaseName.set(project.name.lowercase(Locale.ROOT) + "-msstudio-extension")
    archiveVersion.set("")
    from(extensionManifest) {
        into("META-INF")
        rename { "msstudio-extension.json" }
    }
}

tasks.register<Copy>("installMsStudioExtension") {
    group = "msstudio"
    description = "Install the extension into an explicitly specified MS Studio profile directory"
    dependsOn(packageMsStudioExtension)
    from(packageMsStudioExtension.flatMap { it.archiveFile })
    into(providers.gradleProperty("msstudioExtensionsDir").map { File(it) })
}
