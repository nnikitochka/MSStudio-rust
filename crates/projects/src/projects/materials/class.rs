//! Ограниченный структурный разбор class-файла, без загрузки JVM.
use std::collections::BTreeSet;

use super::CatalogKind;

pub(super) const MAX_CLASS: u64 = 2 * 1024 * 1024;
const MAX_NAMES: usize = 8192;
const PUBLIC: u16 = 0x0001;
const STATIC: u16 = 0x0008;
const FINAL: u16 = 0x0010;
const SUPER: u16 = 0x0020;
const INTERFACE: u16 = 0x0200;
const ABSTRACT: u16 = 0x0400;
const SYNTHETIC: u16 = 0x1000;
const ENUM: u16 = 0x4000;
const CONSTANT_FIELD: u16 = PUBLIC | STATIC | FINAL;
const ENUM_FIELD: u16 = CONSTANT_FIELD | ENUM;

#[derive(Clone, Copy)]
pub(super) struct ClassSpec {
    pub entry: &'static [u8],
    name: &'static [u8],
    descriptor: &'static [u8],
    shape: ClassShape,
}

#[derive(Clone, Copy)]
enum ClassShape {
    Enum,
    AbstractClass,
    EnumOrInterface,
}

impl ClassSpec {
    pub(super) fn for_kind(kind: CatalogKind) -> Self {
        match kind {
            CatalogKind::Materials => Self {
                entry: b"org/bukkit/Material.class",
                name: b"org/bukkit/Material",
                descriptor: b"Lorg/bukkit/Material;",
                shape: ClassShape::Enum,
            },
            CatalogKind::Particles => Self {
                entry: b"org/bukkit/Particle.class",
                name: b"org/bukkit/Particle",
                descriptor: b"Lorg/bukkit/Particle;",
                shape: ClassShape::Enum,
            },
            CatalogKind::PotionEffects => Self {
                entry: b"org/bukkit/potion/PotionEffectType.class",
                name: b"org/bukkit/potion/PotionEffectType",
                descriptor: b"Lorg/bukkit/potion/PotionEffectType;",
                shape: ClassShape::AbstractClass,
            },
            CatalogKind::BukkitSounds => Self {
                entry: b"org/bukkit/Sound.class",
                name: b"org/bukkit/Sound",
                descriptor: b"Lorg/bukkit/Sound;",
                shape: ClassShape::EnumOrInterface,
            },
        }
    }

    fn enum_fields(self, flags: u16, parent: &[u8]) -> Option<bool> {
        // Только известная публичная форма класса. Sound перешёл из enum в
        // интерфейс; версия определяется самой структурой, не таблицей версий.
        let public_enum = parent == b"java/lang/Enum"
            && flags & (PUBLIC | ENUM) == PUBLIC | ENUM
            && flags & !(PUBLIC | ENUM | FINAL | SUPER | ABSTRACT | SYNTHETIC) == 0
            && flags & (FINAL | ABSTRACT) != FINAL | ABSTRACT;
        let public_abstract = parent == b"java/lang/Object"
            && flags & (PUBLIC | ABSTRACT) == PUBLIC | ABSTRACT
            && flags & !(PUBLIC | ABSTRACT | SUPER | SYNTHETIC) == 0;
        let public_interface = parent == b"java/lang/Object"
            && flags & (PUBLIC | INTERFACE | ABSTRACT) == PUBLIC | INTERFACE | ABSTRACT
            && flags & !(PUBLIC | INTERFACE | ABSTRACT | SYNTHETIC) == 0;
        match self.shape {
            ClassShape::Enum if public_enum => Some(true),
            ClassShape::AbstractClass if public_abstract => Some(false),
            ClassShape::EnumOrInterface if public_enum => Some(true),
            ClassShape::EnumOrInterface if public_interface => Some(false),
            _ => None,
        }
    }
}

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

pub(super) fn names(bytes: &[u8], spec: ClassSpec) -> Option<Vec<String>> {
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
    let flags = r.u16()?;
    if class_name(&pool, r.u16()?)? != spec.name {
        return None;
    }
    let enum_fields = spec.enum_fields(flags, class_name(&pool, r.u16()?)?)?;
    for _ in 0..r.u16()? {
        class_name(&pool, r.u16()?)?;
    }
    let mut names = BTreeSet::new();
    for _ in 0..r.u16()? {
        let flags = r.u16()?;
        let name = utf8(&pool, r.u16()?)?;
        let desc = utf8(&pool, r.u16()?)?;
        let selected = if enum_fields {
            flags & ENUM != 0
        } else {
            // В abstract/interface выбираем только публичные константы своего
            // типа, не registry, внутренние кэши или экземплярные поля.
            if flags & ENUM != 0 {
                return None;
            }
            desc == spec.descriptor && flags & CONSTANT_FIELD == CONSTANT_FIELD
        };
        if selected {
            let expected = if enum_fields {
                ENUM_FIELD
            } else {
                CONSTANT_FIELD
            };
            // Не подменяем неожиданные имена и не возвращаем частичный набор.
            if flags != expected
                || desc != spec.descriptor
                || name.is_empty()
                || name.len() > 160
                || !name
                    .iter()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
                || !names.insert(std::str::from_utf8(name).ok()?.to_owned())
                || names.len() > MAX_NAMES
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
    (!names.is_empty() && r.0.is_empty()).then(|| names.into_iter().collect())
}
