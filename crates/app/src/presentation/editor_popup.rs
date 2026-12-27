//! Модель контекстных команд текущего текстового буфера, независимая от GUI.
use std::ops::Range;

use crate::{
    domain::{
        config_search::MAX_QUERY_CHARS,
        editor_engine::Revision,
        folding::{FoldGroup, MAX_FOLD_REGIONS},
    },
    localization::Key,
    workspace::{FileId, Workspace},
};

use super::{
    Action, EditorBatch, EditorDocument, EditorInput, Effect, ExternalOpenTarget, FilePathKind,
    Icon, Presentation, SearchSession, SearchTab,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct EditorPopupOwner {
    pub id: FileId,
    pub revision: Revision,
    epoch: u64,
    generation: u64,
}

impl EditorPopupOwner {
    pub(super) fn new(id: FileId, epoch: u64, generation: u64, revision: Revision) -> Self {
        Self {
            id,
            revision,
            epoch,
            generation,
        }
    }

    pub fn from_document(document: &EditorDocument) -> Option<Self> {
        Some(Self::new(
            document.id,
            document.epoch,
            document.generation,
            document.editor_buffer.as_ref()?.revision,
        ))
    }

    pub(super) fn group_action(self, token: u64, command: EditorFoldGroup) -> Action {
        Action::SetFoldGroup(
            self.id,
            self.epoch,
            self.generation,
            self.revision,
            token,
            command,
        )
    }

    pub(crate) fn matches_workspace(self, workspace: &Workspace) -> bool {
        workspace.active_file() == Some(self.id)
            && workspace.epoch() == self.epoch
            && workspace.edit_generation(self.id) == self.generation
            && workspace
                .editor_buffer_view(self.id)
                .is_some_and(|view| view.revision == self.revision)
    }

    pub fn batch(self, commands: Vec<EditorInput>) -> EditorBatch {
        EditorBatch {
            id: self.id,
            epoch: self.epoch,
            generation: self.generation,
            revision: self.revision,
            commands,
        }
    }

    fn expansion(self, range: &Range<usize>) -> Option<Action> {
        Some(Action::ExpandFold(
            self.id,
            self.epoch,
            self.generation,
            self.revision,
            u32::try_from(range.start).ok()?,
            u32::try_from(range.end).ok()?,
        ))
    }
}

// Адрес реальной области ограничен индексом анализатора. Компактный
// тип команды не увеличивает общий Action, хранимый в строках дерева.
const _: () = assert!(MAX_FOLD_REGIONS <= u16::MAX as usize + 1);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EditorFoldGroup {
    ExpandSubtree(u16),
    ExpandAll,
    CollapseSubtree(u16),
    CollapseAll,
}

impl EditorFoldGroup {
    pub(super) fn operation(self) -> (FoldGroup, bool) {
        match self {
            Self::ExpandSubtree(id) => (FoldGroup::Subtree(u32::from(id)), false),
            Self::ExpandAll => (FoldGroup::All, false),
            Self::CollapseSubtree(id) => (FoldGroup::Subtree(u32::from(id)), true),
            Self::CollapseAll => (FoldGroup::All, true),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditorMenuIntent {
    Cut,
    Copy,
    Paste,
    Dispatch(Action),
}

pub enum EditorMenuEntry {
    Command {
        label: Key,
        icon: Option<Icon>,
        intent: EditorMenuIntent,
        enabled: bool,
    },
    Submenu(Key, Vec<EditorMenuEntry>),
    Separator,
}

impl EditorMenuEntry {
    fn command(label: Key, icon: Option<Icon>, intent: EditorMenuIntent) -> Self {
        Self::Command {
            label,
            icon,
            intent,
            enabled: true,
        }
    }

    fn action(label: Key, action: Action) -> Self {
        Self::command(label, None, EditorMenuIntent::Dispatch(action))
    }

    fn group(menu: &mut Vec<Self>, group: Vec<Self>) {
        if !group.is_empty() {
            if !menu.is_empty() {
                menu.push(Self::Separator);
            }
            menu.extend(group);
        }
    }
}

impl Presentation {
    pub(super) fn editor_popup_allowed(&self, owner: EditorPopupOwner) -> bool {
        !self.logs.active()
            && !self.show_menu
            && self.can_open_search()
            && owner.matches_workspace(&self.workspace)
    }

    pub fn editor_popup_entries(
        &self,
        document: &EditorDocument,
        owner: EditorPopupOwner,
        had_caret_move: bool,
        section: Option<&Range<usize>>,
    ) -> Vec<EditorMenuEntry> {
        use EditorMenuEntry as Entry;
        use EditorMenuIntent as Intent;

        if !self.editor_popup_allowed(owner) {
            return Vec::new();
        }
        let has_selection = !had_caret_move
            && self
                .workspace
                .editor_popup_selected_text(owner.id)
                .is_some();
        let has_file = self
            .workspace
            .file(owner.id)
            .is_some_and(|file| file.source.is_some());
        let search = has_selection
            && self.projects.active_project().is_some()
            && self
                .workspace
                .editor_popup_selected_text(owner.id)
                .is_some_and(searchable);
        let mut menu = Vec::new();
        if has_selection && document.editable {
            menu.push(Entry::command(
                Key::EditorMenuCut,
                Some(Icon::Cut),
                Intent::Cut,
            ));
        }
        if has_selection {
            menu.push(Entry::command(
                Key::EditorMenuCopy,
                Some(Icon::Copy),
                Intent::Copy,
            ));
        }
        if document.editable {
            menu.push(Entry::command(
                Key::EditorMenuPaste,
                Some(Icon::Paste),
                Intent::Paste,
            ));
        }
        let mut special = Vec::new();
        if has_file {
            special.push(Entry::action(
                Key::EditorMenuCopyReference,
                Action::CopyEditorReference(owner),
            ));
        }
        if has_selection {
            special.push(Entry::command(Key::EditorMenuCopyPlain, None, Intent::Copy));
        }
        if document.editable {
            // Обычная вставка редактора уже пропускает только простой текст.
            special.push(Entry::command(
                Key::EditorMenuPastePlain,
                None,
                Intent::Paste,
            ));
        }
        if !special.is_empty() {
            menu.push(Entry::Submenu(Key::EditorMenuSpecial, special));
        }
        if search {
            Entry::group(
                &mut menu,
                vec![Entry::action(
                    Key::EditorMenuFindSelection,
                    Action::FindEditorSelection(owner),
                )],
            );
        }
        let folding = folding_entries(
            document,
            owner,
            section,
            |range| had_caret_move || self.workspace.editor_popup_can_collapse(owner.id, range),
            |token, group, collapse| {
                self.workspace.editor_fold_group_changes(
                    owner,
                    token,
                    group,
                    had_caret_move,
                    collapse,
                )
            },
        );
        if !folding.is_empty() {
            Entry::group(
                &mut menu,
                vec![Entry::Submenu(Key::EditorMenuFolding, folding)],
            );
        }
        if has_file {
            Entry::group(
                &mut menu,
                vec![Entry::Submenu(
                    Key::TreeOpenIn,
                    vec![
                        Entry::action(
                            Key::TreeRevealInFileManager,
                            Action::OpenFileExternally(owner.id, ExternalOpenTarget::FileManager),
                        ),
                        Entry::action(
                            Key::TreeOpenAssociatedApplication,
                            Action::OpenFileExternally(
                                owner.id,
                                ExternalOpenTarget::AssociatedApplication,
                            ),
                        ),
                    ],
                )],
            );
        }
        menu
    }

    pub(super) fn copy_editor_reference(&mut self, owner: EditorPopupOwner) -> Effect {
        if !self.editor_popup_allowed(owner) {
            return Effect::None;
        }
        match self.copy_project_file_path(owner.id, FilePathKind::Absolute) {
            Effect::Clipboard(path) => {
                let (line, _) = self.workspace.caret(owner.id);
                Effect::Clipboard(format!("{path}:{line}"))
            }
            other => other,
        }
    }

    pub(super) fn find_editor_selection(&mut self, owner: EditorPopupOwner) -> Effect {
        if !self.editor_popup_allowed(owner) || self.projects.active_project().is_none() {
            return Effect::None;
        }
        let Some(query) = self
            .workspace
            .editor_popup_selected_text(owner.id)
            .filter(|text| searchable(text))
        else {
            return Effect::None;
        };
        let mut search = SearchSession::new(self, self.localization);
        search.set_tab(SearchTab::Text, &self.workspace);
        search.set_query(query.to_owned(), &self.workspace);
        search.restart_content(
            &mut self.search_worker,
            self.projects.active_project(),
            &self.workspace,
        );
        self.search = Some(search);
        Effect::Changed
    }
}

fn searchable(text: &str) -> bool {
    !text.trim().is_empty()
        && !text.contains(['\n', '\r'])
        && text.chars().nth(MAX_QUERY_CHARS).is_none()
}

fn folding_entries(
    document: &EditorDocument,
    owner: EditorPopupOwner,
    section: Option<&Range<usize>>,
    can_collapse: impl Fn(&Range<usize>) -> bool,
    changes: impl Fn(u64, FoldGroup, bool) -> bool,
) -> Vec<EditorMenuEntry> {
    use EditorMenuEntry as Entry;
    let Some(view) = &document.folding else {
        return Vec::new();
    };
    let token = view.index.token();
    let regions = view.index.regions();
    let exact = section.and_then(|range| {
        regions
            .iter()
            .enumerate()
            .find(|(_, region)| region.range() == *range)
    });
    let collapsed_section = section.is_some_and(|range| {
        view.projection
            .effective_regions()
            .any(|region| region.range() == *range)
    });
    let simple_expand = section
        .filter(|_| collapsed_section)
        .and_then(|r| owner.expansion(r));
    let simple_collapse = exact
        .filter(|(_, region)| view.current && !collapsed_section && can_collapse(&region.range()))
        .map(|(id, _)| {
            Action::ToggleFold(
                owner.id,
                owner.epoch,
                owner.generation,
                owner.revision,
                token,
                id as u32,
            )
        });
    let scoped = exact.and_then(|(id, _)| u16::try_from(id).ok());
    let changes_subtree =
        |id, collapse| changes(token, FoldGroup::Subtree(u32::from(id)), collapse);

    let mut entries = Vec::new();
    let mut expand = Vec::new();
    if let Some(action) = simple_expand {
        expand.push(Entry::action(Key::FoldExpand, action));
    }
    if let Some(scope) = scoped.filter(|&id| changes_subtree(id, false)) {
        expand.push(Entry::action(
            Key::EditorMenuFoldExpandRecursively,
            owner.group_action(token, EditorFoldGroup::ExpandSubtree(scope)),
        ));
    }
    if changes(token, FoldGroup::All, false) {
        expand.push(Entry::action(
            Key::EditorMenuFoldExpandAll,
            owner.group_action(token, EditorFoldGroup::ExpandAll),
        ));
    }
    Entry::group(&mut entries, expand);

    let mut collapse = Vec::new();
    if let Some(action) = simple_collapse {
        collapse.push(Entry::action(Key::FoldCollapse, action));
    }
    if let Some(scope) = scoped.filter(|&id| changes_subtree(id, true)) {
        collapse.push(Entry::action(
            Key::EditorMenuFoldCollapseRecursively,
            owner.group_action(token, EditorFoldGroup::CollapseSubtree(scope)),
        ));
    }
    if changes(token, FoldGroup::All, true) {
        collapse.push(Entry::action(
            Key::EditorMenuFoldCollapseAll,
            owner.group_action(token, EditorFoldGroup::CollapseAll),
        ));
    }
    Entry::group(&mut entries, collapse);
    if let Some(action) = simple_expand.or(simple_collapse) {
        Entry::group(
            &mut entries,
            vec![Entry::action(Key::EditorMenuToggleFolding, action)],
        );
    }
    entries
}
