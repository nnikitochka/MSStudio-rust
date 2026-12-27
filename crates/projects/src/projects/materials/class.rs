//! Ограниченный структурный разбор class-файла, без загрузки JVM.
use std::collections::BTreeSet;

pub(super) const MAX_CLASS: u64 = 2 * 1024 * 1024;
const MAX_MATERIALS: usize = 8192;
const CLASS: &[u8] = b"org/bukkit/Material";
const DESC: &[u8] = b"Lorg/bukkit/Material;";
const ENUM_FIELD: u16 = 0x4019; // public static final enum

#[derive(Clone, Copy)]
enum Constant<'a> {
    Utf8(&'a [u8]),
    Class(u16),
    Other,
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(length)?;
        self.0 = tail;
        Some(head)
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes(self.take(2)?.try_into().ok()?))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }

    fn pool(&mut self) -> Option<Vec<Constant<'a>>> {
        let count = usize::from(self.u16()?);
        if count == 0 {
            return None;
        }
        let mut pool = Vec::with_capacity(count);
        pool.push(Constant::Other);
        while pool.len() < count {
            let tag = self.take(1)?[0];
            let constant = match tag {
                1 => {
                    let len = usize::from(self.u16()?);
                    Constant::Utf8(self.take(len)?)
                }
                7 => Constant::Class(self.u16()?),
                3 | 4 | 9 | 10 | 11 | 12 | 17 | 18 => {
                    self.take(4)?;
                    Constant::Other
                }
                5 | 6 => {
                    self.take(8)?;
                    // Long/Double занимают две позиции; вторая не адресуется.
                    if pool.len() + 1 >= count {
                        return None;
                    }
                    pool.push(Constant::Other);
                    Constant::Other
                }
                8 | 16 | 19 | 20 => {
                    self.take(2)?;
                    Constant::Other
                }
                15 => {
                    self.take(3)?;
                    Constant::Other
                }
                _ => return None,
            };
            pool.push(constant);
        }
        Some(pool)
    }

    fn attributes(&mut self, pool: &[Constant<'_>]) -> Option<()> {
        for _ in 0..self.u16()? {
            utf8(pool, self.u16()?)?;
            let len = usize::try_from(self.u32()?).ok()?;
            self.take(len)?;
        }
        Some(())
    }
}

fn utf8<'a>(pool: &[Constant<'a>], index: u16) -> Option<&'a [u8]> {
    match pool.get(usize::from(index))? {
        Constant::Utf8(bytes) => Some(bytes),
        _ => None,
    }
}

fn class_name<'a>(pool: &[Constant<'a>], index: u16) -> Option<&'a [u8]> {
    match pool.get(usize::from(index))? {
        Constant::Class(index) => utf8(pool, *index),
        _ => None,
    }
}

pub(super) fn names(bytes: &[u8]) -> Option<Vec<String>> {
    if bytes.len() as u64 > MAX_CLASS {
        return None;
    }
    let mut r = Reader(bytes);
    if r.u32()? != 0xcafe_babe {
        return None;
    }
    r.u16()?; // minor
    if r.u16()? < 49 {
        return None; // enums существуют с Java 5
    }
    let pool = r.pool()?;
    if r.u16()? & 0x4000 == 0 || class_name(&pool, r.u16()?)? != CLASS {
        return None;
    }
    if class_name(&pool, r.u16()?)? != b"java/lang/Enum" {
        return None;
    }
    for _ in 0..r.u16()? {
        class_name(&pool, r.u16()?)?;
    }
    let mut materials = BTreeSet::new();
    for _ in 0..r.u16()? {
        let flags = r.u16()?;
        let name = utf8(&pool, r.u16()?)?;
        let desc = utf8(&pool, r.u16()?)?;
        if flags & 0x4000 != 0 {
            // Не подменяем неожиданные имена и не возвращаем частичный enum.
            if flags & ENUM_FIELD != ENUM_FIELD
                || desc != DESC
                || name.is_empty()
                || name.len() > 160
                || !name
                    .iter()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
                || !materials.insert(std::str::from_utf8(name).ok()?.to_owned())
                || materials.len() > MAX_MATERIALS
            {
                return None;
            }
        }
        r.attributes(&pool)?;
    }
    for _ in 0..r.u16()? {
        r.u16()?;
        utf8(&pool, r.u16()?)?;
        utf8(&pool, r.u16()?)?;
        r.attributes(&pool)?;
    }
    r.attributes(&pool)?;
    (!materials.is_empty() && r.0.is_empty()).then(|| materials.into_iter().collect())
}
