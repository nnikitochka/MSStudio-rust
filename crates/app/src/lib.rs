mod configuration;
pub mod extension_io;
mod extensions;
pub mod localization;
pub mod presentation;
pub mod project_io;
pub mod server_lifecycle;
pub mod session_io;
pub mod workspace;

mod domain {
    pub(crate) use msstudio_codecs::nbt;
    pub(crate) use msstudio_editor::editor_engine;
    pub(crate) use msstudio_editor::folding;
    pub(crate) use msstudio_editor::links;
    pub(crate) use msstudio_editor::text_colors;
    pub(crate) use msstudio_languages::DiagnosticReason;
    pub(crate) use msstudio_languages::hocon;
    pub(crate) use msstudio_languages::json;
    pub(crate) use msstudio_languages::markdown;
    pub(crate) use msstudio_languages::properties;
    pub(crate) use msstudio_languages::provider;
    pub(crate) use msstudio_languages::script;
    pub(crate) use msstudio_languages::snbt;
    pub(crate) use msstudio_languages::toml;
    pub(crate) use msstudio_languages::yaml;
    pub(crate) use msstudio_projects::appearance;
    pub(crate) use msstudio_projects::config_search;
    pub(crate) use msstudio_projects::image_preview;
    pub(crate) use msstudio_projects::java_download;
    pub(crate) use msstudio_projects::project_files;
    pub(crate) use msstudio_projects::projects;
    pub(crate) use msstudio_projects::session;
    pub(crate) use msstudio_terminal::terminal;
}

pub mod color_workbench;
