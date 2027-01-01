//! Проверяем форму и координаты до публикации чужого ответа.

use std::{cmp::Reverse, fmt};

use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProtocolError {
    ResourceLimit,
    InvalidEncoding,
    Version,
    Stale,
    WrongOperation,
    InvalidSpan,
    InvalidData,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ResourceLimit => "превышен бюджет языкового протокола",
            Self::InvalidEncoding => "некорректный JSON языкового протокола",
            Self::Version => "несовместимая версия языкового протокола",
            Self::Stale => "ответ другого снимка редактора",
            Self::WrongOperation => "ответ не соответствует операции",
            Self::InvalidSpan => "диапазон не подтверждён исходным текстом",
            Self::InvalidData => "некорректные данные языкового расширения",
        })
    }
}

impl std::error::Error for ProtocolError {}

impl Request {
    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let request: Self = decode(bytes, MAX_REQUEST_BYTES)?;
        request.validate()?;
        Ok(request)
    }

    pub fn validate(&self) -> Result<(), ProtocolError> {
        check_version(self.api_version)?;
        if self.snapshot.request == 0 {
            return Err(ProtocolError::InvalidData);
        }
        if self.source.len() > MAX_DOCUMENT_BYTES {
            return Err(ProtocolError::ResourceLimit);
        }
        if let Operation::Complete { caret } | Operation::CompleteWorkspace { caret } =
            self.operation
            && !self.source.is_char_boundary(caret as usize)
        {
            return Err(ProtocolError::InvalidSpan);
        }
        if let Some(profile) = &self.profile {
            limited_len(profile.addons.len(), 64)?;
            for item in std::iter::once(&profile.primary).chain(&profile.addons) {
                text(&item.name, 256, false, false)?;
                text(&item.version, 256, false, false)?;
            }
        }
        Ok(())
    }
}

impl Response {
    /// Ответ валидируется на том запросе, которому действительно принадлежит
    /// канал. Владелец всё равно повторно сверяет текущий снимок при публикации.
    pub fn decode(bytes: &[u8], request: &Request) -> Result<Self, ProtocolError> {
        let response: Self = decode(bytes, MAX_RESPONSE_BYTES)?;
        response.validate(request)?;
        Ok(response)
    }

    pub fn validate(&self, request: &Request) -> Result<(), ProtocolError> {
        request.validate()?;
        check_version(self.api_version)?;
        if self.snapshot != request.snapshot {
            return Err(ProtocolError::Stale);
        }
        match (&self.output, request.operation) {
            (Output::Analysis(data), Operation::Analyze) => data.validate(&request.source),
            (Output::Symbols(data), Operation::IndexDocument) => data.validate(&request.source),
            (Output::WorkspaceCompletion(data), Operation::CompleteWorkspace { caret }) => {
                if let Some(completion) = &data.completion {
                    completion.validate(&request.source, caret)?;
                }
                if let Some(slot) = &data.function_insertion {
                    let replacement = span(&request.source, slot.range, true)?;
                    if slot.range.start > caret || caret > slot.range.end {
                        return Err(ProtocolError::InvalidSpan);
                    }
                    if replacement.contains(['\n', '\r'])
                        || request
                            .source
                            .get(slot.range.start as usize..caret as usize)
                            != Some(slot.prefix.as_str())
                    {
                        return Err(ProtocolError::InvalidData);
                    }
                    text(&slot.prefix, MAX_LABEL_BYTES, true, false)?;
                }
                Ok(())
            }
            (Output::Completion(Some(data)), Operation::Complete { caret }) => {
                data.validate(&request.source, caret)
            }
            (Output::Completion(None), Operation::Complete { .. }) | (Output::Unavailable, _) => {
                Ok(())
            }
            _ => Err(ProtocolError::WrongOperation),
        }
    }
}

fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8], limit: usize) -> Result<T, ProtocolError> {
    if bytes.len() > limit {
        return Err(ProtocolError::ResourceLimit);
    }
    serde_json::from_slice(bytes).map_err(|_| ProtocolError::InvalidEncoding)
}

fn check_version(version: u16) -> Result<(), ProtocolError> {
    if version != API_VERSION {
        return Err(ProtocolError::Version);
    }
    Ok(())
}

fn span(source: &str, range: Span, allow_empty: bool) -> Result<&str, ProtocolError> {
    source
        .get(range.bytes())
        .filter(|text| allow_empty || !text.is_empty())
        .ok_or(ProtocolError::InvalidSpan)
}

fn limited_len(len: usize, limit: usize) -> Result<(), ProtocolError> {
    if len > limit {
        return Err(ProtocolError::ResourceLimit);
    }
    Ok(())
}

fn text(value: &str, max: usize, empty: bool, multiline: bool) -> Result<(), ProtocolError> {
    limited_len(value.len(), max)?;
    if (!empty && value.trim().is_empty())
        || value
            .chars()
            .any(|c| c.is_control() && !(multiline && matches!(c, '\n' | '\t')))
    {
        return Err(ProtocolError::InvalidData);
    }
    Ok(())
}

fn ordered_spans(
    source: &str,
    ranges: impl IntoIterator<Item = Span>,
) -> Result<(), ProtocolError> {
    let mut previous_end = 0;
    for range in ranges {
        span(source, range, false)?;
        if range.start < previous_end {
            return Err(ProtocolError::InvalidSpan);
        }
        previous_end = range.end;
    }
    Ok(())
}

impl Analysis {
    fn validate(&self, source: &str) -> Result<(), ProtocolError> {
        limited_len(self.highlights.len(), MAX_HIGHLIGHTS)?;
        limited_len(self.diagnostics.len(), MAX_DIAGNOSTICS)?;
        limited_len(self.folds.len(), MAX_FOLDS)?;
        limited_len(self.hovers.len(), MAX_HOVERS)?;
        ordered_spans(
            source,
            self.highlights.iter().map(|highlight| highlight.range),
        )?;
        ordered_spans(source, self.hovers.iter().map(|hover| hover.range))?;

        let mut previous = 0;
        for diagnostic in &self.diagnostics {
            span(source, diagnostic.range, true)?;
            if diagnostic.range.start < previous {
                return Err(ProtocolError::InvalidSpan);
            }
            previous = diagnostic.range.start;
            if diagnostic.code.is_empty()
                || diagnostic.code.len() > 64
                || !diagnostic.code.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
                })
            {
                return Err(ProtocolError::InvalidData);
            }
            text(&diagnostic.message, MAX_MESSAGE_BYTES, false, false)?;
        }

        for hover in &self.hovers {
            text(&hover.title, MAX_LABEL_BYTES, false, false)?;
            text(&hover.detail, MAX_MESSAGE_BYTES, true, false)?;
            text(&hover.documentation, MAX_DOCUMENTATION_BYTES, true, true)?;
        }
        self.validate_folds(source)
    }

    fn validate_folds(&self, source: &str) -> Result<(), ProtocolError> {
        // Один проход: интервалы либо вложенные, либо непересекающиеся.
        let mut parents = [0; MAX_FOLD_DEPTH];
        let mut depth = 0;
        let mut previous = None;
        for &range in &self.folds {
            span(source, range, false)?;
            let key = (range.start, Reverse(range.end));
            if previous.is_some_and(|prior| key <= prior) {
                return Err(ProtocolError::InvalidSpan);
            }
            previous = Some(key);
            while depth > 0 && parents[depth - 1] <= range.start {
                depth -= 1;
            }
            if depth > 0 && parents[depth - 1] < range.end {
                return Err(ProtocolError::InvalidSpan);
            }
            let parent = parents.get_mut(depth).ok_or(ProtocolError::ResourceLimit)?;
            *parent = range.end;
            depth += 1;
        }
        Ok(())
    }
}

impl Completion {
    fn validate(&self, source: &str, caret: u32) -> Result<(), ProtocolError> {
        let replacement = span(source, self.range, true)?;
        if caret < self.range.start || caret > self.range.end {
            return Err(ProtocolError::InvalidSpan);
        }
        let prefix = source
            .get(self.range.start as usize..caret as usize)
            .ok_or(ProtocolError::InvalidSpan)?;
        if replacement.contains(['\n', '\r']) || prefix != self.prefix {
            return Err(ProtocolError::InvalidData);
        }
        text(&self.prefix, MAX_LABEL_BYTES, true, false)?;
        limited_len(self.candidates.len(), MAX_CANDIDATES)?;
        for candidate in &self.candidates {
            text(&candidate.label, MAX_LABEL_BYTES, false, false)?;
            text(&candidate.insert, MAX_MESSAGE_BYTES, false, false)?;
            text(&candidate.detail, MAX_LABEL_BYTES, true, false)?;
        }
        Ok(())
    }
}
