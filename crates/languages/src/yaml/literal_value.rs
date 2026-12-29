//! Доказательство роли строкового значения в уже построенном CST.

use std::ops::Range;

use tree_sitter::Node;

use crate::color_preview::MAX_VALUE_BYTES;

pub(crate) const MAX_ANCESTORS: usize = 32;
const MAX_WRAPPER_CHILDREN: u32 = 32;

/// Точный диапазон самостоятельного литерала. Для YAML-блока храним одно
/// доказательство на весь CST-узел, не материализуя содержимое и строки.
/// Ошибка в другой блочной паре не лишает этот литерал его роли,
/// однако узлы восстановления не становятся источником диапазонов.
pub(crate) fn range(node: Node<'_>, source: &str) -> Option<Range<usize>> {
    if node.kind() == "block_scalar" {
        let block = node.parent()?;
        // Исключаем тегированные/якорные блоки, сложные ключи и восстановление.
        if node.has_error()
            || node.is_missing()
            || block.kind() != "block_node"
            || block.has_error()
            || block.named_child_count() != 1
            || block.byte_range() != node.byte_range()
        {
            return None;
        }
        return value_path(block).then(|| node.byte_range());
    }
    match node.kind() {
        "single_quote_scalar" | "double_quote_scalar" => {}
        "plain_scalar"
            if node.named_child_count() == 1 && node.named_child(0)?.kind() == "string_scalar" => {}
        _ => return None,
    }
    standalone_range(node, source, false)
}

/// Только прямой однострочный элемент: поле объекта внутри списка и
/// строки многострочного блока не получают общую подложку со списком.
pub(crate) fn list_start(node: Node<'_>) -> Option<usize> {
    if node.kind() == "block_scalar" {
        return None;
    }
    let owner = node.parent()?.parent()?;
    match owner.kind() {
        "block_sequence_item" => owner
            .parent()
            .filter(|list| list.kind() == "block_sequence"),
        "flow_sequence" => Some(owner),
        _ => None,
    }
    .map(|list| list.start_byte())
}

/// Числовая роль уже подтверждена типом полного токена подсветки.
/// Проверяем ту же грамматическую цепочку значения, не требуя полного индекса
/// структурного выделения. Корневой скаляр также является числом.
pub(super) fn numeric_range(node: Node<'_>, source: &str) -> Option<Range<usize>> {
    if node.kind() != "plain_scalar" {
        return None;
    }
    standalone_range(node, source, true)
}

fn standalone_range(node: Node<'_>, source: &str, root_scalar: bool) -> Option<Range<usize>> {
    let range = node.byte_range();
    if node.has_error()
        || node.is_missing()
        || range.is_empty()
        || range.len() > MAX_VALUE_BYTES
        || node.start_position().row != node.end_position().row
        || source.get(range.clone())?.contains(['\r', '\n'])
    {
        return None;
    }
    let flow = node.parent()?;
    // Тег, якорь или alias не являются самостоятельным литералом.
    if flow.kind() != "flow_node"
        || flow.has_error()
        || flow.byte_range() != range
        || flow.named_child_count() != 1
    {
        return None;
    }
    let owner = flow.parent()?;
    if !(matches!(
        owner.kind(),
        "block_mapping_pair" | "flow_pair" | "block_sequence_item" | "flow_sequence"
    ) || root_scalar && owner.kind() == "document")
        || owner.has_error()
    {
        return None;
    }
    value_path(flow).then_some(range)
}

/// У обёртки/пары с ошибкой допускаем только ошибку внутри уже
/// проверяемой дочерней коллекции. Пропущенный разделитель, ошибочный
/// ключ или другой соседний узел здесь делают роль неопределённой.
fn wrapper_path(parent: Node<'_>, child: Node<'_>) -> bool {
    !parent.has_error()
        || child.has_error()
            && parent.child_count() <= MAX_WRAPPER_CHILDREN
            && parent
                .children(&mut parent.walk())
                .all(|sibling| sibling == child || !sibling.has_error() && !sibling.is_missing())
}

fn value_path(mut child: Node<'_>) -> bool {
    for _ in 0..MAX_ANCESTORS {
        let Some(parent) = child.parent() else {
            return child.kind() == "stream" && !child.is_error();
        };
        if parent.is_error() || parent.is_missing() {
            return false;
        }
        let proven = match parent.kind() {
            // Поле value, а не внешний вид двоеточия, исключает и сложные,
            // и неявные ключи на любом уровне вложенности.
            "block_mapping_pair" | "flow_pair" => {
                parent.child_by_field_name("value") == Some(child) && wrapper_path(parent, child)
            }
            "block_sequence_item" => {
                matches!(child.kind(), "flow_node" | "block_node") && wrapper_path(parent, child)
            }
            // Независимые блочные элементы могут оставаться корректными
            // при ошибке в другом элементе той же коллекции.
            "block_mapping" => child.kind() == "block_mapping_pair",
            "block_sequence" => child.kind() == "block_sequence_item",
            // Незавершённый flow-список/объект не подтверждает границы
            // своих элементов. У flow_mapping bare flow_node — ключ.
            "flow_sequence" => {
                !parent.has_error() && matches!(child.kind(), "flow_node" | "flow_pair")
            }
            "flow_mapping" => !parent.has_error() && child.kind() == "flow_pair",
            "block_node" => {
                matches!(child.kind(), "block_mapping" | "block_sequence")
                    && wrapper_path(parent, child)
            }
            "flow_node" => {
                !parent.has_error() && matches!(child.kind(), "flow_mapping" | "flow_sequence")
            }
            "document" => {
                matches!(child.kind(), "flow_node" | "block_node") && wrapper_path(parent, child)
            }
            "stream" => child.kind() == "document",
            _ => false,
        };
        if !proven {
            return false;
        }
        child = parent;
    }
    // Не делаем вывод о роли, пока не проверены все предки.
    false
}
