//! Только видимый снимок VT; точные диапазоны физических ячеек.
//! URL-парсер работает после освобождения lock Term.
use super::{Flags, Screen};
use alacritty_terminal::term::cell::Hyperlink;
use std::ops::Range;

const MAX_LINKS: usize = 256;
const MAX_TARGET_BYTES: usize = 64 * 1024;
const MAX_LINE_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalLink {
    pub cells: Range<usize>,
    pub address: String,
    pub osc: bool,
}

pub(super) struct OscSpan {
    cells: Range<usize>,
    link: Hyperlink,
}

pub(super) fn add_osc(spans: &mut Vec<OscSpan>, cell: usize, link: Hyperlink) {
    if let Some(last) = spans.last_mut()
        && last.cells.end == cell
        && last.link == link
    {
        last.cells.end += 1;
    } else {
        spans.push(OscSpan {
            cells: cell..cell + 1,
            link,
        });
    }
}

pub(super) struct Capture {
    pub screen: Screen,
    pub osc_links: Vec<OscSpan>,
    pub starts_wrapped: bool,
}

impl Capture {
    pub fn finish(mut self) -> Screen {
        // Full visible OSC spans are exact targets even when their labels
        // continue outside the viewport. Hidden cells are never hit targets.
        let mut bytes = 0;
        for span in &self.osc_links {
            let address = span.link.uri();
            if !crate::links::is_http_link(address) {
                continue;
            }
            if !push(
                &mut self.screen.links,
                &mut bytes,
                span.cells.clone(),
                address,
                true,
            ) {
                break;
            }
        }
        let mut start = 0;
        let mut text = String::new();
        let mut map = Vec::new();
        let cols = self.screen.columns;
        let cells = &self.screen.cells;
        while start < cells.len() && self.screen.links.len() < MAX_LINKS {
            let mut end = (start + cols).min(cells.len());
            while end < cells.len() && cells[end - 1].flags.contains(Flags::WRAPLINE) {
                end = (end + cols).min(cells.len());
            }
            // Never open a guessed URL prefix/suffix at a clipped soft-wrap.
            let complete = (start != 0 || !self.starts_wrapped)
                && !cells[end - 1].flags.contains(Flags::WRAPLINE);
            if complete
                && cells[start..end]
                    .iter()
                    .any(|c| matches!(c.character, 'h' | 'H'))
            {
                text.clear();
                map.clear();
                let mut osc = self.osc_links.partition_point(|s| s.cells.end <= start);
                for (offset, cell) in cells[start..end].iter().enumerate() {
                    let i = start + offset;
                    if cell
                        .flags
                        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                    {
                        continue;
                    }
                    while self.osc_links.get(osc).is_some_and(|s| s.cells.end <= i) {
                        osc += 1;
                    }
                    map.push((text.len(), i));
                    if cell.flags.contains(Flags::HIDDEN)
                        // The renderer bounds combining marks at 32. Never
                        // open a URL assembled from a possibly truncated cell.
                        || cell.combining.len() >= 32
                        || self
                            .osc_links
                            .get(osc)
                            .is_some_and(|s| s.cells.contains(&i))
                    {
                        // An invisible/OSC label inside an apparent URL must
                        // not silently turn it into a different address.
                        text.push('\u{200b}');
                    } else {
                        text.push(cell.character);
                        text.extend(cell.combining.iter());
                    }
                    if text.len() > MAX_LINE_BYTES {
                        break;
                    }
                }
                if text.len() <= MAX_LINE_BYTES {
                    map.push((text.len(), end));
                    for range in crate::links::detect_text(&text) {
                        let Ok(a) = map.binary_search_by_key(&range.start, |m| m.0) else {
                            continue;
                        };
                        let Ok(b) = map.binary_search_by_key(&range.end, |m| m.0) else {
                            continue;
                        };
                        if !push(
                            &mut self.screen.links,
                            &mut bytes,
                            map[a].1..map[b].1,
                            &text[range],
                            false,
                        ) {
                            break;
                        }
                    }
                }
            }
            start = end;
        }
        self.screen
            .links
            .sort_unstable_by_key(|link| link.cells.start);
        self.screen
    }
}

fn push(
    links: &mut Vec<TerminalLink>,
    bytes: &mut usize,
    cells: Range<usize>,
    address: &str,
    osc: bool,
) -> bool {
    if links.len() >= MAX_LINKS || *bytes + address.len() > MAX_TARGET_BYTES {
        return false;
    }
    *bytes += address.len();
    links.push(TerminalLink {
        cells,
        address: address.to_owned(),
        osc,
    });
    true
}

impl Screen {
    pub fn link_at(&self, row: usize, col: usize) -> Option<&TerminalLink> {
        if row >= self.rows || col >= self.columns {
            return None;
        }
        let i = row * self.columns + col;
        let cell = self.cells.get(i)?;
        if cell
            .flags
            .intersects(Flags::HIDDEN | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            return None;
        }
        let index = self.links.partition_point(|link| link.cells.end <= i);
        self.links.get(index).filter(|link| link.cells.contains(&i))
    }
}

#[cfg(test)]
mod tests {
    use crate::terminal::{Size, TerminalPalette, screen::snapshot};
    use alacritty_terminal::{Term, event::VoidListener, vte::ansi::Processor};

    #[test]
    fn exact_wrap_unicode_and_osc_targets() {
        let mut term = Term::new(Default::default(), &Size::new(16, 8, 8, 19), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, "see (https://a.test/界)\r\n\x1b]8;;https://b.test/real\x07label\x1b]8;;\x07\r\n\x1b]8;;file:///tmp/no\x07https://c.test/\x1b]8;;\x07\r\n".as_bytes());
        let frame = snapshot(&term, &TerminalPalette::from_rgb(0, 0, 0, 0));
        assert_eq!(
            frame
                .links
                .iter()
                .map(|l| (l.address.as_str(), l.osc))
                .collect::<Vec<_>>(),
            [("https://a.test/界", false), ("https://b.test/real", true)]
        );
        let link = &frame.links[0];
        assert!(link.cells.start / 16 < (link.cells.end - 1) / 16);
        let wide = frame
            .cells
            .iter()
            .position(|c| c.character == '界')
            .unwrap();
        assert_eq!(frame.link_at(wide / 16, wide % 16), Some(link));
        assert_eq!(frame.link_at((wide + 1) / 16, (wide + 1) % 16), Some(link));
        assert!(frame.link_at(0, 0).is_none());
    }

    #[test]
    fn partial_wrap_and_hidden_content_are_not_guessed() {
        let mut term = Term::new(Default::default(), &Size::new(16, 2, 8, 19), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(
            &mut term,
            b"prefix https://example.test/very/long/address\r\n",
        );
        let p = TerminalPalette::from_rgb(0, 0, 0, 0);
        assert!(snapshot(&term, &p).links.is_empty());
        parser.advance(&mut term, b"\x1b[2J\x1b[Hhttp://safe\x1b[8m/x\x1b[0m\r\n");
        assert!(snapshot(&term, &p).links.is_empty());
    }
}
