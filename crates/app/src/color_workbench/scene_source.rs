//! Проекция исходника для сцены: не изменяет сохраняемый или экспортируемый документ.
use super::gradient_edit::EffectRange;

const LORE_DEFAULTS: &str = "<italic>";

pub(super) fn project(
    source: &str,
    lore: bool,
    effect: Option<&EffectRange>,
) -> Option<(String, Option<EffectRange>)> {
    if !lore && !source.contains("\\n") {
        return None;
    }
    let mut output = String::with_capacity(source.len());
    if lore {
        output.push_str(LORE_DEFAULTS);
    }
    // Границы эффекта предварительно проверены: они не рассекают тег,
    // экранированную пару или графему (в том числе CRLF).
    let mut start = 0;
    let effect = effect.map(|effect| {
        effect.map_ordered(|end| {
            append(&mut output, &source[start..end], lore);
            start = end;
            output.len()
        })
    });
    append(&mut output, &source[start..], lore);
    Some((output, effect))
}

fn append(output: &mut String, mut rest: &str, lore: bool) {
    while !rest.is_empty() {
        if rest.starts_with(r"\\") || rest.starts_with(r"\<") {
            output.push_str(&rest[..2]);
            rest = &rest[2..];
        } else if let Some(len) = msstudio_editor::text_colors::minimessage_tag_len(rest) {
            output.push_str(&rest[..len]);
            rest = &rest[len..];
        } else if rest.starts_with(r"\n") || rest.starts_with('\n') {
            rest = &rest[if rest.starts_with('\n') { 1 } else { 2 }..];
            if lore {
                output.push_str("<reset>");
            }
            output.push('\n');
            if lore {
                output.push_str(LORE_DEFAULTS);
            }
        } else {
            let ch = rest.chars().next().expect("непустая строка");
            rest = &rest[ch.len_utf8()..];
            if ch != '\r' || !rest.starts_with('\n') {
                output.push(ch);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaped_opening_bracket_does_not_hide_line_breaks_but_real_tag_arguments_do() {
        let source = r"\<hover:'A\nB'> <hover:show_text:'X\nY'>Z</hover>";
        let (projected, _) = project(source, false, None).unwrap();
        assert_eq!(
            projected,
            "\\<hover:'A\nB'> <hover:show_text:'X\\nY'>Z</hover>"
        );
    }

    #[test]
    fn preserves_every_gradient_exclusion_across_lore_newlines_and_unicode() {
        let chunk = "Ж😀\\nX\r\n";
        let source = chunk.repeat(32);
        let mut effect = EffectRange::all(source.len());
        let positions: Vec<_> = source
            .match_indices('X')
            .map(|(at, _)| at..at + 1)
            .collect();
        for range in &positions {
            assert!(effect.exclude(range.clone()));
        }
        let (projected, remapped) = project(&source, true, Some(&effect)).unwrap();
        let remapped = remapped.unwrap();
        assert_eq!(remapped.range, LORE_DEFAULTS.len()..projected.len());
        let expected = format!(
            "{LORE_DEFAULTS}{}",
            "Ж😀<reset>\n<italic>X<reset>\n<italic>".repeat(32)
        );
        assert_eq!(projected, expected);
        let mut ranges = remapped.ranges().into_iter();
        for _ in positions {
            ranges.next().unwrap();
            assert_eq!(&projected[ranges.next().unwrap()], "X");
        }
    }
}
