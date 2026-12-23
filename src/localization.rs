//! Публичные строки интерфейса хранятся отдельно, без зависимости от UI-фреймворка.

use std::{collections::BTreeMap, sync::OnceLock};

const RU: &str = include_str!("../locales/ru.properties");

type Catalog = BTreeMap<&'static str, &'static str>;

macro_rules! keys {
    ($($name:ident => $key:literal),+ $(,)?) => {
        #[derive(Clone, Copy)]
        pub(crate) enum Key { $($name),+ }

        impl Key {
            fn name(self) -> &'static str {
                match self { $(Self::$name => $key),+ }
            }

            #[cfg(test)]
            const ALL: &[Self] = &[$(Self::$name),+];
        }
    };
}

keys! {
    WindowTitle => "app.window.title",
    WindowError => "app.startup.window_error",
    FrameRendered => "app.diagnostics.frame_rendered",
    MainMenu => "toolbar.main_menu.label",
    ServerPreview => "toolbar.run.preview_label",
    ToolbarFileDetails => "toolbar.file_details.action",
    ShowProject => "menu.project.show",
    HideProject => "menu.project.hide",
    ShowTerminal => "menu.terminal.show",
    HideTerminal => "menu.terminal.hide",
    ProjectTitle => "workspace.project_tree.title",
    ProjectToggle => "workspace.project_tree.toggle",
    ProjectHide => "workspace.project_tree.hide",
    FileDetailsTitle => "workspace.file_details.title",
    FileDetailsToggle => "workspace.file_details.toggle",
    FileDetailsEmpty => "workspace.file_details.empty",
    FileDetailsPreview => "workspace.file_details.preview_notice",
    EditorEmpty => "workspace.editor.empty_prompt",
    EditorEmptyShortcut => "workspace.editor.empty_shortcut",
    CloseEditorTab => "workspace.editor.tab.close",
    TerminalTitle => "workspace.terminal.title",
    TerminalToggle => "workspace.terminal.toggle",
    TerminalHide => "workspace.terminal.hide",
    TerminalTab => "workspace.terminal.preview_tab",
    TerminalHeading => "workspace.terminal.preview_heading",
    TerminalBody => "workspace.terminal.preview_body",
    StatusPreview => "status_bar.editor.preview_notice",
    StatusEncoding => "status_bar.encoding.label",
    Minimize => "window.controls.minimize",
    Maximize => "window.controls.maximize",
    CloseWindow => "window.controls.close",
}

#[derive(Clone, Copy)]
pub(crate) struct Localization {
    catalog: &'static Catalog,
}

impl Localization {
    pub(crate) fn russian() -> Self {
        static RUSSIAN: OnceLock<Catalog> = OnceLock::new();
        Self {
            catalog: RUSSIAN.get_or_init(|| parse(RU)),
        }
    }

    pub(crate) fn text(self, key: Key) -> &'static str {
        let name = key.name();
        self.catalog.get(name).copied().unwrap_or(name)
    }
}

fn entries(source: &'static str) -> impl Iterator<Item = (&'static str, &'static str)> {
    source.lines().filter_map(|line| line.split_once('='))
}

fn parse(source: &'static str) -> Catalog {
    entries(source).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn russian_catalog_defines_every_key_once() {
        let expected = Key::ALL
            .iter()
            .map(|&key| key.name())
            .collect::<BTreeSet<_>>();
        assert_eq!(Key::ALL.len(), expected.len(), "duplicate key enumeration");
        let keys = entries(RU).collect::<Vec<_>>();
        assert_eq!(keys.len(), expected.len(), "duplicate or missing key");
        assert!(keys.iter().all(|(_, value)| !value.is_empty()));
        assert_eq!(
            keys.iter().map(|(key, _)| *key).collect::<BTreeSet<_>>(),
            expected,
        );
    }

    #[test]
    fn named_placeholders_remain_supported() {
        let localization = Localization::russian();
        assert!(localization.text(Key::CloseEditorTab).contains("{file}"));
        assert!(
            localization
                .text(Key::TerminalHeading)
                .contains("{project}")
        );
    }
}
