use std::fmt::Write as _;

use msstudio_editor::color_workbench::{
    ColorSpace, Decoration, Decorations, Gradient, GradientText, MAX_OUTPUT_BYTES, Rgb,
    escape_minimessage,
};
use serde_json::{Value, json};

const MAX_TEMPLATE: usize = 256;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputFormat {
    #[default]
    AmpersandRgb,
    MiniMessage,
    Json,
    SectionRgb,
    AmpersandRepeated,
    Tag,
    Forum,
    Custom,
}

impl OutputFormat {
    pub const ALL: [Self; 8] = [
        Self::AmpersandRgb,
        Self::MiniMessage,
        Self::Json,
        Self::SectionRgb,
        Self::AmpersandRepeated,
        Self::Tag,
        Self::Forum,
        Self::Custom,
    ];
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportOptions {
    pub format: OutputFormat,
    pub lowercase_hex: bool,
    pub wrapper: String,
    pub custom: String,
    pub newline: String,
    pub decoration_wrappers: [String; 5],
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            format: OutputFormat::default(),
            lowercase_hex: false,
            wrapper: "$t".into(),
            custom: "&#$1$2$3$4$5$6$f$c".into(),
            newline: "\\n".into(),
            decoration_wrappers: Default::default(),
        }
    }
}

impl ExportOptions {
    pub fn valid(&self) -> bool {
        self.wrapper.len() <= MAX_TEMPLATE
            && self.wrapper.contains("$t")
            && self.custom.len() <= MAX_TEMPLATE
            && self.custom.contains("$c")
            && self.newline.len() <= MAX_TEMPLATE
            && self.decoration_wrappers.iter().all(|value| {
                value.len() <= MAX_TEMPLATE && (value.is_empty() || value.contains("$t"))
            })
    }
}

fn hex(rgb: Rgb, lowercase: bool) -> [char; 6] {
    let table = if lowercase {
        b"0123456789abcdef"
    } else {
        b"0123456789ABCDEF"
    };
    std::array::from_fn(|i| {
        let x = rgb[i / 2];
        let value = if i % 2 == 0 { x >> 4 } else { x & 15 };
        char::from(table[usize::from(value)])
    })
}

pub fn hex_color(rgb: Rgb, lowercase: bool) -> String {
    std::iter::once('#').chain(hex(rgb, lowercase)).collect()
}

fn limited_push(target: &mut String, text: &str) -> Option<()> {
    (text.len() <= MAX_OUTPUT_BYTES.saturating_sub(target.len())).then(|| target.push_str(text))
}

fn template(target: &mut String, source: &str, variable: &str, replacement: &str) -> Option<()> {
    let mut parts = source.split(variable);
    limited_push(target, parts.next().unwrap_or_default())?;
    for part in parts {
        limited_push(target, replacement)?;
        limited_push(target, part)?;
    }
    Some(())
}

fn append_plain(target: &mut String, raw: &str, newline: &str, mini_message: bool) -> Option<()> {
    // Обрабатываем LF, CRLF и одиночный CR одинаково, без двойного переноса.
    let mut lines = raw.split_inclusive(['\n', '\r']).peekable();
    while let Some(line) = lines.next() {
        let last = line.ends_with(['\n', '\r']);
        let text = if last { &line[..line.len() - 1] } else { line };
        if mini_message {
            escape_minimessage(text, target);
        } else {
            limited_push(target, text)?;
        }
        if last {
            limited_push(target, newline)?;
            if line.ends_with('\r') && lines.peek() == Some(&"\n") {
                lines.next();
            }
        }
    }
    (target.len() <= MAX_OUTPUT_BYTES).then_some(())
}

fn append_markup(text: &str, target: &mut String, options: &ExportOptions) -> Option<()> {
    append_plain(
        target,
        text,
        if options.format == OutputFormat::MiniMessage && options.newline == "\\n" {
            "<br>"
        } else {
            &options.newline
        },
        options.format == OutputFormat::MiniMessage,
    )
}

fn legacy_format(decorations: Decorations, section: bool) -> String {
    let mut format = String::new();
    for decoration in decorations.iter() {
        format.push(if section { '§' } else { '&' });
        format.push(decoration.legacy());
    }
    format
}

pub(super) fn set_style(
    node: &mut Value,
    rgb: Option<Rgb>,
    decorations: Decorations,
    lowercase: bool,
) {
    if let Some(rgb) = rgb {
        node["color"] = Value::String(hex_color(rgb, lowercase));
    }
    for decoration in decorations.iter() {
        node[decoration.name()] = Value::Bool(true);
    }
}

fn json_input(input: &GradientText, lowercase: bool) -> Option<String> {
    let extra: Vec<_> = input
        .runs
        .iter()
        .map(|run| {
            let mut node = json!({"text": &input.text[run.range.clone()]});
            set_style(&mut node, run.rgb, run.decorations, lowercase);
            node
        })
        .collect();
    let result = serde_json::to_string(&json!({"text": "", "extra": extra})).ok()?;
    (result.len() <= MAX_OUTPUT_BYTES).then_some(result)
}

fn custom_result(
    result: &mut String,
    custom: &str,
    rgb: Rgb,
    format: &str,
    text: &str,
    lowercase: bool,
) -> Option<()> {
    let hex = hex(rgb, lowercase);
    let mut chars = custom.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            result.push(c);
        } else {
            match chars.peek().copied() {
                Some('1'..='6') => result.push(hex[chars.next()? as usize - usize::from(b'1')]),
                Some('f') => {
                    chars.next();
                    limited_push(result, format)?;
                }
                Some('c') => {
                    chars.next();
                    limited_push(result, text)?;
                }
                _ => result.push('$'),
            }
        }
        if result.len() > MAX_OUTPUT_BYTES {
            return None;
        }
    }
    Some(())
}

fn decorated_source(
    text: &str,
    decorations: Decorations,
    options: &ExportOptions,
) -> Option<String> {
    let mut literal = String::new();
    append_markup(text, &mut literal, options)?;
    for decoration in decorations.iter().rev() {
        let wrapper = &options.decoration_wrappers[decoration as usize];
        if !wrapper.is_empty() {
            let mut output = String::new();
            template(&mut output, wrapper, "$t", &literal)?;
            literal = output;
        } else if options.format == OutputFormat::Forum && decoration != Decoration::Obfuscated {
            let tag = ["BOLD", "ITALIC", "UNDERLINE", "STRIKETHROUGH", ""][decoration as usize];
            literal = format!("[{tag}]{literal}[/{tag}]");
        } else if options.format == OutputFormat::MiniMessage {
            let name = decoration.name();
            literal = format!("<{name}>{literal}</{name}>");
            if literal.len() > MAX_OUTPUT_BYTES {
                return None;
            }
        }
    }
    Some(literal)
}

pub(super) fn compact_minimessage(
    input: &GradientText,
    gradient: &Gradient,
    options: &ExportOptions,
) -> Option<String> {
    use msstudio_editor::text_colors::{self, Color, FormatPolicy};
    if options.format != OutputFormat::MiniMessage
        || gradient.space() != ColorSpace::Rgb
        || options.wrapper != "$t"
        || options
            .decoration_wrappers
            .iter()
            .any(|entry| !entry.is_empty())
    {
        return None;
    }
    let stops = gradient.stops();
    if stops.len() < 2 {
        return None;
    }
    let style = input.runs.first()?.decorations;
    if input.text.contains(['\n', '\r'])
        || input
            .runs
            .iter()
            .any(|run| run.rgb.is_none() || run.decorations != style)
    {
        return None;
    }

    let mut result = String::new();
    for decoration in style.iter() {
        write!(result, "<{}>", decoration.name()).ok()?;
    }
    result.push_str("<gradient");
    for stop in stops {
        write!(result, ":{}", hex_color(stop.rgb(), options.lowercase_hex)).ok()?;
    }
    result.push('>');
    escape_minimessage(&input.text, &mut result);
    result.push_str("</gradient>");
    for decoration in style.iter().rev() {
        write!(result, "</{}>", decoration.name()).ok()?;
    }
    if result.len() > MAX_OUTPUT_BYTES {
        return None;
    }

    // Не выдаём иной градиент, если формат не может представить позиции точек,
    // равновесие пробелов или границы графем. Проекция проверяет цвет каждого байта.
    let parsed = text_colors::parse(&result, FormatPolicy::MINIMESSAGE);
    if parsed.limited || parsed.text.as_ref() != input.text {
        return None;
    }
    let mut spans = parsed.spans.iter();
    let mut actual = spans.next();
    for run in &input.runs {
        let mut start = run.range.start;
        while start < run.range.end {
            let span = actual?;
            if !span.range.contains(&start) || span.style.foreground != run.rgb.map(Color::Rgb) {
                return None;
            }
            start = span.range.end.min(run.range.end);
            if start == span.range.end {
                actual = spans.next();
            }
        }
    }
    Some(result)
}

pub fn render(input: &GradientText, options: &ExportOptions) -> Option<String> {
    if !options.valid() {
        return None;
    }
    if options.format == OutputFormat::Json {
        return json_input(input, options.lowercase_hex);
    }
    let mut output = String::with_capacity(input.text.len());
    let mut legacy_previous = Decorations::default();
    for run in &input.runs {
        let source = &input.text[run.range.clone()];
        let literal = decorated_source(source, run.decorations, options)?;
        let legacy = matches!(
            options.format,
            OutputFormat::AmpersandRgb | OutputFormat::AmpersandRepeated | OutputFormat::SectionRgb
        );
        let section = options.format == OutputFormat::SectionRgb;
        let marker = if section { '§' } else { '&' };
        let codes = legacy_format(run.decorations, section);
        if run.rgb.is_none() && legacy && run.decorations != legacy_previous {
            if legacy_previous.bits() & !run.decorations.bits() != 0 {
                write!(output, "{marker}r").ok()?;
            }
            limited_push(&mut output, &codes)?;
        }
        if legacy {
            legacy_previous = run.decorations;
        }
        let Some(rgb) = run.rgb else {
            limited_push(&mut output, &literal)?;
            continue;
        };
        let digits = hex(rgb, options.lowercase_hex);
        let markup = hex_color(rgb, options.lowercase_hex);
        match options.format {
            OutputFormat::AmpersandRgb => {
                write!(output, "&{markup}{codes}").ok()?;
                limited_push(&mut output, &literal)?;
            }
            OutputFormat::SectionRgb | OutputFormat::AmpersandRepeated => {
                write!(output, "{marker}x").ok()?;
                for c in digits {
                    write!(output, "{marker}{c}").ok()?;
                }
                limited_push(&mut output, &codes)?;
                limited_push(&mut output, &literal)?;
            }
            OutputFormat::MiniMessage => {
                write!(output, "<{markup}>").ok()?;
                limited_push(&mut output, &literal)?;
                write!(output, "</{markup}>").ok()?;
            }
            OutputFormat::Tag => {
                write!(output, "<{markup}>{codes}").ok()?;
                limited_push(&mut output, &literal)?;
            }
            OutputFormat::Forum => {
                write!(output, "[COLOR={markup}]").ok()?;
                limited_push(&mut output, &literal)?;
                limited_push(&mut output, "[/COLOR]")?;
            }
            OutputFormat::Custom => {
                custom_result(
                    &mut output,
                    &options.custom,
                    rgb,
                    &codes,
                    &literal,
                    options.lowercase_hex,
                )?;
            }
            OutputFormat::Json => unreachable!(),
        }
    }
    if options.wrapper == "$t" {
        return Some(output);
    }
    let mut wrapped = String::new();
    template(&mut wrapped, &options.wrapper, "$t", &output)?;
    Some(wrapped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use msstudio_editor::color_workbench::{ColorRun, Gradient, UnicodeStyle};

    #[test]
    fn legacy_expands_all_channels_without_lowercasing_input_and_mini_is_escaped() {
        let g = Gradient::default();
        let data = g
            .styled("A<Б", &[], UnicodeStyle::Default, 1, false)
            .unwrap();
        let mut cfg = ExportOptions {
            format: OutputFormat::SectionRgb,
            lowercase_hex: true,
            ..Default::default()
        };
        let legacy = render(&data, &cfg).unwrap();
        assert!(legacy.starts_with("§x§5§4§d§a§f§4A"));
        assert!(legacy.ends_with('Б'));
        cfg.format = OutputFormat::MiniMessage;
        let mini = render(&data, &cfg).unwrap();
        assert!(mini.contains("\\<"));
        assert!(mini.starts_with("<#54daf4>A</#54daf4>"));
    }

    #[test]
    fn minibars_only_collapse_when_the_shared_parser_gets_the_same_colors() {
        use msstudio_editor::color_workbench::{Stop, UnicodeStyle};
        let gradient = Gradient::default();
        let style = gradient
            .styled("Длинный текст", &[], UnicodeStyle::Default, 1, false)
            .unwrap();
        let options = ExportOptions {
            format: OutputFormat::MiniMessage,
            ..ExportOptions::default()
        };
        assert!(
            compact_minimessage(&style, &gradient, &options)
                .unwrap()
                .starts_with("<gradient:")
        );
        let mut gradient = gradient;
        gradient.insert(Stop::new(7000, [0, 0, 0]));
        let style = gradient
            .styled("Длинный текст", &[], UnicodeStyle::Default, 1, false)
            .unwrap();
        assert!(compact_minimessage(&style, &gradient, &options).is_none());
        assert!(render(&style, &options).unwrap().contains("<#"));
    }

    #[test]
    fn json_preserves_newline_and_literal_quotes() {
        let data = GradientText {
            text: "\"\nА".into(),
            runs: vec![ColorRun {
                range: 0..4,
                rgb: Some([0x12, 0x34, 0x56]),
                decorations: Decorations::from_bits(1).unwrap(),
            }],
        };
        let result = render(
            &data,
            &ExportOptions {
                format: OutputFormat::Json,
                ..Default::default()
            },
        )
        .unwrap();
        let value: Value = serde_json::from_str(&result).unwrap();
        assert_eq!(value["extra"][0]["text"], "\"\nА");
        assert_eq!(value["extra"][0]["bold"], true);
        assert_eq!(value["extra"][0]["color"], "#123456");
    }

    #[test]
    fn multiplied_custom_output_stops_at_limit() {
        let g = Gradient::default();
        let text = "a".repeat(4096);
        let data = g
            .styled(&text, &[], UnicodeStyle::Default, 1, false)
            .unwrap();
        let options = ExportOptions {
            format: OutputFormat::Custom,
            wrapper: "$t".repeat(128),
            ..Default::default()
        };
        assert!(render(&data, &options).is_none());
    }
}
