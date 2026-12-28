//! Текст редактора — SNBT; исходное имя корня и сжатие принадлежат бинарному файлу.
use std::{io::Write, ops::Range, sync::Arc};

use super::{Compression, MAX_INPUT_BYTES, NbtDocument, NbtError};

mod number;
mod parser;
mod render;

pub const MAX_SNBT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_SNBT_NODES: usize = super::MAX_NODES;
pub const MAX_SNBT_LINES: usize = 25_000;
pub const MAX_SNBT_LINE_COLUMNS: usize = 65_536;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NbtSnbtLimitation {
    NonFinite,
    TypedEmptyList,
    EmptyKey,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NbtSnbtError {
    Syntax(usize),
    Limit,
    InvalidNumber(usize),
    MixedList(usize),
    Unrepresentable(usize),
    Encoding(usize),
    ReadOnly(NbtSnbtLimitation),
    Compression,
}

impl NbtSnbtError {
    pub fn offset(self) -> Option<usize> {
        match self {
            Self::Syntax(at)
            | Self::InvalidNumber(at)
            | Self::MixedList(at)
            | Self::Unrepresentable(at)
            | Self::Encoding(at) => Some(at),
            Self::Limit | Self::ReadOnly(_) | Self::Compression => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnbtTokenKind {
    Key,
    String,
    Number,
    Punctuation,
    Keyword,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SnbtToken {
    start: u32,
    end: u32,
    pub kind: SnbtTokenKind,
}

impl SnbtToken {
    pub fn range(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }
}

#[derive(Debug)]
pub struct SnbtAnalysis {
    pub tokens: Vec<SnbtToken>,
    pub error: Option<NbtSnbtError>,
    /// После неверного типа или числа грамматика может остаться полной:
    /// подсветка других строк не зависит от корректности значения.
    pub structurally_complete: bool,
    /// Превышение бюджета не превращается в разрешение на частичную
    /// структуру, даже если первая видимая ошибка возникла раньше.
    pub resource_limited: bool,
    /// Бюджет проекции учитывает и элементы примитивных массивов.
    pub node_count: usize,
}

pub fn analyze_snbt(text: &str) -> SnbtAnalysis {
    parser::analyze(text)
}

/// Результат подготовки привязан к физической ревизии, принятой файловым слоем.
#[derive(Debug)]
pub struct PreparedNbt {
    baseline: Arc<NbtDocument>,
    updated: Option<Arc<NbtDocument>>,
    compressed: Option<Vec<u8>>,
}

impl PreparedNbt {
    pub fn baseline(&self) -> &Arc<NbtDocument> {
        &self.baseline
    }

    /// Отсутствие изменений не переписывает даже заголовок исходного GZip.
    pub fn bytes(&self) -> Option<&[u8]> {
        let doc = self.updated.as_ref()?;
        Some(self.compressed.as_deref().unwrap_or(&doc.bytes))
    }

    pub fn into_document(self) -> Arc<NbtDocument> {
        self.updated.unwrap_or(self.baseline)
    }
}

impl NbtDocument {
    pub fn project_snbt(&self) -> Result<String, NbtSnbtError> {
        if let Some(Err(error)) = self.snbt_fit.get() {
            return Err(*error);
        }
        let mut text = String::new();
        let result = render::document(self, Some(&mut text));
        let _ = self.snbt_fit.set(result);
        result.map(|()| text)
    }

    pub fn prepare_snbt(self: &Arc<Self>, text: &str) -> Result<PreparedNbt, NbtSnbtError> {
        self.check_snbt_fit()?;
        let root = self.nodes[0].name.expect("у проверенного корня есть имя");
        let raw = parser::encode(text, &self.bytes[..root.range().end])?;
        if raw.as_slice() == self.bytes.as_ref() {
            return Ok(PreparedNbt {
                baseline: self.clone(),
                updated: None,
                compressed: None,
            });
        }
        let nodes = super::parser::parse(&raw).map_err(|error| match error {
            NbtError::StructureLimit | NbtError::DecodedLimit => NbtSnbtError::Limit,
            NbtError::Encoding => NbtSnbtError::Encoding(0),
            _ => NbtSnbtError::Syntax(0),
        })?;
        let updated = Arc::new(Self {
            compression: self.compression,
            bytes: raw.into_boxed_slice(),
            nodes: nodes.into_boxed_slice(),
            snbt_fit: std::sync::OnceLock::new(),
        });
        // Компактный ввод не должен сохранять файл, который сам редактор
        // больше не сможет открыть в полном режиме.
        updated.check_snbt_fit()?;
        let compressed = match self.compression {
            Compression::Raw => None,
            kind => Some(compress(kind, &updated.bytes)?),
        };
        Ok(PreparedNbt {
            baseline: self.clone(),
            updated: Some(updated),
            compressed,
        })
    }

    fn check_snbt_fit(&self) -> Result<(), NbtSnbtError> {
        *self.snbt_fit.get_or_init(|| render::document(self, None))
    }
}

struct Limited(Vec<u8>);

impl Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.0.len().saturating_add(bytes.len()) > MAX_INPUT_BYTES {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn compress(kind: Compression, raw: &[u8]) -> Result<Vec<u8>, NbtSnbtError> {
    use flate2::{
        Compression as Level,
        write::{GzEncoder, ZlibEncoder},
    };
    let make = |e: std::io::Error| {
        if e.kind() == std::io::ErrorKind::FileTooLarge {
            NbtSnbtError::Limit
        } else {
            NbtSnbtError::Compression
        }
    };
    let output = Limited(Vec::new());
    let output = match kind {
        Compression::Raw => unreachable!("сырой NBT не сжимается"),
        Compression::Gzip => {
            let mut writer = GzEncoder::new(output, Level::fast());
            writer.write_all(raw).map_err(make)?;
            writer.finish().map_err(make)?
        }
        Compression::Zlib => {
            let mut writer = ZlibEncoder::new(output, Level::fast());
            writer.write_all(raw).map_err(make)?;
            writer.finish().map_err(make)?
        }
    };
    Ok(output.0)
}

#[cfg(test)]
mod tests;
