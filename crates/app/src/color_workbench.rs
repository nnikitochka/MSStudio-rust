//! Единый документ MiniMessage с палитрой и общей ограниченной историей.

mod birdflop;
mod decode;
mod export;
mod gradient_edit;
mod mini;
mod share;

use std::{borrow::Cow, collections::VecDeque, ops::Range, sync::Arc, time::SystemTime};

pub use export::{ExportOptions, OutputFormat, hex_color};
pub use mini::{
    Analysis, Issue, JsonTarget, MAX_PLACEHOLDER_VALUE, MAX_PLACEHOLDERS, NAMED_COLORS, Placeholder,
};
pub use msstudio_editor::color_workbench::{
    COLOR_POSITION_MAX, ColorSpace, Decoration, Decorations, Gradient, GradientText, MAX_GRAPHEMES,
    MAX_SOURCE_BYTES, MAX_STOPS, Rgb, Stop, UnicodeStyle, parse_hex,
};
use msstudio_editor::color_workbench::{PREVIEW_SAMPLES, valid_source};
use unicode_segmentation::UnicodeSegmentation;

const MAX_HISTORY: usize = 16;
use gradient_edit::EffectRange;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scene {
    #[default]
    Plain,
    ChatOpen,
    ChatClosed,
    Hologram,
    ServerList,
    TabHeader,
    TabFooter,
    TabPlayer,
    ChestTitle,
    ItemName,
    Lore,
}

impl Scene {
    pub const ALL: [Self; 11] = [
        Self::Plain,
        Self::ChatOpen,
        Self::ChatClosed,
        Self::Hologram,
        Self::ServerList,
        Self::TabHeader,
        Self::TabFooter,
        Self::TabPlayer,
        Self::ChestTitle,
        Self::ItemName,
        Self::Lore,
    ];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backdrop {
    #[default]
    Grass,
    Desert,
    Stone,
    Water,
}

impl Backdrop {
    pub const ALL: [Self; 4] = [Self::Grass, Self::Desert, Self::Stone, Self::Water];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeveloperOutput {
    #[default]
    Source,
    Json,
    Tree,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyKind {
    Output,
    MiniRaw,
    MiniEscaped,
    MiniJson,
    MiniTree,
    Share,
}

#[derive(Clone, Debug)]
pub enum Markup {
    Decoration(Decoration),
    Color(Rgb),
    NamedColor(usize),
    ClickUrl,
    RunCommand,
    SuggestCommand,
    HoverText,
    Insertion,
}

#[derive(Clone, Debug)]
pub enum Action {
    Source {
        revision: u64,
        text: String,
    },
    ApplyGradient {
        revision: u64,
        range: Range<usize>,
    },
    ClearGradient,
    BeginPaletteGesture,
    EndPaletteGesture,
    Style {
        revision: u64,
        range: Range<usize>,
        markup: Markup,
    },
    ClearFormatting,
    Undo,
    Redo,
    Preview(Scene),
    Backdrop(Backdrop),
    Developer(DeveloperOutput),
    JsonTarget(JsonTarget),
    Placeholder(usize, Placeholder),
    AddPlaceholder,
    RemovePlaceholder(usize),
    Space(ColorSpace),
    Unicode(UnicodeStyle),
    SelectStop(usize),
    AddStop(u16),
    SetStop(usize, Stop),
    RemoveStop(usize),
    StopCount(usize),
    Invert,
    Reverse,
    Distribute,
    Duplicate,
    Randomize,
    Shuffle,
    Export(ExportOptions),
    Group(usize),
    TrimSpaces(bool),
    Copy(CopyKind),
    Decode {
        text: String,
        threshold: u16,
    },
    OpenShare(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    Limit,
    InvalidFormat,
    DecodeApproximate,
    EmptySelection,
    UnsupportedShare,
    IncompatibleOutput,
    InvalidSelection,
}

#[derive(Clone, Debug)]
pub enum Outcome {
    Unchanged,
    Changed,
    Clipboard(String),
    Error(Notice),
}

#[derive(Clone, PartialEq, Eq)]
pub struct GradientSettings {
    pub gradient: Gradient,
    pub unicode: UnicodeStyle,
    pub selected: usize,
    pub options: ExportOptions,
    pub group: usize,
    pub trim_spaces: bool,
}

impl Default for GradientSettings {
    fn default() -> Self {
        Self {
            gradient: Gradient::default(),
            unicode: UnicodeStyle::Default,
            selected: 0,
            options: ExportOptions::default(),
            group: 1,
            trim_spaces: false,
        }
    }
}

struct Source {
    text: Arc<str>,
    decoration: Arc<[Decorations]>,
}

#[derive(Clone, PartialEq, Eq)]
struct Document {
    source: Arc<str>,
    gradient: GradientSettings,
    effect: Option<EffectRange>,
    placeholders: Arc<[Placeholder]>,
}

impl Document {
    fn new() -> Self {
        let source: Arc<str> = Arc::from("MS Studio");
        let mut gradient = GradientSettings::default();
        gradient.options.format = OutputFormat::MiniMessage;
        Self {
            effect: Some(EffectRange::all(source.len())),
            source,
            gradient,
            placeholders: Arc::from([]),
        }
    }

    fn set_source(&mut self, source: Arc<str>) -> bool {
        if let Some(effect) = &mut self.effect {
            effect.remap(&self.source, &source);
            if !effect.valid_in(&source) {
                self.effect = None;
                self.source = source;
                return false;
            }
        }
        self.source = source;
        true
    }
}

#[derive(Clone)]
pub struct ResultSnapshot {
    pub revision: u64,
    pub analysis: Analysis,
    pub json: Option<Arc<str>>,
    pub minimessage: Option<Arc<str>>,
    pub output: Option<Arc<str>>,
}

pub struct Model {
    pub source: Arc<str>,
    pub revision: u64,
    pub selected_range: Option<Range<usize>>,
    pub can_undo: bool,
    pub can_redo: bool,
    pub scene: Scene,
    pub backdrop: Backdrop,
    pub developer: DeveloperOutput,
    pub target: JsonTarget,
    pub gradient: GradientSettings,
    pub bar: [Rgb; PREVIEW_SAMPLES],
    pub result: Option<Arc<ResultSnapshot>>,
    pub export_blocked: bool,
    pub gradient_active: bool,
    pub placeholders: Arc<[Placeholder]>,
    pub notice: Option<Notice>,
}

/// Повторные изменения палитры используют уже разобранные теги и подстановки.
/// Храним только видимый документ и, при необходимости, его сценическую проекцию.
struct ParsedCache {
    source: Arc<str>,
    placeholders: Arc<[Placeholder]>,
    ranges: Vec<Range<usize>>,
    target: JsonTarget,
    analysis: Analysis,
    origins: Vec<mini::Origin>,
}

impl ParsedCache {
    fn obtain<'a>(
        slot: &'a mut Option<Self>,
        source: &Arc<str>,
        placeholders: &Arc<[Placeholder]>,
        target: JsonTarget,
        ranges: &[Range<usize>],
    ) -> &'a Self {
        if !slot.as_ref().is_some_and(|cache| {
            cache.source == *source
                && Arc::ptr_eq(&cache.placeholders, placeholders)
                && cache.target == target
                && cache.ranges == ranges
        }) {
            let (analysis, origins) = mini::analyse_ranges(source, placeholders, target, ranges);
            *slot = Some(Self {
                source: Arc::clone(source),
                placeholders: Arc::clone(placeholders),
                ranges: ranges.to_vec(),
                target,
                analysis,
                origins,
            });
        }
        slot.as_ref().expect("снимок разбора создан")
    }
}

pub struct Workbench {
    document: Document,
    undo: VecDeque<Document>,
    redo: Vec<Document>,
    selected: Option<Range<usize>>,
    result: Option<Arc<ResultSnapshot>>,
    canonical_parse: Option<ParsedCache>,
    scene_parse: Option<ParsedCache>,
    bar: [Rgb; PREVIEW_SAMPLES],
    export_blocked: bool,
    scene: Scene,
    backdrop: Backdrop,
    developer: DeveloperOutput,
    target: JsonTarget,
    notice: Option<Notice>,
    revision: u64,
    publication: u64,
    gesture: Option<bool>,
}

impl Default for Workbench {
    fn default() -> Self {
        Self::new()
    }
}

impl Workbench {
    pub fn new() -> Self {
        let document = Document::new();
        let mut this = Self {
            bar: document.gradient.gradient.preview_samples(),
            document,
            undo: VecDeque::new(),
            redo: Vec::new(),
            selected: None,
            result: None,
            canonical_parse: None,
            scene_parse: None,
            export_blocked: false,
            scene: Scene::Plain,
            backdrop: Backdrop::default(),
            developer: DeveloperOutput::Source,
            target: JsonTarget::Current,
            notice: None,
            revision: 1,
            publication: 0,
            gesture: None,
        };
        this.ensure();
        this
    }

    pub fn model(&self) -> Model {
        Model {
            source: Arc::clone(&self.document.source),
            revision: self.revision,
            selected_range: self.selected.clone(),
            can_undo: !self.undo.is_empty(),
            can_redo: !self.redo.is_empty(),
            scene: self.scene,
            backdrop: self.backdrop,
            developer: self.developer,
            target: self.target,
            gradient: self.document.gradient.clone(),
            bar: self.bar,
            result: self.result.clone(),
            export_blocked: self.export_blocked,
            gradient_active: self.document.effect.is_some(),
            placeholders: Arc::clone(&self.document.placeholders),
            notice: self.notice,
        }
    }

    fn analyse(
        &mut self,
        source: &Arc<str>,
        effect: Option<&EffectRange>,
        display_only: bool,
    ) -> (Analysis, Option<Arc<str>>) {
        let ranges = effect.map_or_else(Vec::new, EffectRange::ranges);
        let slot = if display_only {
            &mut self.scene_parse
        } else {
            &mut self.canonical_parse
        };
        let parsed = ParsedCache::obtain(
            slot,
            source,
            &self.document.placeholders,
            self.target,
            &ranges,
        );
        if !parsed.analysis.issues.is_empty() {
            return (parsed.analysis.clone(), None);
        }
        if let Some(effect) = effect
            && !parsed.origins.is_empty()
        {
            if let Some(projected) = gradient_edit::project(
                source,
                &parsed.analysis,
                &parsed.origins,
                effect,
                &self.document.gradient,
                !display_only,
            ) {
                return (
                    projected.analysis,
                    (!display_only).then(|| Arc::from(projected.minimessage)),
                );
            }
            let mut raw = parsed.analysis.clone();
            raw.issues.push(Issue::Limit);
            return (raw, None);
        }
        (
            parsed.analysis.clone(),
            (!display_only).then(|| Arc::clone(source)),
        )
    }

    pub fn ensure(&mut self) {
        if self.result.is_some() {
            return;
        }
        let source = Arc::clone(&self.document.source);
        let effect = self.document.effect.clone();
        let (mut analysis, minimessage) = self.analyse(&source, effect.as_ref(), false);
        let json = analysis.json(self.target).map(Arc::from);
        let options = &self.document.gradient.options;
        let output = match options.format {
            OutputFormat::MiniMessage => minimessage.clone(),
            OutputFormat::Json => json.clone(),
            _ => {
                let plain = gradient_edit::text_only(&analysis);
                plain
                    .as_ref()
                    .and_then(|plain| export::render(plain, options))
                    .map(Arc::from)
            }
        };
        if json.is_none() && analysis.issues.is_empty() {
            analysis.issues.push(Issue::Limit);
        }
        self.export_blocked = !matches!(
            options.format,
            OutputFormat::MiniMessage | OutputFormat::Json
        ) && analysis
            .runs
            .iter()
            .any(mini::Run::contains_component_metadata);

        // Lore и строки чата проецируются отдельно, не меняя экспорт документа.
        if let Cow::Owned(projected) = preview_source(&source, self.scene == Scene::Lore) {
            let remapped = effect.as_ref().map(|effect| {
                effect.mapped(|position| {
                    preview_source(&source[..position], self.scene == Scene::Lore).len()
                })
            });
            let projected: Arc<str> = Arc::from(projected);
            let (display, _) = self.analyse(&projected, remapped.as_ref(), true);
            if !display.text.is_empty() || display.issues.is_empty() {
                analysis.text = display.text;
                analysis.runs = display.runs;
            }
            for issue in display.issues {
                if !analysis.issues.contains(&issue) {
                    analysis.issues.push(issue);
                }
            }
        } else {
            self.scene_parse = None;
        }
        self.publication = self.publication.wrapping_add(1);
        self.result = Some(Arc::new(ResultSnapshot {
            revision: self.publication,
            analysis,
            json,
            minimessage,
            output,
        }));
    }

    pub fn release_preview(&mut self) {
        self.result = None;
        self.canonical_parse = None;
        self.scene_parse = None;
        self.gesture = None;
    }

    fn invalidate_result(&mut self) {
        self.result = None;
    }

    fn commit(&mut self, next: Document, selected: Option<Range<usize>>) -> Outcome {
        if next == self.document {
            return Outcome::Unchanged;
        }
        let palette_changed = self.document.gradient.gradient != next.gradient.gradient;
        let source_changed = self.document.source != next.source;
        let previous = std::mem::replace(&mut self.document, next);
        if self.gesture != Some(true) {
            if self.undo.len() == MAX_HISTORY {
                self.undo.pop_front();
            }
            self.undo.push_back(previous);
        }
        if self.gesture.is_some() {
            self.gesture = Some(true);
        }
        self.redo.clear();
        // Идентификатор редакторской версии относится к байтам исходника,
        // а не к цвету отрисовки или выбранному формату вывода.
        if source_changed {
            self.revision = self.revision.wrapping_add(1);
        }
        self.selected = selected.filter(|_| source_changed);
        if palette_changed {
            self.bar = self.document.gradient.gradient.preview_samples();
        }
        self.invalidate_result();
        Outcome::Changed
    }

    fn step(&mut self, redo: bool) -> Outcome {
        let next = if redo {
            self.redo.pop()
        } else {
            self.undo.pop_back()
        };
        let Some(next) = next else {
            return Outcome::Unchanged;
        };
        let source_changed = self.document.source != next.source;
        let previous = std::mem::replace(&mut self.document, next);
        if redo {
            self.undo.push_back(previous);
        } else {
            self.redo.push(previous);
        }
        self.selected = None;
        if source_changed {
            self.revision = self.revision.wrapping_add(1);
        }
        self.bar = self.document.gradient.gradient.preview_samples();
        self.invalidate_result();
        Outcome::Changed
    }

    fn palette(&mut self, update: impl FnOnce(&mut GradientSettings) -> bool) -> Outcome {
        let mut next = self.document.clone();
        if !update(&mut next.gradient) {
            return Outcome::Unchanged;
        }
        self.commit(next, None)
    }

    pub fn dispatch(&mut self, action: Action) -> Outcome {
        self.notice = None;
        if !matches!(
            action,
            Action::BeginPaletteGesture
                | Action::EndPaletteGesture
                | Action::SelectStop(_)
                | Action::SetStop(..)
        ) {
            self.gesture = None;
        }
        let result = self.apply(action);
        if let Outcome::Error(notice) = result {
            self.notice = Some(notice);
        }
        self.ensure();
        result
    }

    fn apply(&mut self, action: Action) -> Outcome {
        match action {
            Action::Source { revision, text } if revision == self.revision => {
                if !valid_source(&text) {
                    return Outcome::Error(Notice::Limit);
                }
                let mut next = self.document.clone();
                let valid = next.set_source(text.into());
                let result = self.commit(next, None);
                if !valid {
                    self.notice = Some(Notice::InvalidSelection);
                }
                result
            }
            Action::Style { revision, .. } | Action::ApplyGradient { revision, .. }
                if revision != self.revision =>
            {
                Outcome::Unchanged
            }
            Action::Source { .. } => Outcome::Unchanged,
            Action::Style { range, markup, .. } => self.style(range, markup),
            Action::ApplyGradient { range, .. } => {
                if !gradient_edit::valid_range(&self.document.source, &range) {
                    return Outcome::Error(Notice::InvalidSelection);
                }
                let effect = EffectRange::selection(range, self.document.source.len());
                let (analysis, origins) = mini::analyse_ranges(
                    &self.document.source,
                    &self.document.placeholders,
                    self.target,
                    &effect.ranges(),
                );
                if !analysis.issues.is_empty() {
                    return Outcome::Error(Notice::InvalidFormat);
                }
                if origins.is_empty() && !self.document.source.is_empty() {
                    return Outcome::Error(Notice::EmptySelection);
                }
                let mut next = self.document.clone();
                next.effect = Some(effect);
                self.commit(next, None)
            }
            Action::ClearGradient => {
                let mut next = self.document.clone();
                next.effect = None;
                self.commit(next, None)
            }
            Action::BeginPaletteGesture => {
                if self.gesture.is_none() {
                    self.gesture = Some(false);
                }
                Outcome::Unchanged
            }
            Action::EndPaletteGesture => {
                self.gesture = None;
                Outcome::Unchanged
            }
            Action::ClearFormatting => {
                let mut next = self.document.clone();
                next.source = Arc::from(gradient_edit::clear_formatting(&next.source));
                let before = mini::analyse(&self.document.source, &next.placeholders, self.target);
                let after = mini::analyse(&next.source, &next.placeholders, self.target);
                if !mini::same_component_metadata(&before, &after) {
                    return Outcome::Error(Notice::InvalidSelection);
                }
                next.effect = None;
                self.commit(next, None)
            }
            Action::Undo | Action::Redo => self.step(matches!(action, Action::Redo)),
            Action::Preview(scene) => {
                if self.scene == scene {
                    return Outcome::Unchanged;
                }
                if scene == Scene::Lore || self.scene == Scene::Lore {
                    self.invalidate_result();
                }
                self.scene = scene;
                Outcome::Changed
            }
            Action::Backdrop(background) => {
                if self.backdrop == background {
                    Outcome::Unchanged
                } else {
                    self.backdrop = background;
                    Outcome::Changed
                }
            }
            Action::Developer(tab) => {
                if self.developer == tab {
                    Outcome::Unchanged
                } else {
                    self.developer = tab;
                    Outcome::Changed
                }
            }
            Action::JsonTarget(target) => {
                if self.target == target {
                    return Outcome::Unchanged;
                }
                self.target = target;
                self.invalidate_result();
                Outcome::Changed
            }
            Action::Placeholder(index, entry) => {
                if !entry.valid()
                    || index >= self.document.placeholders.len()
                    || self
                        .document
                        .placeholders
                        .iter()
                        .enumerate()
                        .any(|(i, p)| i != index && p.name == entry.name)
                {
                    return Outcome::Error(Notice::InvalidFormat);
                }
                let mut next = self.document.clone();
                Arc::make_mut(&mut next.placeholders)[index] = entry;
                self.commit(next, None)
            }
            Action::AddPlaceholder => {
                if self.document.placeholders.len() == MAX_PLACEHOLDERS {
                    return Outcome::Error(Notice::Limit);
                }
                let name = (1..=MAX_PLACEHOLDERS)
                    .map(|i| format!("name{i}"))
                    .find(|name| self.document.placeholders.iter().all(|p| p.name != *name))
                    .expect("остался свободный ключ");
                let mut next = self.document.clone();
                let mut entries = next.placeholders.to_vec();
                entries.push(Placeholder {
                    name,
                    value: String::new(),
                });
                next.placeholders = entries.into();
                self.commit(next, None)
            }
            Action::RemovePlaceholder(index) => {
                if index >= self.document.placeholders.len() {
                    return Outcome::Unchanged;
                }
                let mut next = self.document.clone();
                let mut entries = next.placeholders.to_vec();
                entries.remove(index);
                next.placeholders = entries.into();
                self.commit(next, None)
            }
            Action::SelectStop(index) => {
                if index >= self.document.gradient.gradient.stops().len()
                    || index == self.document.gradient.selected
                {
                    return Outcome::Unchanged;
                }
                self.document.gradient.selected = index;
                Outcome::Changed
            }
            Action::Space(space) => self.palette(|s| {
                s.gradient.set_space(space);
                true
            }),
            Action::Unicode(unicode) => self.palette(|s| {
                s.unicode = unicode;
                true
            }),
            Action::AddStop(position) => self.palette(|s| {
                let rgb = s.gradient.sample(f64::from(position));
                let Some(i) = s.gradient.insert(Stop::new(position, rgb)) else {
                    return false;
                };
                s.selected = i;
                true
            }),
            Action::SetStop(index, stop) => self.palette(|s| {
                let Some(i) = s.gradient.change(index, stop) else {
                    return false;
                };
                s.selected = i;
                true
            }),
            Action::RemoveStop(index) => self.palette(|s| {
                if !s.gradient.remove(index) {
                    return false;
                }
                s.selected = index.min(s.gradient.stops().len() - 1);
                true
            }),
            Action::StopCount(count) => self.palette(|s| {
                let count = count.clamp(1, MAX_STOPS);
                if count == s.gradient.stops().len() {
                    return false;
                }
                let stops = (0..count)
                    .map(|i| {
                        let pos = (i * usize::from(COLOR_POSITION_MAX)
                            / count.saturating_sub(1).max(1))
                            as u16;
                        Stop::new(pos, s.gradient.sample(f64::from(pos)))
                    })
                    .collect();
                s.gradient = Gradient::new(stops, s.gradient.space()).unwrap_or_default();
                s.selected = 0;
                true
            }),
            Action::Invert => self.palette(|s| {
                s.gradient.invert();
                true
            }),
            Action::Reverse => self.palette(|s| {
                s.gradient.reverse();
                s.selected = s.gradient.stops().len() - 1 - s.selected;
                true
            }),
            Action::Distribute => self.palette(|s| {
                s.gradient.distribute();
                true
            }),
            Action::Duplicate => self.palette(|s| {
                let stop = s.gradient.stops()[s.selected];
                let Some(i) = s.gradient.insert(stop) else {
                    return false;
                };
                s.selected = i;
                s.gradient.distribute();
                true
            }),
            Action::Randomize | Action::Shuffle => self.palette(|s| {
                shuffle(s, matches!(action, Action::Randomize));
                true
            }),
            Action::Export(options) => {
                if !options.valid() {
                    return Outcome::Error(Notice::InvalidFormat);
                }
                self.palette(|s| {
                    s.options = options;
                    true
                })
            }
            Action::Group(group) => self.palette(|s| {
                s.group = group.clamp(1, 4);
                true
            }),
            Action::TrimSpaces(trim) => self.palette(|s| {
                s.trim_spaces = trim;
                true
            }),
            Action::Copy(kind) => self.copy(kind).map_or(
                Outcome::Error(if matches!(kind, CopyKind::Output) && self.export_blocked {
                    Notice::IncompatibleOutput
                } else {
                    Notice::InvalidFormat
                }),
                Outcome::Clipboard,
            ),
            Action::Decode { text, threshold } => self.decode(&text, threshold),
            Action::OpenShare(address) => self.open_share(&address),
        }
    }

    fn style(&mut self, mut range: Range<usize>, markup: Markup) -> Outcome {
        let text = &self.document.source;
        if !gradient_edit::valid_range(text, &range) {
            return Outcome::Error(Notice::InvalidSelection);
        }
        if range.is_empty() {
            range = 0..text.len();
        }
        if range != (0..text.len())
            && !mini::balanced_fragment(&text[range.clone()], &self.document.placeholders)
        {
            return Outcome::Error(Notice::InvalidSelection);
        }
        let color = matches!(markup, Markup::Color(_) | Markup::NamedColor(_));
        let visual = color || matches!(markup, Markup::Decoration(_));
        let mut event_argument = None;
        let (open, close) = match markup {
            Markup::Decoration(decoration) => {
                let name = decoration.name();
                (format!("<{name}>"), format!("</{name}>"))
            }
            Markup::Color(rgb) => {
                let name = export::hex_color(rgb, true);
                (format!("<{name}>"), format!("</{name}>"))
            }
            Markup::NamedColor(index) => {
                let Some(name) = NAMED_COLORS.get(index) else {
                    return Outcome::Error(Notice::InvalidFormat);
                };
                (format!("<{name}>"), format!("</{name}>"))
            }
            other => {
                let (name, action, example) = match other {
                    Markup::ClickUrl => ("click", "open_url:", "https://example.com"),
                    Markup::RunCommand => ("click", "run_command:", "/help"),
                    Markup::SuggestCommand => ("click", "suggest_command:", "/help"),
                    Markup::HoverText => ("hover", "show_text:", "Подсказка"),
                    Markup::Insertion => ("insertion", "", "текст"),
                    _ => return Outcome::Error(Notice::InvalidFormat),
                };
                let leading = format!("<{name}:{action}'");
                let offset = range.start + leading.len();
                event_argument = Some(offset..offset + example.len());
                (format!("{leading}{example}'>"), format!("</{name}>"))
            }
        };
        let toggled = event_argument.is_none()
            && text[..range.start].ends_with(&open)
            && text[range.end..].starts_with(&close);
        let (start, end) = if toggled {
            (range.start - open.len(), range.end + close.len())
        } else {
            (range.start, range.end)
        };
        let literal = &text[range.clone()];
        let change = if toggled {
            format!("{}{literal}{}", &text[..start], &text[end..])
        } else {
            format!("{}{open}{literal}{close}{}", &text[..start], &text[end..])
        };
        if !valid_source(&change) {
            return Outcome::Error(Notice::Limit);
        }
        let anchor = if toggled { start } else { start + open.len() };
        let selection = event_argument.unwrap_or(anchor..anchor + literal.len());
        if visual {
            let before = mini::analyse(text, &self.document.placeholders, self.target);
            let after = mini::analyse(&change, &self.document.placeholders, self.target);
            if !mini::same_component_metadata(&before, &after) {
                return Outcome::Error(Notice::InvalidSelection);
            }
        }
        let mut next = self.document.clone();
        let valid = next.set_source(change.into());
        if color && let Some(effect) = &mut next.effect {
            if toggled {
                if !effect.include(anchor..anchor + literal.len()) {
                    return Outcome::Error(Notice::Limit);
                }
            } else if !effect.exclude(anchor..anchor + literal.len()) {
                return Outcome::Error(Notice::Limit);
            }
        }
        let result = self.commit(next, Some(selection));
        if !valid {
            self.notice = Some(Notice::InvalidSelection);
        }
        result
    }

    fn decode(&mut self, text: &str, threshold: u16) -> Outcome {
        // Разметку с действиями переносим как исходник, а не превращаем в простой текст.
        let analysis = mini::analyse(text, &self.document.placeholders, self.target);
        if analysis.issues.is_empty()
            && analysis
                .runs
                .iter()
                .any(mini::Run::contains_component_metadata)
        {
            let mut next = self.document.clone();
            next.source = Arc::from(text);
            next.effect = None;
            return self.commit(next, None);
        }
        let Some(decoded) = decode::decode(text, threshold) else {
            return Outcome::Error(Notice::InvalidFormat);
        };
        let options = ExportOptions {
            format: OutputFormat::MiniMessage,
            ..ExportOptions::default()
        };
        let Some(source) =
            export::render(&decoded.styled, &options).filter(|value| valid_source(value))
        else {
            return Outcome::Error(Notice::Limit);
        };
        let mut next = self.document.clone();
        next.source = source.into();
        next.effect = None;
        next.gradient.gradient = decoded.gradient;
        next.gradient.selected = 0;
        next.gradient.unicode = UnicodeStyle::Default;
        let outcome = self.commit(next, None);
        self.notice = Some(Notice::DecodeApproximate);
        outcome
    }

    fn open_share(&mut self, address: &str) -> Outcome {
        match share::parse(address) {
            Some(share::Imported::Gradient(settings, source)) => {
                let Some(raw) = plain_markup(&source).filter(|value| valid_source(value)) else {
                    return Outcome::Error(Notice::Limit);
                };
                let mut next = self.document.clone();
                next.effect = Some(EffectRange::all(raw.len()));
                next.source = raw.into();
                next.gradient = *settings;
                self.commit(next, None)
            }
            Some(share::Imported::Mini {
                source,
                scene,
                backdrop,
                placeholders,
            }) => {
                let mut next = self.document.clone();
                next.source = source.into();
                next.effect = None;
                next.placeholders = placeholders.into();
                self.scene = scene;
                self.backdrop = backdrop;
                self.invalidate_result();
                let _ = self.commit(next, None);
                Outcome::Changed
            }
            None => Outcome::Error(Notice::UnsupportedShare),
        }
    }

    fn copy(&self, kind: CopyKind) -> Option<String> {
        let result = self.result.as_ref()?;
        match kind {
            CopyKind::Output => Some(result.output.as_ref()?.to_string()),
            CopyKind::MiniRaw => Some(result.minimessage.as_ref()?.to_string()),
            CopyKind::MiniEscaped => Some(result.minimessage.as_ref()?.replace('\n', "\\n")),
            CopyKind::MiniJson => Some(result.json.as_ref()?.to_string()),
            CopyKind::MiniTree => Some(
                result
                    .analysis
                    .tree
                    .iter()
                    .map(|row| format!("{}{}\n", "  ".repeat(usize::from(row.depth)), row.tag))
                    .collect(),
            ),
            CopyKind::Share => {
                let source = result.minimessage.as_ref()?;
                if !valid_source(source) {
                    return None;
                }
                share::minimessage(
                    source,
                    self.scene,
                    self.backdrop,
                    &self.document.placeholders,
                )
            }
        }
    }
}

fn plain_markup(source: &Source) -> Option<String> {
    use msstudio_editor::color_workbench::ColorRun;
    let mut runs = Vec::<ColorRun>::new();
    for (index, (start, glyph)) in source.text.grapheme_indices(true).enumerate() {
        let decorations = source.decoration.get(index).copied().unwrap_or_default();
        let end = start + glyph.len();
        if let Some(last) = runs.last_mut()
            && last.decorations == decorations
        {
            last.range.end = end;
        } else {
            runs.push(ColorRun {
                range: start..end,
                rgb: None,
                decorations,
            });
        }
    }
    export::render(
        &GradientText {
            text: source.text.to_string(),
            runs,
        },
        &ExportOptions {
            format: OutputFormat::MiniMessage,
            ..ExportOptions::default()
        },
    )
}

fn shuffle(settings: &mut GradientSettings, randomize: bool) {
    let mut seed = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(1, |now| now.as_nanos() as u64 | 1);
    let mut random = || {
        // Развлекательная палитра, не источник секретов.
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let gradient = &settings.gradient;
    let mut colors: Vec<_> = gradient.stops().iter().map(|stop| stop.rgb()).collect();
    if randomize {
        for color in &mut colors {
            let bytes = random().to_le_bytes();
            *color = [bytes[0], bytes[1], bytes[2]];
        }
    } else {
        for index in (1..colors.len()).rev() {
            colors.swap(index, random() as usize % (index + 1));
        }
    }
    let stops = gradient
        .stops()
        .iter()
        .zip(colors)
        .map(|(stop, rgb)| Stop::new(stop.position(), rgb))
        .collect();
    settings.gradient = Gradient::new(stops, gradient.space()).unwrap_or_default();
}

fn preview_source(source: &str, lore: bool) -> Cow<'_, str> {
    if !source.contains("\\n") && !lore {
        return Cow::Borrowed(source);
    }
    let mut result = String::with_capacity(source.len());
    const LORE_DEFAULTS: &str = "<italic>";
    if lore {
        result.push_str(LORE_DEFAULTS);
    }
    let mut rest = source;
    while !rest.is_empty() {
        if let Some(len) = msstudio_editor::text_colors::minimessage_tag_len(rest) {
            result.push_str(&rest[..len]);
            rest = &rest[len..];
            continue;
        }
        let ch = rest.chars().next().expect("непустая строка");
        rest = &rest[ch.len_utf8()..];
        if ch == '\\' && rest.starts_with('\\') {
            result.push_str("\\\\");
            rest = &rest[1..];
        } else if ch == '\n' || ch == '\\' && rest.starts_with('n') {
            if ch == '\\' {
                rest = &rest[1..];
            }
            if lore {
                result.push_str("<reset>");
            }
            result.push('\n');
            if lore {
                result.push_str(LORE_DEFAULTS);
            }
        } else if ch != '\r' || !rest.starts_with('\n') {
            result.push(ch);
        }
    }
    Cow::Owned(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use msstudio_editor::text_colors::Color;

    fn source(state: &mut Workbench, text: &str) {
        state.dispatch(Action::Source {
            revision: state.revision,
            text: text.into(),
        });
    }

    #[test]
    fn one_document_applies_palette_and_rich_styles_in_one_history() {
        let mut state = Workbench::new();
        source(&mut state, "Ёж 😀");
        state.dispatch(Action::Style {
            revision: state.revision,
            range: 0..9,
            markup: Markup::Decoration(Decoration::Bold),
        });
        assert_eq!(&*state.model().source, "<bold>Ёж 😀</bold>");
        let source = state.model().source;
        state.dispatch(Action::SetStop(0, Stop::new(0, [255, 0, 0])));
        assert_eq!(state.model().source, source);
        let result = state.model().result.unwrap();
        assert_eq!(
            result.analysis.runs.first().unwrap().style.foreground,
            Some(Color::Rgb([255, 0, 0]))
        );
        assert!(result.analysis.runs.iter().all(|r| r.style.bold));
        state.dispatch(Action::Undo);
        assert_eq!(state.model().source, source);
        state.dispatch(Action::Undo);
        assert_eq!(&*state.model().source, "Ёж 😀");
    }

    #[test]
    fn export_blocks_losing_events_and_one_range_uses_selected_text() {
        let mut state = Workbench::new();
        state.dispatch(Action::ClearGradient);
        source(&mut state, "A <click:run_command:'/x'>Б</click>");
        let raw = state.model().source;
        let from = raw.find('Б').unwrap();
        state.dispatch(Action::ApplyGradient {
            revision: state.revision,
            range: from..from + 2,
        });
        let data = state.model().result.unwrap();
        assert!(data.analysis.runs.last().unwrap().events.click.is_some());
        assert_eq!(data.analysis.runs.first().unwrap().style.foreground, None);
        assert!(
            data.minimessage
                .as_ref()
                .unwrap()
                .contains("<click:run_command:'/x'>")
        );
        let mut options = state.model().gradient.options;
        options.format = OutputFormat::AmpersandRgb;
        state.dispatch(Action::Export(options));
        assert!(state.model().export_blocked);
        assert!(state.model().result.unwrap().output.is_none());
        assert!(matches!(
            state.dispatch(Action::Copy(CopyKind::Output)),
            Outcome::Error(Notice::IncompatibleOutput)
        ));
        assert!(matches!(
            state.dispatch(Action::Copy(CopyKind::MiniJson)),
            Outcome::Clipboard(_)
        ));
    }

    #[test]
    fn lore_projection_and_placeholders_do_not_change_source_or_export() {
        let mut state = Workbench::new();
        source(&mut state, "<red>A\\nB");
        let raw = state.model().source;
        let json = state.model().result.unwrap().json.clone();
        state.dispatch(Action::Preview(Scene::Lore));
        let result = state.model().result.unwrap();
        assert_eq!(result.analysis.text, "A\nB");
        assert_eq!(result.json, json);
        assert_eq!(state.model().source, raw);
        assert!(
            !result
                .analysis
                .tree
                .iter()
                .any(|row| row.tag.contains("reset"))
        );
    }
    #[test]
    fn paint_revision_does_not_invalidate_source_selection_and_drag_is_one_undo() {
        let mut state = Workbench::new();
        source(&mut state, "АБВГ");
        let revision = state.model().revision;
        state.dispatch(Action::ApplyGradient {
            revision,
            range: 2..6,
        });
        assert_eq!(state.model().revision, revision);
        let before = state.model().gradient.gradient;
        state.dispatch(Action::BeginPaletteGesture);
        for n in 1..90 {
            state.dispatch(Action::SetStop(0, Stop::new(0, [n, 0, 0])));
        }
        state.dispatch(Action::EndPaletteGesture);
        assert_eq!(state.model().revision, revision);
        state.dispatch(Action::Undo);
        assert_eq!(state.model().gradient.gradient, before);
        state.dispatch(Action::Style {
            revision,
            range: 2..6,
            markup: Markup::Decoration(Decoration::Bold),
        });
        assert_eq!(&*state.model().source, "А<bold>БВ</bold>Г");
    }

    #[test]
    fn invalid_remapped_escape_deactivates_effect_without_corrupting_source() {
        let mut state = Workbench::new();
        source(&mut state, r"a\b");
        state.dispatch(Action::ApplyGradient {
            revision: state.revision,
            range: 2..3,
        });
        let before = state.model().result.unwrap();
        let exported = before.minimessage.as_ref().unwrap();
        assert_eq!(
            mini::analyse(exported, &[], JsonTarget::Current).text,
            r"a\b"
        );
        source(&mut state, r"a\<");
        let model = state.model();
        assert!(!model.gradient_active);
        assert_eq!(model.notice, Some(Notice::InvalidSelection));
        assert_eq!(&*model.source, r"a\<");
        assert_eq!(model.result.unwrap().analysis.text, "a<");
    }

    #[test]
    fn manual_color_toggle_restores_gradient_and_clear_cannot_spread_events() {
        let mut state = Workbench::new();
        source(&mut state, "AB");
        state.dispatch(Action::ApplyGradient {
            revision: state.revision,
            range: 0..2,
        });
        let first = state.model().result.unwrap().analysis.runs[0]
            .style
            .foreground;
        let last = state
            .model()
            .result
            .unwrap()
            .analysis
            .runs
            .last()
            .unwrap()
            .style
            .foreground;
        state.dispatch(Action::Style {
            revision: state.revision,
            range: 0..1,
            markup: Markup::Color([255, 0, 0]),
        });
        assert_eq!(
            state.model().result.unwrap().analysis.runs[0]
                .style
                .foreground,
            Some(Color::Rgb([255, 0, 0]))
        );
        assert_eq!(
            state
                .model()
                .result
                .unwrap()
                .analysis
                .runs
                .last()
                .unwrap()
                .style
                .foreground,
            last
        );
        let selected = state.model().selected_range.unwrap();
        state.dispatch(Action::Style {
            revision: state.revision,
            range: selected,
            markup: Markup::Color([255, 0, 0]),
        });
        assert_eq!(&*state.model().source, "AB");
        assert_eq!(
            state.model().result.unwrap().analysis.runs[0]
                .style
                .foreground,
            first
        );
        source(&mut state, "<red><click:run_command:'/x'>A</red>B");
        let previous = state.model().source;
        assert!(matches!(
            state.dispatch(Action::ClearFormatting),
            Outcome::Error(Notice::InvalidSelection)
        ));
        assert_eq!(state.model().source, previous);
    }

    #[test]
    fn lore_defaults_do_not_replace_the_gradient_colors() {
        let mut state = Workbench::new();
        source(&mut state, "A\nB");
        let before = state.model().result.unwrap();
        state.dispatch(Action::Preview(Scene::Lore));
        let after = state.model().result.unwrap();
        let endpoints = |analysis: &Analysis| {
            [
                analysis.runs.first().unwrap().style.foreground,
                analysis.runs.last().unwrap().style.foreground,
            ]
        };
        assert_eq!(endpoints(&before.analysis), endpoints(&after.analysis));
        assert_eq!(before.minimessage, after.minimessage);
        assert_eq!(before.json, after.json);
    }
    #[test]
    fn escaped_newline_uses_same_palette_as_exported_visible_characters() {
        let mut state = Workbench::new();
        source(&mut state, r"AB\nCD");
        let preview = state.model().result.unwrap();
        assert_eq!(preview.analysis.text, "AB\nCD");
        let raw_output = preview.minimessage.as_ref().unwrap();
        assert!(raw_output.contains("\\n"));
        let canonical = mini::analyse(raw_output, &[], JsonTarget::Current);
        let non_break_colors = |value: &Analysis, chars: &str| {
            value
                .text
                .char_indices()
                .filter(|(_, c)| chars.contains(*c))
                .map(|(i, _)| {
                    value
                        .runs
                        .iter()
                        .find(|r| r.range.contains(&i))
                        .unwrap()
                        .style
                        .foreground
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            non_break_colors(&canonical, "ABCD"),
            non_break_colors(&preview.analysis, "ABCD")
        );
        state.dispatch(Action::Preview(Scene::Lore));
        assert_eq!(
            non_break_colors(&state.model().result.unwrap().analysis, "ABCD"),
            non_break_colors(&preview.analysis, "ABCD")
        );
    }
}
