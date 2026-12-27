//! Перенос доказанно применимой геометрии NBT без синхронного разбора дерева.
use crate::domain::nbt::{NbtJsonAnalysis, NbtJsonHint, TagKind};
use std::{ops::Range, sync::Arc};

// Ограничиваем проверку одного изменённого литерала: в рендер нельзя
// переносить обход длинной строки или повторный разбор всего JSON.
const SCALAR_PROOF_LIMIT: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Number,
    Quoted,
    Literal,
}

fn shape(text: &str) -> Option<Shape> {
    let bytes = text.as_bytes();
    if bytes.len() > SCALAR_PROOF_LIMIT {
        return None;
    }
    if matches!(text, "true" | "false" | "null") {
        return Some(Shape::Literal);
    }
    if !bytes.is_empty()
        && bytes
            .iter()
            .all(|b| matches!(b, b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E'))
    {
        // Даже незавершённое число не может изменить границы соседних
        // значений: среди этих байтов нет кавычек, скобок или разделителей.
        return Some(Shape::Number);
    }
    let interior = text.strip_prefix('"')?.strip_suffix('"')?.as_bytes();
    let mut at = 0;
    while let Some(&byte) = interior.get(at) {
        at += 1;
        match byte {
            b'"' | 0..=0x1f => return None,
            b'\\' => match interior.get(at)? {
                b'u' => {
                    at += 1;
                    let digits = interior.get(at..at + 4)?;
                    if !digits.iter().all(u8::is_ascii_hexdigit) {
                        return None;
                    }
                    at += 4;
                }
                b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => at += 1,
                _ => return None,
            },
            _ => {}
        }
    }
    Some(Shape::Quoted)
}

struct ScalarEdit {
    old: Range<usize>,
    delta: isize,
}

fn scalar_edit(
    hints: &[NbtJsonHint],
    before: &str,
    after: &str,
    prefix: usize,
    previous_scalar: Option<Range<usize>>,
) -> Option<ScalarEdit> {
    // Доказываем, что все изменённые байты заключены в один старый литерал,
    // который остаётся литералом той же формы. Контекст ключей, вложенность
    // и разделители вне этого диапазона тогда совпадают точно.
    let suffix = before.as_bytes()[prefix..]
        .iter()
        .rev()
        .zip(after.as_bytes()[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let end = before.len() - suffix;
    let delta = after.len() as isize - before.len() as isize;
    let n = hints.partition_point(|hint| hint.range.start <= prefix);
    let candidates = previous_scalar
        .iter()
        .chain(hints[..n].iter().rev().map(|hint| &hint.range));
    for old in candidates {
        if old.start > prefix || old.end < end || old.len() > SCALAR_PROOF_LIMIT {
            continue;
        }
        let Some(old_shape) = before.get(old.clone()).and_then(shape) else {
            continue;
        };
        let Some(new_end) = old.end.checked_add_signed(delta) else {
            continue;
        };
        if after.get(old.start..new_end).and_then(shape) == Some(old_shape) {
            return Some(ScalarEdit {
                old: old.clone(),
                delta,
            });
        }
    }
    None
}

pub(super) fn project_paint(
    paint: Arc<NbtJsonAnalysis>,
    before: &str,
    after: &str,
    anchor: &mut Option<Range<usize>>,
) -> Option<Arc<NbtJsonAnalysis>> {
    let prefix = before
        .bytes()
        .zip(after.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    if prefix == before.len() && prefix == after.len() {
        return Some(paint);
    }
    let proven_prefix = |hint: &NbtJsonHint| hint.range.end < prefix;
    if paint.hints.iter().all(proven_prefix) {
        *anchor = None;
        return Some(paint);
    }
    let scalar = scalar_edit(&paint.hints, before, after, prefix, anchor.take());
    *anchor = scalar.as_ref().and_then(|scalar| {
        Some(scalar.old.start..scalar.old.end.checked_add_signed(scalar.delta)?)
    });
    let hints: Vec<_> = paint
        .hints
        .iter()
        .filter_map(|hint| {
            if proven_prefix(hint) {
                // Полное значение плюс следующий неизменившийся байт. Если
                // вставили цифру прямо на границе старого числа, оно не подходит.
                return Some(hint.clone());
            }
            let scalar = scalar.as_ref()?;
            let mut projected = hint.clone();
            if hint.range.start >= scalar.old.end {
                projected.range.start = hint.range.start.checked_add_signed(scalar.delta)?;
                projected.range.end = hint.range.end.checked_add_signed(scalar.delta)?;
            } else if hint.range.end <= scalar.old.start {
                // Значение перед доказанным изменённым литералом.
            } else if hint.range.start < scalar.old.start
                && hint.range.end > scalar.old.end
                && hint.ty.is_some_and(|ty| ty.kind == TagKind::Compound)
            {
                // Тип Compound задаётся неизменившимися фигурными скобками, даже
                // когда его вложенное скалярное значение изменилось.
                projected.range.end = hint.range.end.checked_add_signed(scalar.delta)?;
            } else {
                // Сам изменённый литерал и потенциально зависимый тип массива
                // или списка требуют подтверждения новой семантической ревизией.
                return None;
            }
            Some(projected)
        })
        .collect();
    (!hints.is_empty()).then(|| {
        Arc::new(NbtJsonAnalysis {
            revision: paint.revision,
            hints,
            // Даже если смещение совпадает, варианты выбора принадлежат только
            // точной семантической ревизии, а не перенесённой геометрии.
            unresolved: Vec::new(),
            anchors: Vec::new(),
            limited: false,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::nbt::NbtType;

    fn snapshot(text: &str, values: &[&str]) -> Arc<NbtJsonAnalysis> {
        let mut hints = vec![NbtJsonHint {
            range: 0..text.len(),
            ty: Some(NbtType {
                kind: TagKind::Compound,
                list_element: None,
            }),
            origin: None,
            alternatives: Default::default(),
        }];
        hints.extend(values.iter().map(|value| {
            let at = text.find(value).unwrap();
            NbtJsonHint {
                range: at..at + value.len(),
                ty: Some(NbtType {
                    kind: if value.starts_with('"') {
                        TagKind::String
                    } else {
                        TagKind::Int
                    },
                    list_element: None,
                }),
                origin: None,
                alternatives: Default::default(),
            }
        }));
        Arc::new(NbtJsonAnalysis {
            revision: [0; 32],
            hints,
            unresolved: Vec::new(),
            anchors: Vec::new(),
            limited: false,
        })
    }

    fn values<'a>(paint: &NbtJsonAnalysis, text: &'a str) -> Vec<&'a str> {
        paint
            .hints
            .iter()
            .filter(|hint| hint.ty.is_some_and(|ty| ty.kind == TagKind::Int))
            .map(|hint| &text[hint.range.clone()])
            .collect()
    }

    #[test]
    fn scalar_edit_preserves_both_sides_and_rebases_utf8_string_suffix() {
        let old = r#"{"a": 11, "b": 22, "c": 33}"#;
        let new = r#"{"a": 11, "b": 222222, "c": 33}"#;
        let analysis = snapshot(old, &["11", "22", "33"]);
        let mut anchor = None;
        let unchanged = project_paint(analysis.clone(), old, old, &mut anchor).unwrap();
        assert!(Arc::ptr_eq(&analysis, &unchanged));
        let paint = project_paint(analysis, old, new, &mut anchor).unwrap();
        assert_eq!(paint.hints[0].range, 0..new.len());
        assert_eq!(values(&paint, new), ["11", "33"]);
        // Следующая клавиша до фонового ответа: отсутствующая визуальная
        // метка самого литерала не лишает нас его доказанного диапазона.
        let longer = r#"{"a": 11, "b": 2222222, "c": 33}"#;
        let paint = project_paint(paint, new, longer, &mut anchor).unwrap();
        assert_eq!(paint.hints[0].range, 0..longer.len());
        assert_eq!(values(&paint, longer), ["11", "33"]);
        let shorter = r#"{"a": 11, "b": 222, "c": 33}"#;
        let paint = project_paint(paint, longer, shorter, &mut anchor).unwrap();
        assert_eq!(values(&paint, shorter), ["11", "33"]);
        let broken = r#"{"a": 11, "b": "222, "c": 33}"#;
        let paint = project_paint(paint, shorter, broken, &mut anchor).unwrap();
        assert!(anchor.is_none());
        assert_eq!(values(&paint, broken), ["11"]);

        let old = r#"{"a": 11, "b": "hello", "c": 33}"#;
        let new = r#"{"a": 11, "b": "привет\"!", "c": 33}"#;
        let paint = project_paint(
            snapshot(old, &["11", "\"hello\"", "33"]),
            old,
            new,
            &mut None,
        )
        .unwrap();
        assert_eq!(values(&paint, new), ["11", "33"]);
    }

    #[test]
    fn structural_edit_does_not_guess_changed_suffix_or_extended_number() {
        let old = r#"{"a": 11, "b": 22, "c": 33}"#;
        let new = r#"{"a": 11, "b": "22, "c": 33}"#;
        let paint = project_paint(snapshot(old, &["11", "22", "33"]), old, new, &mut None).unwrap();
        assert_eq!(values(&paint, new), ["11"]);
        let new = r#"{"a": 11, "b": 22.1, "c": 33}"#;
        let paint = project_paint(snapshot(old, &["11", "22", "33"]), old, new, &mut None).unwrap();
        assert_eq!(values(&paint, new), ["11", "33"]);
    }
}
