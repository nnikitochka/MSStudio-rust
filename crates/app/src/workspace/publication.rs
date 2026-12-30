//! Граница между подтвержденной проверкой и тем, что пока можно нарисовать.
//! Ввод отзывает адреса действий сразу; рисунок, относящийся к тому же
//! документу, сохраняется до завершения подходящей версии проверки.
use super::{
    AnalysisSnapshot, PreviewMetadata, PreviewText, SyntaxAnalysis, SyntaxSnapshot, analysis,
};
use crate::domain::editor_engine::{EditorBuffer, Revision};
use std::sync::Arc;

impl PreviewMetadata {
    pub(super) fn begin_edit(&mut self, buffer: &EditorBuffer, previous: Revision) {
        self.first_error = None;
        self.analysis = None;
        self.paint_override = None;
        self.awaiting_graph = false;
        self.project_hocon_usage_labels(buffer, previous);
        self.indent_guides = None;
        self.markdown = None;
        if let Some(configuration) = &mut self.configuration {
            configuration.confirmed = false;
        }
    }
}

impl PreviewText {
    pub(super) fn project_edit_visuals(&mut self, previous: &Self) {
        self.metadata.analysis = previous.projected_analysis(&self.text);
        self.metadata.published_counts = previous.published_counts();
        self.metadata.indent_guides = previous.projected_guides(self);
        self.metadata.configuration = previous.projected_configuration(&self.text);
    }

    pub(super) fn accept_local_projection(&mut self, previous: &Self) {
        if self.hocon_candidate_pin().is_some() {
            self.retain_pending_diagnostics(previous);
        }
        if self.may_preserve_hocon_usage_labels() {
            self.metadata.pending_hocon_usage_labels =
                previous.metadata.pending_hocon_usage_labels.clone();
        }
        if self.metadata.indent_guides.is_none() {
            self.metadata
                .indent_guides
                .clone_from(&previous.metadata.indent_guides);
        }
        if self.metadata.configuration.is_none()
            && let Some(previous) = &previous.metadata.configuration
        {
            let mut visual = previous.clone();
            visual.confirmed = false;
            self.metadata.configuration = Some(visual);
        }
        if let Some(AnalysisSnapshot::Authoritative(snapshot)) = &mut self.metadata.analysis
            && let Some(snapshot) = Arc::get_mut(snapshot)
            && let Some(previous) = previous.highlight_analysis()
        {
            snapshot.analysis.retain_sticky_if_incomplete(previous);
        }
    }

    pub fn diagnostics_current(&self) -> bool {
        !self.metadata.awaiting_graph
            && self.metadata.paint_override.is_none()
            && self.analysis().is_some()
            && !self.needs_hocon_forward_graph()
    }

    pub(crate) fn published_counts(&self) -> Option<analysis::DiagnosticCounts> {
        if !self.metadata.awaiting_graph
            && self.metadata.paint_override.is_none()
            && self.needs_hocon_forward_graph()
        {
            // Первый локальный разбор ещё не является результатом межфайловой проверки.
            return None;
        }
        self.metadata.published_counts
    }

    /// Между фазами точный локальный анализ остаётся входом резолвера.
    /// На экран берём только предыдущие визуальные диапазоны, без целей
    /// переходов, дерева, графа и ссылок на старый текст.
    pub(crate) fn retain_pending_diagnostics(&mut self, published: &Self) {
        if self.syntax_format() != published.syntax_format() {
            return;
        }
        self.metadata.awaiting_graph = true;
        let same_text = self.text.same_identity(&published.text);
        self.metadata.paint_override = if same_text {
            published.metadata.paint_override.clone().or_else(|| {
                match &published.metadata.analysis {
                    Some(AnalysisSnapshot::Projected(state)) => Some(state.clone()),
                    _ => None,
                }
            })
        } else {
            None
        }
        .or_else(|| match published.projected_analysis(&self.text) {
            Some(AnalysisSnapshot::Projected(state)) => Some(state),
            _ => None,
        });
        self.metadata.published_counts = published.published_counts();
    }

    pub(crate) fn invalidate_external_diagnostics(&mut self) {
        let Some(SyntaxAnalysis::Hocon(display)) = self.highlight_analysis() else {
            return;
        };
        use crate::domain::hocon::HoconDiagnosticKind as Kind;
        if !display
            .display_diagnostics()
            .iter()
            .any(|d| matches!(d.kind, Kind::UnusedInclude | Kind::UnresolvedReference))
            && self.metadata.paint_override.is_none()
        {
            return;
        }
        let Some(mut projected) = display.project_visuals(&self.text, &self.text) else {
            self.metadata.published_counts = None;
            self.metadata.paint_override = None;
            return;
        };
        projected.revoke_graph_visuals();
        let visual = SyntaxAnalysis::Hocon(projected);
        self.metadata.published_counts = Some(analysis::DiagnosticCounts::from_analysis(&visual));
        let snapshot = SyntaxSnapshot::new(visual, &self.text);
        if self.analysis().is_some() {
            self.metadata.paint_override = Some(snapshot);
        } else {
            self.metadata.paint_override = None;
            self.metadata.analysis = Some(AnalysisSnapshot::Projected(snapshot));
        }
    }

    /// Поздний результат worker: только визуальное представление для
    /// текущего текста. Он не получает права публиковать AST или навигацию.
    pub(crate) fn publish_elapsed_analysis(&mut self, completed: &Self) {
        if self.syntax_format() == completed.syntax_format() && self.syntax_format().is_some() {
            let Some(mut visual) = completed
                .highlight_analysis()
                .and_then(|a| a.project_highlights(&completed.text, &self.text))
            else {
                return;
            };
            if let Some(live) = self.highlight_analysis() {
                let gap = msstudio_languages::UnchangedRanges::between(&completed.text, &self.text)
                    .new_region();
                visual.retain_intervening_colors(live, gap);
            }
            self.metadata.paint_override = None;
            self.metadata.awaiting_graph = false;
            self.metadata.analysis = Some(AnalysisSnapshot::Projected(SyntaxSnapshot::new(
                visual, &self.text,
            )));
            self.metadata.published_counts = completed.metadata.published_counts;
            self.metadata.first_error = None;
        }
    }
}
