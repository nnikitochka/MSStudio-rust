use std::sync::Arc;

use eframe::egui::{
    self, Color32, ComboBox, Id, Key as Keyboard, Modifiers, RichText, Sense, Shape, Stroke, Ui,
    pos2, vec2,
};
use msstudio_app::color_workbench::{
    self as cw, Action, Backdrop, ColorSpace, CopyKind, Decoration, Markup, Mode, Model,
    OutputFormat, Scene, Stop, UnicodeStyle,
};

use super::copy;
use crate::localization::{Key, Localization};

fn choice<T: Copy + PartialEq>(
    ui: &mut Ui,
    id: &str,
    value: T,
    options: &[T],
    label: impl Fn(T) -> &'static str,
) -> Option<T> {
    let mut next = value;
    ComboBox::from_id_salt(id)
        .selected_text(label(value))
        .show_ui(ui, |ui| {
            for &option in options {
                ui.selectable_value(&mut next, option, label(option));
            }
        });
    (value != next).then_some(next)
}

const MINI_SCENES: [Scene; 5] = [
    Scene::ChatClosed,
    Scene::ChatOpen,
    Scene::Lore,
    Scene::Hologram,
    Scene::ServerList,
];

pub(super) fn preview_profile(
    ui: &mut Ui,
    model: &Model,
    local: Localization,
    commands: &mut Vec<Action>,
) {
    let label = |scene| {
        local.text(match scene {
            Scene::Plain => Key::ColorScenePlain,
            Scene::ChatOpen => Key::ColorSceneOpen,
            Scene::ChatClosed => Key::ColorSceneClosed,
            Scene::Hologram => Key::ColorSceneHologram,
            Scene::ServerList => Key::ColorSceneMotd,
            Scene::TabHeader => Key::ColorSceneTabHeader,
            Scene::TabFooter => Key::ColorSceneTabFooter,
            Scene::TabPlayer => Key::ColorSceneTabPlayer,
            Scene::ChestTitle => Key::ColorSceneChest,
            Scene::ItemName => Key::ColorSceneItem,
            Scene::Lore => Key::ColorSceneLore,
        })
    };
    let scenes = if model.mode == Mode::Gradient {
        &Scene::ALL[..]
    } else {
        &MINI_SCENES
    };
    let current = if scenes.contains(&model.scene) {
        model.scene
    } else {
        scenes[0]
    };
    if let Some(value) = choice(ui, "colors-scene", current, scenes, label) {
        commands.push(Action::Preview(value));
    }
    if model.scene != Scene::ServerList
        && let Some(value) = choice(
            ui,
            "colors-backdrop",
            model.backdrop,
            &Backdrop::ALL,
            |bg| {
                local.text(match bg {
                    Backdrop::Grass => Key::ColorBackdropGrass,
                    Backdrop::Desert => Key::ColorBackdropDesert,
                    Backdrop::Stone => Key::ColorBackdropStone,
                    Backdrop::Water => Key::ColorBackdropWater,
                })
            },
        )
    {
        commands.push(Action::Backdrop(value));
    }
}

pub(super) fn styles(
    ui: &mut Ui,
    model: &Model,
    selected: std::ops::Range<usize>,
    local: Localization,
    commands: &mut Vec<Action>,
) {
    ui.horizontal_wrapped(|ui| {
        let mut markup = None;
        for (decoration, letter, hint) in [
            (Decoration::Bold, "B", Key::ColorBold),
            (Decoration::Italic, "I", Key::ColorItalic),
            (Decoration::Underline, "U", Key::ColorUnderline),
            (Decoration::Strike, "S", Key::ColorStrike),
            (Decoration::Obfuscated, "?", Key::ColorObfuscated),
        ] {
            let rich = match decoration {
                Decoration::Bold => RichText::new(letter).strong(),
                Decoration::Italic => RichText::new(letter).italics(),
                Decoration::Underline => RichText::new(letter).underline(),
                Decoration::Strike => RichText::new(letter).strikethrough(),
                Decoration::Obfuscated => RichText::new(letter),
            };
            if ui.button(rich).on_hover_text(local.text(hint)).clicked() {
                markup = Some(Markup::Decoration(decoration));
            }
        }
        if model.mode == Mode::MiniMessage {
            ui.menu_button(local.text(Key::ColorWorkbench), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.set_max_width(230.);
                    for (i, (name, rgb)) in cw::NAMED_COLORS
                        .iter()
                        .zip([
                            [0, 0, 0],
                            [0, 0, 170],
                            [0, 170, 0],
                            [0, 170, 170],
                            [170, 0, 0],
                            [170, 0, 170],
                            [255, 170, 0],
                            [170, 170, 170],
                            [85, 85, 85],
                            [85, 85, 255],
                            [85, 255, 85],
                            [85, 255, 255],
                            [255, 85, 85],
                            [255, 85, 255],
                            [255, 255, 85],
                            [255, 255, 255],
                        ])
                        .enumerate()
                    {
                        let (rect, hit) = ui.allocate_exact_size(vec2(19., 19.), Sense::click());
                        ui.painter().rect_filled(
                            rect.shrink(1.),
                            3.,
                            Color32::from_rgb(rgb[0], rgb[1], rgb[2]),
                        );
                        if hit.on_hover_text(*name).clicked() {
                            markup = Some(Markup::NamedColor(i));
                            ui.close();
                        }
                    }
                });
            });
            let id = ui.make_persistent_id("mini-color");
            let mut custom = ui
                .data_mut(|d| d.get_temp::<[u8; 3]>(id))
                .unwrap_or([84, 218, 244]);
            if ui.color_edit_button_srgb(&mut custom).changed() {
                ui.data_mut(|d| d.insert_temp(id, custom));
            }
            if ui.button(local.text(Key::ColorApplyHex)).clicked() {
                markup = Some(Markup::Color(custom));
            }
            ui.menu_button(local.text(Key::ColorEvents), |ui| {
                for (variant, text) in [
                    (Markup::ClickUrl, Key::ColorEventUrl),
                    (Markup::RunCommand, Key::ColorEventRun),
                    (Markup::SuggestCommand, Key::ColorEventSuggest),
                    (Markup::HoverText, Key::ColorEventHover),
                    (Markup::Insertion, Key::ColorPreviewInsertion),
                ] {
                    if ui.button(local.text(text)).clicked() {
                        markup = Some(variant);
                        ui.close();
                    }
                }
            });
        }
        if ui.button(local.text(Key::ColorClearStyles)).clicked() {
            commands.push(Action::ClearFormatting);
        }
        if let Some(markup) = markup {
            commands.push(Action::Style {
                revision: model.revision,
                range: selected,
                markup,
            });
        }
    });
}

const FORMATS: [&str; 7] = [
    "&#rrggbb",
    "MiniMessage",
    "JSON",
    "§x§r§r§g§g§b§b",
    "&x&r&r&g&g&b&b",
    "<#rrggbb>",
    "BBCode",
];

pub(super) fn format(ui: &mut Ui, model: &Model, local: Localization, commands: &mut Vec<Action>) {
    if let Some(format) = choice(
        ui,
        "colors-format",
        model.gradient.options.format,
        &OutputFormat::ALL,
        |format| {
            if format == OutputFormat::Custom {
                local.text(Key::ColorCustom)
            } else {
                FORMATS[format as usize]
            }
        },
    ) {
        let mut options = model.gradient.options.clone();
        options.format = format;
        commands.push(Action::Export(options));
    }
}

pub(super) fn gradient(
    ui: &mut Ui,
    model: &Model,
    local: Localization,
    commands: &mut Vec<Action>,
) {
    ui.label(RichText::new(local.text(Key::ColorStops)).strong());
    timeline(ui, model, local, commands);
    let stops = model.gradient.gradient.stops();
    let index = model.gradient.selected;
    let active = stops[index];
    ui.horizontal_wrapped(|ui| {
        let mut rgb = active.rgb();
        let mut position = f64::from(active.position()) / 100.;
        let mut count = stops.len();
        let picked = ui.color_edit_button_srgb(&mut rgb).changed();
        let edited = ui
            .add(
                egui::DragValue::new(&mut position)
                    .range(0. ..=100.)
                    .speed(0.25)
                    .fixed_decimals(2)
                    .suffix("%"),
            )
            .changed();
        if picked || edited {
            commands.push(Action::SetStop(
                index,
                Stop::new((position * 100.).round() as u16, rgb),
            ));
        }
        ui.push_id("stop-hex", |ui| {
            let id = ui.make_persistent_id("hex-string");
            let mut hex = ui
                .data_mut(|d| d.get_temp::<(usize, [u8; 3], String)>(id))
                .filter(|&(saved, color, _)| saved == index && color == active.rgb())
                .map_or_else(|| cw::hex_color(rgb, false), |(_, _, hex)| hex);
            let hit = ui.add(
                egui::TextEdit::singleline(&mut hex)
                    .desired_width(68.)
                    .char_limit(7),
            );
            if hit.changed() {
                ui.data_mut(|d| d.insert_temp(id, (index, active.rgb(), hex.clone())));
                if let Some(rgb) = cw::parse_hex(&hex) {
                    commands.push(Action::SetStop(index, Stop::new(active.position(), rgb)));
                }
            }
        });
        if ui
            .add(
                egui::DragValue::new(&mut count)
                    .range(1..=cw::MAX_STOPS)
                    .prefix(local.text(Key::ColorCount)),
            )
            .changed()
        {
            commands.push(Action::StopCount(count));
        }
        if ui
            .add_enabled(count < cw::MAX_STOPS, egui::Button::new("+"))
            .on_hover_text(local.text(Key::ColorAddStop))
            .clicked()
        {
            let neighbor = stops
                .get(index + 1)
                .or_else(|| index.checked_sub(1).and_then(|i| stops.get(i)));
            let at = neighbor.map_or(cw::COLOR_POSITION_MAX, |s| {
                (active.position() + s.position()) / 2
            });
            commands.push(Action::AddStop(at));
        }
        if ui
            .add_enabled(count > 1, egui::Button::new("−"))
            .on_hover_text(local.text(Key::ColorRemoveStop))
            .clicked()
        {
            commands.push(Action::RemoveStop(index));
        }
        if let Some(space) = choice(
            ui,
            "colors-space",
            model.gradient.gradient.space(),
            &ColorSpace::ALL,
            |space| ["sRGB", "HSL", "OKLab", "OKLCH", "CIELAB", "Luv LCh"][space as usize],
        ) {
            commands.push(Action::Space(space));
        }
        ui.menu_button(local.text(Key::ColorPaletteTools), |ui| {
            for (action, name) in [
                (Action::Reverse, Key::ColorReverse),
                (Action::Invert, Key::ColorInvert),
                (Action::Distribute, Key::ColorDistribute),
                (Action::Duplicate, Key::ColorDuplicate),
                (Action::Shuffle, Key::ColorShuffle),
                (Action::Randomize, Key::ColorRandomize),
            ] {
                if ui.button(local.text(name)).clicked() {
                    commands.push(action);
                    ui.close();
                }
            }
        });
    });
}

struct ComparisonCache {
    gradient: cw::Gradient,
    colors: [[cw::Rgb; msstudio_editor::color_workbench::PREVIEW_SAMPLES]; 6],
}

pub(super) fn gradient_options(
    ui: &mut Ui,
    model: &Model,
    local: Localization,
    commands: &mut Vec<Action>,
) {
    ui.collapsing(local.text(Key::ColorCompare), |ui| {
        let id = ui.make_persistent_id("colors-space-comparison");
        let gradient = &model.gradient.gradient;
        let cached = ui.data_mut(|data| {
            if let Some(prepared) = data
                .get_temp::<Arc<ComparisonCache>>(id)
                .filter(|past| &past.gradient == gradient)
            {
                return prepared;
            }
            let colors = ColorSpace::ALL.map(|space| {
                let mut sample = gradient.clone();
                sample.set_space(space);
                sample.preview_samples()
            });
            let prepared = Arc::new(ComparisonCache {
                gradient: gradient.clone(),
                colors,
            });
            data.insert_temp(id, Arc::clone(&prepared));
            prepared
        });
        for (index, space) in ColorSpace::ALL.into_iter().enumerate() {
            ui.horizontal(|ui| {
                ui.add_sized(
                    vec2(66., 16.),
                    egui::Label::new(["sRGB", "HSL", "OKLab", "OKLCH", "CIELAB", "Luv LCh"][index]),
                );
                let (rect, hit) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 15.), Sense::click());
                if rect.is_positive() {
                    paint_gradient(ui, rect, &cached.colors[index]);
                }
                if hit.clicked() {
                    commands.push(Action::Space(space));
                }
            });
        }
    });
    ui.collapsing(local.text(Key::ColorAdvanced), |ui| {
        let mut options = model.gradient.options.clone();
        let mut group = model.gradient.group;
        let mut trim = model.gradient.trim_spaces;
        ui.horizontal_wrapped(|ui| {
            if let Some(unicode) = choice(
                ui,
                "colors-unicode",
                model.gradient.unicode,
                &UnicodeStyle::ALL,
                |style| local.text(UNICODE_KEYS[style as usize]),
            ) {
                commands.push(Action::Unicode(unicode));
            }
            if ui
                .add(
                    egui::DragValue::new(&mut group)
                        .range(1..=4)
                        .prefix(local.text(Key::ColorGroup)),
                )
                .changed()
            {
                commands.push(Action::Group(group));
            }
            if ui
                .checkbox(&mut trim, local.text(Key::ColorTrimSpaces))
                .changed()
            {
                commands.push(Action::TrimSpaces(trim));
            }
            if ui
                .checkbox(&mut options.lowercase_hex, local.text(Key::ColorLowercase))
                .changed()
            {
                commands.push(Action::Export(options.clone()));
            }
        });
        if options.format == OutputFormat::Json {
            ui.label(local.text(Key::ColorJsonPlainOnly));
            return;
        }
        let id = ui.make_persistent_id("colors-template-draft");
        let mut draft = ui
            .data_mut(|d| d.get_temp::<(cw::ExportOptions, cw::ExportOptions)>(id))
            .filter(|(base, _)| *base == options)
            .map_or_else(|| options.clone(), |(_, saved)| saved);
        for (field, label, tip) in [
            (&mut draft.wrapper, Key::ColorWrapper, "$t"),
            (&mut draft.custom, Key::ColorTemplate, "$1…$6, $f, $c"),
            (&mut draft.newline, Key::ColorNewline, "\\n"),
        ] {
            ui.horizontal_wrapped(|ui| {
                ui.label(local.text(label));
                ui.add(
                    egui::TextEdit::singleline(field)
                        .char_limit(256)
                        .desired_width(220.),
                )
                .on_hover_text(tip);
            });
        }
        ui.collapsing(local.text(Key::ColorStyleTemplates), |ui| {
            for (key, value) in [
                Key::ColorBold,
                Key::ColorItalic,
                Key::ColorUnderline,
                Key::ColorStrike,
                Key::ColorObfuscated,
            ]
            .into_iter()
            .zip(&mut draft.decoration_wrappers)
            {
                ui.horizontal_wrapped(|ui| {
                    ui.label(local.text(key));
                    ui.add(
                        egui::TextEdit::singleline(value)
                            .char_limit(256)
                            .desired_width(220.),
                    )
                    .on_hover_text("$t");
                });
            }
        });
        if ui
            .add_enabled(
                draft.valid() && options != draft,
                egui::Button::new(local.text(Key::ColorApply)),
            )
            .clicked()
        {
            commands.push(Action::Export(draft));
            ui.data_mut(|d| d.remove::<(cw::ExportOptions, cw::ExportOptions)>(id));
        } else {
            ui.data_mut(|d| d.insert_temp(id, (options, draft)));
        }
    });
}

fn paint_gradient(ui: &Ui, rect: egui::Rect, colors: &[cw::Rgb]) {
    let mut mesh = egui::Mesh::default();
    let scale = rect.width() / (colors.len() - 1) as f32;
    for (i, &[r, g, b]) in colors.iter().enumerate() {
        let at = rect.left() + i as f32 * scale;
        let color = Color32::from_rgb(r, g, b);
        mesh.colored_vertex(pos2(at, rect.top()), color);
        mesh.colored_vertex(pos2(at, rect.bottom()), color);
        if i > 0 {
            let n = 2 * i as u32;
            mesh.add_triangle(n - 2, n - 1, n);
            mesh.add_triangle(n - 1, n + 1, n);
        }
    }
    ui.painter().add(Shape::mesh(mesh));
}

fn timeline(ui: &mut Ui, model: &Model, local: Localization, commands: &mut Vec<Action>) {
    let (outer, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 33.), Sense::click_and_drag());
    let strip = outer.shrink2(vec2(8., 10.)).translate(vec2(0., -3.));
    if strip.width() < 1. {
        return;
    }
    let position_at = |x: f32| {
        ((x - strip.left()) / strip.width() * f32::from(cw::COLOR_POSITION_MAX))
            .clamp(0., f32::from(cw::COLOR_POSITION_MAX))
            .round() as u16
    };
    let x =
        |p: u16| strip.left() + strip.width() * f32::from(p) / f32::from(cw::COLOR_POSITION_MAX);
    let Some(result) = &model.gradient_result else {
        return;
    };
    paint_gradient(ui, strip, &result.bar);
    let stops = model.gradient.gradient.stops();
    for (i, stop) in stops.iter().enumerate() {
        let selected = i == model.gradient.selected;
        let x = x(stop.position());
        let y = strip.bottom() + 2.;
        let [r, g, b] = stop.rgb();
        ui.painter().add(Shape::convex_polygon(
            vec![
                pos2(x, y - 2.),
                pos2(x + 6., y + 3.),
                pos2(x + 6., y + 10.),
                pos2(x - 6., y + 10.),
                pos2(x - 6., y + 3.),
            ],
            Color32::from_rgb(r, g, b),
            Stroke::new(
                if selected { 2. } else { 1. },
                if selected {
                    Color32::WHITE
                } else {
                    Color32::GRAY
                },
            ),
        ));
    }
    if let Some(point) = response.interact_pointer_pos() {
        let position = position_at(point.x);
        let initial = ui
            .input(|input| input.pointer.press_origin())
            .map_or(position, |point| position_at(point.x));
        let nearest = stops
            .iter()
            .enumerate()
            .min_by_key(|(_, stop)| stop.position().abs_diff(initial))
            .map_or(0, |(idx, _)| idx);
        if response.double_clicked() {
            commands.push(Action::AddStop(position));
        } else if response.clicked() || response.drag_started() {
            response.request_focus();
            commands.push(Action::SelectStop(nearest));
        } else if response.dragged() {
            let index = model.gradient.selected;
            if stops[index].position() != position {
                commands.push(Action::SetStop(
                    index,
                    Stop::new(position, stops[index].rgb()),
                ));
            }
        }
    }
    if response.has_focus() {
        let index = model.gradient.selected;
        let active = stops[index];
        let position = ui.input_mut(|input| {
            if input.consume_key(Modifiers::NONE, Keyboard::ArrowLeft) {
                Some(active.position().saturating_sub(100))
            } else if input.consume_key(Modifiers::NONE, Keyboard::ArrowRight) {
                Some(active.position().saturating_add(100))
            } else if input.consume_key(Modifiers::NONE, Keyboard::Home) {
                Some(0)
            } else if input.consume_key(Modifiers::NONE, Keyboard::End) {
                Some(cw::COLOR_POSITION_MAX)
            } else {
                None
            }
        });
        if let Some(position) = position {
            commands.push(Action::SetStop(index, Stop::new(position, active.rgb())));
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Keyboard::Delete)) {
            commands.push(Action::RemoveStop(index));
        }
    }
    response.on_hover_text(local.text(Key::ColorTimelineHelp));
}

fn local_field(
    ui: &mut Ui,
    id: Id,
    hint: &str,
    max: usize,
    multiline: bool,
    action: impl FnOnce(&mut Ui, &str),
) {
    let mut value = ui
        .data_mut(|d| d.get_temp::<String>(id))
        .unwrap_or_default();
    let editor = if multiline {
        egui::TextEdit::multiline(&mut value).desired_rows(2)
    } else {
        egui::TextEdit::singleline(&mut value)
    };
    ui.add(
        editor
            .id(id)
            .hint_text(hint)
            .char_limit(max)
            .desired_width(ui.available_width()),
    );
    action(ui, &value);
    ui.data_mut(|d| d.insert_temp(id, value));
}

pub(super) fn presets(ui: &mut Ui, model: &Model, local: Localization, commands: &mut Vec<Action>) {
    ui.collapsing(local.text(Key::ColorPresets), |ui| {
        if model.exact_decode {
            ui.label(local.text(Key::ColorDecodePresetApproximate));
        }
        let id = ui.make_persistent_id("preset-name");
        local_field(
            ui,
            id,
            local.text(Key::ColorPresetName),
            96,
            false,
            |ui, value| {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            !value.trim().is_empty(),
                            egui::Button::new(local.text(Key::ColorSave)),
                        )
                        .clicked()
                    {
                        commands.push(Action::PresetSave(value.trim().to_owned()));
                    }
                    copy(ui, local, Key::ColorPresetCopy, CopyKind::Preset, commands);
                });
            },
        );
        let name = ui
            .data_mut(|d| d.get_temp::<String>(id))
            .unwrap_or_default();
        for (index, label) in model.preset_names.iter().enumerate() {
            ui.horizontal_wrapped(|ui| {
                ui.label(label);
                if ui.button(local.text(Key::ColorLoad)).clicked() {
                    commands.push(Action::PresetLoad(index));
                }
                if ui
                    .add_enabled(
                        !name.trim().is_empty(),
                        egui::Button::new(local.text(Key::ColorRename)),
                    )
                    .clicked()
                {
                    commands.push(Action::PresetRename {
                        index,
                        name: name.trim().into(),
                    });
                }
                ui.menu_button("⋯", |ui| {
                    if ui.button(local.text(Key::ColorDelete)).clicked() {
                        commands.push(Action::PresetDelete(index));
                        ui.close();
                    }
                });
            });
        }
        local_field(
            ui,
            ui.make_persistent_id("preset-import"),
            local.text(Key::ColorPresetPaste),
            48 * 1024,
            true,
            |ui, value| {
                if ui
                    .add_enabled(
                        !value.is_empty(),
                        egui::Button::new(local.text(Key::ColorImport)),
                    )
                    .clicked()
                {
                    commands.push(Action::PresetImport(value.to_owned()));
                }
            },
        );
    });
}

pub(super) fn decode(ui: &mut Ui, local: Localization, commands: &mut Vec<Action>) {
    ui.collapsing(local.text(Key::ColorDecoding), |ui| {
        let id = ui.make_persistent_id("colors-decoder");
        let mut threshold = ui.data_mut(|d| d.get_temp::<u16>(id)).unwrap_or(50);
        ui.add(
            egui::DragValue::new(&mut threshold)
                .range(1..=1000)
                .prefix(local.text(Key::ColorThreshold)),
        );
        ui.data_mut(|d| d.insert_temp(id, threshold));
        local_field(
            ui,
            id.with("input"),
            local.text(Key::ColorDecodePaste),
            64 * 1024,
            true,
            |ui, text| {
                if ui
                    .add_enabled(
                        !text.is_empty(),
                        egui::Button::new(local.text(Key::ColorDecode)),
                    )
                    .clicked()
                {
                    commands.push(Action::Decode {
                        text: text.to_owned(),
                        threshold,
                    });
                }
            },
        );
    });
}

pub(super) fn exchange(ui: &mut Ui, local: Localization, commands: &mut Vec<Action>) {
    ui.collapsing(local.text(Key::ColorExchange), |ui| {
        ui.label(local.text(Key::ColorShareExplanation));
        copy(ui, local, Key::ColorShare, CopyKind::Share, commands);
        local_field(
            ui,
            ui.make_persistent_id("colors-open-share"),
            local.text(Key::ColorPasteShare),
            96 * 1024,
            false,
            |ui, address| {
                if ui
                    .add_enabled(
                        !address.trim().is_empty(),
                        egui::Button::new(local.text(Key::ColorImport)),
                    )
                    .clicked()
                {
                    commands.push(Action::OpenShare(address.to_owned()));
                }
            },
        );
    });
}

pub(super) fn placeholders(
    ui: &mut Ui,
    model: &Model,
    local: Localization,
    commands: &mut Vec<Action>,
) {
    ui.collapsing(local.text(Key::ColorPlaceholders), |ui| {
        for (index, placeholder) in model.placeholders.iter().enumerate() {
            ui.push_id(index, |ui| {
                let id = ui.make_persistent_id("placeholder");
                let mut entry = ui
                    .data_mut(|d| d.get_temp::<(cw::Placeholder, cw::Placeholder)>(id))
                    .filter(|(base, _)| base == placeholder)
                    .map_or_else(|| placeholder.clone(), |(_, saved)| saved);
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut entry.name)
                            .hint_text(local.text(Key::ColorPlaceholderName))
                            .desired_width(110.)
                            .char_limit(32),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut entry.value)
                            .hint_text(local.text(Key::ColorPlaceholderValue))
                            .desired_width(210.)
                            .char_limit(cw::MAX_PLACEHOLDER_VALUE),
                    );
                    if ui
                        .add_enabled(
                            entry.valid() && entry != *placeholder,
                            egui::Button::new(local.text(Key::ColorApply)),
                        )
                        .clicked()
                    {
                        commands.push(Action::Placeholder(index, entry.clone()));
                        ui.data_mut(|d| d.remove::<(cw::Placeholder, cw::Placeholder)>(id));
                    } else {
                        ui.data_mut(|d| d.insert_temp(id, (placeholder.clone(), entry)));
                    }
                    if ui
                        .button("−")
                        .on_hover_text(local.text(Key::ColorDelete))
                        .clicked()
                    {
                        commands.push(Action::RemovePlaceholder(index));
                    }
                });
            });
        }
        if ui
            .add_enabled(
                model.placeholders.len() < cw::MAX_PLACEHOLDERS,
                egui::Button::new(local.text(Key::ColorAddPlaceholder)),
            )
            .clicked()
        {
            commands.push(Action::AddPlaceholder);
        }
    });
}

const UNICODE_KEYS: [Key; 25] = [
    Key::ColorUnicodeNormal,
    Key::ColorUnicodeSmall,
    Key::ColorUnicodeCircled,
    Key::ColorUnicodeNegativeCircled,
    Key::ColorUnicodeSquared,
    Key::ColorUnicodeNegativeSquared,
    Key::ColorUnicodeBrackets,
    Key::ColorUnicodeWide,
    Key::ColorUnicodeInverse,
    Key::ColorUnicodeMath,
    Key::ColorUnicodeMathBold,
    Key::ColorUnicodeMathItalic,
    Key::ColorUnicodeMathBoldItalic,
    Key::ColorUnicodeMathScript,
    Key::ColorUnicodeMathBoldScript,
    Key::ColorUnicodeMathBoldFraktur,
    Key::ColorUnicodeDoubleStruck,
    Key::ColorUnicodeMonospace,
    Key::ColorUnicodeOutlined,
    Key::ColorUnicodeScribble,
    Key::ColorUnicodeBigScribble,
    Key::ColorUnicodeSub,
    Key::ColorUnicodeSuper,
    Key::ColorUnicodeRegional,
    Key::ColorUnicodeCombining,
];
