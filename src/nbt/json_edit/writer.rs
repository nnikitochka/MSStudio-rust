//! Сериализация доказанно типизированного JSON-плана. Неизменённые
//! скаляры копируются из оригинального big-endian снимка без округления.
use super::parse::{JsonId, Tree, Value};
use super::resolve::{Plan, equivalent, valid_mutf};
use super::{MAX_DECODED_BYTES, NbtDocument, NbtJsonError, TagKind};

pub(super) fn encode(
    doc: &NbtDocument,
    text: &str,
    tree: &Tree,
    plan: &Plan,
) -> Result<Vec<u8>, NbtJsonError> {
    let mut w = Writer {
        doc,
        text,
        tree,
        plan,
        bytes: Vec::with_capacity(doc.decoded_len()),
    };
    let root = doc.node(doc.root()).expect("compound root");
    let name = root.name.expect("named root");
    // Вне JSON хранится настоящее имя корневого тега; его байты остаются
    // в исходном виде, даже после изменения порядка полей объекта.
    w.push(&doc.bytes[..name.range().end])?;
    w.payload(0)?;
    Ok(w.bytes)
}
struct Writer<'a> {
    doc: &'a NbtDocument,
    text: &'a str,
    tree: &'a Tree,
    plan: &'a Plan,
    bytes: Vec<u8>,
}
impl Writer<'_> {
    fn push(&mut self, bytes: &[u8]) -> Result<(), NbtJsonError> {
        let len = self
            .bytes
            .len()
            .checked_add(bytes.len())
            .filter(|&n| n <= MAX_DECODED_BYTES)
            .ok_or(NbtJsonError::Limit)?;
        if len > self.bytes.capacity() {
            let desired = self
                .bytes
                .capacity()
                .saturating_mul(2)
                .max(len)
                .min(MAX_DECODED_BYTES);
            self.bytes
                .try_reserve_exact(desired - self.bytes.len())
                .map_err(|_| NbtJsonError::Limit)?;
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
    fn string(&mut self, value: &str, at: usize) -> Result<(), NbtJsonError> {
        if !valid_mutf(value) {
            return Err(NbtJsonError::Unsupported(at));
        }
        let value = simd_cesu8::mutf8::encode(value);
        let len = u16::try_from(value.len()).map_err(|_| NbtJsonError::Unsupported(at))?;
        self.push(&len.to_be_bytes())?;
        self.push(&value)
    }
    fn tag(&mut self, id: JsonId) -> Result<(), NbtJsonError> {
        let node = &self.tree.nodes[id];
        let resolved = self.plan.nodes[id].ok_or(NbtJsonError::MissingType(node.range.start))?;
        let name = node
            .name
            .as_deref()
            .ok_or(NbtJsonError::Unsupported(node.range.start))?;
        self.push(&[resolved.ty.kind as u8])?;
        if let Some(old) = resolved.origin.and_then(|id| self.doc.node(id))
            && let Some(span) = old.name
        {
            let raw = &self.doc.bytes[span.range()];
            let decoded = simd_cesu8::mutf8::decode_strict(raw)
                .map_err(|_| NbtJsonError::Unsupported(node.range.start))?;
            if decoded == name {
                self.push(&self.doc.bytes[(span.start as usize - 2)..span.range().end])?;
            } else {
                self.string(name, node.range.start)?;
            }
        } else {
            self.string(name, node.range.start)?;
        }
        self.payload(id)
    }
    fn payload(&mut self, id: JsonId) -> Result<(), NbtJsonError> {
        let node = &self.tree.nodes[id];
        let at = node.range.start;
        let resolved = self.plan.nodes[id].ok_or(NbtJsonError::MissingType(at))?;
        let kind = resolved.ty.kind;
        if !matches!(kind, TagKind::Compound | TagKind::List)
            && !kind.is_array()
            && let Some(old) = resolved.origin
            && equivalent(self.doc, self.text, self.tree, id, old)
        {
            let span = self.doc.node(old).expect("validated tag").payload;
            let start = span.start as usize - if kind == TagKind::String { 2 } else { 0 };
            return self.push(&self.doc.bytes[start..span.range().end]);
        }
        match kind {
            TagKind::Compound => {
                for child in self.tree.children(id) {
                    self.tag(child)?;
                }
                self.push(&[0])
            }
            TagKind::List => {
                let element = resolved
                    .ty
                    .list_element
                    .ok_or(NbtJsonError::MissingType(at))?;
                self.push(&[element as u8])?;
                self.count(node.count)?;
                for child in self.tree.children(id) {
                    if self.plan.nodes[child].is_none_or(|value| value.ty.kind != element) {
                        return Err(NbtJsonError::Unsupported(
                            self.tree.nodes[child].range.start,
                        ));
                    }
                    self.payload(child)?;
                }
                Ok(())
            }
            TagKind::ByteArray | TagKind::IntArray | TagKind::LongArray => {
                self.count(node.count)?;
                for child in self.tree.children(id) {
                    let raw = &self.text[self.tree.nodes[child].range.clone()];
                    let at = self.tree.nodes[child].range.start;
                    match kind {
                        TagKind::ByteArray => self.push(
                            &raw.parse::<i8>()
                                .map_err(|_| NbtJsonError::Unsupported(at))?
                                .to_be_bytes(),
                        )?,
                        TagKind::IntArray => self.push(
                            &raw.parse::<i32>()
                                .map_err(|_| NbtJsonError::Unsupported(at))?
                                .to_be_bytes(),
                        )?,
                        TagKind::LongArray => self.push(
                            &raw.parse::<i64>()
                                .map_err(|_| NbtJsonError::Unsupported(at))?
                                .to_be_bytes(),
                        )?,
                        _ => unreachable!(),
                    }
                }
                Ok(())
            }
            TagKind::String => {
                let Value::String(value) = &node.value else {
                    return Err(NbtJsonError::Unsupported(at));
                };
                self.string(value, at)
            }
            TagKind::Byte => self.push(&self.number::<i8>(id)?.to_be_bytes()),
            TagKind::Short => self.push(&self.number::<i16>(id)?.to_be_bytes()),
            TagKind::Int => self.push(&self.number::<i32>(id)?.to_be_bytes()),
            TagKind::Long => self.push(&self.number::<i64>(id)?.to_be_bytes()),
            TagKind::Float => {
                let value = match &node.value {
                    Value::String(value) => match value.as_str() {
                        "NaN" => f32::NAN,
                        "inf" | "Infinity" => f32::INFINITY,
                        "-inf" | "-Infinity" => f32::NEG_INFINITY,
                        _ => return Err(NbtJsonError::Unsupported(at)),
                    },
                    _ => self.number::<f32>(id)?,
                };
                self.push(&value.to_be_bytes())
            }
            TagKind::Double => {
                let value = match &node.value {
                    Value::String(value) => match value.as_str() {
                        "NaN" => f64::NAN,
                        "inf" | "Infinity" => f64::INFINITY,
                        "-inf" | "-Infinity" => f64::NEG_INFINITY,
                        _ => return Err(NbtJsonError::Unsupported(at)),
                    },
                    _ => self.number::<f64>(id)?,
                };
                self.push(&value.to_be_bytes())
            }
            TagKind::End => Err(NbtJsonError::Unsupported(at)),
        }
    }
    fn number<T: std::str::FromStr>(&self, id: JsonId) -> Result<T, NbtJsonError> {
        let node = &self.tree.nodes[id];
        self.text[node.range.clone()]
            .parse()
            .map_err(|_| NbtJsonError::Unsupported(node.range.start))
    }
    fn count(&mut self, count: usize) -> Result<(), NbtJsonError> {
        self.push(
            &i32::try_from(count)
                .map_err(|_| NbtJsonError::Limit)?
                .to_be_bytes(),
        )
    }
}
