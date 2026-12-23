//! A read-only example workspace. The shell does not open files or start a server.

use super::{FileId, FolderId};

pub(crate) const PROJECT_NAME: &str = "TerraServer";

pub(crate) enum Node {
    Folder {
        id: FolderId,
        name: &'static str,
        children: &'static [Node],
    },
    File(FileId),
}

pub(crate) const PROJECT_TREE: &[Node] = &[Node::Folder {
    id: FolderId::Project,
    name: PROJECT_NAME,
    children: &[
        Node::Folder {
            id: FolderId::Source,
            name: "src",
            children: &[Node::Folder {
                id: FolderId::Main,
                name: "main",
                children: &[
                    Node::Folder {
                        id: FolderId::Kotlin,
                        name: "kotlin",
                        children: &[Node::Folder {
                            id: FolderId::Package,
                            name: "dev.terracube.server",
                            children: &[Node::File(FileId::Plugin), Node::File(FileId::Commands)],
                        }],
                    },
                    Node::Folder {
                        id: FolderId::Resources,
                        name: "resources",
                        children: &[Node::File(FileId::PluginDescriptor)],
                    },
                ],
            }],
        },
        Node::File(FileId::BuildScript),
        Node::File(FileId::ServerProperties),
        Node::File(FileId::Readme),
    ],
}];

pub(crate) struct Document {
    pub name: &'static str,
    pub directory: &'static [&'static str],
    pub language: &'static str,
    pub text: &'static str,
}

pub(crate) const fn document(id: FileId) -> Document {
    match id {
        FileId::Plugin => Document {
            name: "TerraServerPlugin.kt",
            directory: &["src", "main", "kotlin", "dev.terracube.server"],
            language: "Kotlin",
            text: r#"package dev.terracube.server

import org.bukkit.plugin.java.JavaPlugin
import dev.terracube.server.command.ServerCommands

class TerraServerPlugin : JavaPlugin() {

    private lateinit var commands: ServerCommands

    override fun onEnable() {
        // Keep the entry point focused on wiring the plugin.
        saveDefaultConfig()

        commands = ServerCommands(this)
        commands.register()

        logger.info("TerraServer is ready.")
    }

    override fun onDisable() {
        logger.info("TerraServer stopped.")
    }
}"#,
        },
        FileId::Commands => Document {
            name: "ServerCommands.kt",
            directory: &["src", "main", "kotlin", "dev.terracube.server"],
            language: "Kotlin",
            text: r#"package dev.terracube.server.command

import org.bukkit.plugin.java.JavaPlugin

class ServerCommands(private val plugin: JavaPlugin) {

    fun register() {
        plugin.logger.info("Registering server commands.")
    }
}"#,
        },
        FileId::PluginDescriptor => Document {
            name: "paper-plugin.yml",
            directory: &["src", "main", "resources"],
            language: "YAML",
            text: r#"name: TerraServer
version: 0.1.0
main: dev.terracube.server.TerraServerPlugin
api-version: '1.21'
description: An example Minecraft server plugin."#,
        },
        FileId::ServerProperties => Document {
            name: "server.properties",
            directory: &[],
            language: "Properties",
            text: r#"# Example Minecraft server settings
motd=TerraCube Development Server
max-players=20
view-distance=10
online-mode=true"#,
        },
        FileId::BuildScript => Document {
            name: "build.gradle.kts",
            directory: &[],
            language: "Kotlin",
            text: r#"plugins {
    kotlin("jvm") version "2.3.0"
}

group = "dev.terracube"
version = "0.1.0"

repositories {
    mavenCentral()
    maven("https://repo.papermc.io/repository/maven-public/")
}

dependencies {
    compileOnly("io.papermc.paper:paper-api:1.21.11-R0.1-SNAPSHOT")
}

kotlin {
    jvmToolchain(21)
}"#,
        },
        FileId::Readme => Document {
            name: "README.md",
            directory: &[],
            language: "Markdown",
            text: r#"# TerraServer

Example workspace for MS Studio.

The editor shows bundled sample files. No server process runs in this preview."#,
        },
    }
}
