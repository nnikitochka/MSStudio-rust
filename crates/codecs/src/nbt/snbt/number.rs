//! Числовые литералы Java SNBT: тип и диапазон проверяются до двоичной записи.
use super::super::TagKind;
use super::NbtSnbtError;

#[derive(Clone, Copy)]
pub(super) enum Number {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
}

impl Number {
    pub(super) fn kind(self) -> TagKind {
        match self {
            Self::Byte(_) => TagKind::Byte,
            Self::Short(_) => TagKind::Short,
            Self::Int(_) => TagKind::Int,
            Self::Long(_) => TagKind::Long,
            Self::Float(_) => TagKind::Float,
            Self::Double(_) => TagKind::Double,
        }
    }

    pub(super) fn bytes(self) -> ([u8; 8], usize) {
        let mut bytes = [0; 8];
        let count = match self {
            Self::Byte(value) => {
                bytes[0] = value as u8;
                1
            }
            Self::Short(value) => {
                bytes[..2].copy_from_slice(&value.to_be_bytes());
                2
            }
            Self::Int(value) => {
                bytes[..4].copy_from_slice(&value.to_be_bytes());
                4
            }
            Self::Long(value) => {
                bytes = value.to_be_bytes();
                8
            }
            Self::Float(value) => {
                bytes[..4].copy_from_slice(&value.to_be_bytes());
                4
            }
            Self::Double(value) => {
                bytes = value.to_be_bytes();
                8
            }
        };
        (bytes, count)
    }

    pub(super) fn array_element(self, element: TagKind, at: usize) -> Result<Self, NbtSnbtError> {
        match (element, self) {
            (TagKind::Byte, Self::Byte(_))
            | (TagKind::Int, Self::Int(_))
            | (TagKind::Long, Self::Long(_)) => Ok(self),
            (TagKind::Int, Self::Byte(value)) => Ok(Self::Int(i32::from(value))),
            (TagKind::Int, Self::Short(value)) => Ok(Self::Int(i32::from(value))),
            (TagKind::Long, Self::Byte(value)) => Ok(Self::Long(i64::from(value))),
            (TagKind::Long, Self::Short(value)) => Ok(Self::Long(i64::from(value))),
            (TagKind::Long, Self::Int(value)) => Ok(Self::Long(i64::from(value))),
            _ => Err(NbtSnbtError::MixedList(at)),
        }
    }
}

pub(super) fn starts_number(byte: u8) -> bool {
    matches!(byte, b'0'..=b'9' | b'+' | b'-' | b'.')
}

pub(super) fn parse(text: &str, at: usize, array: Option<TagKind>) -> Result<Number, NbtSnbtError> {
    let bad = NbtSnbtError::InvalidNumber(at);
    let bytes = text.as_bytes();
    let mut position = 0;
    let sign = match bytes.first() {
        Some(b'+') => {
            position = 1;
            Sign::Positive
        }
        Some(b'-') => {
            position = 1;
            Sign::Negative
        }
        _ => Sign::None,
    };
    let digit_start = position;
    let radix = match bytes.get(position..position + 2) {
        Some(b"0x" | b"0X") => 16,
        Some(b"0b" | b"0B")
            if bytes
                .get(position + 2)
                .is_some_and(|b| matches!(b, b'0' | b'1')) =>
        {
            2
        }
        _ => 10,
    };
    if radix != 10 {
        position += 2;
    }
    let start = position;
    position = digit_run(bytes, position, radix, at)?;
    let whole_end = position;
    let dot = radix == 10 && bytes.get(position) == Some(&b'.');
    if dot {
        position += 1;
        position = digit_run(bytes, position, 10, at)?;
    }
    if whole_end == start && (!dot || position == whole_end + 1) {
        return Err(bad);
    }
    let exponent = radix == 10 && matches!(bytes.get(position), Some(b'e' | b'E'));
    if exponent {
        position += 1;
        if matches!(bytes.get(position), Some(b'+' | b'-')) {
            position += 1;
        }
        let exponent_start = position;
        position = digit_run(bytes, position, 10, at)?;
        if position == exponent_start {
            return Err(bad);
        }
    }
    let (body, suffix) = text.split_at(position);
    if radix == 10
        && (dot || exponent || suffix.eq_ignore_ascii_case("f") || suffix.eq_ignore_ascii_case("d"))
    {
        // Один и тот же литерал не должен внезапно менять тип после переноса
        // в массив примитивов. Округление Float выполняется сразу в f32.
        if array.is_some() {
            return Err(NbtSnbtError::MixedList(at));
        }
        let normalized;
        let body = if body.contains('_') {
            normalized = body.replace('_', "");
            normalized.as_str()
        } else {
            body
        };
        let mantissa = body.split(['e', 'E']).next().expect("мантисса литерала");
        let nonzero = mantissa.bytes().any(|b| matches!(b, b'1'..=b'9'));
        let integer = (!dot && !exponent)
            .then(|| body.parse::<i64>().ok())
            .flatten();
        return match suffix.as_bytes() {
            [b'f' | b'F'] => body
                .parse::<f32>()
                .ok()
                .filter(|&n| n.is_finite() && (n != 0.0 || !nonzero))
                .filter(|&n| integer.is_none_or(|value| n as i128 == i128::from(value)))
                .map(Number::Float)
                .ok_or(bad),
            [] | [b'd' | b'D'] => body
                .parse::<f64>()
                .ok()
                .filter(|&n| n.is_finite() && (n != 0.0 || !nonzero))
                .filter(|&n| integer.is_none_or(|value| n as i128 == i128::from(value)))
                .map(Number::Double)
                .ok_or(bad),
            _ => Err(bad),
        };
    }
    if radix == 10 && bytes[digit_start] == b'0' && position > digit_start + 1 {
        return Err(bad);
    }
    let (signedness, suffix) = match suffix.as_bytes() {
        [b'u' | b'U', ty] => (Signedness::Unsigned, Some(*ty)),
        [b's' | b'S', ty] => (Signedness::Signed, Some(*ty)),
        [ty] => (Signedness::Default, Some(*ty)),
        [] => (Signedness::Default, None),
        _ => return Err(bad),
    };
    let kind = match suffix {
        Some(b'b' | b'B') => TagKind::Byte,
        Some(b's' | b'S') => TagKind::Short,
        Some(b'i' | b'I') => TagKind::Int,
        Some(b'l' | b'L') => TagKind::Long,
        None => array.unwrap_or(TagKind::Int),
        _ => return Err(bad),
    };
    let magnitude = bytes[start..position]
        .iter()
        .filter(|&&b| b != b'_')
        .try_fold(0u64, |acc, &b| {
            acc.checked_mul(radix as u64)?
                .checked_add(u64::from(digit(b)?))
        })
        .ok_or(bad)?;
    let signed = match signedness {
        Signedness::Signed => true,
        Signedness::Unsigned => false,
        Signedness::Default => radix == 10,
    };
    if !signed && sign == Sign::Negative {
        return Err(bad);
    }
    macro_rules! typed {
        ($signed:ty, $unsigned:ty, $tag:ident) => {{
            let value = if signed {
                let value = if sign == Sign::Negative {
                    -i128::from(magnitude)
                } else {
                    i128::from(magnitude)
                };
                <$signed>::try_from(value).map_err(|_| bad)?
            } else {
                <$unsigned>::try_from(magnitude).map_err(|_| bad)? as $signed
            };
            Number::$tag(value)
        }};
    }
    let number = match kind {
        TagKind::Byte => typed!(i8, u8, Byte),
        TagKind::Short => typed!(i16, u16, Short),
        TagKind::Int => typed!(i32, u32, Int),
        TagKind::Long => typed!(i64, u64, Long),
        _ => return Err(bad),
    };
    array.map_or(Ok(number), |element| number.array_element(element, at))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sign {
    None,
    Positive,
    Negative,
}

enum Signedness {
    Signed,
    Unsigned,
    Default,
}

fn digit(byte: u8) -> Option<u32> {
    match byte {
        b'0'..=b'9' => Some(u32::from(byte - b'0')),
        b'a'..=b'f' => Some(u32::from(byte - b'a') + 10),
        b'A'..=b'F' => Some(u32::from(byte - b'A') + 10),
        _ => None,
    }
}

fn digit_run(bytes: &[u8], mut at: usize, radix: u32, start: usize) -> Result<usize, NbtSnbtError> {
    let valid = |b: u8| digit(b).is_some_and(|d| d < radix);
    let first = at;
    while let Some(&byte) = bytes.get(at) {
        if byte != b'_' && !valid(byte) {
            break;
        }
        at += 1;
    }
    if at > first && (bytes[first] == b'_' || bytes[at - 1] == b'_') {
        return Err(NbtSnbtError::InvalidNumber(start));
    }
    Ok(at)
}
