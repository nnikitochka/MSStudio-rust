//! Два независимых локальных черновика и типизированные операции панели.

mod decode;
mod export;
mod mini;
mod preset;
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
use msstudio_projects::session::{ColorPreset, ColorPresets};
use unicode_segmentation::UnicodeSegmentation;

const MAX_HISTORY: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Gradient,
    MiniMessage,
}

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
    Preset,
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
    Mode(Mode),
    Source {
        revision: u64,
        mode: Mode,
        text: String,
    },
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
    ToMiniMessage,
    Copy(CopyKind),
    Decode {
        text: String,
        threshold: u16,
    },
    PresetSave(String),
    PresetLoad(usize),
    PresetRename {
        index: usize,
        name: String,
    },
    PresetDelete(usize),
    PresetImport(String),
    OpenShare(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    Limit,
    InvalidFormat,
    InvalidPreset,
    DecodeApproximate,
    DecodePresetApproximate,
    EmptySelection,
    UnsupportedShare,
}

#[derive(Clone, Debug)]
pub enum Outcome {
    Unchanged,
    Changed,
    PresetsChanged,
    Clipboard(String),
    Error(Notice),
}

#[derive(Clone)]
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

#[derive(Clone)]
struct Source {
    text: Arc<str>,
    decoration: Arc<[Decorations]>,
}

impl Source {
    fn new(text: impl Into<Arc<str>>) -> Self {
        Self {
            text: text.into(),
            decoration: Arc::from([]),
        }
    }
}

struct History {
    current: Source,
    undo: VecDeque<Source>,
    redo: Vec<Source>,
    selected: Option<Range<usize>>,
}

impl History {
    fn new(text: &str) -> Self {
        Self {
            current: Source::new(text),
            undo: VecDeque::new(),
            redo: Vec::new(),
            selected: None,
        }
    }

    fn set(&mut self, next: Source) {
        if self.undo.len() == MAX_HISTORY {
            self.undo.pop_front();
        }
        let previous = std::mem::replace(&mut self.current, next);
        self.undo.push_back(previous);
        self.redo.clear();
        self.selected = None;
    }

    fn step(&mut self, redo: bool) -> bool {
        if redo {
            if let Some(value) = self.redo.pop() {
                self.undo
                    .push_back(std::mem::replace(&mut self.current, value));
                self.selected = None;
                return true;
            }
        } else if let Some(value) = self.undo.pop_back() {
            self.redo.push(std::mem::replace(&mut self.current, value));
            self.selected = None;
            return true;
        }
        false
    }
}

#[derive(Clone)]
pub struct GradientResult {
    pub styled: GradientText,
    pub output: Option<String>,
    pub bar: [Rgb; PREVIEW_SAMPLES],
}

#[derive(Clone)]
pub struct MiniResult {
    pub analysis: Analysis,
    pub json: Option<String>,
}

pub struct Model {
    pub mode: Mode,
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
    pub gradient_result: Option<Arc<GradientResult>>,
    pub mini_result: Option<Arc<MiniResult>>,
    pub placeholders: Arc<[Placeholder]>,
    pub preset_names: Arc<[String]>,
    pub notice: Option<Notice>,
    pub exact_decode: bool,
}

pub struct Workbench {
    mode: Mode,
    gradient_source: History,
    mini_source: History,
    gradient: GradientSettings,
    gradient_result: Option<Arc<GradientResult>>,
    mini_result: Option<Arc<MiniResult>>,
    exact_decoded: Option<GradientText>,
    scene: Scene,
    other_scene: Scene,
    backdrop: Backdrop,
    developer: DeveloperOutput,
    target: JsonTarget,
    placeholders: Arc<[Placeholder]>,
    preset_names: Arc<[String]>,
    notice: Option<Notice>,
    revision: u64,
}

impl Workbench {
    pub fn new(presets: &ColorPresets) -> Self {
        let mut this = Self {
            mode: Mode::Gradient,
            gradient_source: History::new("MS Studio"),
            mini_source: History::new("<gradient:#54daf4:#545eb6>MS Studio</gradient>"),
            gradient: GradientSettings::default(),
            gradient_result: None,
            mini_result: None,
            exact_decoded: None,
            scene: Scene::Plain,
            other_scene: Scene::ChatClosed,
            backdrop: Backdrop::default(),
            developer: DeveloperOutput::Source,
            target: JsonTarget::Current,
            placeholders: Arc::from([]),
            preset_names: preset::names(presets),
            notice: None,
            revision: 1,
        };
        this.ensure();
        this
    }

    pub fn model(&self) -> Model {
        let draft = self.draft();
        Model {
            mode: self.mode,
            source: Arc::clone(&draft.current.text),
            revision: self.revision,
            selected_range: draft.selected.clone(),
            can_undo: !draft.undo.is_empty(),
            can_redo: !draft.redo.is_empty(),
            scene: self.scene,
            backdrop: self.backdrop,
            developer: self.developer,
            target: self.target,
            gradient: self.gradient.clone(),
            gradient_result: self.gradient_result.clone(),
            mini_result: self.mini_result.clone(),
            placeholders: Arc::clone(&self.placeholders),
            preset_names: Arc::clone(&self.preset_names),
            notice: self.notice,
            exact_decode: self.exact_decoded.is_some(),
        }
    }

    fn draft(&self) -> &History {
        match self.mode {
            Mode::Gradient => &self.gradient_source,
            Mode::MiniMessage => &self.mini_source,
        }
    }

    fn draft_mut(&mut self) -> &mut History {
        match self.mode {
            Mode::Gradient => &mut self.gradient_source,
            Mode::MiniMessage => &mut self.mini_source,
        }
    }

    pub fn ensure(&mut self) {
        match self.mode {
            Mode::Gradient if self.gradient_result.is_none() => {
                let draft = &self.gradient_source.current;
                let settings = &self.gradient;
                let styled = self.exact_decoded.clone().or_else(|| {
                    settings.gradient.styled(
                        &draft.text,
                        &draft.decoration,
                        settings.unicode,
                        settings.group,
                        settings.trim_spaces,
                    )
                });
                self.gradient_result = styled.map(|styled| {
                    Arc::new(GradientResult {
                        output: (self.exact_decoded.is_none())
                            .then(|| {
                                export::compact_minimessage(
                                    &styled,
                                    &settings.gradient,
                                    &settings.options,
                                )
                            })
                            .flatten()
                            .or_else(|| export::render(&styled, &settings.options)),
                        styled,
                        bar: settings.gradient.preview_samples(),
                    })
                });
            }
            Mode::MiniMessage if self.mini_result.is_none() => {
                let source = &self.mini_source.current.text;
                let mut analysis = mini::analyse(source, &self.placeholders, self.target);
                // JSON и дерево описывают оригинал, а не синтетические переносы и сбросы сцены.
                let json = analysis.json(self.target);
                if json.is_none() && analysis.issues.is_empty() {
                    analysis.issues.push(Issue::Limit);
                }
                if let Cow::Owned(projected) = preview_source(source, self.scene == Scene::Lore) {
                    let display = mini::analyse(&projected, &self.placeholders, self.target);
                    analysis.text = display.text;
                    analysis.runs = display.runs;
                    for issue in display.issues {
                        if !analysis.issues.contains(&issue) {
                            analysis.issues.push(issue);
                        }
                    }
                }
                self.mini_result = Some(Arc::new(MiniResult { analysis, json }));
            }
            _ => {}
        }
    }

    pub fn release_preview(&mut self) {
        self.gradient_result = None;
        self.mini_result = None;
    }

    fn change_source(&mut self, source: Source) {
        self.draft_mut().set(source);
        self.revision = self.revision.wrapping_add(1);
        self.invalidate_current();
    }

    fn invalidate_current(&mut self) {
        match self.mode {
            Mode::Gradient => {
                self.exact_decoded = None;
                self.gradient_result = None;
            }
            Mode::MiniMessage => self.mini_result = None,
        }
    }

    pub fn dispatch(&mut self, action: Action, presets: &mut ColorPresets) -> Outcome {
        self.notice = None;
        let result = self.apply(action, presets);
        if matches!(result, Outcome::PresetsChanged) {
            self.preset_names = preset::names(presets);
        }
        if let Outcome::Error(notice) = result {
            self.notice = Some(notice);
        }
        self.ensure();
        result
    }

    fn apply(&mut self, action: Action, presets: &mut ColorPresets) -> Outcome {
        match action {
            Action::Mode(mode) => {
                if self.mode == mode {
                    return Outcome::Unchanged;
                }
                self.switch_mode(mode);
            }
            Action::Source {
                revision,
                mode,
                text,
            } if revision == self.revision && mode == self.mode => {
                if !valid_source(&text) {
                    return Outcome::Error(Notice::Limit);
                }
                let previous = &self.draft().current;
                if text == previous.text.as_ref() {
                    return Outcome::Unchanged;
                }
                let retained = if self.mode == Mode::Gradient {
                    transfer_decorations(previous, &text)
                } else {
                    Arc::from([])
                };
                self.change_source(Source {
                    text: text.into(),
                    decoration: retained,
                });
            }
            Action::Source { .. } => return Outcome::Unchanged,
            Action::Style {
                revision,
                range,
                markup,
            } => {
                if revision != self.revision {
                    return Outcome::Unchanged;
                }
                if !self.style(range, markup) {
                    return Outcome::Error(Notice::Limit);
                }
            }
            Action::ClearFormatting => {
                let source = self.draft().current.clone();
                if self.mode == Mode::Gradient {
                    self.change_source(Source::new(source.text));
                } else {
                    let analysis = mini::analyse(&source.text, &self.placeholders, self.target);
                    if analysis.issues.contains(&Issue::Limit) {
                        return Outcome::Error(Notice::Limit);
                    }
                    let mut literal = String::new();
                    msstudio_editor::color_workbench::escape_minimessage(
                        &analysis.text,
                        &mut literal,
                    );
                    if !valid_source(&literal) {
                        return Outcome::Error(Notice::Limit);
                    }
                    self.change_source(Source::new(literal));
                }
            }
            Action::Undo | Action::Redo => {
                if !self.draft_mut().step(matches!(action, Action::Redo)) {
                    return Outcome::Unchanged;
                }
                self.revision = self.revision.wrapping_add(1);
                self.invalidate_current();
            }
            Action::Preview(scene) => {
                if self.mode == Mode::MiniMessage
                    && (scene == Scene::Lore || self.scene == Scene::Lore)
                {
                    self.mini_result = None;
                }
                self.scene = scene;
            }
            Action::Backdrop(background) => self.backdrop = background,
            Action::Developer(tab) => self.developer = tab,
            Action::JsonTarget(target) => {
                self.target = target;
                self.mini_result = None;
            }
            Action::Placeholder(index, entry) => {
                if !entry.valid()
                    || index >= self.placeholders.len()
                    || self
                        .placeholders
                        .iter()
                        .enumerate()
                        .any(|(i, value)| i != index && value.name == entry.name)
                {
                    return Outcome::Error(Notice::InvalidFormat);
                }
                Arc::make_mut(&mut self.placeholders)[index] = entry;
                self.mini_result = None;
            }
            Action::AddPlaceholder => {
                if self.placeholders.len() == MAX_PLACEHOLDERS {
                    return Outcome::Error(Notice::Limit);
                }
                let mut entries = self.placeholders.to_vec();
                let name = (1..=MAX_PLACEHOLDERS)
                    .map(|index| format!("name{index}"))
                    .find(|name| entries.iter().all(|entry| &entry.name != name))
                    .expect("остался свободный ключ");
                entries.push(Placeholder {
                    name,
                    value: String::new(),
                });
                self.placeholders = entries.into();
                self.mini_result = None;
            }
            Action::RemovePlaceholder(index) => {
                if index >= self.placeholders.len() {
                    return Outcome::Unchanged;
                }
                let mut entries = self.placeholders.to_vec();
                entries.remove(index);
                self.placeholders = entries.into();
                self.mini_result = None;
            }
            Action::SelectStop(index) if index < self.gradient.gradient.stops().len() => {
                self.gradient.selected = index;
            }
            Action::SelectStop(_) => return Outcome::Unchanged,
            Action::Space(space) => {
                self.gradient.gradient.set_space(space);
                self.invalidate_gradient();
            }
            Action::Unicode(unicode) => {
                self.gradient.unicode = unicode;
                self.invalidate_gradient();
            }
            Action::AddStop(position) => {
                let color = self.gradient.gradient.sample(f64::from(position));
                let Some(index) = self.gradient.gradient.insert(Stop::new(position, color)) else {
                    return Outcome::Error(Notice::Limit);
                };
                self.gradient.selected = index;
                self.invalidate_gradient();
            }
            Action::SetStop(index, stop) => {
                let Some(index) = self.gradient.gradient.change(index, stop) else {
                    return Outcome::Unchanged;
                };
                self.gradient.selected = index;
                self.invalidate_gradient();
            }
            Action::RemoveStop(index) => {
                if !self.gradient.gradient.remove(index) {
                    return Outcome::Unchanged;
                }
                self.gradient.selected = index.min(self.gradient.gradient.stops().len() - 1);
                self.invalidate_gradient();
            }
            Action::StopCount(count) => {
                let count = count.clamp(1, MAX_STOPS);
                if count == self.gradient.gradient.stops().len() {
                    return Outcome::Unchanged;
                }
                let stops = (0..count)
                    .map(|i| {
                        let position = (i * usize::from(COLOR_POSITION_MAX)
                            / count.saturating_sub(1).max(1))
                            as u16;
                        Stop::new(position, self.gradient.gradient.sample(f64::from(position)))
                    })
                    .collect();
                self.gradient.gradient =
                    Gradient::new(stops, self.gradient.gradient.space()).unwrap_or_default();
                self.gradient.selected = 0;
                self.invalidate_gradient();
            }
            Action::Invert => {
                self.gradient.gradient.invert();
                self.invalidate_gradient();
            }
            Action::Reverse => {
                self.gradient.gradient.reverse();
                self.gradient.selected =
                    self.gradient.gradient.stops().len() - 1 - self.gradient.selected;
                self.invalidate_gradient();
            }
            Action::Distribute => {
                self.gradient.gradient.distribute();
                self.invalidate_gradient();
            }
            Action::Duplicate => {
                let stop = self.gradient.gradient.stops()[self.gradient.selected];
                let Some(index) = self.gradient.gradient.insert(stop) else {
                    return Outcome::Error(Notice::Limit);
                };
                self.gradient.selected = index;
                self.gradient.gradient.distribute();
                self.invalidate_gradient();
            }
            Action::Randomize | Action::Shuffle => {
                self.shuffle(matches!(action, Action::Randomize));
            }
            Action::Export(options) => {
                if !options.valid() {
                    return Outcome::Error(Notice::InvalidFormat);
                }
                self.gradient.options = options;
                self.gradient_result = None;
            }
            Action::Group(group) => {
                self.gradient.group = group.clamp(1, 4);
                self.invalidate_gradient();
            }
            Action::TrimSpaces(trim) => {
                self.gradient.trim_spaces = trim;
                self.invalidate_gradient();
            }
            Action::ToMiniMessage => {
                let Some(result) = &self.gradient_result else {
                    return Outcome::Unchanged;
                };
                let options = ExportOptions {
                    format: OutputFormat::MiniMessage,
                    ..ExportOptions::default()
                };
                let minimessage = (self.exact_decoded.is_none())
                    .then(|| {
                        export::compact_minimessage(
                            &result.styled,
                            &self.gradient.gradient,
                            &options,
                        )
                    })
                    .flatten()
                    .or_else(|| export::render(&result.styled, &options));
                let Some(text) = minimessage.filter(|text| valid_source(text)) else {
                    return Outcome::Error(Notice::Limit);
                };
                self.switch_mode(Mode::MiniMessage);
                self.change_source(Source::new(text));
                self.gradient_result = None;
            }
            Action::Copy(kind) => {
                if self.exact_decoded.is_some()
                    && self.mode == Mode::Gradient
                    && matches!(kind, CopyKind::Preset | CopyKind::Share)
                {
                    return Outcome::Error(Notice::DecodePresetApproximate);
                }
                return self
                    .copy(kind)
                    .map_or(Outcome::Error(Notice::InvalidFormat), Outcome::Clipboard);
            }
            Action::Decode { text, threshold } => {
                let Some(decoded) = decode::decode(&text, threshold) else {
                    return Outcome::Error(Notice::InvalidFormat);
                };
                self.switch_mode(Mode::Gradient);
                self.reset_gradient_source(Source {
                    text: Arc::from(decoded.styled.text.as_str()),
                    decoration: decoded.decorations.into(),
                });
                self.gradient.gradient = decoded.gradient;
                self.gradient.unicode = UnicodeStyle::Default;
                self.gradient.selected = 0;
                self.exact_decoded = Some(decoded.styled);
                self.notice = Some(Notice::DecodeApproximate);
            }
            Action::PresetSave(name) => {
                if self.exact_decoded.is_some() {
                    return Outcome::Error(Notice::DecodePresetApproximate);
                }
                let Some(payload) = preset::export(&self.gradient, &self.gradient_source.current)
                else {
                    return Outcome::Error(Notice::InvalidPreset);
                };
                if !presets.insert(ColorPreset { name, payload }) {
                    return Outcome::Error(Notice::InvalidPreset);
                }
                return Outcome::PresetsChanged;
            }
            Action::PresetRename { index, name } => {
                return if presets.rename(index, name) {
                    Outcome::PresetsChanged
                } else {
                    Outcome::Error(Notice::InvalidPreset)
                };
            }
            Action::PresetDelete(index) => {
                return if presets.remove(index) {
                    Outcome::PresetsChanged
                } else {
                    Outcome::Unchanged
                };
            }
            Action::PresetLoad(index) => {
                let Some(preset) = presets.entries().get(index) else {
                    return Outcome::Unchanged;
                };
                let Some((settings, source)) = preset::import(&preset.payload) else {
                    return Outcome::Error(Notice::InvalidPreset);
                };
                self.apply_gradient(settings, source);
            }
            Action::PresetImport(payload) => {
                let Some((settings, source)) = preset::import(&payload) else {
                    return Outcome::Error(Notice::InvalidPreset);
                };
                self.apply_gradient(settings, source);
            }
            Action::OpenShare(address) => match share::parse(&address) {
                Some(share::Imported::Gradient(settings, source)) => {
                    self.apply_gradient(*settings, source)
                }
                Some(share::Imported::Mini {
                    source,
                    scene,
                    backdrop,
                    placeholders,
                }) => {
                    self.switch_mode(Mode::MiniMessage);
                    self.change_source(Source::new(source));
                    self.scene = scene;
                    self.backdrop = backdrop;
                    self.placeholders = placeholders.into();
                }
                None => return Outcome::Error(Notice::UnsupportedShare),
            },
        }
        Outcome::Changed
    }

    fn switch_mode(&mut self, mode: Mode) {
        if self.mode != mode {
            self.mode = mode;
            std::mem::swap(&mut self.scene, &mut self.other_scene);
            self.revision = self.revision.wrapping_add(1);
            self.release_preview();
        }
    }

    fn apply_gradient(&mut self, settings: GradientSettings, source: Source) {
        self.switch_mode(Mode::Gradient);
        self.gradient = settings;
        self.reset_gradient_source(source);
    }

    fn reset_gradient_source(&mut self, current: Source) {
        // Импорт заменяет черновик вместе с настройками. Текстовая история
        // предыдущего градиента не относится к новой палитре.
        self.gradient_source = History {
            current,
            undo: VecDeque::new(),
            redo: Vec::new(),
            selected: None,
        };
        self.revision = self.revision.wrapping_add(1);
        self.invalidate_gradient();
    }

    fn invalidate_gradient(&mut self) {
        self.exact_decoded = None;
        self.gradient_result = None;
    }

    fn shuffle(&mut self, randomize: bool) {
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
        let gradient = &self.gradient.gradient;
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
        self.gradient.gradient = Gradient::new(stops, gradient.space()).unwrap_or_default();
        self.invalidate_gradient();
    }

    fn style(&mut self, range: Range<usize>, markup: Markup) -> bool {
        let current = &self.draft().current;
        let text = &current.text;
        if range.start > range.end || text.get(range.clone()).is_none() {
            return false;
        }
        if self.mode == Mode::Gradient {
            let Markup::Decoration(decoration) = markup else {
                return false;
            };
            let mut values = current.decoration.to_vec();
            values.resize(text.graphemes(true).count(), Decorations::default());
            let start = if range.is_empty() {
                0
            } else {
                text[..range.start].graphemes(true).count()
            };
            let end = if range.is_empty() {
                values.len()
            } else {
                text[..range.end].graphemes(true).count().min(values.len())
            };
            let Some(values_range) = values.get_mut(start..end) else {
                return false;
            };
            let enable = !values_range.iter().all(|value| value.contains(decoration));
            for value in values_range {
                value.set(decoration, enable);
            }
            self.change_source(Source {
                text: Arc::clone(text),
                decoration: values.into(),
            });
            self.draft_mut().selected = Some(range);
            return true;
        }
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
                    return false;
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
                    _ => return false,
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
            return false;
        }
        let selection = event_argument.unwrap_or_else(|| {
            let anchor = if toggled { start } else { start + open.len() };
            anchor..anchor + literal.len()
        });
        self.change_source(Source::new(change));
        self.draft_mut().selected = Some(selection);
        true
    }

    fn copy(&self, kind: CopyKind) -> Option<String> {
        match kind {
            CopyKind::Output => self.gradient_result.as_ref()?.output.clone(),
            CopyKind::MiniRaw => Some(self.mini_source.current.text.to_string()),
            CopyKind::MiniEscaped => Some(self.mini_source.current.text.replace('\n', "\\n")),
            CopyKind::MiniJson => self.mini_result.as_ref()?.json.clone(),
            CopyKind::MiniTree => {
                let tree = &self.mini_result.as_ref()?.analysis.tree;
                Some(
                    tree.iter()
                        .map(|row| format!("{}{}\n", "  ".repeat(usize::from(row.depth)), row.tag))
                        .collect(),
                )
            }
            CopyKind::Preset => preset::export(&self.gradient, &self.gradient_source.current),
            CopyKind::Share => match self.mode {
                Mode::Gradient => share::gradient(&self.gradient, &self.gradient_source.current),
                Mode::MiniMessage => share::minimessage(
                    &self.mini_source.current.text,
                    self.scene,
                    self.backdrop,
                    &self.placeholders,
                ),
            },
        }
    }
}

fn preview_source(source: &str, lore: bool) -> Cow<'_, str> {
    if !source.contains("\\n") && !lore {
        return Cow::Borrowed(source);
    }
    let mut result = String::with_capacity(source.len());
    const LORE_DEFAULTS: &str = "<dark_purple><italic>";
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

fn transfer_decorations(previous: &Source, next: &str) -> Arc<[Decorations]> {
    if previous.decoration.is_empty() {
        return Arc::from([]);
    }
    let old_len = previous.text.graphemes(true).count();
    let new_len = next.graphemes(true).count();
    let prefix = previous
        .text
        .graphemes(true)
        .zip(next.graphemes(true))
        .take_while(|(left, right)| left == right)
        .count();
    let suffix = previous
        .text
        .graphemes(true)
        .rev()
        .zip(next.graphemes(true).rev())
        .take(old_len.min(new_len).saturating_sub(prefix))
        .take_while(|(left, right)| left == right)
        .count();
    let mut result = vec![Decorations::default(); new_len];
    for (index, decorated) in result.iter_mut().take(prefix).enumerate() {
        *decorated = previous.decoration.get(index).copied().unwrap_or_default();
    }
    for i in 0..suffix {
        result[new_len - 1 - i] = previous
            .decoration
            .get(old_len - 1 - i)
            .copied()
            .unwrap_or_default();
    }
    result.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styled_selection_is_a_single_undo_step_and_keeps_mini_source_separate() {
        let mut presets = ColorPresets::default();
        let mut state = Workbench::new(&presets);
        state.dispatch(Action::Mode(Mode::MiniMessage), &mut presets);
        state.dispatch(
            Action::Source {
                revision: state.revision,
                mode: Mode::MiniMessage,
                text: "😀 Я".into(),
            },
            &mut presets,
        );
        state.dispatch(
            Action::Style {
                revision: state.revision,
                range: 5..7,
                markup: Markup::Decoration(Decoration::Bold),
            },
            &mut presets,
        );
        assert_eq!(&*state.model().source, "😀 <bold>Я</bold>");
        assert_eq!(state.model().selected_range, Some(11..13));
        state.dispatch(Action::Undo, &mut presets);
        assert_eq!(&*state.model().source, "😀 Я");
        state.dispatch(Action::Redo, &mut presets);
        assert_eq!(&*state.model().source, "😀 <bold>Я</bold>");
        state.dispatch(Action::Mode(Mode::Gradient), &mut presets);
        assert_eq!(&*state.model().source, "MS Studio");
    }

    #[test]
    fn lore_stops_style_at_physical_line_and_full_json_keeps_it() {
        let mut presets = ColorPresets::default();
        let mut state = Workbench::new(&presets);
        state.dispatch(Action::Mode(Mode::MiniMessage), &mut presets);
        state.dispatch(
            Action::Source {
                revision: state.revision,
                mode: Mode::MiniMessage,
                text: "<red>A\\nB".into(),
            },
            &mut presets,
        );
        state.dispatch(Action::Preview(Scene::Lore), &mut presets);
        let sampled = state.model().mini_result.unwrap();
        assert_eq!(sampled.analysis.text, "A\nB");
        assert_ne!(
            sampled.analysis.runs.first().unwrap().style.foreground,
            sampled.analysis.runs.last().unwrap().style.foreground
        );
        assert!(sampled.json.as_ref().unwrap().contains("#ff5555"));
        assert!(
            !sampled
                .analysis
                .tree
                .iter()
                .any(|r| r.tag.contains("reset"))
        );
        assert_eq!(state.model().scene, Scene::Lore);
        state.dispatch(Action::Mode(Mode::Gradient), &mut presets);
        assert_eq!(state.model().scene, Scene::Plain);
        state.dispatch(Action::Mode(Mode::MiniMessage), &mut presets);
        assert_eq!(state.model().scene, Scene::Lore);
    }
}
