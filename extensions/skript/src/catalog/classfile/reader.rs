use std::borrow::Cow;

#[derive(Clone, Copy)]
pub(super) struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    pub(super) fn new(rest: &'a [u8]) -> Self {
        Self { rest }
    }

    pub(super) fn finished(&self) -> bool {
        self.rest.is_empty()
    }

    pub(super) fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (left, rest) = self.rest.split_at_checked(len)?;
        self.rest = rest;
        Some(left)
    }

    pub(super) fn u8(&mut self) -> Option<u8> {
        Some(*self.take(1)?.first()?)
    }

    pub(super) fn u16(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes(self.take(2)?.try_into().ok()?))
    }

    pub(super) fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }

    pub(super) fn attribute(&mut self) -> Option<(u16, &'a [u8])> {
        let name = self.u16()?;
        let size = self.u32()? as usize;
        Some((name, self.take(size)?))
    }

    pub(super) fn skip_attributes(&mut self) -> Option<()> {
        for _ in 0..self.u16()? {
            self.attribute()?;
        }
        Some(())
    }
}

#[derive(Clone, Copy)]
enum Entry<'a> {
    Other,
    Utf8(&'a [u8]),
    Integer(i32),
    Class(u16),
    String(u16),
    NameAndType(u16, u16),
    Member { tag: u8, class: u16, name_type: u16 },
}

pub(super) struct Pool<'a>(Vec<Entry<'a>>);

#[derive(Clone, Copy)]
pub(super) struct Member<'a> {
    pub(super) tag: u8,
    pub(super) owner: &'a str,
    pub(super) name: &'a str,
    pub(super) descriptor: &'a str,
}

impl<'a> Pool<'a> {
    pub(super) fn read(input: &mut Reader<'a>) -> Option<Self> {
        const MAX_CONSTANTS: usize = 8192;
        let count = usize::from(input.u16()?);
        if count == 0 || count > MAX_CONSTANTS {
            return None;
        }
        // Не выделяем место по заявленному размеру до чтения реальных записей.
        let mut entries = vec![Entry::Other];
        while entries.len() < count {
            let tag = input.u8()?;
            let entry = match tag {
                1 => {
                    let len = usize::from(input.u16()?);
                    Entry::Utf8(input.take(len)?)
                }
                3 => Entry::Integer(input.u32()? as i32),
                4 => {
                    input.take(4)?;
                    Entry::Other
                }
                5 | 6 => {
                    if entries.len() + 1 >= count {
                        return None;
                    }
                    input.take(8)?;
                    entries.push(Entry::Other);
                    Entry::Other
                }
                7 => Entry::Class(input.u16()?),
                8 => Entry::String(input.u16()?),
                9..=11 => Entry::Member {
                    tag,
                    class: input.u16()?,
                    name_type: input.u16()?,
                },
                12 => Entry::NameAndType(input.u16()?, input.u16()?),
                15 => {
                    input.take(3)?;
                    Entry::Other
                }
                16 | 19 | 20 => {
                    input.take(2)?;
                    Entry::Other
                }
                17 | 18 => {
                    input.take(4)?;
                    Entry::Other
                }
                _ => return None,
            };
            entries.push(entry);
        }
        Some(Self(entries))
    }

    fn entry(&self, ix: u16) -> Option<Entry<'a>> {
        self.0.get(usize::from(ix)).copied()
    }

    pub(super) fn utf8(&self, ix: u16) -> Option<&'a str> {
        let Entry::Utf8(bytes) = self.entry(ix)? else {
            return None;
        };
        std::str::from_utf8(bytes).ok()
    }

    pub(super) fn string(&self, ix: u16) -> Option<Cow<'a, str>> {
        let Entry::String(utf8) = self.entry(ix)? else {
            return None;
        };
        self.literal(utf8)
    }

    pub(super) fn literal(&self, ix: u16) -> Option<Cow<'a, str>> {
        let Entry::Utf8(bytes) = self.entry(ix)? else {
            return None;
        };
        if bytes.len() > u16::MAX as usize {
            return None;
        }
        match std::str::from_utf8(bytes) {
            Ok(value) => Some(Cow::Borrowed(value)),
            Err(_) => Some(Cow::Owned(modified_utf8(bytes)?)),
        }
    }

    pub(super) fn integer(&self, ix: u16) -> Option<i32> {
        let Entry::Integer(value) = self.entry(ix)? else {
            return None;
        };
        Some(value)
    }

    pub(super) fn class(&self, ix: u16) -> Option<&'a str> {
        let Entry::Class(name) = self.entry(ix)? else {
            return None;
        };
        self.utf8(name)
    }

    pub(super) fn member(&self, ix: u16) -> Option<Member<'a>> {
        let Entry::Member {
            tag,
            class,
            name_type,
        } = self.entry(ix)?
        else {
            return None;
        };
        let Entry::NameAndType(name, descriptor) = self.entry(name_type)? else {
            return None;
        };
        Some(Member {
            tag,
            owner: self.class(class)?,
            name: self.utf8(name)?,
            descriptor: self.utf8(descriptor)?,
        })
    }
}

/// JVM хранит дополнительные Unicode-символы в виде двух кодовых единиц UTF-16.
fn modified_utf8(bytes: &[u8]) -> Option<String> {
    // Только данные, уже ограниченные записью constant pool.
    let mut input = Reader::new(bytes);
    let mut units = Vec::new();
    while !input.finished() {
        let head = input.u8()?;
        let unit = match head {
            1..=0x7f => head.into(),
            0xc0..=0xdf => {
                let value = (u16::from(head & 31) << 6) | continuation(&mut input)?;
                if value != 0 && value < 0x80 {
                    return None;
                }
                value
            }
            0xe0..=0xef => {
                let value = (u16::from(head & 15) << 12)
                    | (continuation(&mut input)? << 6)
                    | continuation(&mut input)?;
                if value < 0x800 {
                    return None;
                }
                value
            }
            _ => return None,
        };
        units.push(unit);
    }
    String::from_utf16(&units).ok()
}

fn continuation(input: &mut Reader<'_>) -> Option<u16> {
    let byte = input.u8()?;
    (byte & 0xc0 == 0x80).then_some(u16::from(byte & 0x3f))
}
