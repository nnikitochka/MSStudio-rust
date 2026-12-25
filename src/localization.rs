//! Публичные строки интерфейса хранятся отдельно, без зависимости от UI-фреймворка.

use std::{collections::BTreeMap, sync::OnceLock};

const RU: &str = include_str!("../locales/ru.properties");

type Catalog = BTreeMap<&'static str, &'static str>;

macro_rules! keys {
    ($($(#[$attr:meta])* $name:ident => $key:literal),+ $(,)?) => {
        #[derive(Clone, Copy)]
        pub(crate) enum Key { $($(#[$attr])* $name),+ }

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
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    VulkanFallback => "app.startup.vulkan_fallback",
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    VulkanFallbackExecError => "app.startup.vulkan_fallback_exec_error",
    FrameRendered => "app.diagnostics.frame_rendered",
    MainMenu => "toolbar.main_menu.label",
    ToolbarProject => "toolbar.project.button",
    ToolbarAddRoot => "toolbar.project.add_root",
    ToolbarRootOverflow => "toolbar.project.root_overflow",
    ProjectAddRootTitle => "projects.root.add_title",
    ToolbarBranch => "toolbar.branch.button",
    ToolbarRunConfiguration => "toolbar.run.configuration",
    ToolbarRun => "toolbar.run.action",
    ToolbarDebug => "toolbar.debug.action",
    ToolbarStop => "toolbar.stop.action",
    ToolbarMore => "toolbar.more.action",
    ToolbarSearch => "toolbar.search.action",
    ToolbarSettings => "toolbar.settings.action",
    ShowProject => "menu.project.show",
    HideProject => "menu.project.hide",
    FocusProject => "menu.project.focus",
    ShowTerminal => "menu.terminal.show",
    HideTerminal => "menu.terminal.hide",
    FocusTerminal => "menu.terminal.focus",
    ShowDetails => "menu.file_details.show",
    HideDetails => "menu.file_details.hide",
    HideAllPanels => "menu.tool_windows.hide_all",
    RestorePanels => "menu.tool_windows.restore",
    SessionLoading => "session.loading",
    SessionLoadError => "session.error.load",
    SessionSaveError => "session.error.save",
    SessionProjectUnavailable => "session.error.project",
    SessionFilesSkipped => "session.error.skipped_files",
    SessionLimited => "session.error.limit",
    NoProject => "projects.no_project",
    EditorNoProject => "projects.editor.empty",
    EditorNoProjectHint => "projects.editor.hint",
    ProjectsTitle => "projects.title",
    ProjectsSaved => "projects.saved",
    ProjectsEmpty => "projects.empty",
    ProjectsClose => "projects.close",
    ProjectsLoading => "projects.loading",
    ProjectCurrent => "projects.current",
    ProjectName => "projects.create.name",
    ProjectNameHint => "projects.create.name_hint",
    ProjectCreate => "projects.create.action",
    ProjectCreated => "projects.create.success",
    ProjectCreating => "projects.creating",
    ProjectOpening => "projects.opening",
    ProjectServers => "projects.servers",
    ProjectNoServers => "projects.servers.empty",
    MaterialsOpen => "materials.open",
    MaterialsTitle => "materials.title",
    MaterialsRoot => "materials.root",
    MaterialsLoading => "materials.loading",
    MaterialsUnknownCore => "materials.unknowncore",
    MaterialsUnsupportedCore => "materials.unsupportedcore",
    MaterialsNoSource => "materials.nosource",
    MaterialsInvalidSource => "materials.invalidsource",
    MaterialsAmbiguous => "materials.ambiguous",
    MaterialsVersion => "materials.version",
    MaterialsUnknownVersion => "materials.unknownversion",
    MaterialsSourceCore => "materials.sourcecore",
    MaterialsSourceLibrary => "materials.sourcelibrary",
    MaterialsSourceMaven => "materials.sourcemaven",
    MaterialsSourceGradle => "materials.sourcegradle",
    MaterialsSearch => "materials.search",
    MaterialsRegular => "materials.regular",
    MaterialsLegacy => "materials.legacy",
    MaterialsCount => "materials.count",
    MaterialsEmpty => "materials.empty",
    MaterialsCopy => "materials.copy",
    MaterialsCopied => "materials.copied",
    ProjectRootName => "projects.root.name",
    ProjectRootNameHint => "projects.root.name_hint",
    ProjectRootPath => "projects.root.path",
    ProjectRootPathHint => "projects.root.path_hint",
    ProjectRootDescription => "projects.root.description",
    ProjectBrowse => "projects.root.browse",
    ProjectChooserTitle => "projects.root.chooser_title",
    ProjectAddRoot => "projects.root.add",
    ProjectAddingRoot => "projects.root.adding",
    ProjectRootAdded => "projects.root.added",
    ProjectRootMissing => "projects.root.missing",
    ProjectRootInaccessible => "projects.root.inaccessible",
    ProjectRootRelink => "projects.root.relink",
    ProjectRootRetry => "projects.root.retry",
    ProjectRootRemove => "projects.root.remove",
    ProjectRootRelinkDescription => "projects.root.relink_description",
    ProjectRootRemoveDescription => "projects.root.remove_description",
    ProjectRootConfirmRelink => "projects.root.confirm_relink",
    ProjectRootConfirmRemove => "projects.root.confirm_remove",
    ProjectRootChecking => "projects.root.checking",
    ProjectRootUpdated => "projects.root.updated",
    ProjectRootRemoved => "projects.root.removed",
    ProjectRootHasDrafts => "projects.root.has_drafts",
    ProjectRootBindingChanged => "projects.root.binding_changed",
    ProjectReadingFile => "projects.file.reading",
    ProjectChoosingFolder => "projects.root.choosing",
    ProjectMoveChecking => "projects.move.checking",
    ProjectMoveMoving => "projects.move.moving",
    ProjectMoveTitle => "projects.move.title",
    ProjectMoveSource => "projects.move.source",
    ProjectMoveDestination => "projects.move.destination",
    ProjectMoveExplain => "projects.move.explain",
    ProjectMoveConfirm => "projects.move.confirm",
    ProjectFileMoved => "projects.move.done",
    ProjectMoveScanFailed => "projects.move.scan_failed",
    ProjectMoveInvalid => "projects.move.invalid",
    ProjectMoveChanged => "projects.move.changed",
    ProjectMoveExists => "projects.move.exists",
    ProjectMoveCrossMount => "projects.move.cross_mount",
    ProjectMoveHasDraft => "projects.move.has_draft",
    ProjectMoveDraftUnverifiable => "projects.move.draft_unverifiable",
    ProjectMoveUnavailable => "projects.move.unavailable",
    ProjectMoveUncertainTitle => "projects.move.uncertain.title",
    ProjectMoveUncertainBody => "projects.move.uncertain.body",
    ProjectUndoTitle => "projects.undo.title",
    ProjectUndoRoot => "projects.undo.root",
    ProjectUndoCopyBody => "projects.undo.copy",
    ProjectUndoMoveBody => "projects.undo.move",
    ProjectUndoDeleteBody => "projects.undo.delete",
    ProjectUndoConfirm => "projects.undo.confirm",
    ProjectUndoForget => "projects.undo.forget",
    ProjectUndoForgetExplain => "projects.undo.forget_explain",
    ProjectUndoForgotten => "projects.undo.forgotten",
    ProjectUndoRunning => "projects.undo.running",
    ProjectUndoEmpty => "projects.undo.empty",
    ProjectUndoDone => "projects.undo.done",
    ProjectUndoScanFailed => "projects.undo.scan_failed",
    ProjectUndoChanged => "projects.undo.changed",
    ProjectUndoExists => "projects.undo.exists",
    ProjectUndoUnavailable => "projects.undo.unavailable",
    ProjectUndoHasDraft => "projects.undo.has_draft",
    ProjectUndoDraftUnverifiable => "projects.undo.draft_unverifiable",
    ProjectUndoUncertainTitle => "projects.undo.uncertain.title",
    ProjectUndoUncertainBody => "projects.undo.uncertain.body",
    TreeCopyFile => "workspace.project_tree.context.copy_file",
    TreePasteFile => "workspace.project_tree.context.paste_file",
    ProjectCopyChecking => "projects.copy.checking",
    ProjectCopyPasting => "projects.copy.pasting",
    ProjectCopyReady => "projects.copy.ready",
    ProjectCopyPasted => "projects.copy.pasted",
    ProjectCopyInvalid => "projects.copy.invalid",
    ProjectCopyChanged => "projects.copy.changed",
    ProjectCopyExists => "projects.copy.exists",
    ProjectCopyHasDraft => "projects.copy.has_draft",
    ProjectCopyDraftUnverifiable => "projects.copy.draft_unverifiable",
    ProjectCopyUnavailable => "projects.copy.unavailable",
    TreeDelete => "workspace.project_tree.context.delete",
    ProjectDeleteChecking => "projects.delete.checking",
    ProjectDeleteMoving => "projects.delete.moving",
    ProjectDeleteTitle => "projects.delete.title",
    ProjectDeleteBody => "projects.delete.body",
    ProjectDeleteExplain => "projects.delete.explain",
    ProjectDeleteConfirm => "projects.delete.confirm",
    ProjectFileTrashed => "projects.delete.success",
    ProjectDeleteScanFailed => "projects.delete.scan_failed",
    ProjectDeleteInvalid => "projects.delete.invalid",
    ProjectDeleteChanged => "projects.delete.changed",
    ProjectDeleteHasDraft => "projects.delete.has_draft",
    ProjectDeleteDraftUnverifiable => "projects.delete.draft_unverifiable",
    ProjectDeleteAliasLimit => "projects.delete.alias_limit",
    ProjectDeleteTrashUnavailable => "projects.delete.trash_unavailable",
    ProjectDeleteUnsupported => "projects.delete.unsupported",
    ProjectDeleteUncertainTitle => "projects.delete.uncertain.title",
    ProjectDeleteUncertainBody => "projects.delete.uncertain.body",
    ProjectDeleteOriginal => "projects.delete.uncertain.original",
    ProjectDeletePossiblyPreserved => "projects.delete.uncertain.preserved",
    ProjectImportChecking => "projects.import.checking",
    ProjectImporting => "projects.importing",
    ProjectImportConflictTitle => "projects.import.conflict.title",
    ProjectImportConflictBody => "projects.import.conflict.body",
    ProjectImportReplace => "projects.import.conflict.replace",
    ProjectImportRename => "projects.import.conflict.rename",
    ProjectImportCancel => "projects.import.conflict.cancel",
    ProjectImportInvalid => "projects.import.error.invalid",
    ProjectImportChanged => "projects.import.error.changed",
    ProjectImportRollbackFailed => "projects.import.error.rollback",
    ProjectImportUnsupported => "projects.import.error.unsupported",
    ProjectImportScanFailed => "projects.import.error.scan",
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    ProjectImportDropReadError => "projects.import.error.drop_read",
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    ProjectImportDropInvalid => "projects.import.error.drop_invalid",
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    ProjectImportDropTooLarge => "projects.import.error.drop_limit",
    ProjectImportDropBusy => "projects.import.error.drop_busy",
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    ProjectImportWaylandUnavailable => "projects.import.error.wayland",
    ProjectPartialScan => "projects.scan.partial",
    ProjectAbsolutePath => "projects.error.absolute_path",
    ProjectPickerUnavailable => "projects.error.picker",
    ProjectPreviewLimit => "projects.error.preview_limit",
    ProjectTabLimit => "projects.error.tab_limit",
    ProjectNotFound => "projects.error.not_found",
    ProjectPermissionError => "projects.error.permission",
    ProjectStorageError => "projects.error.storage",
    ProjectInvalidName => "projects.error.invalid_name",
    ProjectDuplicateName => "projects.error.duplicate_name",
    ProjectDuplicateRootName => "projects.error.duplicate_root_name",
    ProjectDuplicateRootPath => "projects.error.duplicate_root_path",
    ProjectRootLimit => "projects.error.root_limit",
    ProjectRootOverlapsStorage => "projects.error.root_overlaps",
    ProjectInvalidRoot => "projects.error.invalid_root",
    ProjectInvalidFilePath => "projects.error.invalid_file_path",
    ProjectFileTooLarge => "projects.error.file_too_large",
    ProjectInvalidText => "projects.error.invalid_text",
    ImageLoading => "editor.image.loading",
    ImageReadOnly => "editor.image.read_only",
    ImageFit => "editor.image.fit",
    ImageActualSize => "editor.image.actual_size",
    ImageDimensions => "editor.image.dimensions",
    ImageUnsupported => "editor.image.error.unsupported",
    ImageInputLimit => "editor.image.error.input_limit",
    ImageDimensionsLimit => "editor.image.error.dimensions_limit",
    ImageDecodeFailed => "editor.image.error.decode_failed",
    ImageTextureLimit => "editor.image.error.texture_limit",
    ProjectIoError => "projects.error.io",
    ProjectOpeningExternal => "projects.external.opening",
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    ProjectExternalOpenedParent => "projects.external.opened_parent",
    ProjectExternalFileUnavailable => "projects.external.file_unavailable",
    ProjectExternalHandlerUnavailable => "projects.external.handler_unavailable",
    ProjectExternalHandlerFailed => "projects.external.handler_failed",
    ProjectPathNotUnicode => "projects.external.path_not_unicode",
    ProjectTitle => "workspace.project_tree.title",
    ProjectToggle => "workspace.project_tree.toggle",
    ProjectHide => "workspace.project_tree.hide",
    TreeOpen => "workspace.project_tree.context.open",
    TreeExpand => "workspace.project_tree.context.expand",
    TreeCollapse => "workspace.project_tree.context.collapse",
    TreeCopyPathReference => "workspace.project_tree.context.copy_path_reference",
    TreePathPickerTitle => "workspace.project_tree.context.path_picker_title",
    TreeCopyName => "workspace.project_tree.context.copy_name",
    TreeCopyRelativePath => "workspace.project_tree.context.copy_relative_path",
    TreeCopyAbsolutePath => "workspace.project_tree.context.copy_absolute_path",
    TreeOpenIn => "workspace.project_tree.context.open_in",
    TreeRevealInFileManager => "workspace.project_tree.context.reveal_in_file_manager",
    TreeOpenAssociatedApplication => "workspace.project_tree.context.open_associated_application",
    FileDetailsTitle => "workspace.file_details.title",
    FileDetailsToggle => "workspace.file_details.toggle",
    FileDetailsHide => "workspace.file_details.hide",
    FileDetailsEmpty => "workspace.file_details.empty",
    FileDetailsPreview => "workspace.file_details.preview_notice",
    YamlSyntaxError => "workspace.editor.yaml.error.syntax",
    YamlKeyRepeated => "workspace.editor.yaml.error.duplicate_key",
    YamlUnknownAlias => "workspace.editor.yaml.error.unknown_alias",
    YamlResourceLimit => "workspace.editor.yaml.warning.limit",
    YamlUnavailable => "workspace.editor.yaml.warning.unavailable",
    YamlErrorLocation => "workspace.editor.yaml.error.location",
    YamlStatusExplanation => "status_bar.editor.yaml.explanation",
    YamlStatusOk => "status_bar.editor.yaml.valid",
    YamlStatusErrors => "status_bar.editor.yaml.errors",
    YamlStatusPartial => "status_bar.editor.yaml.partial",
    YamlStatusPartialErrors => "status_bar.editor.yaml.partial_errors",
    TomlSyntaxError => "workspace.editor.toml.error.syntax",
    TomlKeyRepeated => "workspace.editor.toml.error.duplicate_key",
    TomlResourceLimit => "workspace.editor.toml.warning.limit",
    TomlUnavailable => "workspace.editor.toml.warning.unavailable",
    TomlErrorLocation => "workspace.editor.toml.error.location",
    TomlStatusExplanation => "status_bar.editor.toml.explanation",
    TomlStatusOk => "status_bar.editor.toml.valid",
    TomlStatusErrors => "status_bar.editor.toml.errors",
    TomlStatusPartial => "status_bar.editor.toml.partial",
    TomlStatusPartialErrors => "status_bar.editor.toml.partial_errors",
    PropertiesUnicodeEscapeError => "workspace.editor.properties.error.unicode_escape",
    PropertiesSyntaxError => "workspace.editor.properties.error.syntax",
    PropertiesResourceLimit => "workspace.editor.properties.warning.limit",
    PropertiesUnavailable => "workspace.editor.properties.warning.unavailable",
    PropertiesErrorLocation => "workspace.editor.properties.error.location",
    PropertiesStatusExplanation => "status_bar.editor.properties.explanation",
    PropertiesStatusOk => "status_bar.editor.properties.valid",
    PropertiesStatusErrors => "status_bar.editor.properties.errors",
    PropertiesStatusPartial => "status_bar.editor.properties.partial",
    PropertiesStatusPartialErrors => "status_bar.editor.properties.partial_errors",
    JsonSyntaxError => "workspace.editor.json.error.syntax",
    JsonEscapeError => "workspace.editor.json.error.escape",
    JsonResourceLimit => "workspace.editor.json.warning.limit",
    JsonUnavailable => "workspace.editor.json.warning.unavailable",
    JsonErrorLocation => "workspace.editor.json.error.location",
    JsonStatusExplanation => "status_bar.editor.json.explanation",
    JsonStatusOk => "status_bar.editor.json.valid",
    JsonStatusErrors => "status_bar.editor.json.errors",
    JsonStatusPartial => "status_bar.editor.json.partial",
    JsonStatusPartialErrors => "status_bar.editor.json.partial_errors",
    HoconSyntaxError => "workspace.editor.hocon.error.syntax",
    HoconEscapeError => "workspace.editor.hocon.error.escape",
    HoconResourceLimit => "workspace.editor.hocon.warning.limit",
    HoconUnavailable => "workspace.editor.hocon.warning.unavailable",
    HoconErrorLocation => "workspace.editor.hocon.error.location",
    HoconStatusExplanation => "status_bar.editor.hocon.explanation",
    HoconStatusOk => "status_bar.editor.hocon.valid",
    HoconStatusErrors => "status_bar.editor.hocon.errors",
    HoconStatusPartial => "status_bar.editor.hocon.partial",
    HoconStatusPartialErrors => "status_bar.editor.hocon.partial_errors",
    EditorEmpty => "workspace.editor.empty_prompt",
    EditorEmptyShortcut => "workspace.editor.empty_shortcut",
    CloseEditorTab => "workspace.editor.tab.close",
    TabMenuClose => "workspace.editor.tab.context.close",
    TabMenuCloseOthers => "workspace.editor.tab.context.close_others",
    TabMenuCloseLeft => "workspace.editor.tab.context.close_left",
    TabMenuCloseRight => "workspace.editor.tab.context.close_right",
    TabMenuCloseAll => "workspace.editor.tab.context.close_all",
    TabMenuReveal => "workspace.editor.tab.context.reveal_in_project",
    SearchAll => "workspace.search.tabs.all",
    SearchFiles => "workspace.search.tabs.files",
    SearchActions => "workspace.search.tabs.actions",
    SearchText => "workspace.search.tabs.text",
    SearchTextInput => "workspace.search.text.input",
    SearchTextEnterQuery => "workspace.search.text.enter_query",
    EditorFindQuery => "workspace.editor.find.query",
    EditorFindReplacement => "workspace.editor.find.replacement",
    EditorFindCase => "workspace.editor.find.case",
    EditorFindWords => "workspace.editor.find.whole_words",
    EditorFindCount => "workspace.editor.find.count",
    EditorFindNotFound => "workspace.editor.find.not_found",
    EditorFindLimit => "workspace.editor.find.limit",
    EditorFindPrevious => "workspace.editor.find.previous",
    EditorFindNext => "workspace.editor.find.next",
    EditorFindClose => "workspace.editor.find.close",
    EditorFindReplace => "workspace.editor.find.replace",
    EditorFindReplaceAll => "workspace.editor.find.replace_all",
    SearchTextNoProject => "workspace.search.text.no_project",
    SearchTextSearching => "workspace.search.text.searching",
    SearchTextFailed => "workspace.search.text.failed",
    SearchTextBindingChanged => "workspace.search.text.binding_changed",
    SearchTextPartialEmpty => "workspace.search.text.empty_partial",
    SearchTextFound => "workspace.search.text.summary.found",
    SearchTextSkipped => "workspace.search.text.summary.skipped",
    SearchTextIncompleteRoots => "workspace.search.text.summary.incomplete_roots",
    SearchTextLimit => "workspace.search.text.summary.limit",
    SearchInput => "workspace.search.input.placeholder",
    SearchNoResults => "workspace.search.results.empty",
    SearchRecentFiles => "workspace.search.results.recent_files",
    SearchFooter => "workspace.search.footer.shortcuts",
    SwitcherTitle => "workspace.switcher.title",
    SwitcherRecentFiles => "workspace.switcher.recent_files",
    SwitcherToolWindows => "workspace.switcher.tool_windows",
    TerminalTitle => "workspace.terminal.title",
    TerminalToggle => "workspace.terminal.toggle",
    TerminalHide => "workspace.terminal.hide",
    TerminalTab => "workspace.terminal.preview_tab",
    TerminalHeading => "workspace.terminal.preview_heading",
    TerminalBody => "workspace.terminal.preview_body",
    EditorReadOnly => "editor.autosave.read_only",
    EditorLarge => "editor.autosave.large",
    EditorMixedEndings => "editor.autosave.mixed_endings",
    EditorMixedEndingsShort => "editor.autosave.mixed_endings_short",
    EditorCrlf => "editor.autosave.crlf",
    EditorUtf8Bom => "editor.autosave.utf8_bom",
    EditorAutosave => "editor.autosave.autosave",
    EditorSaving => "editor.autosave.saving",
    EditorRecovered => "editor.autosave.recovered",
    EditorSaveAttention => "editor.autosave.attention",
    EditorSaveConflict => "editor.autosave.conflict",
    EditorDraftPreserved => "editor.autosave.draft_preserved",
    EditorRecoveryError => "editor.autosave.recovery_error",
    EditorRecoveryMissing => "editor.autosave.recovery_missing",
    EditorDocumentLimit => "editor.autosave.document_limit",
    EditorExperimentalInputInterrupted => "workspace.editor.experimental.input_interrupted",
    EditorRetry => "editor.autosave.retry",
    EditorFlushTitle => "editor.autosave.flush_title",
    EditorFlushPending => "editor.autosave.flush_pending",
    EditorFlushBlocked => "editor.autosave.flush_blocked",
    EditorFlushDurable => "editor.autosave.flush_durable",
    EditorFlushTimeout => "editor.autosave.flush_timeout",
    EditorFlushLeave => "editor.autosave.flush_leave",
    EditorFlushCancel => "editor.autosave.flush_cancel",
    EditorStaleStatus => "editor.autosave.stale_status",
    EditorStaleDescription => "editor.autosave.stale_description",
    EditorStaleCopy => "editor.autosave.stale_copy",
    EditorStaleExit => "editor.autosave.stale_exit",
    EditorStaleConfirmDescription => "editor.autosave.stale_confirm_description",
    EditorStaleConfirmExit => "editor.autosave.stale_confirm_exit",
    StatusPreview => "status_bar.editor.preview_notice",
    StatusEncoding => "status_bar.encoding.label",
    StatusLineColumn => "status_bar.line_column.label",
    StatusLineEnding => "status_bar.line_ending.label",
    StatusNotifications => "status_bar.notifications.label",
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
    fn russian_catalog_remains_a_valid_java_properties_document() {
        let analysis = msstudio::properties::analyze(RU);
        assert!(
            analysis.diagnostics.is_empty(),
            "{:?}",
            analysis.diagnostics
        );
    }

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
