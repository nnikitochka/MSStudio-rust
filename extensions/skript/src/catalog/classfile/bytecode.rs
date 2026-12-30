//! Декодируем границы инструкций и константы, но не исполняем JVM-код.

use super::reader::{Member, Pool};

#[derive(Clone, Copy)]
pub(super) struct Op {
    pub(super) code: u8,
    operand: u16,
}

impl Op {
    pub(super) fn int(self, pool: &Pool<'_>) -> Option<i32> {
        match self.code {
            0x02..=0x08 => Some(i32::from(self.code) - 3),
            0x10 => Some(i32::from(self.operand as u8 as i8)),
            0x11 => Some(i32::from(self.operand as i16)),
            0x12 | 0x13 => pool.integer(self.operand),
            _ => None,
        }
    }

    pub(super) fn constant(self) -> Option<u16> {
        matches!(self.code, 0x12 | 0x13).then_some(self.operand)
    }

    pub(super) fn reference(self) -> u16 {
        self.operand
    }

    pub(super) fn invoke<'a>(self, pool: &Pool<'a>) -> Option<Member<'a>> {
        if !(0xb6..=0xb9).contains(&self.code) {
            return None;
        }
        let member = pool.member(self.operand)?;
        matches!(member.tag, 10 | 11).then_some(member)
    }

    pub(super) fn field<'a>(self, pool: &Pool<'a>) -> Option<Member<'a>> {
        let member = pool.member(self.operand)?;
        (self.code == 0xb2 && member.tag == 9).then_some(member)
    }

    pub(super) fn control_flow(self) -> bool {
        matches!(self.code, 0x99..=0xab | 0xbf | 0xc6..=0xc9)
    }
}

pub(super) fn decode(bytes: &[u8]) -> Option<Vec<Op>> {
    const MAX_CODE_BYTES: usize = 65535;
    if bytes.is_empty() || bytes.len() > MAX_CODE_BYTES {
        return None;
    }
    let mut ops = Vec::new();
    let mut offset = 0;
    while let Some(&opcode) = bytes.get(offset) {
        let rest = bytes.get(offset + 1..)?;
        let size = match opcode {
            0x10 | 0x12 | 0x15..=0x19 | 0x36..=0x3a | 0xa9 | 0xbc => 1,
            0x11
            | 0x13
            | 0x14
            | 0x84
            | 0x99..=0xa8
            | 0xb2..=0xb8
            | 0xbb
            | 0xbd
            | 0xc0
            | 0xc1
            | 0xc6
            | 0xc7 => 2,
            0xc5 => 3,
            0xb9 | 0xba | 0xc8 | 0xc9 => 4,
            0xaa | 0xab => switch_len(offset, opcode, rest)?,
            0xc4 => match *rest.first()? {
                0x84 => 5,
                0x15..=0x19 | 0x36..=0x3a | 0xa9 => 3,
                _ => return None,
            },
            0x00..=0xc9 => 0,
            _ => return None,
        };
        let operand = match size {
            0 => 0,
            1 => u16::from(*rest.first()?),
            _ => u16::from_be_bytes(rest.get(..2)?.try_into().ok()?),
        };
        ops.push(Op {
            code: opcode,
            operand,
        });
        offset = offset.checked_add(size + 1)?;
        if offset > bytes.len() {
            return None;
        }
    }
    Some(ops)
}

fn switch_len(offset: usize, opcode: u8, rest: &[u8]) -> Option<usize> {
    let padding = (4 - (offset + 1) % 4) % 4;
    let rest = rest.get(padding..)?;
    let operand = |start: usize| {
        Some(i32::from_be_bytes(
            rest.get(start..start + 4)?.try_into().ok()?,
        ))
    };
    match opcode {
        0xaa => {
            let low = operand(4)?;
            let high = operand(8)?;
            let count = usize::try_from(i64::from(high) - i64::from(low) + 1).ok()?;
            padding.checked_add(12)?.checked_add(count.checked_mul(4)?)
        }
        0xab => {
            let count = usize::try_from(operand(4)?).ok()?;
            padding.checked_add(8)?.checked_add(count.checked_mul(8)?)
        }
        _ => None,
    }
}
