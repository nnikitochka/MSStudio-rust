//! Упорядоченный JSON: ключи не попадают в map, числа сохраняют лексему.
use super::{MAX_JSON_BYTES, MAX_JSON_NODES, NbtJsonError};
use crate::nbt::MAX_DEPTH;
use std::ops::Range;

pub(super) type JsonId = usize;
#[derive(Debug)]
pub(super) enum Value {
    Object,
    Array,
    String(String),
    Number,
}
#[derive(Debug)]
pub(super) struct Node {
    pub name: Option<String>,
    pub range: Range<usize>,
    pub value: Value,
    pub end: JsonId,
    pub count: usize,
}
pub(super) struct Tree {
    pub nodes: Vec<Node>,
}
impl Tree {
    pub fn children(&self, id: JsonId) -> Children<'_> {
        Children {
            tree: self,
            next: id + 1,
            end: self.nodes[id].end,
        }
    }
}
pub(super) struct Children<'a> {
    tree: &'a Tree,
    next: JsonId,
    end: JsonId,
}
impl Iterator for Children<'_> {
    type Item = JsonId;
    fn next(&mut self) -> Option<Self::Item> {
        if self.next >= self.end {
            return None;
        }
        let id = self.next;
        self.next = self.tree.nodes[id].end;
        Some(id)
    }
}

pub(super) fn parse(text: &str) -> Result<Tree, NbtJsonError> {
    if text.len() > MAX_JSON_BYTES {
        return Err(NbtJsonError::Limit);
    }
    let mut p = Parser {
        text,
        at: 0,
        tree: Tree { nodes: Vec::new() },
    };
    p.space();
    p.value(None, 1)?;
    p.space();
    if p.at != text.len() {
        return Err(NbtJsonError::Syntax(p.at));
    }
    if !matches!(p.tree.nodes[0].value, Value::Object) {
        return Err(NbtJsonError::Unsupported(p.tree.nodes[0].range.start));
    }
    Ok(p.tree)
}
struct Parser<'a> {
    text: &'a str,
    at: usize,
    tree: Tree,
}
impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }
    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }
    fn eat(&mut self, b: u8) -> bool {
        if self.peek() == Some(b) {
            self.at += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, b: u8) -> Result<(), NbtJsonError> {
        if self.eat(b) {
            Ok(())
        } else {
            Err(NbtJsonError::Syntax(self.at))
        }
    }
    fn string(&mut self) -> Result<String, NbtJsonError> {
        let start = self.at;
        self.expect(b'"')?;
        while let Some(b) = self.peek() {
            self.at += 1;
            if b == b'"' {
                return serde_json::from_str::<String>(&self.text[start..self.at])
                    .map_err(|_| NbtJsonError::Syntax(start));
            }
            if b == b'\\' {
                if self.peek().is_none() {
                    break;
                }
                self.at += 1;
            }
        }
        Err(NbtJsonError::Syntax(start))
    }
    fn number(&mut self) -> Result<(), NbtJsonError> {
        self.eat(b'-');
        match self.peek() {
            Some(b'0') => self.at += 1,
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(NbtJsonError::Syntax(self.at)),
        }
        if self.eat(b'.') && !self.digits() {
            return Err(NbtJsonError::Syntax(self.at));
        }
        if self.eat(b'e') || self.eat(b'E') {
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            if !self.digits() {
                return Err(NbtJsonError::Syntax(self.at));
            }
        }
        Ok(())
    }
    fn digits(&mut self) -> bool {
        let start = self.at;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        self.at != start
    }
    fn value(&mut self, name: Option<String>, depth: usize) -> Result<(), NbtJsonError> {
        if depth > MAX_DEPTH || self.tree.nodes.len() >= MAX_JSON_NODES {
            return Err(NbtJsonError::Limit);
        }
        self.space();
        let start = self.at;
        let id = self.tree.nodes.len();
        self.tree.nodes.push(Node {
            name,
            range: start..start,
            value: Value::Number,
            end: 0,
            count: 0,
        });
        let (value, count) = match self.peek() {
            Some(b'{') | Some(b'[') => {
                let object = self.eat(b'{');
                if !object {
                    self.expect(b'[')?;
                }
                let close = if object { b'}' } else { b']' };
                self.space();
                let mut count = 0;
                if !self.eat(close) {
                    loop {
                        self.space();
                        let key = if object {
                            let key = self.string()?;
                            self.space();
                            self.expect(b':')?;
                            Some(key)
                        } else {
                            None
                        };
                        self.value(key, depth + 1)?;
                        count += 1;
                        self.space();
                        if self.eat(close) {
                            break;
                        }
                        self.expect(b',')?;
                    }
                }
                (if object { Value::Object } else { Value::Array }, count)
            }
            Some(b'"') => (Value::String(self.string()?), 0),
            Some(b'-' | b'0'..=b'9') => {
                self.number()?;
                (Value::Number, 0)
            }
            Some(b't' | b'f' | b'n') => return Err(NbtJsonError::Unsupported(start)),
            _ => return Err(NbtJsonError::Syntax(start)),
        };
        let end = self.tree.nodes.len();
        let node = &mut self.tree.nodes[id];
        node.value = value;
        node.count = count;
        node.range.end = self.at;
        node.end = end;
        Ok(())
    }
}
