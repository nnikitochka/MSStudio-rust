use msstudio_editor::{
    color_workbench::{ColorRun, MAX_OUTPUT_BYTES, valid_source},
    text_colors::{self, Color, FormatPolicy, Style},
};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;

use super::*;

pub(super) struct Decoded {
    pub styled: GradientText,
    pub gradient: Gradient,
}

fn bit_style(style: Style) -> Decorations {
    let mut mask = Decorations::default();
    for (flag, enabled) in Decoration::ALL.into_iter().zip([
        style.bold,
        style.italic,
        style.underline,
        style.strikethrough,
        style.obfuscated,
    ]) {
        mask.set(flag, enabled);
    }
    mask
}

fn json_component(
    node: &Value,
    mut color: Option<Rgb>,
    mut flags: Decorations,
    depth: u8,
    out: &mut GradientText,
) -> Option<()> {
    if node.as_object().is_some_and(|fields| {
        fields.keys().any(|key| {
            !matches!(
                key.as_str(),
                "text"
                    | "extra"
                    | "color"
                    | "bold"
                    | "italic"
                    | "underlined"
                    | "strikethrough"
                    | "obfuscated"
            )
        })
    }) {
        return None;
    }
    if depth > 16 || out.runs.len() >= MAX_GRAPHEMES {
        return None;
    }
    if let Some(items) = node.as_array() {
        for item in items {
            json_component(item, color, flags, depth + 1, out)?;
        }
        return Some(());
    }
    if let Some(value) = node.get("color").and_then(Value::as_str) {
        color = if value == "reset" {
            None
        } else {
            Some(parse_hex(value).or_else(|| {
                let named = format!("<{value}>x");
                let parsed = text_colors::parse(&named, FormatPolicy::MINIMESSAGE);
                match parsed.spans.first()?.style.foreground {
                    Some(Color::Rgb(rgb)) => Some(rgb),
                    _ => None,
                }
            })?)
        };
    }
    for flag in Decoration::ALL {
        if let Some(enabled) = node.get(flag.name()).and_then(Value::as_bool) {
            flags.set(flag, enabled);
        }
    }
    let text = node
        .as_str()
        .or_else(|| node.get("text").and_then(Value::as_str));
    if let Some(text) = text {
        let start = out.text.len();
        if start + text.len() > MAX_SOURCE_BYTES {
            return None;
        }
        out.text.push_str(text);
        if !text.is_empty() {
            out.runs.push(ColorRun {
                range: start..out.text.len(),
                rgb: color,
                decorations: flags,
            });
        }
    } else if !node.is_object() || node.get("extra").is_none() {
        return None;
    }
    if let Some(entries) = node.get("extra").and_then(Value::as_array) {
        for item in entries {
            json_component(item, color, flags, depth + 1, out)?;
        }
    }
    Some(())
}

fn markup(text: &str) -> Option<GradientText> {
    let candidate = text.trim_start();
    if candidate.starts_with(['{', '['])
        && let Ok(json) = serde_json::from_str::<Value>(candidate)
    {
        let mut out = GradientText {
            text: String::new(),
            runs: Vec::new(),
        };
        json_component(&json, None, Decorations::default(), 0, &mut out)?;
        return Some(out);
    }
    let mut converted = String::new();
    let mut rest = text;
    while let Some(index) = rest.find('[') {
        converted.push_str(&rest[..index]);
        rest = &rest[index..];
        if let Some(value) = rest.get(..15)
            && value.as_bytes()[..7].eq_ignore_ascii_case(b"[color=")
            && value.ends_with(']')
            && value.get(7..14).and_then(parse_hex).is_some()
        {
            converted.push('<');
            converted.push_str(&value[7..14]);
            converted.push('>');
            rest = &rest[15..];
        } else if rest
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("[/color]"))
        {
            converted.push_str("<reset>");
            rest = &rest[8..];
        } else {
            converted.push('[');
            rest = &rest[1..];
        }
    }
    converted.push_str(rest);
    let parsed = text_colors::parse(&converted, FormatPolicy::CONFIG);
    let runs = parsed
        .spans
        .into_iter()
        .map(|span| ColorRun {
            range: span.range,
            rgb: match span.style.foreground {
                Some(Color::Rgb(rgb)) => Some(rgb),
                _ => None,
            },
            decorations: bit_style(span.style),
        })
        .collect();
    (!parsed.limited).then(|| GradientText {
        text: parsed.text.into_owned(),
        runs,
    })
}

fn hsl([r, g, b]: Rgb) -> [f64; 3] {
    let [r, g, b] = [r, g, b].map(|v| f64::from(v) / 255.);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let width = max - min;
    let light = (max + min) / 2.;
    if width == 0. {
        return [0., 0., light * 100.];
    }
    let hue = if max == r {
        (g - b) / width
    } else if max == g {
        2. + (b - r) / width
    } else {
        4. + (r - g) / width
    };
    [
        (hue * 60.).rem_euclid(360.),
        width / (1. - (2. * light - 1.).abs()) * 100.,
        light * 100.,
    ]
}

fn distance(lhs: Rgb, rhs: Rgb) -> f64 {
    let [h1, s1, l1] = hsl(lhs);
    let [h2, s2, l2] = hsl(rhs);
    let delta = (h1 - h2).abs();
    let hue = if s1 == 0. || s2 == 0. {
        0.
    } else {
        delta.min(360. - delta)
    };
    2. * hue + (s1 - s2).abs() + (l1 - l2).abs()
}

pub(super) fn decode(text: &str, threshold: u16) -> Option<Decoded> {
    if text.len() > MAX_OUTPUT_BYTES {
        return None;
    }
    let styled = markup(text)?;
    if !valid_source(&styled.text) {
        return None;
    }
    let mut decorations = Vec::new();
    let mut changes = Vec::<(f64, usize, Rgb)>::new();
    let mut runs = styled.runs.iter().peekable();
    let mut last_color = None;
    let mut first = None;
    let mut last = None;
    for (index, (position, _)) in styled.text.grapheme_indices(true).enumerate() {
        while runs.peek().is_some_and(|run| position >= run.range.end) {
            runs.next();
        }
        let current = runs.peek().filter(|run| position >= run.range.start);
        decorations.push(current.map_or_else(Decorations::default, |run| run.decorations));
        if let Some(rgb) = current.and_then(|run| run.rgb) {
            first.get_or_insert((index, rgb));
            if let Some(previous) = last_color {
                let delta = distance(previous, rgb);
                if delta >= f64::from(threshold) && previous != rgb {
                    changes.push((delta, index, rgb));
                }
            }
            last_color = Some(rgb);
            last = Some((index, rgb));
        }
    }
    let first = first?;
    changes.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let last = last?;
    let count = decorations.len().saturating_sub(1).max(1);
    let mut stops = vec![Stop::new(0, first.1)];
    for (_, index, rgb) in changes
        .into_iter()
        .filter(|(_, idx, _)| *idx != last.0)
        .take(MAX_STOPS - 2)
    {
        stops.push(Stop::new(
            (index * usize::from(COLOR_POSITION_MAX) / count) as u16,
            rgb,
        ));
    }
    if first != last {
        stops.push(Stop::new(COLOR_POSITION_MAX, last.1));
    }
    Some(Decoded {
        styled,
        gradient: Gradient::new(stops, ColorSpace::Rgb)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_decoded_colors_are_not_lost_when_stops_are_approximate() {
        let parsed = decode("&#ff0000А&#00ff00😀&#0000ffБ", 1000).unwrap();
        assert_eq!(parsed.styled.text, "А😀Б");
        assert_eq!(parsed.gradient.stops().len(), 2);
        assert_eq!(parsed.styled.runs[1].rgb, Some([0, 255, 0]));
        let parsed = decode("[coLOR=#345ABC]А[/color]Б", 50).unwrap();
        assert_eq!(parsed.styled.text, "АБ");
        assert_eq!(parsed.styled.runs[0].rgb, Some([52, 90, 188]));
        assert!(decode("[😀😀😀😀😀", 50).is_none());
    }
}
