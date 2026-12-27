//! A read-only example workspace. The shell does not open files or start a server.

use super::*;

pub(crate) const PROJECT_NAME: &str = "TerraServer";

enum DemoNode {
    Folder {
        id: FolderId,
        name: &'static str,
        children: &'static [DemoNode],
    },
    File(FileId),
}

const PROJECT_TREE: &[DemoNode] = &[DemoNode::Folder {
    id: FolderId::Project,
    name: PROJECT_NAME,
    children: &[
        DemoNode::Folder {
            id: FolderId::Source,
            name: "src",
            children: &[DemoNode::Folder {
                id: FolderId::Main,
                name: "main",
                children: &[
                    DemoNode::Folder {
                        id: FolderId::Kotlin,
                        name: "kotlin",
                        children: &[DemoNode::Folder {
                            id: FolderId::Package,
                            name: "dev.terracube.server",
                            children: &[
                                DemoNode::File(FileId::Plugin),
                                DemoNode::File(FileId::Commands),
                            ],
                        }],
                    },
                    DemoNode::Folder {
                        id: FolderId::Resources,
                        name: "resources",
                        children: &[DemoNode::File(FileId::PluginDescriptor)],
                    },
                ],
            }],
        },
        DemoNode::File(FileId::BuildScript),
        DemoNode::File(FileId::ServerProperties),
        DemoNode::File(FileId::Readme),
    ],
}];

struct DemoDocument {
    pub name: &'static str,
    pub directory: &'static [&'static str],
    pub language: &'static str,
    pub text: &'static str,
}

const fn document(id: FileId) -> DemoDocument {
    match id {
        FileId::Live(_) => panic!("not a test file"),
        FileId::Plugin => DemoDocument {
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
        FileId::Commands => DemoDocument {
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
        FileId::PluginDescriptor => DemoDocument {
            name: "paper-plugin.yml",
            directory: &["src", "main", "resources"],
            language: "YAML",
            text: r#"name: TerraServer
version: 0.1.0
main: dev.terracube.server.TerraServerPlugin
api-version: '1.21'
description: An example Minecraft server plugin."#,
        },
        FileId::ServerProperties => DemoDocument {
            name: "server.properties",
            directory: &[],
            language: "Properties",
            text: r#"# Example Minecraft server settings
motd=TerraCube Development Server
max-players=20
view-distance=10
online-mode=true"#,
        },
        FileId::BuildScript => DemoDocument {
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
        FileId::Readme => DemoDocument {
            name: "README.md",
            directory: &[],
            language: "Markdown",
            text: r#"# TerraServer

Example workspace for MS Studio.

The editor shows bundled sample files. No server process runs in this preview."#,
        },
    }
}

pub(super) fn workspace() -> Workspace {
    fn nodes(input: &[DemoNode]) -> Vec<Node> {
        input
            .iter()
            .map(|node| match node {
                DemoNode::Folder { id, name, children } => Node::Folder {
                    id: *id,
                    name: (*name).into(),
                    kind: match id {
                        FolderId::Project => FolderKind::Module,
                        FolderId::Source => FolderKind::Directory,
                        FolderId::Main => FolderKind::SourceSet,
                        FolderId::Kotlin => FolderKind::SourceRoot,
                        FolderId::Package => FolderKind::Package,
                        FolderId::Resources => FolderKind::ResourcesRoot,
                        FolderId::Live(_) => unreachable!(),
                    },
                    children: nodes(children),
                },
                DemoNode::File(id) => Node::File(*id),
            })
            .collect()
    }
    let open_files = vec![
        FileId::Plugin,
        FileId::PluginDescriptor,
        FileId::BuildScript,
    ];
    let file_order = vec![
        FileId::Plugin,
        FileId::Commands,
        FileId::PluginDescriptor,
        FileId::BuildScript,
        FileId::ServerProperties,
        FileId::Readme,
    ];
    let mut files = HashMap::new();
    let mut previews = HashMap::new();
    for &id in &file_order {
        let doc = document(id);
        files.insert(
            id,
            FileMetadata {
                name: doc.name.into(),
                directory: doc.directory.iter().map(|s| Arc::<str>::from(*s)).collect(),
                kind: match id {
                    FileId::Plugin | FileId::Commands => FileKind::KotlinClass,
                    FileId::PluginDescriptor => FileKind::Yaml,
                    FileId::ServerProperties => FileKind::Properties,
                    FileId::BuildScript => FileKind::BuildScript,
                    FileId::Readme => FileKind::Markdown,
                    FileId::Live(_) => unreachable!(),
                },
                language: doc.language,
                source: None,
            },
        );
        previews.insert(
            id,
            PreviewText::for_path(doc.text.into(), std::path::Path::new(doc.name)),
        );
    }
    Workspace {
        project_name: Some(PROJECT_NAME.into()),
        roots: nodes(PROJECT_TREE),
        files,
        file_order,
        previews,
        recent_files: open_files.clone(),
        open_files,
        active_file: Some(FileId::Plugin),
        expanded: BTreeSet::from([
            FolderId::Project,
            FolderId::Source,
            FolderId::Main,
            FolderId::Kotlin,
            FolderId::Package,
            FolderId::Resources,
        ]),
        tree_selection: {
            let mut selected = super::SelectionSet::default();
            selected.single(TreeId::File(FileId::Plugin));
            selected
        },
        ..Workspace::default()
    }
}
