//! Ленивое дополнение снимка редактора. Не является источником текста или
//! записью файла: владелец, ревизия и профиль повторно подтверждаются.

use std::io;

use msstudio_extensions::language::{Operation, Snapshot};

use super::{IoHost, ProjectIo};
use crate::{
    extensions::languages::{Call, Input, Provider, Report, Runtime},
    presentation::{
        CompletionOutcome, CompletionTarget, NotificationSource, Presentation,
        language::{ActiveDocument, DocumentStamp},
    },
    workspace::PreviewText,
};

#[derive(Default)]
pub(super) struct LanguageIo {
    provider: Option<&'static Provider>,
    runtime: Option<Runtime>,
    observed: Option<Box<DocumentStamp>>,
    pending: Option<Call>,
    failed: bool,
    notified: Option<(u64, crate::workspace::FileId)>,
    serial: u64,
    context: u64,
    completion: Option<(CompletionTarget, Option<Call>)>,
}

impl LanguageIo {
    fn observe(&mut self, provider: &'static Provider) {
        if !self
            .provider
            .is_some_and(|owner| std::ptr::eq(owner, provider))
        {
            self.provider = Some(provider);
            self.runtime = None;
            self.pending = None;
            self.observed = None;
            self.failed = false;
            self.notified = None;
        }
    }

    fn send(
        &mut self,
        host: &IoHost,
        provider: &'static Provider,
        preview: PreviewText,
        operation: Operation,
        artifacts: Option<std::sync::Arc<crate::domain::projects::BuildArtifacts>>,
    ) -> io::Result<Call> {
        self.observe(provider);
        if self.failed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if self.runtime.is_none() {
            self.runtime = Some(Runtime::start(provider)?);
        }
        self.serial = self
            .serial
            .checked_add(1)
            .ok_or(io::ErrorKind::FileTooLarge)?;
        let input = Input {
            snapshot: Snapshot {
                request: self.serial,
                document: self.serial,
                context: self.context,
            },
            preview,
            operation,
            artifacts,
        };
        self.runtime
            .as_ref()
            .ok_or(io::ErrorKind::BrokenPipe)?
            .submit(input, host.wake.clone())
    }

    fn fail(&mut self, state: &mut Presentation, active: &ActiveDocument) {
        self.pending = None;
        self.runtime = None;
        if !std::mem::replace(&mut self.failed, true) {
            state.notify_error(
                NotificationSource::Extensions,
                crate::localization::Key::LanguageProviderUnavailable,
            );
        }
        let mut fallback = active.preview.clone();
        let unavailable = crate::domain::provider::Analysis::unavailable(
            crate::domain::provider::DiagnosticKind::Unavailable,
        );
        fallback.set_syntax_analysis(crate::workspace::SyntaxAnalysis::Provider(
            active.provider.name(),
            unavailable,
        ));
        state.publish_language_preview(active, fallback);
    }
}

impl ProjectIo {
    pub fn poll_language_provider(&mut self, host: &IoHost, state: &mut Presentation) -> bool {
        let language = &mut self.language;
        let Some(active) = state.active_language_document() else {
            // Отсутствие подходящей видимой вкладки не удерживает процесс,
            // файлы профиля или каталог языка.
            language.provider = None;
            language.runtime = None;
            language.pending = None;
            language.observed = None;
            language.failed = false;
            language.notified = None;
            return false;
        };
        language.observe(active.provider);
        let mut changed = false;
        if !language.failed
            && language
                .observed
                .as_deref()
                .is_none_or(|old| old.file != active.file || !old.same_context(&active))
        {
            changed = state.invalidate_language_preview(active.file);
        }
        if language.failed {
            if language
                .observed
                .as_deref()
                .is_none_or(|old| !old.same_snapshot(&active))
            {
                language.fail(state, &active);
                language.observed = Some(Box::new(active.stamp));
                return true;
            }
            return false;
        }
        if let Some(call) = &language.pending {
            let Some(answer) = call.take() else {
                // На быстрых правках не добавляем в очередь промежуточные
                // ревизии. После ответа будет запрошен только последний текст.
                return changed;
            };
            language.pending = None;
            match answer {
                Ok(Report::Analysis(result)) => {
                    if let Some(owner) = language.observed.as_deref() {
                        let has_errors = result.first_error().is_some();
                        let accepted = state.publish_language_preview(owner, result);
                        changed |= accepted;
                        if accepted {
                            let episode = (owner.epoch, owner.file);
                            if has_errors && language.notified != Some(episode) {
                                state.notify_error(
                                    NotificationSource::Extensions,
                                    crate::localization::Key::ExtensionError,
                                );
                                language.notified = Some(episode);
                            } else if !has_errors && language.notified == Some(episode) {
                                language.notified = None;
                            }
                        }
                    }
                }
                Ok(_) | Err(_) => {
                    language.fail(state, &active);
                    language.observed = Some(Box::new(active.stamp));
                    return true;
                }
            }
        }
        if language
            .observed
            .as_deref()
            .is_some_and(|old| old.same_snapshot(&active))
        {
            return changed;
        }
        if language
            .observed
            .as_deref()
            .is_none_or(|old| !old.same_context(&active))
        {
            language.context = language.context.wrapping_add(1);
        }
        match language.send(
            host,
            active.provider,
            active.preview.clone(),
            Operation::Analyze,
            active.artifacts.clone(),
        ) {
            Ok(call) => {
                language.observed = Some(Box::new(active.stamp));
                language.pending = Some(call);
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(_) => {
                language.fail(state, &active);
                language.observed = Some(Box::new(active.stamp));
                changed = true;
            }
        }
        changed
    }

    pub(super) fn submit_language_completion(
        &mut self,
        host: &IoHost,
        provider: &'static Provider,
        preview: PreviewText,
        target: CompletionTarget,
    ) {
        let operation = u32::try_from(target.caret)
            .ok()
            .map(|caret| Operation::Complete { caret });
        let call = operation.and_then(|operation| {
            self.language
                .send(
                    host,
                    provider,
                    preview,
                    operation,
                    target.language_artifacts(),
                )
                .ok()
        });
        self.language.completion = Some((target, call));
        if self
            .language
            .completion
            .as_ref()
            .is_some_and(|(_, call)| call.is_none())
        {
            (host.wake)();
        }
    }

    pub(super) fn language_completion_pending(&self) -> bool {
        self.language.completion.is_some()
    }

    pub(super) fn take_language_completion(
        &mut self,
    ) -> Option<(CompletionTarget, CompletionOutcome)> {
        let (_, call) = self.language.completion.as_ref()?;
        let result = if let Some(call) = call {
            call.take()?
        } else {
            Ok(Report::Unavailable)
        };
        let (target, _) = self.language.completion.take()?;
        let outcome = match result {
            Ok(Report::Completion(Some(data))) => CompletionOutcome::Ready(data.into()),
            Ok(Report::Completion(None)) => CompletionOutcome::NoContext,
            _ => CompletionOutcome::Unavailable(
                crate::localization::Key::LanguageProviderUnavailable,
            ),
        };
        Some((target, outcome))
    }
}
