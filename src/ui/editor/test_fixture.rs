//! Реальный Workspace в Egui-фикстурах собственного редактора.
use std::{path::Path, time::Instant};

use super::{find, surface::widget_id};
use crate::{
    presentation::{Action, EditorBatch, EditorDocument, EditorInput},
    workspace::{FileId, LoadedDocument, Workspace},
};
use eframe::egui::Context;
use msstudio::editor_engine::Selection;

pub(super) fn editor(source: &str, path: &str, editable: bool) -> (Workspace, EditorDocument) {
    let mut workspace = Workspace::editor_fixture();
    let id = FileId::PluginDescriptor;
    assert!(workspace.insert_loaded(
        id,
        LoadedDocument::new(source.into(), Ok(None), Path::new(path))
    ));
    let doc = EditorDocument {
        folding: workspace.editor_folding(id),
        nbt_edit: None,
        epoch: workspace.epoch(),
        id,
        generation: workspace.edit_generation(id),
        document_editable: editable,
        editable,
        editor_buffer: workspace.editor_buffer_view(id),
        document: workspace.document(id).unwrap(),
        caret: workspace.caret(id),
        scroll: None,
        restore_scroll: false,
        reveal_caret: false,
    };
    assert!(doc.editor_buffer.is_some());
    (workspace, doc)
}

pub(super) fn sync(workspace: &Workspace, doc: &mut EditorDocument) {
    doc.document = workspace.document(doc.id).unwrap();
    doc.editor_buffer = workspace.editor_buffer_view(doc.id);
    doc.folding = workspace.editor_folding(doc.id);
    doc.caret = workspace.caret(doc.id);
}

pub(super) fn select(workspace: &mut Workspace, doc: &mut EditorDocument, selection: Selection) {
    let result = workspace.apply_editor_batch(
        EditorBatch {
            id: doc.id,
            epoch: doc.epoch,
            generation: doc.generation,
            revision: doc.editor_buffer.as_ref().unwrap().revision,
            commands: vec![EditorInput::SetSelection {
                anchor: selection.anchor,
                head: selection.head,
            }],
        },
        Instant::now(),
    );
    assert_eq!(result.error, None);
    sync(workspace, doc);
}

pub(super) fn apply(
    context: &Context,
    workspace: &mut Workspace,
    doc: &mut EditorDocument,
    update: Option<super::DocumentUpdate>,
    actions: Vec<Action>,
) {
    if let Some(update) = update {
        let input = update.unwrap_or_else(|_| panic!("редактор отклонил корректную фикстуру"));
        let owner = widget_id(input.epoch, input.id, input.generation);
        let feedback = workspace.apply_editor_batch(input, Instant::now());
        assert_eq!(feedback.error, None);
        if feedback.reveal_caret {
            doc.reveal_caret = true;
        }
        if let Some(byte) = feedback.find_resume {
            find::resume(context, owner, byte);
        }
        if let Some(text) = feedback.clipboard {
            context.copy_text(text);
        }
        if let Some(text) = feedback.primary {
            context.send_cmd(eframe::egui::OutputCommand::TextSelectionSettled(text));
        }
        sync(workspace, doc);
    }
    scroll_actions(doc, actions);
}

pub(super) fn scroll_actions(doc: &mut EditorDocument, actions: Vec<Action>) {
    for action in actions {
        match action {
            Action::SetEditorScroll(id, x, y) if id == doc.id => {
                doc.scroll = Some([x, y]);
                doc.restore_scroll = false;
            }
            Action::SetCaret(id, line, column) if id == doc.id => doc.caret = (line, column),
            Action::CaretRevealHandled(id) if id == doc.id => doc.reveal_caret = false,
            _ => {}
        }
    }
}
