use serde_json::{Value, json};

use super::*;

pub(super) const EXCHANGE_BUDGET: usize = 48 * 1024;
const REFERENCE_SPACES: [&str; 6] = ["rgb", "hsl", "oklab", "oklch", "cielab", "luvLch"];

pub(super) fn names(presets: &ColorPresets) -> Arc<[String]> {
    presets
        .entries()
        .iter()
        .map(|entry| entry.name.clone())
        .collect::<Vec<_>>()
        .into()
}

pub(super) fn export(settings: &GradientSettings, source: &Source) -> Option<String> {
    let gradient = &settings.gradient;
    let options = &settings.options;
    let out = json!({
        "msstudio": 1,
        "text": &*source.text,
        "styles": source.decoration.iter().map(|mask| char::from(b'A' + mask.bits())).collect::<String>(),
        "colors": gradient.stops().iter().map(|stop| json!([stop.position(), stop.rgb()])).collect::<Vec<_>>(),
        "space": ColorSpace::ALL.iter().position(|v| *v == gradient.space())?,
        "unicode": UnicodeStyle::ALL.iter().position(|v| *v == settings.unicode)?,
        "format": OutputFormat::ALL.iter().position(|v| *v == options.format)?,
        "lowercase": options.lowercase_hex,
        "wrapper": options.wrapper,
        "custom": options.custom,
        "newline": options.newline,
        "decoration_wrappers": options.decoration_wrappers,
        "group": settings.group,
        "trim": settings.trim_spaces,
    }).to_string();
    (out.len() <= EXCHANGE_BUDGET && options.valid()).then_some(out)
}

fn num(v: &Value) -> Option<usize> {
    if let Some(number) = v.as_u64() {
        usize::try_from(number).ok()
    } else {
        v.as_str()?.parse().ok()
    }
}

pub(super) fn import(raw: &str) -> Option<(GradientSettings, Source)> {
    if raw.len() > EXCHANGE_BUDGET {
        return None;
    }
    let obj = serde_json::from_str::<Value>(raw).ok()?;
    if obj.get("msstudio").and_then(Value::as_u64) != Some(1) {
        return birdflop_import(&obj);
    }
    let text = obj["text"].as_str()?;
    if !valid_source(text) {
        return None;
    }
    let styles = obj["styles"].as_str()?;
    if !styles.is_empty() && styles.len() != text.graphemes(true).count() {
        return None;
    }
    let decoration = styles
        .bytes()
        .map(|c| Decorations::from_bits(c.checked_sub(b'A')?))
        .collect::<Option<Vec<_>>>()?;
    let stops = obj["colors"].as_array()?;
    if !(1..=MAX_STOPS).contains(&stops.len()) {
        return None;
    }
    let stops = stops
        .iter()
        .map(|item| {
            let position = u16::try_from(num(item.get(0)?)?).ok()?;
            let rgb = item.get(1)?.as_array()?;
            if position > COLOR_POSITION_MAX || rgb.len() != 3 {
                return None;
            }
            let [r, g, b] = [rgb[0].as_u64()?, rgb[1].as_u64()?, rgb[2].as_u64()?];
            Some(Stop::new(
                position,
                [
                    u8::try_from(r).ok()?,
                    u8::try_from(g).ok()?,
                    u8::try_from(b).ok()?,
                ],
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    let options = ExportOptions {
        format: *OutputFormat::ALL.get(num(&obj["format"])?)?,
        lowercase_hex: obj["lowercase"].as_bool()?,
        wrapper: obj["wrapper"].as_str()?.into(),
        custom: obj["custom"].as_str()?.into(),
        newline: obj["newline"].as_str()?.into(),
        decoration_wrappers: serde_json::from_value(obj["decoration_wrappers"].clone()).ok()?,
    };
    let group = num(&obj["group"])?;
    if !options.valid() || !(1..=4).contains(&group) {
        return None;
    }
    Some((
        GradientSettings {
            gradient: Gradient::new(stops, *ColorSpace::ALL.get(num(&obj["space"])?)?)?,
            unicode: *UnicodeStyle::ALL.get(num(&obj["unicode"])?)?,
            selected: 0,
            options,
            group,
            trim_spaces: obj["trim"].as_bool()?,
        },
        Source {
            text: Arc::from(text),
            decoration: decoration.into(),
        },
    ))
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

pub(super) fn birdflop_export(settings: &GradientSettings, source: &Source) -> Value {
    let options = &settings.options;
    let format = options.format as usize;
    let space = settings.gradient.space() as usize;
    let font = REFERENCE_UNICODE[settings.unicode as usize];
    let mut formatting = Vec::<(usize, usize, Decorations)>::new();
    let mut offset = 0;
    for (index, glyph) in source.text.graphemes(true).enumerate() {
        let start = offset;
        offset += glyph.encode_utf16().count();
        let mask = source.decoration.get(index).copied().unwrap_or_default();
        if let Some(last) = formatting
            .last_mut()
            .filter(|last| last.1 == start && mask == last.2)
        {
            last.1 = offset;
        } else if mask.bits() != 0 {
            formatting.push((start, offset, mask));
        }
    }
    let formatting: Vec<_> = formatting
        .into_iter()
        .map(|(start, end, mask)| {
            let mut row = json!({"start":start,"end":end});
            for (d, key) in Decoration::ALL.into_iter().zip(REFERENCE_FLAGS) {
                if mask.contains(d) {
                    row[key] = Value::Bool(true);
                }
            }
            row
        })
        .collect();
    let mut color_format = json!({
        "color": REFERENCE_TEMPLATES.get(format).copied().unwrap_or(&options.custom),
    });
    let marker = if options.format == OutputFormat::SectionRgb {
        "§"
    } else {
        "&"
    };
    if !matches!(
        options.format,
        OutputFormat::MiniMessage | OutputFormat::Json | OutputFormat::Forum
    ) {
        color_format["char"] = marker.into();
    }
    if options.format == OutputFormat::MiniMessage {
        color_format["newline"] = "<br>".into();
    }
    for (index, key) in REFERENCE_FLAGS.into_iter().enumerate() {
        if let Some(wrapper) = standard_wrapper(options.format, index) {
            color_format[key] = wrapper.into();
        }
    }
    if options.newline != "\\n" {
        color_format["newline"] = options.newline.clone().into();
    }
    for (key, wrapper) in REFERENCE_FLAGS
        .into_iter()
        .zip(&options.decoration_wrappers)
    {
        if !wrapper.is_empty() {
            color_format[key] = wrapper.clone().into();
        }
    }
    json!({
        "version": 5,
        "text": &*source.text,
        "colors": settings.gradient.stops().iter().map(|stop| json!({"hex":hex_color(stop.rgb(), true), "pos": f64::from(stop.position()) / 100.})).collect::<Vec<_>>(),
        "gradientType": REFERENCE_SPACES[space],
        "colorFormat": color_format,
        "lowercase": options.lowercase_hex,
        "trimSpaces": settings.trim_spaces,
        "colorLength": settings.group,
        "prefixSuffix": if options.wrapper == "$t" { "" } else { &options.wrapper },
        "customFormat": options.format == OutputFormat::Custom || options.decoration_wrappers.iter().any(|v| !v.is_empty()),
        "baseFormatting": {"font":font},
        "formatting": formatting,
    })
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
    let space = if let Some(name) = value.get("gradientType") {
        ColorSpace::ALL[REFERENCE_SPACES
            .iter()
            .position(|space| name.as_str().is_some_and(|s| space.eq_ignore_ascii_case(s)))?]
    } else {
        ColorSpace::Rgb
    };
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
        settings.gradient = Gradient::new(stops, space)?;
    } else {
        settings.gradient.set_space(space);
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
    #[test]
    fn native_preset_preserves_positions_and_styles() {
        let mut settings = GradientSettings::default();
        settings.gradient.insert(Stop::new(3723, [0, 4, 17]));
        let mut source = Source::new("А👩‍💻");
        source.decoration = [Decorations::from_bits(3).unwrap(), Decorations::default()].into();
        let (loaded, source2) = import(&export(&settings, &source).unwrap()).unwrap();
        assert_eq!(loaded.gradient, settings.gradient);
        assert_eq!(source2.text, source.text);
        assert_eq!(source2.decoration, source.decoration);
    }
    #[test]
    fn birdflop_v5_real_layout_roundtrips_utf16_and_reference_options() {
        let wire = r##"{"version":5,"text":"А😀Б","colors":[{"hex":"#112233","pos":0},{"hex":"#eeffee","pos":100}],"gradientType":"luvLch","baseFormatting":{"font":"fullwidth","italic":true},"formatting":[{"start":1,"end":3,"bold":true,"underline":true}],"colorFormat":{"color":"[COLOR=#$1$2$3$4$5$6]$c[/COLOR]","bold":"[BOLD]$t[/BOLD]"},"customFormat":true,"trimSpaces":false,"prefixSuffix":"[$t]"}"##;
        let (settings, source) = import(wire).unwrap();
        assert_eq!(settings.gradient.space(), ColorSpace::LuvLch);
        assert_eq!(settings.options.format, OutputFormat::Forum);
        assert_eq!(settings.unicode, UnicodeStyle::FullWidth);
        assert!(source.decoration[1].contains(Decoration::Underline));
        assert!(
            source
                .decoration
                .iter()
                .all(|d| d.contains(Decoration::Italic))
        );
        assert!(!source.decoration[2].contains(Decoration::Bold));
        let linked = share::gradient(&settings, &source).unwrap();
        let Some(share::Imported::Gradient(after, reload)) = share::parse(&linked) else {
            panic!("обратное чтение")
        };
        assert_eq!(after.gradient, settings.gradient);
        assert_eq!(after.options, settings.options);
        assert_eq!(reload.decoration, source.decoration);
        assert!(import(&wire.replace("\"pos\":0", "\"pos\":0,\"opacity\":12")).is_none());
    }
    #[test]
    fn birdflop_v5_color_position_is_percent() {
        let (got, text) = import(r##"{"text":"Ая","colors":[{"hex":"#112233","pos":33.33}],"gradientType":"oklab","lowercase":true}"##).unwrap();
        assert_eq!(got.gradient.stops()[0], Stop::new(3333, [17, 34, 51]));
        assert_eq!(got.gradient.space(), ColorSpace::Oklab);
        assert_eq!(&*text.text, "Ая");
    }
}
