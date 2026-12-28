//! Чтение совместимых параметров ссылок Birdflop, без хранения пресетов.
use super::*;
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;
const REFERENCE_SPACES: [&str; 6] = ["rgb", "hsl", "oklab", "oklch", "cielab", "luvLch"];

fn num(v: &Value) -> Option<usize> {
    if let Some(number) = v.as_u64() {
        usize::try_from(number).ok()
    } else {
        v.as_str()?.parse().ok()
    }
}

const REFERENCE_TEMPLATES: [&str; 7] = [
    "&#$1$2$3$4$5$6$f$c",
    "MiniMessage",
    "JSON",
    "§x§$1§$2§$3§$4§$5§$6$f$c",
    "&x&$1&$2&$3&$4&$5&$6$f$c",
    "<#$1$2$3$4$5$6>$f$c",
    "[COLOR=#$1$2$3$4$5$6]$c[/COLOR]",
];
const REFERENCE_FLAGS: [&str; 5] = ["bold", "italic", "underline", "strikethrough", "obfuscate"];
const REFERENCE_UNICODE: [&str; 25] = [
    "default",
    "small",
    "circled",
    "negative_circled",
    "squared",
    "negative_squared",
    "brackets",
    "fullwidth",
    "inverse",
    "mathematical",
    "mathematical_bold",
    "mathematical_italic",
    "mathematical_bold_italic",
    "mathematical_script",
    "mathematical_bold_script",
    "mathematical_bold_fraktur",
    "mathematical_double_struck",
    "mathematical_monospace",
    "outlined",
    "scribble",
    "big_scribble",
    "subscript",
    "superscript",
    "regional_indicator",
    "combining",
];

fn standard_wrapper(format: OutputFormat, index: usize) -> Option<String> {
    match format {
        OutputFormat::MiniMessage => {
            let tag = ["b", "i", "u", "st", "obf"][index];
            Some(format!("<{tag}>$t</{tag}>"))
        }
        OutputFormat::Forum if index < 4 => {
            let tag = ["BOLD", "ITALIC", "UNDERLINE", "STRIKETHROUGH"][index];
            Some(format!("[{tag}]$t[/{tag}]"))
        }
        _ => None,
    }
}

pub(super) fn birdflop_import(value: &Value) -> Option<(GradientSettings, Source)> {
    if !value.is_object()
        || (value.get("text").is_none()
            && value.get("colors").is_none()
            && value.get("version").is_none())
    {
        return None;
    }
    if let Some(version) = value.get("version")
        && num(version)? != 5
    {
        return None;
    }
    if !value["shadowColors"].is_null()
        || value["colors"]
            .as_array()
            .is_some_and(|colors| colors.iter().any(|stop| !stop["opacity"].is_null()))
        || value["formatting"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| !row["font"].is_null()))
    {
        return None;
    }
    let mut settings = GradientSettings::default();
    let text = value["text"].as_str().unwrap_or("Birdflop");
    if !valid_source(text) {
        return None;
    }
    // Старые ссылки сохраняют узлы, но редактор интерполирует только в sRGB.
    if let Some(name) = value.get("gradientType")
        && !REFERENCE_SPACES
            .iter()
            .any(|space| name.as_str().is_some_and(|s| space.eq_ignore_ascii_case(s)))
    {
        return None;
    }
    if let Some(colors) = value["colors"].as_array() {
        if !(1..=MAX_STOPS).contains(&colors.len()) {
            return None;
        }
        let stops = colors
            .iter()
            .map(|stop| {
                let percent = stop["pos"].as_f64()?;
                if !(0. ..=100.).contains(&percent) {
                    return None;
                }
                Some(Stop::new(
                    (percent * 100.).round() as u16,
                    parse_hex(stop["hex"].as_str()?)?,
                ))
            })
            .collect::<Option<Vec<_>>>()?;
        settings.gradient = Gradient::new(stops, ColorSpace::Rgb)?;
    }
    let flag = |k: &str, fallback| match &value[k] {
        Value::Bool(v) => *v,
        Value::String(v) => v == "true",
        _ => fallback,
    };
    if flag("disperse", false) {
        settings.gradient.distribute();
    }
    settings.options.lowercase_hex = flag("lowercase", false);
    settings.trim_spaces = flag("trimSpaces", true);
    settings.group = num(&value["colorLength"]).unwrap_or(1).clamp(1, 4);
    let format = &value["colorFormat"];
    if !format.is_null() && !format.is_object() {
        return None;
    }
    if let Some(template) = format["color"].as_str() {
        if let Some(i) = REFERENCE_TEMPLATES.iter().position(|v| *v == template) {
            settings.options.format = OutputFormat::ALL[i];
        } else {
            settings.options.format = OutputFormat::Custom;
            settings.options.custom = template.to_owned();
        }
        if let Some(newline) = format["newline"].as_str() {
            settings.options.newline = newline.to_owned();
        }
        if flag("customFormat", false) || settings.options.format == OutputFormat::Custom {
            for (i, (key, wrapper)) in REFERENCE_FLAGS
                .into_iter()
                .zip(&mut settings.options.decoration_wrappers)
                .enumerate()
            {
                if let Some(value) = format[key].as_str()
                    && standard_wrapper(settings.options.format, i).as_deref() != Some(value)
                {
                    *wrapper = value.to_owned();
                }
            }
        }
    }
    if let Some(wrapper) = value["prefixSuffix"].as_str().filter(|v| !v.is_empty()) {
        settings.options.wrapper = wrapper.to_owned();
    }
    if !settings.options.valid() {
        return None;
    }
    let mask_of = |v: &Value, mut mask: Decorations| {
        for (d, key) in Decoration::ALL.into_iter().zip(REFERENCE_FLAGS) {
            if let Some(flag) = v[key].as_bool() {
                mask.set(d, flag);
            }
        }
        mask
    };
    let default = mask_of(&value["baseFormatting"], Decorations::default());
    if let Some(font) = value["baseFormatting"]["font"].as_str() {
        let index = REFERENCE_UNICODE
            .iter()
            .position(|code| font.eq_ignore_ascii_case(code))?;
        settings.unicode = UnicodeStyle::ALL[index];
    }
    let mut offsets = vec![0];
    let mut styles = Vec::new();
    for glyph in text.graphemes(true) {
        offsets.push(offsets.last()? + glyph.encode_utf16().count());
        styles.push(default);
    }
    if let Some(rows) = value["formatting"].as_array() {
        let mut work = MAX_GRAPHEMES * 12;
        if rows.len() > MAX_GRAPHEMES {
            return None;
        }
        for row in rows {
            let start = num(&row["start"])?;
            let end = num(&row["end"])?;
            if start >= end {
                continue;
            }
            let left = offsets.binary_search(&start).ok()?;
            let right = offsets.binary_search(&end).ok()?;
            work = work.checked_sub(right.saturating_sub(left))?;
            for style in &mut styles[left..right] {
                *style = mask_of(row, *style);
            }
        }
    }
    Some((
        settings,
        Source {
            text: Arc::from(text),
            decoration: styles.into(),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn known_legacy_interpolation_modes_keep_palette_and_use_srgb() {
        let palette = [
            Stop::new(0, [255, 0, 0]),
            Stop::new(COLOR_POSITION_MAX, [0, 255, 0]),
        ];
        for name in REFERENCE_SPACES {
            let value = json!({
                "version": 5,
                "text": "ABC",
                "gradientType": name,
                "colors": [{"pos":0,"hex":"#ff0000"},{"pos":100,"hex":"#00ff00"}],
                "colorFormat": {"color": "MiniMessage"},
            });
            let (settings, source) = birdflop_import(&value).unwrap();
            assert_eq!(settings.gradient.stops(), &palette);
            assert_eq!(settings.gradient.space(), ColorSpace::Rgb);
            assert_eq!(settings.gradient.sample(5_000.), [128, 128, 0]);
            assert_eq!(settings.options.format, OutputFormat::MiniMessage);
            assert_eq!(&*source.text, "ABC");
        }
        let (settings, _) = birdflop_import(&json!({"version":5,"gradientType":"OKLCH"})).unwrap();
        assert_eq!(settings.gradient, Gradient::default());
        assert!(birdflop_import(&json!({"version":5,"gradientType":"unknown"})).is_none());
    }

    #[test]
    fn offsets_within_a_grapheme_are_rejected() {
        let value = json!({"version":5,"text":"А😀Б","colors":[{"pos":0,"hex":"#112233"}],
            "formatting":[{"start":2,"end":3,"bold":true}]});
        assert!(birdflop_import(&value).is_none());
    }
}
