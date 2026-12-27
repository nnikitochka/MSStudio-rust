//! Ограниченная модель именованного Java Edition NBT и подготовка проверенных изменений.
use std::{
    borrow::Cow,
    io::{Cursor, Read},
    ops::Range,
    sync::Arc,
};

mod json_edit;
mod parser;
pub use json_edit::{
    MAX_JSON_BYTES, NbtChoices, NbtJsonAnalysis, NbtJsonError, NbtJsonHint, NbtJsonProjection,
    NbtType, NbtTypeAnchor, NbtTypeChoice, NbtTypeIssue, NbtTypeOptions, PreparedNbt,
};

pub const MAX_INPUT_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_DECODED_BYTES: usize = 8 * 1024 * 1024;
const MAX_NODES: usize = 65_536;
const MAX_DEPTH: usize = 64;
const MAX_SEARCH_RESULTS: usize = 512;
const MAX_QUERY_BYTES: usize = 1024;

pub type NodeId = u32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NbtError {
    Unsupported,
    Invalid,
    InputLimit,
    DecodedLimit,
    StructureLimit,
    Encoding,
    Compression,
    Changed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Compression {
    Raw,
    Gzip,
    Zlib,
}
impl Compression {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Raw => "NBT",
            Self::Gzip => "GZip",
            Self::Zlib => "Zlib",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum TagKind {
    End = 0,
    Byte,
    Short,
    Int,
    Long,
    Float,
    Double,
    ByteArray,
    String,
    List,
    Compound,
    IntArray,
    LongArray,
}
impl TagKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::End => "End",
            Self::Byte => "Byte",
            Self::Short => "Short",
            Self::Int => "Int",
            Self::Long => "Long",
            Self::Float => "Float",
            Self::Double => "Double",
            Self::ByteArray => "Byte[]",
            Self::String => "String",
            Self::List => "List",
            Self::Compound => "Compound",
            Self::IntArray => "Int[]",
            Self::LongArray => "Long[]",
        }
    }
    fn from_byte(byte: u8) -> Result<Self, NbtError> {
        match byte {
            0 => Ok(Self::End),
            1 => Ok(Self::Byte),
            2 => Ok(Self::Short),
            3 => Ok(Self::Int),
            4 => Ok(Self::Long),
            5 => Ok(Self::Float),
            6 => Ok(Self::Double),
            7 => Ok(Self::ByteArray),
            8 => Ok(Self::String),
            9 => Ok(Self::List),
            10 => Ok(Self::Compound),
            11 => Ok(Self::IntArray),
            12 => Ok(Self::LongArray),
            _ => Err(NbtError::Invalid),
        }
    }
    const fn array_width(self) -> Option<usize> {
        match self {
            Self::ByteArray => Some(1),
            Self::IntArray => Some(4),
            Self::LongArray => Some(8),
            _ => None,
        }
    }
    pub const fn is_array(self) -> bool {
        self.array_width().is_some()
    }
}

/// Диапазон в едином снимке распакованных байтов, без копии имени или значения.
#[derive(Clone, Copy, Debug, Default)]
struct Span {
    start: u32,
    len: u32,
}
impl Span {
    fn range(self) -> Range<usize> {
        self.start as usize..(self.start + self.len) as usize
    }
}

#[derive(Debug)]
pub struct NbtNode {
    pub kind: TagKind,
    pub parent: Option<NodeId>,
    /// Число непосредственных записей либо элементов примитивного массива.
    pub child_count: u32,
    pub list_index: Option<u32>,
    pub list_type: Option<TagKind>,
    name: Option<Span>,
    payload: Span,
    subtree_end: NodeId,
}

/// Арена в исходном порядке DFS; дубликаты ключей не сливаются.
#[derive(Debug)]
pub struct NbtDocument {
    compression: Compression,
    lineage: Arc<()>,
    bytes: Box<[u8]>,
    nodes: Box<[NbtNode]>,
    json_basis: std::sync::OnceLock<[u8; 32]>,
}

#[derive(Debug, Default)]
pub struct SearchResults {
    pub ids: Vec<NodeId>,
    pub limited: bool,
}

impl NbtDocument {
    pub const fn root(&self) -> NodeId {
        0
    }
    pub fn node(&self, id: NodeId) -> Option<&NbtNode> {
        self.nodes.get(id as usize)
    }
    pub fn children(&self, id: NodeId) -> Children<'_> {
        let end = self
            .node(id)
            .filter(|n| matches!(n.kind, TagKind::Compound | TagKind::List))
            .map_or(id.saturating_add(1), |n| n.subtree_end);
        Children {
            document: self,
            next: id.saturating_add(1),
            end,
        }
    }
    pub const fn compression(&self) -> Compression {
        self.compression
    }
    pub fn decoded_len(&self) -> usize {
        self.bytes.len()
    }
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }
    pub fn name(&self, id: NodeId) -> Option<Cow<'_, str>> {
        simd_cesu8::mutf8::decode_strict(&self.bytes[self.node(id)?.name?.range()]).ok()
    }
    /// Метка видимой строки: декодирует только ограниченный префикс
    /// уже проверенного имени, не всю строку длиной до 65 535 байт.
    pub fn name_preview(&self, id: NodeId, max_chars: usize) -> Option<(Cow<'_, str>, bool)> {
        mutf_preview(&self.bytes[self.node(id)?.name?.range()], max_chars)
    }

    pub fn value_preview(&self, id: NodeId, max_chars: usize) -> Option<(Cow<'_, str>, bool)> {
        let node = self.node(id)?;
        if node.kind == TagKind::String {
            return mutf_preview(&self.bytes[node.payload.range()], max_chars);
        }
        // Остальные скалярные значения — короткие ASCII-числа.
        let mut value = self.value(id)?.into_owned();
        let limited = value.len() > max_chars;
        value.truncate(max_chars.min(value.len()));
        Some((Cow::Owned(value), limited))
    }

    pub fn value(&self, id: NodeId) -> Option<Cow<'_, str>> {
        use TagKind::*;
        let node = self.node(id)?;
        let raw = &self.bytes[node.payload.range()];
        let display = match node.kind {
            Byte => i8::from_be_bytes(raw.try_into().ok()?).to_string(),
            Short => i16::from_be_bytes(raw.try_into().ok()?).to_string(),
            Int => i32::from_be_bytes(raw.try_into().ok()?).to_string(),
            Long => i64::from_be_bytes(raw.try_into().ok()?).to_string(),
            Float => f32::from_be_bytes(raw.try_into().ok()?).to_string(),
            Double => f64::from_be_bytes(raw.try_into().ok()?).to_string(),
            String => return simd_cesu8::mutf8::decode_strict(raw).ok(),
            _ => return None,
        };
        Some(Cow::Owned(display))
    }
    pub fn array_value(&self, id: NodeId, index: u32) -> Option<i64> {
        let node = self.node(id)?;
        if index >= node.child_count {
            return None;
        }
        let width = node.kind.array_width()?;
        let start = node.payload.start as usize + index as usize * width;
        let bytes = self.bytes.get(start..start + width)?;
        match node.kind {
            TagKind::ByteArray => Some(i64::from(i8::from_be_bytes(bytes.try_into().ok()?))),
            TagKind::IntArray => Some(i64::from(i32::from_be_bytes(bytes.try_into().ok()?))),
            TagKind::LongArray => Some(i64::from_be_bytes(bytes.try_into().ok()?)),
            _ => None,
        }
    }
    /// Явный ограниченный поиск по именам, типам и скалярным значениям.
    /// Большие примитивные массивы не обходятся ради текстового поиска.
    pub fn search(&self, query: &str) -> SearchResults {
        let mut results = SearchResults::default();
        if query.is_empty() || query.len() > MAX_QUERY_BYTES {
            return results;
        }
        for (index, node) in self.nodes.iter().enumerate() {
            let id = index as NodeId;
            if node.kind.label().contains(query)
                || self.name(id).is_some_and(|name| name.contains(query))
                || self.value(id).is_some_and(|value| value.contains(query))
            {
                if results.ids.len() == MAX_SEARCH_RESULTS {
                    results.limited = true;
                    break;
                }
                results.ids.push(id);
            }
        }
        results
    }
}

/// Вход уже прошёл строгую проверку MUTF-8 при построении арены.
/// Суррогатная пара занимает 6 байт, но одну скалярную позицию;
/// кодированный NUL — 2 байта и тоже одна позиция.
fn mutf_preview(bytes: &[u8], max_chars: usize) -> Option<(Cow<'_, str>, bool)> {
    let mut end = 0;
    for _ in 0..max_chars {
        let Some(&first) = bytes.get(end) else {
            break;
        };
        let width = match first {
            0x00..=0x7f => 1,
            0xc0..=0xdf => 2,
            0xed if bytes
                .get(end + 1)
                .is_some_and(|b| (0xa0..=0xaf).contains(b)) =>
            {
                6
            }
            0xe0..=0xef => 3,
            _ => return None,
        };
        end += width;
    }
    let prefix = bytes.get(..end)?;
    Some((
        simd_cesu8::mutf8::decode_strict(prefix).ok()?,
        end < bytes.len(),
    ))
}

pub struct Children<'a> {
    document: &'a NbtDocument,
    next: NodeId,
    end: NodeId,
}
impl Iterator for Children<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<Self::Item> {
        if self.next >= self.end {
            return None;
        }
        let id = self.next;
        self.next = self.document.node(id)?.subtree_end;
        Some(id)
    }
}

/// Слабая сигнатура для выбора пробного чтения; не доказательство формата.
pub fn probe(prefix: &[u8]) -> Option<Compression> {
    if prefix.first() == Some(&(TagKind::Compound as u8)) {
        return Some(Compression::Raw);
    }
    if prefix.starts_with(&[0x1f, 0x8b]) {
        return Some(Compression::Gzip);
    }
    let [cmf, flg, ..] = prefix else {
        return None;
    };
    if cmf & 0x0f == 8
        && cmf >> 4 <= 7
        && (u16::from(*cmf) * 256 + u16::from(*flg)).is_multiple_of(31)
    {
        return Some(Compression::Zlib);
    }
    None
}

pub fn candidate_path(path: &std::path::Path) -> bool {
    path.extension().is_some_and(|ext| {
        ["nbt", "dat", "dat_old"]
            .iter()
            .any(|name| ext.eq_ignore_ascii_case(name))
    })
}
pub fn explicit_path(path: &std::path::Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("nbt"))
}

/// Вход передаётся по владению, сырой NBT не копируется повторно.
pub fn decode(input: Vec<u8>) -> Result<NbtDocument, NbtError> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(NbtError::InputLimit);
    }
    let compression = probe(&input).ok_or(NbtError::Unsupported)?;
    let bytes = match compression {
        Compression::Raw => input,
        Compression::Gzip => {
            // MultiGzDecoder проверяет CRC и завершение каждого member;
            // невалидные хвостовые байты не считаются отдельным NBT.
            let mut reader = flate2::bufread::MultiGzDecoder::new(Cursor::new(input.as_slice()));
            let mut bytes = Vec::new();
            reader
                .by_ref()
                .take(MAX_DECODED_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| NbtError::Compression)?;
            if bytes.len() > MAX_DECODED_BYTES {
                return Err(NbtError::DecodedLimit);
            }
            if reader.into_inner().position() != input.len() as u64 {
                return Err(NbtError::Compression);
            }
            bytes
        }
        Compression::Zlib => decode_zlib(&input)?,
    };
    if bytes.len() > MAX_DECODED_BYTES {
        return Err(NbtError::DecodedLimit);
    }
    let nodes = parser::parse(&bytes)?;
    Ok(NbtDocument {
        compression,
        lineage: Arc::new(()),
        bytes: bytes.into_boxed_slice(),
        nodes: nodes.into_boxed_slice(),
        json_basis: std::sync::OnceLock::new(),
    })
}

fn decode_zlib(input: &[u8]) -> Result<Vec<u8>, NbtError> {
    use flate2::{Decompress, FlushDecompress, Status};
    // Явный StreamEnd нужен для обнаружения обрезанного потока, даже
    // если декомпрессор успел выдать целый синтаксически верный NBT.
    let mut decoder = Decompress::new(true);
    let mut bytes = Vec::new();
    let mut chunk = [0; 32 * 1024];
    loop {
        let before_in = decoder.total_in() as usize;
        let before_out = decoder.total_out() as usize;
        let output = (MAX_DECODED_BYTES + 1 - bytes.len()).min(chunk.len());
        let status = decoder
            .decompress(
                &input[before_in..],
                &mut chunk[..output],
                FlushDecompress::None,
            )
            .map_err(|_| NbtError::Compression)?;
        let written = decoder.total_out() as usize - before_out;
        bytes.extend_from_slice(&chunk[..written]);
        if bytes.len() > MAX_DECODED_BYTES {
            return Err(NbtError::DecodedLimit);
        }
        if status == Status::StreamEnd {
            return if decoder.total_in() as usize == input.len() {
                Ok(bytes)
            } else {
                Err(NbtError::Compression)
            };
        }
        if decoder.total_in() as usize == before_in && written == 0 {
            return Err(NbtError::Compression);
        }
    }
}

#[cfg(test)]
mod tests;
