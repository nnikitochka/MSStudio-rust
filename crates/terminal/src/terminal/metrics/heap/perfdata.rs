//! Ограниченный разбор арены HotSpot PerfData 2.0. Считываем заголовки и
//! имена записей, но не значения вне белого списка счётчиков.
pub(super) const ARENA_LIMIT: u64 = 128 * 1024;
const ENTRY_LIMIT: u64 = 1024;
const HEADER_SIZE: usize = 32;
const ENTRY_SIZE: usize = 20;
const NAME_LIMIT: usize = 128;
const BYTES: u8 = 2;
const UNITLESS: u8 = 1;
const STRING: u8 = 5;
const CONSTANT: u8 = 1;

const NAMES: [&[u8]; 10] = [
    b"sun.gc.policy.name",
    b"sun.gc.collector.0.name",
    b"sun.gc.collector.1.name",
    b"sun.gc.collector.2.name",
    b"sun.gc.generation.0.spaces",
    b"sun.gc.generation.1.spaces",
    b"sun.gc.generation.0.maxCapacity",
    b"sun.gc.generation.1.maxCapacity",
    b"sun.gc.generation.0.name",
    b"sun.gc.generation.1.name",
];

/// Непубликованная ещё арена отличается от стабильной, но неизвестной
/// схемы. Только в первом случае полезно повторять обнаружение.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Discovery {
    Pending,
    Complete(Option<u64>),
}

#[derive(Clone, Copy)]
enum Endian {
    Big,
    Little,
}

impl Endian {
    fn u32(self, raw: &[u8]) -> Option<u64> {
        let bytes = raw.try_into().ok()?;
        let n = match self {
            Self::Big => i32::from_be_bytes(bytes),
            Self::Little => i32::from_le_bytes(bytes),
        };
        u64::try_from(n).ok()
    }

    fn long(self, bytes: [u8; 8]) -> Option<u64> {
        let n = match self {
            Self::Big => i64::from_be_bytes(bytes),
            Self::Little => i64::from_le_bytes(bytes),
        };
        u64::try_from(n).ok()
    }
}

#[derive(Clone, Copy)]
struct Counter {
    offset: u64,
    vector_length: u64,
    kind: u8,
    units: u8,
    variability: u8,
}

impl Counter {
    fn number_offset(self, units: u8) -> Option<u64> {
        (self.kind == b'J'
            && self.units == units
            && self.variability == CONSTANT
            && self.vector_length == 0
            && self.offset.is_multiple_of(8))
        .then_some(self.offset)
    }

    fn matches_name(self, expected: &[u8], read: &mut Reader<'_>) -> Option<bool> {
        if self.kind != b'B'
            || self.units != STRING
            || self.variability != CONSTANT
            || self.vector_length == 0
            || self.vector_length > NAME_LIMIT as u64
        {
            return None;
        }
        let mut bytes = [0; NAME_LIMIT];
        let value = &mut bytes[..self.vector_length as usize];
        read(self.offset, value)?;
        let end = value.iter().position(|&b| b == 0)?;
        Some(&value[..end] == expected)
    }
}

type Reader<'a> = dyn FnMut(u64, &mut [u8]) -> Option<()> + 'a;

fn long(endian: Endian, offset: u64, read: &mut Reader<'_>) -> Option<u64> {
    let mut bytes = [0; 8];
    read(offset, &mut bytes)?;
    endian.long(bytes)
}

pub(super) fn discover(file_len: u64, read: &mut Reader<'_>) -> Discovery {
    if file_len > ARENA_LIMIT {
        return Discovery::Complete(None);
    }
    if file_len < HEADER_SIZE as u64 {
        return Discovery::Pending;
    }
    let mut header = [0; HEADER_SIZE];
    if read(0, &mut header).is_none() || header[7] == 0 {
        return Discovery::Pending;
    }
    let mut io_failed = false;
    let maximum = max_from_arena(&header, file_len, &mut |offset, bytes| {
        let result = read(offset, bytes);
        io_failed |= result.is_none();
        result
    });
    let mut after = [0; HEADER_SIZE];
    if io_failed || read(0, &mut after).is_none() || after != header {
        Discovery::Pending
    } else {
        // Даже неизвестный стабильный формат/GC кэшируется: нет смысла
        // повторно сканировать его неизменные метаданные.
        Discovery::Complete(maximum)
    }
}

fn max_from_arena(header: &[u8; HEADER_SIZE], file_len: u64, read: &mut Reader<'_>) -> Option<u64> {
    if header[..4] != [0xca, 0xfe, 0xc0, 0xc0] || header[5..8] != [2, 0, 1] {
        return None;
    }
    let endian = match header[4] {
        0 => Endian::Big,
        1 => Endian::Little,
        _ => return None,
    };
    let used = endian.u32(&header[8..12])?;
    let overflow = endian.u32(&header[12..16])?;
    let mut at = endian.u32(&header[24..28])?;
    let count = endian.u32(&header[28..32])?;
    if overflow != 0
        || count == 0
        || count > ENTRY_LIMIT
        || used > file_len
        || at < HEADER_SIZE as u64
        || at > used
        || !at.is_multiple_of(8)
    {
        return None;
    }

    let mut selected: [Option<Counter>; NAMES.len()] = [None; NAMES.len()];
    for _ in 0..count {
        if at + ENTRY_SIZE as u64 > used {
            return None;
        }
        let mut entry = [0; ENTRY_SIZE];
        read(at, &mut entry)?;
        let len = endian.u32(&entry[..4])?;
        let name_offset = endian.u32(&entry[4..8])?;
        let vector_length = endian.u32(&entry[8..12])?;
        let data_offset = endian.u32(&entry[16..20])?;
        if len < ENTRY_SIZE as u64
            || !len.is_multiple_of(8)
            || at + len > used
            || name_offset < ENTRY_SIZE as u64
            || name_offset >= data_offset
            || data_offset >= len
        {
            return None;
        }
        // Считываются только имя и выравнивание до начала значения.
        let mut name = [0; NAME_LIMIT];
        let span = (data_offset - name_offset).min(NAME_LIMIT as u64) as usize;
        read(at + name_offset, &mut name[..span])?;
        let key = name[..span].iter().position(|&b| b == 0).and_then(|end| {
            NAMES
                .iter()
                .position(|candidate| *candidate == &name[..end])
        });
        if let Some(key) = key {
            let kind = entry[12];
            let data_width = match (kind, vector_length) {
                (b'J', 0) => 8,
                (b'B', n) if n != 0 => n,
                _ => return None,
            };
            if data_offset + data_width > len || selected[key].is_some() {
                return None;
            }
            selected[key] = Some(Counter {
                offset: at + data_offset,
                vector_length,
                kind,
                units: entry[14],
                variability: entry[15],
            });
        }
        at += len;
    }
    if at != used {
        return None;
    }

    let [
        policy,
        collector_0,
        collector_1,
        collector_2,
        young_spaces,
        old_spaces,
        young_max,
        old_max,
        young_name,
        old_name,
    ] = selected;
    let value = |counter: Option<Counter>, units, read: &mut Reader<'_>| {
        long(endian, counter?.number_offset(units)?, read)
    };
    let label = |counter: Option<Counter>, name: &[u8], read: &mut Reader<'_>| {
        counter.and_then(|counter| counter.matches_name(name, read)) == Some(true)
    };

    // Никакой суммы maxCapacity поколений у G1 или gen ZGC: обе
    // величины описывают один общий максимум кучи.
    if value(old_spaces, UNITLESS, read)? != 1 {
        return None;
    }
    let max_bytes = value(old_max, BYTES, read)?;
    if max_bytes == 0 {
        return None;
    }
    if label(policy, b"GarbageFirst", read) {
        // G1 Java 17 включает padding служебных счётчиков
        // (измерено +8 и +24 байта), Java 21/25 совпадает точно.
        // Сравниваем в единицах jstat (-gccapacity, КиБ),
        // не меняя фактическое значение old.maxCapacity.
        if value(young_spaces, UNITLESS, read)? != 3
            || value(young_max, BYTES, read)? / 1024 != max_bytes / 1024
        {
            return None;
        }
    } else if label(collector_0, b"ZGC minor collection pauses", read)
        && label(collector_2, b"ZGC major collection pauses", read)
    {
        if value(young_spaces, UNITLESS, read)? != 1 || value(young_max, BYTES, read)? != max_bytes
        {
            return None;
        }
    } else if label(collector_2, b"Z concurrent cycle pauses", read)
        && young_spaces.is_none()
        && young_max.is_none()
    {
        // Единственное поколение legacy ZGC представляет всю кучу.
    } else if label(collector_0, b"Shenandoah partial", read)
        && label(collector_1, b"Shenandoah full", read)
        && label(young_name, b"Young", read)
        && label(old_name, b"Heap", read)
        && value(young_spaces, UNITLESS, read)? == 0
        && value(young_max, BYTES, read)? == 0
    {
        // Только схема без поколений: один набор счётчиков всей кучи.
    } else {
        // Serial и Parallel имеют разные ёмкости поколений; их сумма
        // не соответствует MemoryMXBean.heapMemoryUsage.max. Не угадываем.
        return None;
    }
    Some(max_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ops::Range;

    struct Fixture {
        bytes: Vec<u8>,
        big: bool,
        count: i32,
    }

    impl Fixture {
        fn new(big: bool) -> Self {
            let mut this = Self {
                bytes: vec![0; HEADER_SIZE],
                big,
                count: 0,
            };
            this.bytes[..8].copy_from_slice(&[0xca, 0xfe, 0xc0, 0xc0, u8::from(!big), 2, 0, 1]);
            this.int(24, HEADER_SIZE as i32);
            this
        }

        fn int(&mut self, offset: usize, n: i32) {
            let word = if self.big {
                n.to_be_bytes()
            } else {
                n.to_le_bytes()
            };
            self.bytes[offset..offset + 4].copy_from_slice(&word);
        }

        fn entry(
            &mut self,
            name: &[u8],
            kind: u8,
            units: u8,
            variability: u8,
            data: &[u8],
        ) -> Range<usize> {
            let offset = self.bytes.len();
            let start = (ENTRY_SIZE + name.len() + 1).next_multiple_of(8);
            let len = (start + data.len()).next_multiple_of(8);
            self.bytes.resize(offset + len, 0);
            self.int(offset, len as i32);
            self.int(offset + 4, ENTRY_SIZE as i32);
            self.int(offset + 8, if kind == b'B' { data.len() as i32 } else { 0 });
            self.bytes[offset + 12..offset + 16].copy_from_slice(&[kind, 0, units, variability]);
            self.int(offset + 16, start as i32);
            self.bytes[offset + ENTRY_SIZE..offset + ENTRY_SIZE + name.len()].copy_from_slice(name);
            let value = offset + start..offset + start + data.len();
            self.bytes[value.clone()].copy_from_slice(data);
            self.count += 1;
            self.int(28, self.count);
            self.int(8, self.bytes.len() as i32);
            value
        }

        fn label(&mut self, name: usize, value: &[u8]) {
            assert_eq!(value.last(), Some(&0));
            self.entry(NAMES[name], b'B', STRING, CONSTANT, value);
        }

        fn value(&mut self, name: usize, units: u8, kind: u8, value: i64) -> Range<usize> {
            let word = if self.big {
                value.to_be_bytes()
            } else {
                value.to_le_bytes()
            };
            self.entry(NAMES[name], b'J', units, kind, &word)
        }

        fn g1(big: bool, young_max: i64, old_max: i64) -> Self {
            let mut f = Self::new(big);
            f.label(0, b"GarbageFirst\0");
            f.value(4, UNITLESS, CONSTANT, 3);
            f.value(5, UNITLESS, CONSTANT, 1);
            f.value(6, BYTES, CONSTANT, young_max);
            f.value(7, BYTES, CONSTANT, old_max);
            f
        }

        fn read(&self, offset: u64, bytes: &mut [u8]) -> Option<()> {
            let offset = usize::try_from(offset).ok()?;
            bytes.copy_from_slice(self.bytes.get(offset..offset.checked_add(bytes.len())?)?);
            Some(())
        }

        fn discover(&self) -> Discovery {
            discover(self.bytes.len() as u64, &mut |offset, bytes| {
                self.read(offset, bytes)
            })
        }
    }

    #[test]
    fn g1_uses_one_max_and_only_allowlisted_values_on_both_byte_orders() {
        for big in [false, true] {
            let mut arena = Fixture::g1(big, 1024 * 1024 + 24, 1024 * 1024 + 8);
            let private = arena.entry(b"sun.rt.jvmArgs", b'B', STRING, CONSTANT, b"private\0");
            let used = arena.entry(b"sun.gc.generation.1.space.0.used", b'J', BYTES, 3, &[0; 8]);
            let mut read = |offset, bytes: &mut [u8]| {
                for forbidden in [&private, &used] {
                    assert!(
                        offset as usize >= forbidden.end
                            || offset as usize + bytes.len() <= forbidden.start,
                        "значение нерелевантного счётчика прочитано"
                    );
                }
                arena.read(offset, bytes)
            };
            assert_eq!(
                discover(arena.bytes.len() as u64, &mut read),
                Discovery::Complete(Some(1024 * 1024 + 8))
            );
        }
        assert_eq!(
            Fixture::g1(false, 8192, 4096).discover(),
            Discovery::Complete(None)
        );
    }

    #[test]
    fn confirmed_zgc_non_generational_shenandoah_and_unknown_gc() {
        let mut gen_z = Fixture::new(false);
        gen_z.label(1, b"ZGC minor collection pauses\0");
        gen_z.label(3, b"ZGC major collection pauses\0");
        for (key, units, value) in [
            (4, UNITLESS, 1),
            (5, UNITLESS, 1),
            (6, BYTES, 4096),
            (7, BYTES, 4096),
        ] {
            gen_z.value(key, units, CONSTANT, value);
        }
        assert_eq!(gen_z.discover(), Discovery::Complete(Some(4096)));

        let mut z = Fixture::new(false);
        z.label(3, b"Z concurrent cycle pauses\0");
        z.value(5, UNITLESS, CONSTANT, 1);
        z.value(7, BYTES, CONSTANT, 4096);
        assert_eq!(z.discover(), Discovery::Complete(Some(4096)));

        let mut s = Fixture::new(false);
        s.label(1, b"Shenandoah partial\0");
        s.label(2, b"Shenandoah full\0");
        s.label(8, b"Young\0");
        s.label(9, b"Heap\0");
        for (key, units, value) in [
            (4, UNITLESS, 0),
            (5, UNITLESS, 1),
            (6, BYTES, 0),
            (7, BYTES, 8192),
        ] {
            s.value(key, units, CONSTANT, value);
        }
        assert_eq!(s.discover(), Discovery::Complete(Some(8192)));

        for label in [b"Copy:MSC\0".as_slice(), b"ParScav:MSC\0", b"unverified\0"] {
            let mut a = Fixture::new(false);
            a.label(0, label);
            for (key, units, value) in [
                (4, UNITLESS, 3),
                (5, UNITLESS, 1),
                (6, BYTES, 4096),
                (7, BYTES, 8192),
            ] {
                a.value(key, units, CONSTANT, value);
            }
            assert_eq!(a.discover(), Discovery::Complete(None));
        }
    }

    #[test]
    fn stable_malformed_and_unsupported_are_not_pending() {
        for (offset, bad_word) in [
            (12, 1),
            (24, 16),
            (28, 1025),
            (32, -1),
            (36, 1),
            (48, i32::MAX),
        ] {
            let mut a = Fixture::g1(false, 4096, 4096);
            a.int(offset, bad_word);
            assert_eq!(a.discover(), Discovery::Complete(None), "offset {offset}");
        }
        let mut dup = Fixture::g1(false, 4096, 4096);
        dup.value(7, BYTES, CONSTANT, 8192);
        assert_eq!(dup.discover(), Discovery::Complete(None));
        let mut truncated = Fixture::g1(false, 4096, 4096);
        truncated.bytes.pop();
        assert_eq!(truncated.discover(), Discovery::Complete(None));
        assert_eq!(
            discover(ARENA_LIMIT + 1, &mut |_, _| panic!("превышение лимита")),
            Discovery::Complete(None)
        );
    }

    #[test]
    fn unpublished_changing_and_temporarily_unreadable_headers_are_pending() {
        let mut a = Fixture::g1(false, 4096, 4096);
        a.bytes[7] = 0;
        assert_eq!(a.discover(), Discovery::Pending);
        a.bytes[7] = 1;
        let mut headers = 0;
        let mut read = |offset, bytes: &mut [u8]| {
            a.read(offset, bytes)?;
            if offset == 0 {
                headers += 1;
                if headers > 1 {
                    bytes[16] ^= 1;
                }
            }
            Some(())
        };
        assert_eq!(
            discover(a.bytes.len() as u64, &mut read),
            Discovery::Pending
        );
        assert_eq!(
            discover(a.bytes.len() as u64, &mut |_, _| None),
            Discovery::Pending
        );
    }
}
