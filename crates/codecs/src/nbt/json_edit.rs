//! Полная ограниченная JSON-проекция для явного редактирования NBT.
//! Типы являются метаданными, а не невалидными комментариями в JSON.
use super::{
    Compression, MAX_DECODED_BYTES, MAX_INPUT_BYTES, NbtDocument, NbtError, NodeId, TagKind,
};
use sha2::{Digest, Sha256};
use std::{io::Write, ops::Range, sync::Arc};

mod parse;
mod resolve;
mod writer;

pub const MAX_JSON_BYTES: usize = 2 * 1024 * 1024;
const MAX_JSON_NODES: usize = 65_536;
const MAX_TYPE_ISSUES: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NbtType {
    pub kind: TagKind,
    pub list_element: Option<TagKind>,
}
impl NbtType {
    pub fn label(self) -> String {
        self.list_element.map_or_else(
            || self.kind.label().to_owned(),
            |kind| format!("List<{}>", kind.label()),
        )
    }
    const fn simple(kind: TagKind) -> Self {
        Self {
            kind,
            list_element: None,
        }
    }
    const fn list(kind: TagKind) -> Self {
        Self {
            kind: TagKind::List,
            list_element: Some(kind),
        }
    }
    fn original(doc: &NbtDocument, id: NodeId) -> Self {
        let n = doc.node(id).expect("validated tag");
        Self {
            kind: n.kind,
            list_element: n.list_type,
        }
    }
}
/// Варианты типа занимают одно слово, даже если на экране тысячи тегов.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NbtTypeOptions(u32);

impl NbtTypeOptions {
    const TYPES: [NbtType; 24] = {
        use TagKind::*;
        [
            NbtType::simple(Byte),
            NbtType::simple(Short),
            NbtType::simple(Int),
            NbtType::simple(Long),
            NbtType::simple(Float),
            NbtType::simple(Double),
            NbtType::simple(String),
            NbtType::simple(Compound),
            NbtType::simple(ByteArray),
            NbtType::simple(IntArray),
            NbtType::simple(LongArray),
            NbtType::list(Byte),
            NbtType::list(Short),
            NbtType::list(Int),
            NbtType::list(Long),
            NbtType::list(Float),
            NbtType::list(Double),
            NbtType::list(ByteArray),
            NbtType::list(String),
            NbtType::list(List),
            NbtType::list(Compound),
            NbtType::list(IntArray),
            NbtType::list(LongArray),
            NbtType::list(End),
        ]
    };

    pub fn from_types(types: impl IntoIterator<Item = NbtType>) -> Self {
        let mut options = Self::default();
        for ty in types {
            if let Some(index) = Self::TYPES.iter().position(|&candidate| candidate == ty) {
                options.0 |= 1 << index;
            }
        }
        options
    }

    fn matching(candidates: Range<usize>, mut predicate: impl FnMut(NbtType) -> bool) -> Self {
        let mut bits = 0;
        for index in candidates {
            if predicate(Self::TYPES[index]) {
                bits |= 1 << index;
            }
        }
        Self(bits)
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn iter(self) -> impl Iterator<Item = NbtType> {
        Self::TYPES
            .into_iter()
            .enumerate()
            .filter_map(move |(index, ty)| (self.0 & (1 << index) != 0).then_some(ty))
    }
}

/// Выбор принадлежит полному диапазону значения в текущем буфере, а не
/// похожему числу или прежнему смещению. Кодек проверяет границы после разбора.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NbtTypeAnchor {
    pub range: Range<usize>,
    pub exact: bool,
    pub origin: Option<NodeId>,
    pub ty: NbtType,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NbtJsonHint {
    pub range: Range<usize>,
    pub ty: Option<NbtType>,
    pub origin: Option<NodeId>,
    pub alternatives: NbtTypeOptions,
}
#[derive(Debug)]
pub struct NbtJsonProjection {
    pub text: String,
    pub hints: Vec<NbtJsonHint>,
    pub revision: [u8; 32],
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NbtTypeChoice {
    pub at: usize,
    pub ty: NbtType,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NbtChoices {
    pub revision: [u8; 32],
    pub selections: Vec<NbtTypeChoice>,
}
#[derive(Debug)]
pub struct NbtTypeIssue {
    pub range: Range<usize>,
    pub options: Vec<NbtType>,
}
#[derive(Debug)]
pub struct NbtJsonAnalysis {
    pub revision: [u8; 32],
    pub hints: Vec<NbtJsonHint>,
    pub unresolved: Vec<NbtTypeIssue>,
    pub anchors: Vec<NbtTypeAnchor>,
    pub limited: bool,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NbtJsonError {
    Limit,
    Syntax(usize),
    Unsupported(usize),
    MissingType(usize),
    StaleChoices,
    Codec(NbtError),
}
impl From<NbtError> for NbtJsonError {
    fn from(e: NbtError) -> Self {
        Self::Codec(e)
    }
}

/// Результат подготовки привязан к конкретному исходному Arc. Нет
/// возможности случайно применить изменения, подготовленные для иной вкладки.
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
    /// None означает отсутствие изменений исходных распакованных байтов;
    /// даже заголовок исходного GZip при этом не переписывается.
    pub fn bytes(&self) -> Option<&[u8]> {
        let doc = self.updated.as_ref()?;
        Some(self.compressed.as_deref().unwrap_or(&doc.bytes))
    }
    pub fn into_document(self) -> Arc<NbtDocument> {
        self.updated.unwrap_or(self.baseline)
    }
}

impl NbtDocument {
    fn editable_count(&self) -> Result<(), NbtJsonError> {
        let mut count = self.node_count();
        for node in self.nodes.iter().filter(|n| n.kind.is_array()) {
            count = count.saturating_add(node.child_count as usize);
            if count > MAX_JSON_NODES {
                return Err(NbtJsonError::Limit);
            }
        }
        Ok(())
    }
    pub fn project_json(&self) -> Result<NbtJsonProjection, NbtJsonError> {
        self.editable_count()?;
        let mut p = Projection {
            doc: self,
            text: String::new(),
            hints: Vec::new(),
            values: 0,
        };
        p.node(self.root(), 0)?;
        let revision = revision(self, &p.text);
        Ok(NbtJsonProjection {
            text: p.text,
            hints: p.hints,
            revision,
        })
    }
    pub fn analyze_json(
        &self,
        text: &str,
        choices: Option<&NbtChoices>,
    ) -> Result<NbtJsonAnalysis, NbtJsonError> {
        self.editable_count()?;
        let tree = parse::parse(text)?;
        Ok(resolve::resolve(self, text, &tree, choices, &[])?.analysis)
    }
    pub fn prepare_json(
        self: &Arc<Self>,
        text: &str,
        choices: Option<&NbtChoices>,
    ) -> Result<PreparedNbt, NbtJsonError> {
        self.prepare(self, text, choices, &[])
    }

    pub fn analyze_anchored_json(
        &self,
        text: &str,
        anchors: &[NbtTypeAnchor],
    ) -> Result<NbtJsonAnalysis, NbtJsonError> {
        self.editable_count()?;
        let tree = parse::parse(text)?;
        Ok(resolve::resolve(self, text, &tree, None, anchors)?.analysis)
    }

    /// Исходник типизации переживает локальные сохранения и Undo. Проверка
    /// перед публикацией по-прежнему привязана к последнему снимку файла.
    pub fn prepare_anchored_json(
        self: &Arc<Self>,
        disk: &Arc<Self>,
        text: &str,
        anchors: &[NbtTypeAnchor],
    ) -> Result<PreparedNbt, NbtJsonError> {
        self.prepare(disk, text, None, anchors)
    }

    fn prepare(
        self: &Arc<Self>,
        disk: &Arc<Self>,
        text: &str,
        choices: Option<&NbtChoices>,
        anchors: &[NbtTypeAnchor],
    ) -> Result<PreparedNbt, NbtJsonError> {
        // Даже прямой вызов не редактирует исходник, не имеющий полной
        // проекции, и не подменяет имя корня/сжатие другим документом.
        self.project_json()?;
        if !Arc::ptr_eq(&self.lineage, &disk.lineage) {
            return Err(NbtJsonError::StaleChoices);
        }
        let tree = parse::parse(text)?;
        let plan = resolve::resolve(self, text, &tree, choices, anchors)?;
        if let Some(issue) = plan.analysis.unresolved.first() {
            return Err(if issue.options.is_empty() {
                NbtJsonError::Unsupported(issue.range.start)
            } else {
                NbtJsonError::MissingType(issue.range.start)
            });
        }
        let raw = writer::encode(self, text, &tree, &plan)?;
        if raw.as_slice() == disk.bytes.as_ref() {
            return Ok(PreparedNbt {
                baseline: disk.clone(),
                updated: None,
                compressed: None,
            });
        }
        let nodes = super::parser::parse(&raw)?;
        let compressed = match self.compression() {
            Compression::Raw => None,
            kind => Some(compress(kind, &raw)?),
        };
        let doc = NbtDocument {
            compression: self.compression(),
            lineage: self.lineage.clone(),
            bytes: raw.into_boxed_slice(),
            nodes: nodes.into_boxed_slice(),
            json_basis: std::sync::OnceLock::new(),
        };
        Ok(PreparedNbt {
            baseline: disk.clone(),
            updated: Some(Arc::new(doc)),
            compressed,
        })
    }
}

struct Projection<'a> {
    doc: &'a NbtDocument,
    text: String,
    hints: Vec<NbtJsonHint>,
    values: usize,
}
impl Projection<'_> {
    fn push(&mut self, value: &str) -> Result<(), NbtJsonError> {
        if self.text.len().saturating_add(value.len()) > MAX_JSON_BYTES {
            return Err(NbtJsonError::Limit);
        }
        self.text.push_str(value);
        Ok(())
    }
    fn indent(&mut self, depth: usize) -> Result<(), NbtJsonError> {
        for _ in 0..depth {
            self.push("  ")?;
        }
        Ok(())
    }
    fn quoted(&mut self, value: &str) -> Result<(), NbtJsonError> {
        let json = serde_json::to_string(value).map_err(|_| NbtJsonError::Limit)?;
        let mut start = 0;
        for (at, c) in json.char_indices() {
            if matches!(c,'\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
            {
                self.push(&json[start..at])?;
                self.push(&format!("\\u{:04x}", c as u32))?;
                start = at + c.len_utf8();
            }
        }
        self.push(&json[start..])
    }
    fn count(&mut self) -> Result<(), NbtJsonError> {
        self.values += 1;
        if self.values > MAX_JSON_NODES {
            return Err(NbtJsonError::Limit);
        }
        Ok(())
    }
    fn node(&mut self, id: NodeId, depth: usize) -> Result<(), NbtJsonError> {
        self.count()?;
        let start = self.text.len();
        let doc = self.doc;
        let node = doc.node(id).expect("validated tag");
        let kind = node.kind;
        if depth >= super::MAX_DEPTH
            || kind.is_array() && node.child_count > 0 && depth + 1 >= super::MAX_DEPTH
        {
            return Err(NbtJsonError::Limit);
        }
        // Вектор подсказок в исходном порядке DFS; закрывающий диапазон
        // заполняется после записи дочерних значений.
        let hint = self.hints.len();
        self.hints.push(NbtJsonHint {
            range: start..start,
            ty: Some(NbtType::original(doc, id)),
            origin: Some(id),
            alternatives: NbtTypeOptions::default(),
        });
        if matches!(kind, TagKind::Compound | TagKind::List) || kind.is_array() {
            let object = kind == TagKind::Compound;
            self.push(if object { "{" } else { "[" })?;
            if node.child_count != 0 {
                self.push("\n")?;
                if kind.is_array() {
                    if node.child_count as usize > MAX_JSON_NODES - self.values {
                        return Err(NbtJsonError::Limit);
                    }
                    for i in 0..node.child_count {
                        self.count()?;
                        self.indent(depth + 1)?;
                        let start = self.text.len();
                        self.push(&doc.array_value(id, i).expect("validated array").to_string())?;
                        self.hints.push(NbtJsonHint {
                            range: start..self.text.len(),
                            ty: Some(NbtType::simple(resolve::element_kind(kind))),
                            origin: None,
                            alternatives: NbtTypeOptions::default(),
                        });
                        if i + 1 < node.child_count {
                            self.push(",")?;
                        }
                        self.push("\n")?;
                    }
                } else {
                    for (i, child) in doc.children(id).enumerate() {
                        self.indent(depth + 1)?;
                        if object {
                            let name = doc.name(child).expect("named child");
                            self.quoted(&name)?;
                            self.push(": ")?;
                        }
                        self.node(child, depth + 1)?;
                        if i + 1 < node.child_count as usize {
                            self.push(",")?;
                        }
                        self.push("\n")?;
                    }
                }
                self.indent(depth)?;
            }
            self.push(if object { "}" } else { "]" })?;
        } else {
            let value = doc.value(id).expect("scalar");
            if kind == TagKind::String
                || matches!(kind, TagKind::Float | TagKind::Double) && nonfinite(&value)
            {
                self.quoted(&value)?;
            } else {
                self.push(&value)?;
            }
        }
        self.hints[hint].range.end = self.text.len();
        Ok(())
    }
}
fn nonfinite(value: &str) -> bool {
    matches!(value, "NaN" | "inf" | "-inf" | "Infinity" | "-Infinity")
}
fn revision(doc: &NbtDocument, text: &str) -> [u8; 32] {
    // Визуально совпадающие JSON разных снимков могут скрывать разные
    // NBT-типы и биты NaN. Выбор не переносится между такими снимками.
    let basis = doc.json_basis.get_or_init(|| {
        let mut hash = Sha256::new();
        hash.update(b"MSStudio-NBT-JSON-1");
        hash.update([doc.compression() as u8]);
        hash.update(&doc.bytes);
        hash.finalize().into()
    });
    let mut hash = Sha256::new();
    hash.update(basis);
    hash.update(text.as_bytes());
    hash.finalize().into()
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
fn compress(kind: Compression, raw: &[u8]) -> Result<Vec<u8>, NbtError> {
    use flate2::{
        Compression as Level,
        write::{GzEncoder, ZlibEncoder},
    };
    let make = |e: std::io::Error| {
        if e.kind() == std::io::ErrorKind::FileTooLarge {
            NbtError::InputLimit
        } else {
            NbtError::Compression
        }
    };
    let output = Limited(Vec::new());
    let output = match kind {
        Compression::Raw => return Err(NbtError::Unsupported),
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
