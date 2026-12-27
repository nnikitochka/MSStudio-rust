//! Импорт и экспорт документа, включая ссылки обмена и буфер обмена.
use super::{
    CopyKind, EffectRange, ExportOptions, GradientText, Notice, Outcome, OutputFormat, Source,
    UnicodeStyle, Workbench, decode, export, mini, share, valid_source,
};
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

impl Workbench {
    pub(super) fn decode(&mut self, text: &str, threshold: u16) -> Outcome {
        // Разметку с действиями переносим как исходник, а не превращаем в простой текст.
        let analysis = mini::analyse(text, &self.document.placeholders, self.target);
        if analysis.issues.is_empty()
            && analysis
                .runs
                .iter()
                .any(mini::Run::contains_component_metadata)
        {
            let mut next = self.document.clone();
            next.source = Arc::from(text);
            next.effect = None;
            return self.commit(next, None);
        }
        let Some(decoded) = decode::decode(text, threshold) else {
            return Outcome::Error(Notice::InvalidFormat);
        };
        let options = ExportOptions {
            format: OutputFormat::MiniMessage,
            ..ExportOptions::default()
        };
        let Some(source) =
            export::render(&decoded.styled, &options).filter(|value| valid_source(value))
        else {
            return Outcome::Error(Notice::Limit);
        };
        let mut next = self.document.clone();
        next.source = source.into();
        next.effect = None;
        next.gradient.gradient = decoded.gradient;
        next.gradient.selected = 0;
        next.gradient.unicode = UnicodeStyle::Default;
        let outcome = self.commit(next, None);
        self.notice = Some(Notice::DecodeApproximate);
        outcome
    }

    pub(super) fn open_share(&mut self, address: &str) -> Outcome {
        match share::parse(address) {
            Some(share::Imported::Gradient(settings, source)) => {
                let Some(raw) = plain_markup(&source).filter(|value| valid_source(value)) else {
                    return Outcome::Error(Notice::Limit);
                };
                let mut next = self.document.clone();
                next.effect = Some(EffectRange::all(raw.len()));
                next.source = raw.into();
                next.gradient = *settings;
                self.commit(next, None)
            }
            Some(share::Imported::Mini {
                source,
                scene,
                backdrop,
                placeholders,
            }) => {
                let mut next = self.document.clone();
                next.source = source.into();
                next.effect = None;
                next.placeholders = placeholders.into();
                self.scene = scene;
                self.backdrop = backdrop;
                self.invalidate_result();
                let _ = self.commit(next, None);
                Outcome::Changed
            }
            None => Outcome::Error(Notice::UnsupportedShare),
        }
    }

    pub(super) fn copy(&self, kind: CopyKind) -> Option<String> {
        let result = self.result.as_ref()?;
        match kind {
            CopyKind::Output => Some(result.output.as_ref()?.to_string()),
            CopyKind::MiniRaw => Some(result.minimessage.as_ref()?.to_string()),
            CopyKind::MiniEscaped => Some(result.minimessage.as_ref()?.replace('\n', "\\n")),
            CopyKind::MiniJson => Some(result.json.as_ref()?.to_string()),
            CopyKind::MiniTree => Some(
                result
                    .analysis
                    .tree
                    .iter()
                    .map(|row| format!("{}{}\n", "  ".repeat(usize::from(row.depth)), row.tag))
                    .collect(),
            ),
            CopyKind::Share => {
                let source = result.minimessage.as_ref()?;
                if !valid_source(source) {
                    return None;
                }
                share::minimessage(
                    source,
                    self.scene,
                    self.backdrop,
                    &self.document.placeholders,
                )
            }
        }
    }
}

fn plain_markup(source: &Source) -> Option<String> {
    use msstudio_editor::color_workbench::ColorRun;
    let mut runs = Vec::<ColorRun>::new();
    for (index, (start, glyph)) in source.text.grapheme_indices(true).enumerate() {
        let decorations = source.decoration.get(index).copied().unwrap_or_default();
        let end = start + glyph.len();
        if let Some(last) = runs.last_mut()
            && last.decorations == decorations
        {
            last.range.end = end;
        } else {
            runs.push(ColorRun {
                range: start..end,
                rgb: None,
                decorations,
            });
        }
    }
    export::render(
        &GradientText {
            text: source.text.to_string(),
            runs,
        },
        &ExportOptions {
            format: OutputFormat::MiniMessage,
            ..ExportOptions::default()
        },
    )
}
