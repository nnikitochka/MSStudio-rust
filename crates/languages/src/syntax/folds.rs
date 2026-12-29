//! Fold descriptors gathered during the existing Tree-sitter structure walk.
//! No second parser, raw brace guessing or PSI-style retained tree.
use std::{ops::Range, sync::Arc};

use crate::folding::{
    CollectionStyle, FoldBuilder, FoldIndex, FoldKind, FoldLabel, excerpt,
    regions::{CommentSyntax, CustomRegions},
};
use tree_sitter::Node;

#[derive(Clone, Copy)]
pub(crate) enum FoldLanguage {
    Yaml,
    Json,
    Toml,
}

pub(super) struct Collector {
    language: FoldLanguage,
    builder: FoldBuilder,
    custom: CustomRegions,
    comments: Option<CommentRun>,
    multi_yaml: bool,
}
struct CommentRun {
    range: Range<usize>,
    count: usize,
    column: usize,
    parent: Option<usize>,
}

impl Collector {
    pub(super) fn new(language: FoldLanguage, root: Node<'_>) -> Self {
        let multi_yaml = matches!(language, FoldLanguage::Yaml)
            && root
                .named_children(&mut root.walk())
                .filter(|node| node.kind() == "document")
                .take(2)
                .count()
                > 1;
        Self {
            language,
            builder: FoldBuilder::default(),
            custom: CustomRegions::default(),
            comments: None,
            multi_yaml,
        }
    }

    pub(super) fn visit(&mut self, source: &str, node: Node<'_>) {
        if node.kind() == "comment" {
            self.comment(source, node);
            return;
        }
        match self.language {
            FoldLanguage::Yaml => self.yaml(source, node),
            FoldLanguage::Json => self.json(node),
            FoldLanguage::Toml => self.toml(source, node),
        }
    }

    /// Не соединяем комментарии и пользовательские регионы через участок,
    /// для которого границы синтаксических узлов не доказаны.
    pub(super) fn interrupt(&mut self) {
        self.flush_comments();
        self.custom.interrupt();
    }

    pub(super) fn finish(mut self, source: &str) -> FoldIndex {
        self.flush_comments();
        self.builder.finish(source)
    }

    fn yaml(&mut self, source: &str, node: Node<'_>) {
        use CollectionStyle::*;
        match node.kind() {
            "document" if self.multi_yaml => self.builder.push(
                node.byte_range(),
                FoldKind::Document,
                FoldLabel::Fixed("---"),
            ),
            "block_mapping_pair" | "flow_pair" | "block_sequence_item" => {
                let value = if node.kind() == "block_sequence_item" {
                    node.named_children(&mut node.walk())
                        .find(|node| matches!(node.kind(), "block_node" | "flow_node"))
                } else {
                    node.child_by_field_name("value")
                };
                let Some(value) = value.and_then(compound) else {
                    return;
                };
                // Scalar key/value pairs are not fold regions. Do not allocate
                // a prefix for every ordinary scalar in a large YAML config.
                let prefix = if node.kind() == "block_sequence_item" {
                    Arc::from("- ")
                } else {
                    let Some(key) = node
                        .child_by_field_name("key")
                        .and_then(|node| source.get(node.byte_range()))
                    else {
                        return;
                    };
                    let key = key
                        .strip_prefix('"')
                        .and_then(|key| key.strip_suffix('"'))
                        .or_else(|| {
                            key.strip_prefix('\'')
                                .and_then(|key| key.strip_suffix('\''))
                        })
                        .unwrap_or(key);
                    format!("{}: ", excerpt(key, 20, 9)).into()
                };
                let (style, kind, count) = match value.kind() {
                    "block_mapping" => (
                        YamlMapping,
                        FoldKind::Object,
                        children(value, |n| n.kind() == "block_mapping_pair"),
                    ),
                    "flow_mapping" => (
                        YamlMapping,
                        FoldKind::Object,
                        children(value, |n| matches!(n.kind(), "flow_pair" | "flow_node")),
                    ),
                    "block_sequence" => (
                        YamlBlockSequence,
                        FoldKind::Array,
                        children(value, |n| n.kind() == "block_sequence_item"),
                    ),
                    "flow_sequence" => (
                        YamlFlowSequence,
                        FoldKind::Array,
                        children(value, |n| matches!(n.kind(), "flow_pair" | "flow_node")),
                    ),
                    _ => return,
                };
                if multiline(node) {
                    self.builder.push_sticky(node.byte_range());
                }
                self.builder.push(
                    node.byte_range(),
                    kind,
                    FoldLabel::Collection {
                        style,
                        count,
                        prefix: Some(prefix),
                    },
                );
            }
            "flow_node"
                if multiline(node)
                    && node
                        .parent()
                        .is_some_and(|parent| parent.kind() == "flow_sequence")
                    && compound(node).is_some() =>
            {
                self.builder.push_sticky(node.byte_range());
            }
            "block_scalar" | "plain_scalar" | "single_quote_scalar" | "double_quote_scalar"
                if multiline(node) =>
            {
                if let Some(text) = source.get(node.byte_range()) {
                    // The existing parser exposes source, not a decoded YAML
                    // semantic scalar. Use a bounded source excerpt, skipping
                    // the block indicator, without interpreting escapes/tags.
                    let text = if node.kind() == "block_scalar" {
                        text.split_once('\n').map_or(text, |(_, body)| body.trim())
                    } else {
                        text
                    };
                    let label = if text.is_empty() {
                        FoldLabel::Fixed("...")
                    } else {
                        FoldLabel::Text(excerpt(text, 20, 9))
                    };
                    self.builder
                        .push(node.byte_range(), FoldKind::Scalar, label);
                }
            }
            _ => {}
        }
    }

    fn json(&mut self, node: Node<'_>) {
        if !multiline(node) {
            return;
        }
        let (kind, style, count) = match node.kind() {
            "object" => (
                FoldKind::Object,
                CollectionStyle::JsonObject,
                children(node, |child| child.kind() == "pair"),
            ),
            "array" => (
                FoldKind::Array,
                CollectionStyle::JsonArray,
                children(node, |child| child.kind() != "comment"),
            ),
            _ => return,
        };
        if let Some(parent) = node.parent() {
            match parent.kind() {
                "pair"
                    if !parent.has_error() && parent.child_by_field_name("value") == Some(node) =>
                {
                    self.builder.push_sticky(parent.byte_range())
                }
                "array" => self.builder.push_sticky(node.byte_range()),
                _ => {} // Корневой объект/массив не является заголовком группы.
            }
        }
        self.builder.push(
            node.byte_range(),
            kind,
            FoldLabel::Collection {
                style,
                count,
                prefix: None,
            },
        );
    }

    fn toml(&mut self, source: &str, node: Node<'_>) {
        match node.kind() {
            "array" | "inline_table" => {
                let (kind, label) = if node.kind() == "array" {
                    (FoldKind::Array, "[...]")
                } else {
                    (FoldKind::Object, "{...}")
                };
                if children(node, |child| child.kind() != "comment") > 0 {
                    self.builder
                        .push(node.byte_range(), kind, FoldLabel::Fixed(label));
                    if multiline(node)
                        && let Some(parent) = node.parent()
                    {
                        match parent.kind() {
                            "pair" if !parent.has_error() => {
                                self.builder.push_sticky(parent.byte_range())
                            }
                            "array" => self.builder.push_sticky(node.byte_range()),
                            _ => {}
                        }
                    }
                }
            }
            "table" | "table_array_element" => {
                let end_marker = if node.kind() == "table" { "]" } else { "]]" };
                let mut start = None;
                let mut last_pair = None;
                for child in node.children(&mut node.walk()) {
                    if child.kind() == end_marker {
                        start = Some(child.end_byte());
                    }
                    if child.kind() == "pair" {
                        last_pair = Some(child.end_byte());
                    }
                }
                if let (Some(start), Some(end)) = (start, last_pair)
                    && let Some(body) = source.get(start..end)
                {
                    let end = start + body.trim_end_matches(['\r', '\n', ' ', '\t']).len();
                    self.builder.push_sticky(node.start_byte()..end);
                    self.builder
                        .push(start..end, FoldKind::Table, FoldLabel::Fixed("{...}"));
                }
            }
            _ => {}
        }
    }

    fn comment(&mut self, source: &str, node: Node<'_>) {
        let range = node.byte_range();
        let Some(text) = source.get(range.clone()) else {
            return;
        };
        let custom = match self.language {
            FoldLanguage::Yaml | FoldLanguage::Toml => self.custom.comment(
                source,
                range.clone(),
                CommentSyntax::Hash,
                &mut self.builder,
            ),
            FoldLanguage::Json => false,
        };
        if custom {
            self.flush_comments();
            return;
        }
        if matches!(self.language, FoldLanguage::Json)
            && text.starts_with("/*")
            && text.ends_with("*/")
        {
            self.flush_comments();
            self.builder
                .push(range, FoldKind::Comment, FoldLabel::Fixed("/*...*/"));
            return;
        }
        if !matches!(self.language, FoldLanguage::Yaml | FoldLanguage::Json) {
            return;
        }
        let start = range.start;
        let parent = node.parent().map(|n| n.id());
        let column = node.start_position().column;
        let joins = self.comments.as_ref().is_some_and(|run| {
            run.column == column
                && run.parent == parent
                && source.get(run.range.end..start).is_some_and(|gap| {
                    gap.chars().all(char::is_whitespace)
                        && gap.bytes().filter(|&b| b == b'\n').count() == 1
                })
        });
        if joins {
            let run = self.comments.as_mut().expect("joined run");
            run.range.end = range.end;
            run.count += 1;
        } else {
            self.flush_comments();
            self.comments = Some(CommentRun {
                range,
                count: 1,
                column,
                parent,
            });
        }
    }

    fn flush_comments(&mut self) {
        if let Some(run) = self.comments.take() {
            let (minimum, label) = match self.language {
                FoldLanguage::Yaml => (3, "# ..."),
                FoldLanguage::Json => (2, "//..."),
                FoldLanguage::Toml => return,
            };
            if run.count >= minimum {
                self.builder
                    .push(run.range, FoldKind::Comment, FoldLabel::Fixed(label));
            }
        }
    }
}

fn children(node: Node<'_>, matches: impl Fn(Node<'_>) -> bool) -> u32 {
    node.named_children(&mut node.walk())
        .filter(|&node| matches(node))
        .count() as u32
}
fn multiline(node: Node<'_>) -> bool {
    node.start_position().row < node.end_position().row
}
fn compound(node: Node<'_>) -> Option<Node<'_>> {
    let is_compound = |node: Node<'_>| {
        matches!(
            node.kind(),
            "block_mapping" | "flow_mapping" | "block_sequence" | "flow_sequence"
        )
    };
    if is_compound(node) {
        Some(node)
    } else {
        node.named_children(&mut node.walk())
            .find(|&node| is_compound(node))
    }
}
