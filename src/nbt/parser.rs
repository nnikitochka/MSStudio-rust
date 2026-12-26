//! Проверяет всю структуру прежде, чем отдать неизменяемый индекс просмотрщику.
use super::{MAX_DEPTH, MAX_NODES, NbtError, NbtNode, NodeId, Span, TagKind};

pub(super) fn parse(bytes: &[u8]) -> Result<Vec<NbtNode>, NbtError> {
    let mut parser = Parser {
        bytes,
        at: 0,
        nodes: Vec::new(),
    };
    if parser.tag()? != TagKind::Compound {
        return Err(NbtError::Invalid);
    }
    let name = parser.string()?;
    parser.node(TagKind::Compound, Some(name), None, None, 1)?;
    if parser.at != bytes.len() {
        return Err(NbtError::Invalid);
    }
    Ok(parser.nodes)
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
    nodes: Vec<NbtNode>,
}
impl Parser<'_> {
    fn take(&mut self, len: usize) -> Result<Span, NbtError> {
        let end = self
            .at
            .checked_add(len)
            .filter(|&end| end <= self.bytes.len())
            .ok_or(NbtError::Invalid)?;
        let span = Span {
            start: self.at as u32,
            len: len as u32,
        };
        self.at = end;
        Ok(span)
    }
    fn fixed<const N: usize>(&mut self) -> Result<[u8; N], NbtError> {
        let span = self.take(N)?;
        self.bytes[span.range()]
            .try_into()
            .map_err(|_| NbtError::Invalid)
    }
    fn tag(&mut self) -> Result<TagKind, NbtError> {
        TagKind::from_byte(self.fixed::<1>()?[0])
    }
    fn count(&mut self) -> Result<u32, NbtError> {
        u32::try_from(i32::from_be_bytes(self.fixed()?)).map_err(|_| NbtError::Invalid)
    }
    fn string(&mut self) -> Result<Span, NbtError> {
        let len = u16::from_be_bytes(self.fixed()?) as usize;
        let span = self.take(len)?;
        simd_cesu8::mutf8::decode_strict(&self.bytes[span.range()])
            .map_err(|_| NbtError::Encoding)?;
        Ok(span)
    }
    fn node(
        &mut self,
        kind: TagKind,
        name: Option<Span>,
        parent: Option<NodeId>,
        list_index: Option<u32>,
        depth: usize,
    ) -> Result<(), NbtError> {
        if depth > MAX_DEPTH || self.nodes.len() >= MAX_NODES {
            return Err(NbtError::StructureLimit);
        }
        let id = self.nodes.len() as NodeId;
        self.nodes.push(NbtNode {
            kind,
            name,
            parent,
            list_index,
            child_count: 0,
            list_type: None,
            payload: Span::default(),
            subtree_end: 0,
        });
        let (payload, child_count, list_type) = match kind {
            TagKind::End => return Err(NbtError::Invalid),
            TagKind::Byte => (self.take(1)?, 0, None),
            TagKind::Short => (self.take(2)?, 0, None),
            TagKind::Int | TagKind::Float => (self.take(4)?, 0, None),
            TagKind::Long | TagKind::Double => (self.take(8)?, 0, None),
            TagKind::String => (self.string()?, 0, None),
            TagKind::ByteArray | TagKind::IntArray | TagKind::LongArray => {
                let count = self.count()?;
                let width = kind.array_width().ok_or(NbtError::Invalid)?;
                let len = (count as usize)
                    .checked_mul(width)
                    .ok_or(NbtError::Invalid)?;
                (self.take(len)?, count, None)
            }
            TagKind::List => {
                let ty = self.tag()?;
                let count = self.count()?;
                if ty == TagKind::End && count != 0 {
                    return Err(NbtError::Invalid);
                }
                if count as usize > MAX_NODES - self.nodes.len() {
                    return Err(NbtError::StructureLimit);
                }
                for index in 0..count {
                    self.node(ty, None, Some(id), Some(index), depth + 1)?;
                }
                (Span::default(), count, Some(ty))
            }
            TagKind::Compound => {
                let mut count = 0;
                loop {
                    let ty = self.tag()?;
                    if ty == TagKind::End {
                        break;
                    }
                    let name = self.string()?;
                    self.node(ty, Some(name), Some(id), None, depth + 1)?;
                    count += 1;
                }
                (Span::default(), count, None)
            }
        };
        let end = self.nodes.len() as NodeId;
        let node = &mut self.nodes[id as usize];
        node.payload = payload;
        node.child_count = child_count;
        node.list_type = list_type;
        node.subtree_end = end;
        Ok(())
    }
}
