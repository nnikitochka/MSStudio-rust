//! Представимые Unicode-алфавиты. Неизвестные символы остаются исходными.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnicodeStyle {
    #[default]
    Default,
    Small,
    Circled,
    NegativeCircled,
    Squared,
    NegativeSquared,
    Brackets,
    FullWidth,
    Inverse,
    Math,
    MathBold,
    MathItalic,
    MathBoldItalic,
    MathScript,
    MathBoldScript,
    MathBoldFraktur,
    MathDoubleStruck,
    MathMonospace,
    Outlined,
    Scribble,
    BigScribble,
    Subscript,
    Superscript,
    RegionalIndicator,
    Combining,
}

impl UnicodeStyle {
    pub const ALL: [Self; 25] = [
        Self::Default,
        Self::Small,
        Self::Circled,
        Self::NegativeCircled,
        Self::Squared,
        Self::NegativeSquared,
        Self::Brackets,
        Self::FullWidth,
        Self::Inverse,
        Self::Math,
        Self::MathBold,
        Self::MathItalic,
        Self::MathBoldItalic,
        Self::MathScript,
        Self::MathBoldScript,
        Self::MathBoldFraktur,
        Self::MathDoubleStruck,
        Self::MathMonospace,
        Self::Outlined,
        Self::Scribble,
        Self::BigScribble,
        Self::Subscript,
        Self::Superscript,
        Self::RegionalIndicator,
        Self::Combining,
    ];

    pub(super) fn append(self, target: &mut String, text: &str) {
        for ch in text.chars() {
            target.push(self.map(ch));
            if ch.is_ascii_alphanumeric()
                && let Some(mark) = match self {
                    Self::Scribble => Some('\u{0334}'),
                    Self::BigScribble => Some('\u{0336}'),
                    Self::Combining => Some('\u{0332}'),
                    _ => None,
                }
            {
                target.push(mark);
            }
        }
    }

    fn map(self, ch: char) -> char {
        let map = |from: &str, to: &str| {
            from.chars()
                .position(|c| c == ch)
                .and_then(|i| to.chars().nth(i))
                .filter(|&value| value != ' ')
                .unwrap_or(ch)
        };
        let lower = || ch.to_ascii_lowercase();
        let alphabet = |start_upper: u32, start_lower: u32, start_digit: u32| {
            let code = match ch {
                'A'..='Z' if start_upper != 0 => start_upper + ch as u32 - u32::from(b'A'),
                'a'..='z' if start_lower != 0 => start_lower + ch as u32 - u32::from(b'a'),
                '0'..='9' if start_digit != 0 => start_digit + ch as u32 - u32::from(b'0'),
                _ => return ch,
            };
            char::from_u32(code).unwrap_or(ch)
        };
        match self {
            Self::Small => {
                let ch = lower();
                "abcdefghijklmnopqrstuvwxyz"
                    .find(ch)
                    .and_then(|i| "ᴀʙᴄᴅᴇꜰɢʜɪᴊᴋʟᴍɴᴏᴘǫʀꜱᴛᴜᴠᴡxʏᴢ".chars().nth(i))
                    .unwrap_or(ch)
            }
            Self::Circled => {
                if ch == '0' {
                    '⓪'
                } else if ch.is_ascii_digit() {
                    char::from_u32(0x2460 + ch as u32 - u32::from(b'1')).unwrap_or(ch)
                } else {
                    alphabet(0x24b6, 0x24d0, 0)
                }
            }
            Self::NegativeCircled => {
                if ch == '0' {
                    '⓿'
                } else if ch.is_ascii_digit() {
                    char::from_u32(0x2776 + ch as u32 - u32::from(b'1')).unwrap_or(ch)
                } else {
                    alphabet(0x1f150, 0x1f150, 0)
                }
            }
            Self::Squared => alphabet(0x1f130, 0x1f130, 0),
            Self::NegativeSquared => alphabet(0x1f170, 0x1f170, 0),
            Self::Brackets => {
                if ch.is_ascii_digit() && ch != '0' {
                    char::from_u32(0x2474 + ch as u32 - u32::from(b'1')).unwrap_or(ch)
                } else {
                    alphabet(0x1f110, 0x249c, 0)
                }
            }
            Self::FullWidth if ('!'..='~').contains(&ch) => {
                char::from_u32(ch as u32 + 0xfee0).unwrap_or(ch)
            }
            Self::Inverse => map(
                "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789?!.,",
                "ɐqɔpǝɟƃɥᴉɾʞlɯuodbɹsʇnʌʍxʎz∀𐐒Ɔ◖ƎℲפHIſ⋊˥WNOԀΌᴚS⊥∩ΛMX⅄Z0ƖᄅƐㄣϛ9ㄥ86¿¡˙'",
            ),
            Self::Math => alphabet(0x1d5a0, 0x1d5ba, 0x1d7e2),
            Self::MathBold => alphabet(0x1d5d4, 0x1d5ee, 0x1d7ec),
            Self::MathItalic => alphabet(0x1d608, 0x1d622, 0),
            Self::MathBoldItalic => alphabet(0x1d63c, 0x1d656, 0),
            Self::MathScript => {
                let special = map("BEFHMReglo", "ℬℰℱℋℳℛℯℊℓℴ");
                if special == ch {
                    alphabet(0x1d49c, 0x1d4b6, 0)
                } else {
                    special
                }
            }
            Self::MathBoldScript => alphabet(0x1d4d0, 0x1d4ea, 0),
            Self::MathBoldFraktur => alphabet(0x1d56c, 0x1d586, 0),
            Self::MathDoubleStruck => {
                let special = map("CHNPQRZ", "ℂℍℕℙℚℝℤ");
                if special == ch {
                    alphabet(0x1d538, 0x1d552, 0x1d7d8)
                } else {
                    special
                }
            }
            Self::MathMonospace => alphabet(0x1d670, 0x1d68a, 0x1d7f6),
            Self::Outlined => alphabet(0x1ccd6, 0x1ccd6, 0),
            Self::Subscript => map(
                "0123456789+-=()aehijklmnoprstuvx",
                "₀₁₂₃₄₅₆₇₈₉₊₋₌₍₎ₐₑₕᵢⱼₖₗₘₙₒₚᵣₛₜᵤᵥₓ",
            ),
            Self::Superscript => map(
                "0123456789+-=()abcdefghijklmnopqrstuvwxyz",
                "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁼⁽⁾ᵃᵇᶜᵈᵉᶠᵍʰⁱʲᵏˡᵐⁿᵒᵖ ʳˢᵗᵘᵛʷˣʸᶻ",
            ),
            Self::RegionalIndicator => alphabet(0x1f1e6, 0x1f1e6, 0),
            _ => ch,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transformation_leaves_unmapped_unicode_and_clusters_in_agreement() {
        let mut decorated = String::new();
        UnicodeStyle::MathDoubleStruck.append(&mut decorated, "C5 я👨‍👧");
        assert_eq!(decorated, "ℂ𝟝 я👨‍👧");
        decorated.clear();
        UnicodeStyle::Combining.append(&mut decorated, "ab Я");
        assert_eq!(decorated, "a\u{0332}b\u{0332} Я");
    }
}
