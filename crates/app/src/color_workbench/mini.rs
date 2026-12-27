//! MiniMessage для локального редактора. Компонентные события сохраняются
//! как данные, но не получают доступа к ОС, серверу и сети.

mod component_json;
mod tag;
use tag::{Tag, parse_tag};

use std::{borrow::Cow, ops::Range, sync::Arc};

use msstudio_editor::{
    color_workbench::{MAX_OUTPUT_BYTES, escape_minimessage, valid_source},
    text_colors::{self, FormatPolicy, Style},
};
use serde_json::{Value, json};

const MAX_TAGS: usize = 512;
const MAX_DEPTH: usize = 32;
const MAX_EXPANSIONS: usize = 64;
const MAX_EVENT_ARGUMENT: usize = 512;
pub(super) const MAX_RUNS: usize = 4096;
const MAX_EXPANDED_BYTES: usize = 32 * 1024;
const MAX_COMPONENT_DEPTH: usize = 3;
const MAX_PLACEHOLDER_DEPTH: usize = 8;

pub const MAX_PLACEHOLDERS: usize = 24;
pub const MAX_PLACEHOLDER_VALUE: usize = 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum JsonTarget {
    Legacy,
    #[default]
    Current,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placeholder {
    pub name: String,
    pub value: String,
}

impl Placeholder {
    pub fn valid(&self) -> bool {
        valid_name(&self.name)
            && self.value.len() <= MAX_PLACEHOLDER_VALUE
            && valid_source(&self.value)
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClickEvent {
    action: &'static str,
    key: &'static str,
    value: String,
}

impl ClickEvent {
    pub fn action(&self) -> &'static str {
        self.action
    }

    pub fn value(&self) -> &str {
        &self.value
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct HoverEvent {
    action: &'static str,
    preview: String,
    payload: Value,
}

impl HoverEvent {
    pub fn preview(&self) -> &str {
        &self.preview
    }

    pub fn action(&self) -> &'static str {
        self.action
    }
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct EventStyle {
    pub click: Option<Arc<ClickEvent>>,
    pub hover: Option<Arc<HoverEvent>>,
    pub insertion: Option<Arc<str>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub range: Range<usize>,
    pub style: Style,
    pub events: EventStyle,
    component: Option<Arc<Value>>,
}

impl Run {
    pub(super) fn literal(range: Range<usize>, style: Style) -> Self {
        Self {
            range,
            style,
            events: EventStyle::default(),
            component: None,
        }
    }

    pub(super) fn mergeable_with(&self, other: &Self) -> bool {
        self.component.is_none()
            && other.component.is_none()
            && self.style == other.style
            && self.events == other.events
    }

    pub(super) fn contains_component_metadata(&self) -> bool {
        self.component.is_some() || self.events != EventStyle::default()
    }
}

/// Сопоставление узла исходного текста с видимым фрагментом после общего разбора.
/// Подстановки и динамические компоненты намеренно не входят в эти диапазоны.
#[derive(Clone, Debug)]
pub(super) struct Origin {
    pub raw: Range<usize>,
    pub visible: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeRow {
    pub depth: u8,
    pub tag: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    Limit,
    RecursivePlaceholder,
    UnsupportedTag,
    InvalidArgument,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Analysis {
    pub text: String,
    pub runs: Vec<Run>,
    pub tree: Vec<TreeRow>,
    pub issues: Vec<Issue>,
}

#[derive(Clone, Default, Debug, PartialEq)]
struct Annotation {
    events: EventStyle,
    component: Option<Arc<Value>>,
}

struct AnnotationRange {
    range: Range<usize>,
    annotation: Annotation,
}

struct Frame {
    name: String,
    inherited: EventStyle,
    static_tag: bool,
}

// Одна смета на весь документ, включая подстановки, аргументы перевода и hover.
// Каждый вложенный разбор тратит её, а не получает свои собственные лимиты.
struct Budget<'a> {
    tags: usize,
    expansions: usize,
    expanded_bytes: usize,
    component_bytes: usize,
    runs: usize,
    visiting: Vec<&'a str>,
}

impl Default for Budget<'_> {
    fn default() -> Self {
        Self {
            tags: MAX_TAGS,
            expansions: MAX_EXPANSIONS,
            expanded_bytes: MAX_EXPANDED_BYTES,
            component_bytes: MAX_OUTPUT_BYTES,
            runs: MAX_RUNS,
            visiting: Vec::new(),
        }
    }
}

fn spend(remaining: &mut usize, amount: usize) -> bool {
    let Some(next) = remaining.checked_sub(amount) else {
        return false;
    };
    *remaining = next;
    true
}

struct Builder<'a, 'budget> {
    visual_source: String,
    origins: Vec<Origin>,
    annotations: Vec<AnnotationRange>,
    frames: Vec<Frame>,
    events: EventStyle,
    tree: Vec<TreeRow>,
    issues: Vec<Issue>,
    placeholders: &'a [Placeholder],
    target: JsonTarget,
    component_depth: usize,
    budget: &'budget mut Budget<'a>,
}

fn push_issue(to: &mut Vec<Issue>, issue: Issue) {
    if !to.contains(&issue) {
        to.push(issue);
    }
}

impl<'a, 'budget> Builder<'a, 'budget> {
    fn new(
        placeholders: &'a [Placeholder],
        target: JsonTarget,
        component_depth: usize,
        budget: &'budget mut Budget<'a>,
    ) -> Self {
        Self {
            visual_source: String::new(),
            origins: Vec::new(),
            annotations: Vec::new(),
            frames: Vec::new(),
            events: EventStyle::default(),
            tree: Vec::new(),
            issues: Vec::new(),
            placeholders,
            target,
            component_depth,
            budget,
        }
    }

    fn add(&mut self, text: &str, component: Option<Arc<Value>>) -> bool {
        if !spend(&mut self.budget.expanded_bytes, text.len()) {
            push_issue(&mut self.issues, Issue::Limit);
            return false;
        }
        if text.is_empty() {
            return true;
        }
        let start = self.visual_source.len();
        self.visual_source.push_str(text);
        let end = self.visual_source.len();
        let next = Annotation {
            events: self.events.clone(),
            component,
        };
        if let Some(prev) = self.annotations.last_mut()
            && prev.annotation == next
            && next.component.is_none()
        {
            prev.range.end = end;
        } else {
            self.annotations.push(AnnotationRange {
                range: start..end,
                annotation: next,
            });
        }
        true
    }

    fn literal(&mut self, text: &str) -> bool {
        let mut raw = String::new();
        escape_minimessage(text, &mut raw);
        self.add(&raw, None)
    }

    fn invalid(&mut self, raw: &str) -> bool {
        if self.issues.contains(&Issue::Limit) {
            return false;
        }
        push_issue(&mut self.issues, Issue::InvalidArgument);
        self.literal(raw)
    }

    fn added_component(&mut self, label: &str, data: Value) -> bool {
        let mut raw = String::new();
        escape_minimessage(label, &mut raw);
        self.add(&raw, Some(Arc::new(data)))
    }

    fn frame(&mut self, tag: &Tag<'_>, static_tag: bool) -> bool {
        if self.frames.len() == MAX_DEPTH {
            push_issue(&mut self.issues, Issue::Limit);
            return false;
        }
        self.frames.push(Frame {
            name: canonical(&tag.name).to_owned(),
            inherited: self.events.clone(),
            static_tag,
        });
        true
    }

    fn close_to(&mut self, index: usize, emit_static: bool) -> bool {
        let mut ready = true;
        while self.frames.len() > index {
            let frame = self.frames.pop().expect("известная глубина");
            if emit_static && frame.static_tag {
                let close = format!("</{}>", frame.name);
                ready &= self.add(&close, None);
            }
            self.events = frame.inherited;
        }
        ready
    }

    fn literal_segment(
        &mut self,
        source: &str,
        raw: Range<usize>,
        selected: &[Range<usize>],
    ) -> bool {
        let start = self.visual_source.len();
        if !self.add(&source[raw.clone()], None) {
            return false;
        }
        for selection in selected {
            let from = raw.start.max(selection.start);
            let to = raw.end.min(selection.end);
            if from < to {
                self.origins.push(Origin {
                    raw: from..to,
                    visible: start + (from - raw.start)..start + (to - raw.start),
                });
            }
        }
        true
    }

    fn parse(&mut self, source: &str, selected: &[Range<usize>]) -> bool {
        let mut start = 0;
        let mut at = 0;
        while at < source.len() {
            let rest = &source[at..];
            let ch = rest.chars().next().expect("граница UTF-8");
            if ch == '\\' && rest[1..].starts_with(['\\', '<']) {
                at += 2;
                continue;
            }
            let Some(len) = text_colors::minimessage_tag_len(rest) else {
                if ch == '<' && self.recognized_prefix(rest) {
                    push_issue(&mut self.issues, Issue::InvalidArgument);
                }
                at += ch.len_utf8();
                continue;
            };
            if !spend(&mut self.budget.tags, 1) {
                push_issue(&mut self.issues, Issue::Limit);
                return false;
            }
            if !self.literal_segment(source, start..at, selected) {
                return false;
            }
            let raw = &rest[..len];
            let Some(tag) = parse_tag(raw) else {
                push_issue(&mut self.issues, Issue::InvalidArgument);
                if !self.literal(raw) {
                    return false;
                }
                at += len;
                start = at;
                continue;
            };
            self.tree.push(TreeRow {
                depth: self.frames.len() as u8,
                tag: raw.to_owned(),
            });
            if !self.handle(&tag, raw) {
                return false;
            }
            at += len;
            start = at;
        }
        // Разобранный Placeholder.parsed встраивает разметку в тот же поток:
        // незакрытый стиль влияет на последующий исходник, а не только на подстановку.
        self.literal_segment(source, start..source.len(), selected)
    }

    fn recognized_prefix(&self, raw: &str) -> bool {
        let name = raw[1..]
            .trim_start_matches('/')
            .split(|ch: char| !ch.is_ascii_alphanumeric() && !matches!(ch, '_' | '-' | '#' | '!'))
            .next()
            .unwrap_or_default();
        let lower = name.to_ascii_lowercase();
        let name = canonical(&lower);
        visual_tag(name)
            || name.starts_with('#')
            || dynamic_tag(name)
            || matches!(
                name,
                "reset" | "newline" | "br" | "click" | "hover" | "insertion"
            )
            || self.placeholders.iter().any(|entry| entry.name == name)
    }

    fn handle(&mut self, tag: &Tag<'_>, raw: &str) -> bool {
        let name = canonical(&tag.name);
        if tag.close {
            let Some(index) = self.frames.iter().rposition(|f| f.name == name) else {
                return self.invalid(raw);
            };
            return self.close_to(index, true);
        }
        if tag.name.starts_with('!')
            && !matches!(
                name,
                "bold" | "italic" | "underlined" | "strikethrough" | "obfuscated"
            )
        {
            return self.invalid(raw);
        }
        if matches!(name, "reset" | "newline" | "br") {
            if !tag.args.is_empty() {
                return self.invalid(raw);
            }
            return (name != "reset" || self.close_to(0, true)) && self.add(raw, None);
        }
        if visual_tag(name) || name.starts_with('#') {
            // Синтаксис статических тегов проверяет тот же цветовой парсер,
            // который рисует снимок. Не принимаем неверные аргументы как стиль.
            if !text_colors::parse(raw, FormatPolicy::MINIMESSAGE)
                .text
                .is_empty()
            {
                return self.invalid(raw);
            }
            if tag.self_closing || self.frame(tag, true) {
                return self.add(raw, None);
            }
            return false;
        }
        if matches!(name, "click" | "hover" | "insertion") {
            let mut next = self.events.clone();
            let valid = match name {
                "click" => make_click(&tag.args).map(|click| next.click = Some(Arc::new(click))),
                "hover" => self
                    .hover(&tag.args)
                    .map(|hover| next.hover = Some(Arc::new(hover))),
                _ => match tag.args.as_slice() {
                    [content] => {
                        next.insertion = Some(Arc::from(content.as_ref()));
                        Some(())
                    }
                    _ => None,
                },
            };
            if valid.is_none() {
                return self.invalid(raw);
            }
            if tag.self_closing {
                return true;
            }
            if !self.frame(tag, false) {
                return false;
            }
            self.events = next;
            return true;
        }
        if dynamic_tag(name) {
            return if let Some((label, value)) = self.dynamic(name, &tag.args) {
                self.added_component(&label, value)
            } else {
                self.invalid(raw)
            };
        }
        if let Some(place) = self.placeholders.iter().find(|p| p.name == name) {
            if !tag.args.is_empty() {
                return self.invalid(raw);
            }
            if self.budget.visiting.contains(&place.name.as_str()) {
                push_issue(&mut self.issues, Issue::RecursivePlaceholder);
                // Это исходная неразрешимая ссылка, а не исполняемая конструкция.
                return self.literal(raw);
            }
            if self.budget.visiting.len() == MAX_PLACEHOLDER_DEPTH
                || !spend(&mut self.budget.expansions, 1)
            {
                push_issue(&mut self.issues, Issue::Limit);
                return false;
            }
            self.budget.visiting.push(&place.name);
            let valid = self.parse(&place.value, &[]);
            self.budget.visiting.pop();
            return valid;
        }
        push_issue(&mut self.issues, Issue::UnsupportedTag);
        self.literal(raw)
    }

    fn nested_component(&mut self, source: &str) -> Option<(String, Value)> {
        if self.component_depth == MAX_COMPONENT_DEPTH {
            push_issue(&mut self.issues, Issue::Limit);
            return None;
        }
        let parsed = build(
            source,
            self.placeholders,
            self.target,
            self.component_depth + 1,
            self.budget,
        );
        for issue in parsed.issues.iter().copied() {
            push_issue(&mut self.issues, issue);
        }
        if !parsed.issues.is_empty() {
            return None;
        }
        let Some(serialized) = parsed.json(self.target) else {
            push_issue(&mut self.issues, Issue::Limit);
            return None;
        };
        if !spend(&mut self.budget.component_bytes, serialized.len()) {
            push_issue(&mut self.issues, Issue::Limit);
            return None;
        }
        let payload = serde_json::from_str(&serialized).ok()?;
        Some((parsed.text, payload))
    }

    fn dynamic(&mut self, name: &str, args: &[Cow<'_, str>]) -> Option<(String, Value)> {
        match (name, args) {
            ("key" | "keybind", [key]) if !key.is_empty() => {
                Some((key.to_string(), json!({"keybind": key.as_ref()})))
            }
            ("selector" | "sel", [pattern]) if !pattern.is_empty() => {
                Some((pattern.to_string(), json!({"selector": pattern.as_ref()})))
            }
            ("score", [owner, objective]) if !owner.is_empty() && !objective.is_empty() => Some((
                format!("{owner}:{objective}"),
                json!({"score": {"name": owner.as_ref(), "objective": objective.as_ref()}}),
            )),
            ("lang" | "translate" | "translatable", [key, params @ ..]) if !key.is_empty() => {
                let mut value = json!({"translate": key.as_ref()});
                if !params.is_empty() {
                    let mut with = Vec::with_capacity(params.len());
                    for param in params {
                        with.push(self.nested_component(param)?.1);
                    }
                    value["with"] = Value::Array(with);
                }
                Some((key.to_string(), value))
            }
            _ => None,
        }
    }

    fn hover(&mut self, args: &[Cow<'_, str>]) -> Option<HoverEvent> {
        let action = args.first()?.as_ref();
        match (action, &args[1..]) {
            ("show_text", [content]) => {
                let (preview, payload) = self.nested_component(content)?;
                Some(HoverEvent {
                    action: "show_text",
                    preview,
                    payload,
                })
            }
            ("show_item", [item, ..]) if args.len() <= 3 => {
                let key = resource_key(item)?;
                let mut payload = json!({"id": key});
                if let Some(count) = args.get(2) {
                    payload["count"] = json!(count.parse::<u8>().ok().filter(|n| *n > 0)?);
                }
                Some(HoverEvent {
                    action: "show_item",
                    preview: item.to_string(),
                    payload,
                })
            }
            ("show_entity", [kind, id, rest @ ..]) if rest.len() <= 1 => {
                let key = resource_key(kind)?;
                let words = uuid_words(id)?;
                let mut payload = if self.target == JsonTarget::Legacy {
                    json!({"type": key, "id": id.as_ref()})
                } else {
                    json!({"id": key, "uuid": words})
                };
                let preview = if let Some(display_name) = rest.first() {
                    let (preview, name) = self.nested_component(display_name)?;
                    payload["name"] = name;
                    preview
                } else {
                    kind.to_string()
                };
                Some(HoverEvent {
                    action: "show_entity",
                    preview,
                    payload,
                })
            }
            _ => None,
        }
    }

    fn finish(mut self) -> (Analysis, Vec<Origin>) {
        let (parsed, map) =
            text_colors::parse_with_map(&self.visual_source, FormatPolicy::MINIMESSAGE);
        if parsed.limited {
            push_issue(&mut self.issues, Issue::Limit);
        }
        let mut runs = Vec::new();
        let mut style_index = 0;
        for segment in self.annotations {
            let mut start = map.visible_at(segment.range.start);
            let end = map.visible_at(segment.range.end);
            while start < end && spend(&mut self.budget.runs, 1) {
                while parsed
                    .spans
                    .get(style_index)
                    .is_some_and(|s| s.range.end <= start)
                {
                    style_index += 1;
                }
                let span = parsed.spans.get(style_index);
                let (next, style) = span.map_or((end, Style::default()), |s| {
                    if s.range.start > start {
                        (end.min(s.range.start), Style::default())
                    } else {
                        (end.min(s.range.end), s.style)
                    }
                });
                runs.push(Run {
                    range: start..next,
                    style,
                    events: segment.annotation.events.clone(),
                    component: segment.annotation.component.clone(),
                });
                start = next;
            }
            if start < end {
                push_issue(&mut self.issues, Issue::Limit);
                break;
            }
        }
        for origin in &mut self.origins {
            origin.visible =
                map.visible_at(origin.visible.start)..map.visible_at(origin.visible.end);
        }
        self.origins.retain(|entry| !entry.visible.is_empty());
        (
            Analysis {
                text: parsed.text.into_owned(),
                runs,
                tree: self.tree,
                issues: self.issues,
            },
            self.origins,
        )
    }
}

pub fn analyse(source: &str, placeholders: &[Placeholder], target: JsonTarget) -> Analysis {
    analyse_ranges(source, placeholders, target, &[]).0
}

pub(super) fn analyse_ranges(
    source: &str,
    placeholders: &[Placeholder],
    target: JsonTarget,
    selected: &[Range<usize>],
) -> (Analysis, Vec<Origin>) {
    if !valid_source(source)
        || placeholders.len() > MAX_PLACEHOLDERS
        || placeholders.iter().any(|entry| !entry.valid())
    {
        return (
            Analysis {
                issues: vec![Issue::Limit],
                ..Default::default()
            },
            Vec::new(),
        );
    }
    if placeholders.iter().enumerate().any(|(i, entry)| {
        placeholders[..i]
            .iter()
            .any(|other| other.name == entry.name)
    }) {
        return (
            Analysis {
                issues: vec![Issue::InvalidArgument],
                ..Default::default()
            },
            Vec::new(),
        );
    }
    build_with_ranges(
        source,
        placeholders,
        target,
        0,
        &mut Budget::default(),
        selected,
    )
}

fn build<'a>(
    source: &str,
    placeholders: &'a [Placeholder],
    target: JsonTarget,
    depth: usize,
    budget: &mut Budget<'a>,
) -> Analysis {
    build_with_ranges(source, placeholders, target, depth, budget, &[]).0
}

fn build_with_ranges<'a>(
    source: &str,
    placeholders: &'a [Placeholder],
    target: JsonTarget,
    depth: usize,
    budget: &mut Budget<'a>,
    selected: &[Range<usize>],
) -> (Analysis, Vec<Origin>) {
    let mut builder = Builder::new(placeholders, target, depth, budget);
    if !builder.parse(source, selected) {
        push_issue(&mut builder.issues, Issue::Limit);
        return (
            Analysis {
                tree: builder.tree,
                issues: builder.issues,
                ..Default::default()
            },
            Vec::new(),
        );
    }
    builder.finish()
}

pub(super) fn is_visual_formatting_tag(raw: &str) -> bool {
    parse_tag(raw).is_some_and(|tag| visual_tag(canonical(&tag.name)))
}

/// При вставке оболочки в середину документа нельзя пересекать чужую область тегов.
pub(super) fn balanced_fragment(raw: &str, placeholders: &[Placeholder]) -> bool {
    let mut stack = Vec::<String>::new();
    let mut rest = raw;
    while !rest.is_empty() {
        let ch = rest.chars().next().expect("непустая строка");
        if ch == '\\' && rest[1..].starts_with(['\\', '<']) {
            rest = &rest[2..];
            continue;
        }
        let Some(len) = text_colors::minimessage_tag_len(rest) else {
            rest = &rest[ch.len_utf8()..];
            continue;
        };
        let Some(tag) = parse_tag(&rest[..len]) else {
            return false;
        };
        let name = canonical(&tag.name);
        if name == "reset" || placeholders.iter().any(|entry| entry.name == name) {
            return false;
        }
        if tag.close {
            if stack.pop().as_deref() != Some(name) {
                return false;
            }
        } else if !tag.self_closing
            && (visual_tag(name) || matches!(name, "click" | "hover" | "insertion"))
        {
            stack.push(name.to_owned());
        }
        rest = &rest[len..];
    }
    stack.is_empty()
}

/// Сравнение семантики независимо от дробления строк на цветовые отрезки.
pub(super) fn same_component_metadata(before: &Analysis, after: &Analysis) -> bool {
    if before.text != after.text || !before.issues.is_empty() || !after.issues.is_empty() {
        return false;
    }
    let mut left = 0;
    let mut right = 0;
    let mut at = 0;
    while at < before.text.len() {
        let (Some(a), Some(b)) = (before.runs.get(left), after.runs.get(right)) else {
            return false;
        };
        if !a.range.contains(&at)
            || !b.range.contains(&at)
            || a.events != b.events
            || a.component != b.component
        {
            return false;
        }
        at = a.range.end.min(b.range.end);
        if a.range.end == at {
            left += 1;
        }
        if b.range.end == at {
            right += 1;
        }
    }
    true
}

fn canonical(name: &str) -> &str {
    match name.strip_prefix('!').unwrap_or(name) {
        "b" => "bold",
        "i" | "em" => "italic",
        "u" => "underlined",
        "st" => "strikethrough",
        "obf" => "obfuscated",
        "c" | "colour" => "color",
        "grey" => "gray",
        "dark_grey" => "dark_gray",
        other => other,
    }
}

pub const NAMED_COLORS: [&str; 16] = [
    "black",
    "dark_blue",
    "dark_green",
    "dark_aqua",
    "dark_red",
    "dark_purple",
    "gold",
    "gray",
    "dark_gray",
    "blue",
    "green",
    "aqua",
    "red",
    "light_purple",
    "yellow",
    "white",
];

fn visual_tag(name: &str) -> bool {
    NAMED_COLORS.contains(&name)
        || matches!(
            name,
            "bold"
                | "italic"
                | "underlined"
                | "strikethrough"
                | "obfuscated"
                | "color"
                | "gradient"
                | "rainbow"
                | "transition"
        )
        || (name.starts_with('#') && msstudio_editor::color_workbench::parse_hex(name).is_some())
}

fn make_click(args: &[Cow<'_, str>]) -> Option<ClickEvent> {
    let [action, value] = args else { return None };
    if value.is_empty() {
        return None;
    }
    let (action, key) = match action.as_ref() {
        "open_url" => ("open_url", "url"),
        "open_file" => ("open_file", "path"),
        "run_command" => ("run_command", "command"),
        "suggest_command" => ("suggest_command", "command"),
        "copy_to_clipboard" => ("copy_to_clipboard", "value"),
        "change_page" if value.parse::<u32>().ok().is_some_and(|p| p > 0) => {
            ("change_page", "page")
        }
        _ => return None,
    };
    Some(ClickEvent {
        action,
        key,
        value: value.to_string(),
    })
}

fn resource_key(key: &str) -> Option<Cow<'_, str>> {
    let (namespace, value) = key
        .split_once(':')
        .map_or(("minecraft", key), |(ns, value)| {
            (if ns.is_empty() { "minecraft" } else { ns }, value)
        });
    let valid =
        |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.');
    if value.is_empty()
        || !namespace.bytes().all(valid)
        || !value.bytes().all(|b| valid(b) || b == b'/')
    {
        return None;
    }
    if key.starts_with(namespace) && key.as_bytes().get(namespace.len()) == Some(&b':') {
        Some(Cow::Borrowed(key))
    } else {
        Some(Cow::Owned(format!("{namespace}:{value}")))
    }
}

fn uuid_words(id: &str) -> Option<[i32; 4]> {
    if id.len() != 36 {
        return None;
    }
    let mut words = [0u32; 4];
    let mut digit = 0;
    for (i, byte) in id.bytes().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if byte != b'-' {
                return None;
            }
        } else {
            let value = char::from(byte).to_digit(16)?;
            words[digit / 8] = (words[digit / 8] << 4) | value;
            digit += 1;
        }
    }
    Some(words.map(|word| word as i32))
}

fn dynamic_tag(name: &str) -> bool {
    matches!(
        name,
        "key" | "keybind" | "selector" | "sel" | "score" | "lang" | "translate" | "translatable"
    )
}

#[cfg(test)]
mod tests;
