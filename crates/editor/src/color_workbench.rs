//! Чистые операции цветовой панели: ограниченные снимки, без файлов и GUI.

mod space;
mod unicode;
pub use unicode::UnicodeStyle;

use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

pub type Rgb = [u8; 3];
pub const COLOR_POSITION_MAX: u16 = 10_000;
pub const MAX_STOPS: usize = 16;
pub const MAX_SOURCE_BYTES: usize = 16 * 1024;
pub const MAX_GRAPHEMES: usize = 4096;
pub const MAX_OUTPUT_BYTES: usize = 256 * 1024;
pub const PREVIEW_SAMPLES: usize = 96;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColorSpace {
    #[default]
    Rgb,
    Hsl,
    Oklab,
    Oklch,
    Cielab,
    LuvLch,
}

impl ColorSpace {
    pub const ALL: [Self; 6] = [
        Self::Rgb,
        Self::Hsl,
        Self::Oklab,
        Self::Oklch,
        Self::Cielab,
        Self::LuvLch,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stop {
    position: u16,
    rgb: Rgb,
}

impl Stop {
    pub fn new(position: u16, rgb: Rgb) -> Self {
        Self {
            position: position.min(COLOR_POSITION_MAX),
            rgb,
        }
    }

    pub fn position(self) -> u16 {
        self.position
    }

    pub fn rgb(self) -> Rgb {
        self.rgb
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decoration {
    Bold,
    Italic,
    Underline,
    Strike,
    Obfuscated,
}

impl Decoration {
    pub const ALL: [Self; 5] = [
        Self::Bold,
        Self::Italic,
        Self::Underline,
        Self::Strike,
        Self::Obfuscated,
    ];

    pub fn legacy(self) -> char {
        match self {
            Self::Bold => 'l',
            Self::Italic => 'o',
            Self::Underline => 'n',
            Self::Strike => 'm',
            Self::Obfuscated => 'k',
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Bold => "bold",
            Self::Italic => "italic",
            Self::Underline => "underlined",
            Self::Strike => "strikethrough",
            Self::Obfuscated => "obfuscated",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Decorations(u8);

impl Decorations {
    pub fn from_bits(bits: u8) -> Option<Self> {
        (bits < 1 << Decoration::ALL.len()).then_some(Self(bits))
    }

    pub fn bits(self) -> u8 {
        self.0
    }

    pub fn contains(self, decoration: Decoration) -> bool {
        self.0 & (1 << decoration as u8) != 0
    }

    pub fn set(&mut self, decoration: Decoration, enabled: bool) {
        let mask = 1 << decoration as u8;
        if enabled {
            self.0 |= mask;
        } else {
            self.0 &= !mask;
        }
    }

    pub fn iter(self) -> impl DoubleEndedIterator<Item = Decoration> {
        Decoration::ALL
            .into_iter()
            .filter(move |&d| self.contains(d))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColorRun {
    pub range: Range<usize>,
    pub rgb: Option<Rgb>,
    pub decorations: Decorations,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GradientText {
    pub text: String,
    pub runs: Vec<ColorRun>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gradient {
    stops: Vec<Stop>,
    space: ColorSpace,
}

impl Default for Gradient {
    fn default() -> Self {
        Self {
            stops: vec![
                Stop::new(0, [84, 218, 244]),
                Stop::new(COLOR_POSITION_MAX, [84, 94, 182]),
            ],
            space: ColorSpace::Rgb,
        }
    }
}

impl Gradient {
    pub fn new(mut stops: Vec<Stop>, space: ColorSpace) -> Option<Self> {
        if stops.is_empty() || stops.len() > MAX_STOPS {
            return None;
        }
        stops.sort_by_key(|s| s.position);
        Some(Self { stops, space })
    }

    pub fn stops(&self) -> &[Stop] {
        &self.stops
    }

    pub fn space(&self) -> ColorSpace {
        self.space
    }

    pub fn set_space(&mut self, space: ColorSpace) {
        self.space = space;
    }

    pub fn insert(&mut self, stop: Stop) -> Option<usize> {
        if self.stops.len() == MAX_STOPS {
            return None;
        }
        let index = self
            .stops
            .partition_point(|other| other.position <= stop.position);
        self.stops.insert(index, stop);
        Some(index)
    }

    pub fn change(&mut self, index: usize, stop: Stop) -> Option<usize> {
        let current = self.stops.get_mut(index)?;
        if stop.position == current.position {
            *current = stop;
            return Some(index);
        }
        self.stops.remove(index);
        self.insert(stop)
    }

    pub fn remove(&mut self, index: usize) -> bool {
        if index >= self.stops.len() || self.stops.len() == 1 {
            return false;
        }
        self.stops.remove(index);
        true
    }

    pub fn reverse(&mut self) {
        self.stops.reverse();
        for stop in &mut self.stops {
            stop.position = COLOR_POSITION_MAX - stop.position;
        }
    }

    pub fn invert(&mut self) {
        for stop in &mut self.stops {
            stop.rgb = stop.rgb.map(|channel| 255 - channel);
        }
    }

    pub fn distribute(&mut self) {
        let last = (self.stops.len() - 1).max(1);
        for (index, stop) in self.stops.iter_mut().enumerate() {
            stop.position = (index * usize::from(COLOR_POSITION_MAX) / last) as u16;
        }
    }

    pub fn sample(&self, position: f64) -> Rgb {
        let position = position.clamp(0.0, f64::from(COLOR_POSITION_MAX));
        let next = self
            .stops
            .partition_point(|stop| f64::from(stop.position) <= position);
        let Some(right) = self.stops.get(next) else {
            return self.stops[self.stops.len() - 1].rgb;
        };
        let Some(left) = next.checked_sub(1).and_then(|i| self.stops.get(i)) else {
            return right.rgb;
        };
        let ratio =
            (position - f64::from(left.position)) / f64::from(right.position - left.position);
        space::mix(left.rgb, right.rgb, ratio, self.space)
    }

    pub fn preview_samples(&self) -> [Rgb; PREVIEW_SAMPLES] {
        std::array::from_fn(|i| {
            self.sample(i as f64 * f64::from(COLOR_POSITION_MAX) / (PREVIEW_SAMPLES - 1) as f64)
        })
    }

    pub fn sampling(&self, count: usize, group: usize, trim_spaces: bool) -> GradientSampling<'_> {
        let group = group.clamp(1, MAX_GRAPHEMES);
        GradientSampling {
            gradient: self,
            denominator: count.div_ceil(group).saturating_sub(1).max(1),
            group,
            trim_spaces,
            index: 0,
            cached: None,
        }
    }

    pub fn styled(
        &self,
        source: &str,
        decorations: &[Decorations],
        unicode: UnicodeStyle,
        group: usize,
        trim_spaces: bool,
    ) -> Option<GradientText> {
        if !valid_source(source) {
            return None;
        }
        let count = source
            .graphemes(true)
            .filter(|glyph| gradient_step(glyph))
            .count();
        let mut sampling = self.sampling(count, group, trim_spaces);
        let mut text = String::with_capacity(source.len());
        let mut runs: Vec<ColorRun> = Vec::new();
        for (index, grapheme) in source.graphemes(true).enumerate() {
            let rgb = sampling.next_color(grapheme);
            let style = decorations.get(index).copied().unwrap_or_default();
            let start = text.len();
            unicode.append(&mut text, grapheme);
            let end = text.len();
            if end > MAX_OUTPUT_BYTES {
                return None;
            }
            if let Some(last) = runs.last_mut()
                && last.rgb == rgb
                && last.decorations == style
            {
                last.range.end = end;
            } else {
                runs.push(ColorRun {
                    range: start..end,
                    rgb,
                    decorations: style,
                });
            }
        }
        Some(GradientText { text, runs })
    }
}

/// Одна последовательность цветов может проходить через несколько оформленных фрагментов.
pub struct GradientSampling<'a> {
    gradient: &'a Gradient,
    denominator: usize,
    group: usize,
    trim_spaces: bool,
    index: usize,
    cached: Option<(usize, Rgb)>,
}

pub fn gradient_step(glyph: &str) -> bool {
    !matches!(glyph, "\n" | "\r" | "\r\n")
}

impl GradientSampling<'_> {
    pub fn next_color(&mut self, glyph: &str) -> Option<Rgb> {
        if !gradient_step(glyph) {
            return None;
        }
        let step = self.index / self.group;
        self.index += 1;
        if self.trim_spaces && glyph.chars().all(char::is_whitespace) {
            return None;
        }
        if let Some((previous, color)) = self.cached
            && previous == step
        {
            return Some(color);
        }
        let color = self
            .gradient
            .sample(step as f64 * f64::from(COLOR_POSITION_MAX) / self.denominator as f64);
        self.cached = Some((step, color));
        Some(color)
    }
}

pub fn valid_source(text: &str) -> bool {
    text.len() <= MAX_SOURCE_BYTES
        && text.graphemes(true).take(MAX_GRAPHEMES + 1).count() <= MAX_GRAPHEMES
}

pub fn parse_hex(text: &str) -> Option<Rgb> {
    let v = text.trim();
    let v = v.strip_prefix('#').unwrap_or(v);
    if v.len() != 6 || !v.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let code = u32::from_str_radix(v, 16).ok()?;
    Some([(code >> 16) as u8, (code >> 8) as u8, code as u8])
}

pub fn escape_minimessage(text: &str, result: &mut String) {
    for ch in text.chars() {
        if matches!(ch, '<' | '\\') {
            result.push('\\');
        }
        result.push(ch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_endpoints_and_nonuniform_stop_survive_emoji_clusters() {
        let gradient = Gradient::new(
            vec![
                Stop::new(10_000, [255, 255, 255]),
                Stop::new(0, [0, 0, 0]),
                Stop::new(2500, [128, 0, 0]),
            ],
            ColorSpace::Rgb,
        )
        .unwrap();
        let styled = gradient
            .styled("А 👩‍💻 Б В Г", &[], UnicodeStyle::Default, 1, true)
            .unwrap();
        assert_eq!(styled.text, "А 👩‍💻 Б В Г");
        let vals: Vec<_> = styled
            .runs
            .iter()
            .filter_map(|run| {
                run.rgb
                    .map(|color| (&styled.text[run.range.clone()], color))
            })
            .collect();
        assert_eq!(vals.first(), Some(&("А", [0, 0, 0])));
        assert_eq!(vals.get(1), Some(&("👩‍💻", [128, 0, 0])));
        assert_eq!(vals.last(), Some(&("Г", [255, 255, 255])));
        assert!(styled.runs.iter().any(|r| r.rgb.is_none()));
    }

    #[test]
    fn repeated_stops_extend_endpoints_and_flip_order() {
        let mut g = Gradient::new(
            vec![
                Stop::new(1000, [0, 255, 0]),
                Stop::new(5000, [255, 0, 0]),
                Stop::new(5000, [0, 0, 255]),
                Stop::new(9000, [255; 3]),
            ],
            ColorSpace::Hsl,
        )
        .unwrap();
        assert_eq!(g.sample(0.), [0, 255, 0]);
        assert_eq!(g.sample(5000.), [0, 0, 255]);
        assert_eq!(g.sample(10_000.), [255; 3]);
        g.reverse();
        assert_eq!(g.sample(0.), [255; 3]);
        assert_eq!(g.sample(5000.), [255, 0, 0]);
        assert_eq!(g.sample(10_000.), [0, 255, 0]);
    }

    #[test]
    fn group_color_samples_nonspace_text_without_eating_layout() {
        let g = Gradient::default();
        let mut bold = Decorations::default();
        bold.set(Decoration::Bold, true);
        let p = g
            .styled("AB\n CD", &[bold, bold], UnicodeStyle::Default, 2, true)
            .unwrap();
        assert_eq!(p.runs.len(), 4);
        assert_eq!(p.runs[0].range, 0..2);
        assert_eq!(p.runs[0].decorations, bold);
        assert_eq!(p.runs[1].rgb, None);
        assert_eq!(p.runs[2].rgb, Some(g.sample(5000.)));
        assert_eq!(p.runs[3].rgb, Some(g.stops()[1].rgb()));
    }
}
