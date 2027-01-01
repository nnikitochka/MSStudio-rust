//! Граница между подтвержденной проверкой и тем, что пока можно нарисовать.
//! Ввод отзывает адреса действий сразу; рисунок, относящийся к тому же
//! документу, сохраняется до завершения подходящей версии проверки.
use super::{
    AnalysisSnapshot, PreviewMetadata, PreviewText, SyntaxAnalysis, SyntaxSnapshot, analysis,
};
use crate::domain::editor_engine::{EditorBuffer, Revision};
use std::sync::Arc;

/// Начинаем проверку после короткой паузы, но непрерывный ввод не
/// переносит взятие следующего снимка дольше секунды.
pub(super) fn bounded_due(
    now: std::time::Instant,
    since: &mut Option<std::time::Instant>,
    quiet: std::time::Duration,
) -> std::time::Instant {
    (now + quiet).min(*since.get_or_insert(now) + std::time::Duration::from_secs(1))
}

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
    pub(super) fn project_edit_visuals_from(
        &mut self,
        previous: &Self,
        buffer: Option<&EditorBuffer>,
    ) {
        self.metadata.analysis =
            if let (Some(buffer), super::TextSource::Buffer(source), Some(analysis)) =
                (buffer, &previous.text, previous.highlight_analysis())
                && buffer.has_intervening_edits(source)
                && let Some(map) = buffer.projection_from(source)
            {
                analysis
                    .project_highlights(&previous.text, &self.text)
                    .map(|mut visual| {
                        let gap = msstudio_languages::UnchangedRanges::between(
                            &previous.text,
                            &self.text,
                        )
                        .new_region();
                        visual.compose_intervening_visuals(None, analysis, gap, Some(&map), false);
                        AnalysisSnapshot::Projected(SyntaxSnapshot::new(visual, &self.text))
                    })
            } else {
                previous.projected_analysis(&self.text)
            };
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

    /// Перепроверка зависимостей той же вкладки: прежний рисунок безопасен
    /// только как временная проекция. Ссылки, hover и список мест отзываются.
    pub(crate) fn defer_language_workspace(&mut self) -> bool {
        if !matches!(self.syntax_format(), Some(super::SyntaxFormat::Provider(_))) {
            return false;
        }
        let has_links = matches!(&self.metadata.analysis,
            Some(AnalysisSnapshot::Authoritative(snapshot)) if snapshot.language_links.is_some());
        if !has_links && self.metadata.hocon_usage_lenses.is_none() {
            return false;
        }
        self.metadata.pending_hocon_usage_labels = self.metadata.take_visual_usage_labels();
        if self.analysis().is_some() {
            self.metadata.analysis = self.projected_analysis(&self.text);
        }
        self.metadata.first_error = None;
        true
    }

    pub(crate) fn clear_pending_language_usages(&mut self) {
        self.metadata.pending_hocon_usage_labels = None;
    }

    pub(super) fn invalidate_language_profile(&mut self) -> bool {
        if !matches!(self.syntax_format(), Some(super::SyntaxFormat::Provider(_))) {
            return false;
        }
        let authoritative = matches!(
            self.metadata.analysis,
            Some(AnalysisSnapshot::Authoritative(_))
        );
        let changed = authoritative
            || self.metadata.published_counts.is_some()
            || self.metadata.pending_hocon_usage_labels.is_some();
        self.metadata.hocon_usage_lenses = None;
        self.metadata.pending_hocon_usage_labels = None;
        if authoritative {
            // Ровно тот же текст может сохранять цвета, но не адреса
            // диагностики и подсказки другого профиля сборки.
            self.metadata.analysis = self.projected_analysis(&self.text);
        }
        self.metadata.first_error = None;
        self.metadata.published_counts = None;
        self.metadata.paint_override = None;
        changed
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
            if matches!(self.metadata.analysis, Some(AnalysisSnapshot::Projected(_))) {
                self.metadata.analysis = None;
            }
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
    pub(crate) fn publish_elapsed_analysis(
        &mut self,
        completed: &Self,
        map: Option<&crate::domain::editor_engine::SourceMap>,
    ) {
        if self.syntax_format().is_none() || self.syntax_format() != completed.syntax_format() {
            return;
        }
        let Some(source) = completed.highlight_analysis() else {
            return;
        };
        let Some(mut visual) = source.project_highlights(&completed.text, &self.text) else {
            return;
        };
        let gap =
            msstudio_languages::UnchangedRanges::between(&completed.text, &self.text).new_region();
        visual.compose_intervening_visuals(self.highlight_analysis(), source, gap, map, true);
        let previous = self.published_counts().unwrap_or_default();
        let counts = completed.published_counts().map(|mut total| {
            // Новый счётчик нельзя поднять из-за ошибки, которую уже исправили
            // после снимка worker. Старое подтверждённое число не теряем лишь
            // из-за невозможности перенести всю геометрию в текущий текст.
            let evidence = analysis::DiagnosticCounts::from_analysis(&visual);
            total.errors = total.errors.min(previous.errors.max(evidence.errors));
            total.warnings = total.warnings.min(previous.warnings.max(evidence.warnings));
            total
        });
        let paint = SyntaxSnapshot::new(visual, &self.text);
        if self.hocon_candidate_pin().is_some() {
            // Точный local новой версии всё ещё нужен следующему graph worker.
            self.metadata.paint_override = Some(paint);
            self.metadata.awaiting_graph = true;
        } else {
            self.metadata.paint_override = None;
            self.metadata.awaiting_graph = false;
            self.metadata.analysis = Some(AnalysisSnapshot::Projected(paint));
        }
        self.metadata.published_counts = counts;
        self.metadata.first_error = None;
    }
}

#[cfg(test)]
mod provider_tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn index_refresh_preserves_visual_counts_but_revokes_workspace_addresses() {
        use crate::workspace::{
            HoconDependencyVersion, HoconUsageDeclaration, HoconUsageLenses, HoconUsageSite,
            LanguageLink,
        };
        use msstudio_extensions::language as wire;
        let mut view = PreviewText::for_path("foo()".into(), Path::new("probe.sample"));
        let error = wire::Diagnostic {
            range: wire::Span { start: 3, end: 4 },
            severity: wire::Severity::Error,
            code: "synthetic".into(),
            message: "Unclosed expression".into(),
        };
        let local = |errors| {
            crate::domain::provider::Analysis::from_response(
                "foo()",
                wire::Analysis {
                    coverage: wire::Coverage::Complete,
                    highlights: vec![wire::Highlight {
                        range: wire::Span { start: 0, end: 3 },
                        role: wire::HighlightRole::Function,
                    }],
                    diagnostics: errors,
                    folds: vec![],
                    hovers: vec![],
                },
            )
        };
        view.set_syntax_analysis(SyntaxAnalysis::Provider("Synthetic", local(vec![error])));
        let target: Arc<Path> = Arc::from(Path::new("other.sample"));
        view.set_language_navigation(
            vec![LanguageLink {
                source: 0..3,
                path: target.clone(),
                target: 0..3,
                version: HoconDependencyVersion::Disk([1; 32]),
            }],
            HoconUsageLenses {
                stamp: 1,
                path: target.clone(),
                complete: true,
                declarations_complete: true,
                declarations: vec![HoconUsageDeclaration {
                    complete: true,
                    range: 0..3,
                    line: 0,
                    usages: vec![HoconUsageSite::fixture(&target, 0, 0, "foo", 0..3)],
                }],
            },
        );
        assert!(view.has_reference_link(&(0..3)));
        assert_eq!(view.published_counts().unwrap().errors, 1);
        assert!(view.defer_language_workspace());
        assert_eq!(view.published_counts().unwrap().errors, 1);
        assert_eq!(
            view.highlight_analysis()
                .unwrap()
                .display_diagnostics()
                .filter(|d| d.kind.is_error())
                .count(),
            1
        );
        assert!(view.interactive_links().is_empty());
        assert!(view.hocon_usage_lenses().is_none());
        assert!(view.first_error().is_none());
        assert_eq!(view.pending_hocon_usage_labels().unwrap()[0].count, 1);

        // Независимая локальная проверка исправляет ошибку, не убирая
        // прежнюю временную подпись на ожидании полного индекса.
        view.set_syntax_analysis(SyntaxAnalysis::Provider("Synthetic", local(vec![])));
        assert_eq!(view.published_counts().unwrap().errors, 0);
        assert_eq!(view.pending_hocon_usage_labels().unwrap()[0].count, 1);
        assert!(!view.has_reference_link(&(0..3)));

        // Полученный результат с пустым набором заменяет прежнюю геометрию.
        view.set_language_navigation(
            vec![],
            HoconUsageLenses {
                stamp: 2,
                path: target,
                complete: true,
                declarations_complete: true,
                declarations: vec![],
            },
        );
        assert!(view.pending_hocon_usage_labels().is_none());
        assert!(view.interactive_links().is_empty());
        assert!(view.diagnostics_current());
    }

    #[test]
    fn version_change_revokes_published_result_even_during_typing() {
        use crate::domain::provider::{Analysis, DiagnosticKind};
        let mut verified = PreviewText::for_path("abc".into(), Path::new("probe.sample"));
        verified.set_syntax_analysis(SyntaxAnalysis::Provider(
            "Synthetic",
            Analysis::unavailable(DiagnosticKind::Unavailable),
        ));
        assert!(verified.diagnostics_current());
        let mut pending = verified.projected_for_test(Arc::from("abcd"));
        assert!(!pending.diagnostics_current());
        assert!(pending.published_counts().unwrap().unavailable);
        assert!(pending.invalidate_language_profile());
        assert!(!pending.diagnostics_current());
        assert!(pending.published_counts().is_none());
        assert!(!pending.invalidate_language_profile());
    }
}
