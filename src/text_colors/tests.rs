use super::*;

fn logs(source: &str) -> StyledText<'_> {
    parse(source, FormatPolicy::LOGS)
}

fn style_at(text: &StyledText<'_>, byte: usize) -> Style {
    text.spans
        .iter()
        .find(|span| span.range.contains(&byte))
        .map_or(Style::default(), |span| span.style)
}

fn fg(text: &StyledText<'_>, byte: usize) -> Option<Color> {
    style_at(text, byte).foreground
}
fn rgb(v: [u8; 3]) -> Option<Color> {
    Some(Color::Rgb(v))
}

fn assert_runs(text: &StyledText<'_>) {
    let mut previous = 0;
    for span in &text.spans {
        assert!(span.range.start >= previous && span.range.start < span.range.end);
        assert!(
            text.text.is_char_boundary(span.range.start)
                && text.text.is_char_boundary(span.range.end)
        );
        assert!(span.range.end <= text.text.len());
        previous = span.range.end;
    }
}

#[test]
fn plain_and_literals_borrow_original_utf8() {
    let plain = "Server started! #deadbeef #ff0000 https://host/?x=1&abc=2#ffaa00\r\nСъешь таб\t\\\\server\\file <unknown:123> <click:run_command:'<red>'>";
    let p = logs(plain);
    assert!(matches!(p.text, Cow::Borrowed(_)));
    assert_eq!(p.text, plain);
    assert!(p.spans.is_empty());
    assert!(!p.limited);
    assert_eq!(logs("&x&1&2abc").text, "&x&1&2abc");
    assert_eq!(logs("&x&1&2&l text").text, "&x&1&2&l text");
    assert_eq!(logs("§x§a§b§r text").text, "§x§a§b§r text");
    assert_eq!(logs("&#12345 §#bad").text, "&#12345 §#bad");
    assert_eq!(
        logs("</red> <UNKNOWN> hello").text,
        "</red> <UNKNOWN> hello"
    );
}

#[test]
fn all_legacy_and_explicit_plugin_hex_formats() {
    let p = logs(
        "§aПривет&l!&bB§oI§nU§mS§kK&rR&#a25981H§#ff8800J&x&0&1&2&3&4&5X§x§f§e§d§c§b§aY{#60c}C{#964b00}D<SOLID:FF0080>E",
    );
    assert_eq!(p.text, "Привет!BIUSKRHJXYCDE");
    let at = |content: &str| p.text.find(content).unwrap();
    assert_eq!(fg(&p, 0), rgb([85, 255, 85]));
    assert!(style_at(&p, at("!")).bold);
    assert!(!style_at(&p, at("B")).bold);
    assert!(style_at(&p, at("I")).italic);
    assert!(style_at(&p, at("U")).underline);
    assert!(style_at(&p, at("S")).strikethrough);
    assert!(style_at(&p, at("K")).obfuscated);
    assert_eq!(style_at(&p, at("R")), Style::default());
    for (name, value) in [
        ("H", [0xa2, 0x59, 0x81]),
        ("J", [0xff, 0x88, 0]),
        ("X", [1, 0x23, 0x45]),
        ("Y", [0xfe, 0xdc, 0xba]),
        ("C", [0x66, 0, 0xcc]),
        ("D", [0x96, 0x4b, 0]),
        ("E", [0xff, 0, 0x80]),
    ] {
        assert_eq!(fg(&p, at(name)), rgb(value), "{name}");
    }
    assert_runs(&p);
}

#[test]
fn bare_hex_is_explicit_and_never_part_of_url_or_identifier() {
    let source = "#ff0000 Hello x#abcdef #12345678 https://host/#00ff00";
    assert!(matches!(logs(source).text, Cow::Borrowed(_)));
    let p = parse(
        source,
        FormatPolicy {
            bare_hex: true,
            ..FormatPolicy::LOGS
        },
    );
    assert_eq!(p.text, " Hello x#abcdef #12345678 https://host/#00ff00");
    assert_eq!(fg(&p, 0), rgb([255, 0, 0]));
}

#[test]
fn ansi_colors_extended_and_styles_are_inert() {
    let p = logs(
        "\x1b[1;31;44mA\x1b[22;38;5;202;48;2;10;20;30mB\x1b[3;4;7;9;38:2::1:2:3;48:5:100mC\x1b[23;24;27;29;39;49mD\x1b[90mE\x1b[0mF\x1b[2J\x1b]52;c;AAAA\x07\x1b]8;;https://host\x1b\\text\x1b]8;;\x1b\\!",
    );
    assert_eq!(p.text, "ABCDEFtext!");
    let a = style_at(&p, 0);
    assert_eq!(a.foreground, Some(Color::Indexed(1)));
    assert_eq!(a.background, Some(Color::Indexed(4)));
    assert!(a.bold);
    let b = style_at(&p, 1);
    assert_eq!(b.foreground, Some(Color::Indexed(202)));
    assert_eq!(b.background, rgb([10, 20, 30]));
    assert!(!b.bold);
    let c = style_at(&p, 2);
    assert_eq!(c.foreground, rgb([1, 2, 3]));
    assert_eq!(c.background, Some(Color::Indexed(100)));
    assert!(c.italic && c.underline && c.inverse && c.strikethrough);
    assert_eq!(style_at(&p, 3), Style::default());
    assert_eq!(fg(&p, 4), Some(Color::Indexed(8)));
    assert_eq!(style_at(&p, 5), Style::default());
    assert_runs(&p);
    let malformed = logs("x\x1b[38;2;999;1;2mA\x1b]unclosed\n\u{009b}32mБ\u{009b}0m\x1b[123");
    assert_eq!(malformed.text, "xA␛]unclosed\nБ␛[123");
    assert!(!malformed.text.contains('\x1b'));
    assert_eq!(
        fg(&malformed, malformed.text.find('Б').unwrap()),
        Some(Color::Indexed(2))
    );
}

#[test]
fn minimessage_nested_aliases_negation_escapes_and_untrusted_tags() {
    let p = logs(
        r"\<red>literal <RED>A<b>B<!bold>C</!bold>D</bold>E<colour:'#aabbcc'>F</c>G</red>H<italic:false>I</em><u>J</underlined><st>K</st><obf>L</obfuscated><click:run_command:'<red>bad'>M</click><reset>N",
    );
    assert_eq!(
        p.text,
        "<red>literal ABCDEFGHIJKLM".replace("M", "<click:run_command:'<red>bad'>M</click>N")
    );
    let at = |c| p.text.find(c).unwrap();
    assert_eq!(fg(&p, at('A')), rgb([255, 85, 85]));
    assert!(
        style_at(&p, at('B')).bold
            && !style_at(&p, at('C')).bold
            && style_at(&p, at('D')).bold
            && !style_at(&p, at('E')).bold
    );
    assert_eq!(fg(&p, at('F')), rgb([0xaa, 0xbb, 0xcc]));
    assert_eq!(fg(&p, at('G')), rgb([255, 85, 85]));
    assert_eq!(style_at(&p, at('H')), Style::default());
    assert!(
        style_at(&p, at('J')).underline
            && style_at(&p, at('K')).strikethrough
            && style_at(&p, at('L')).obfuscated
    );
    assert_runs(&p);
    assert_eq!(parse(r"\\hello", FormatPolicy::MINIMESSAGE).text, r"\hello");
}

#[test]
fn gradient_counts_unicode_and_nested_color_without_allocating_source_map() {
    let p = logs(
        "<gradient:#000000:#ffffff>A<red>Б</red>🚀</gradient><rainbow>XYZ</rainbow><transition:#000000:#ffffff:0.5>T</transition>",
    );
    assert_eq!(p.text, "AБ🚀XYZT");
    assert_eq!(fg(&p, 0), rgb([0, 0, 0]));
    assert_eq!(fg(&p, 1), rgb([255, 85, 85]));
    assert_eq!(fg(&p, 3), rgb([255, 255, 255]));
    assert_eq!(fg(&p, 7), rgb([255, 0, 0]));
    assert_eq!(fg(&p, 8), rgb([0, 255, 0]));
    assert_eq!(fg(&p, 9), rgb([0, 0, 255]));
    assert_eq!(fg(&p, 10), rgb([128, 128, 128]));
    assert_runs(&p);
    let p = logs("<gradient:#000000:#ffffff>AБ🚀</gradient>");
    assert_eq!(fg(&p, 1), rgb([128, 128, 128]));
    let p = logs("<gradient:#000000:#ffffff:-1>AB</gradient><rainbow:!>XYZ</rainbow>");
    assert_eq!(fg(&p, 0), rgb([255, 255, 255]));
    assert_eq!(fg(&p, 1), rgb([0, 0, 0]));
    assert_eq!(fg(&p, 2), rgb([0, 0, 255]));
}

#[test]
fn bounded_style_runs_keep_all_visible_content_and_controls_inert() {
    let source = "&aA&bB".repeat(MAX_SPANS);
    let p = logs(&source);
    assert_eq!(p.text, "AB".repeat(MAX_SPANS));
    assert!(p.limited && p.spans.len() <= MAX_SPANS);
    assert_runs(&p);
    let source = format!("<rainbow>{}</rainbow>", "x".repeat(MAX_SPANS * 3));
    let p = logs(&source);
    assert_eq!(p.text, "x".repeat(MAX_SPANS * 3));
    // Adjacent identical RGB values coalesce; one rainbow needs far fewer
    // ranges than source code points, even when it exceeds the range budget.
    assert!(p.spans.len() <= MAX_SPANS);
    assert_runs(&p);
    let source = format!("{}text{}", "<bold>".repeat(100), "</bold>".repeat(100));
    let p = logs(&source);
    assert!(p.limited);
    assert!(p.text.contains("text"));
    assert_runs(&p);
    let p = logs("\x1b[8msecret\x1b[0m \x00 \x1bPcmd\x1b\\done");
    assert_eq!(p.text, "secret ␀ done");
}

#[test]
fn malformed_tags_invalid_near_unicode_and_independent_pages() {
    for s in [
        "<gradient:red>hello</gradient>",
        "<gradient:red:blue:2>x</gradient>",
        "<rainbow:bad>Z</rainbow>",
        "<transition:0.5>T</transition>",
        "§#😀1234",
        "&x&1&2Ж",
        "<click:open_url:'https://test/<red>'>literal</click>",
    ] {
        let p = logs(s);
        assert_eq!(p.text, s);
        assert_runs(&p);
    }
    let p = logs("<red>first\nsecond");
    assert_eq!(p.text, "first\nsecond");
    assert_eq!(fg(&p, 6), rgb([255, 85, 85]));
    assert_eq!(style_at(&logs("third"), 0), Style::default());
}

#[test]
fn hostile_mixed_utf8_is_linear_and_has_no_raw_escape_controls() {
    let chunks = [
        "&",
        "§",
        "<",
        ">",
        "x",
        "#",
        "1",
        "f",
        "/",
        "'",
        "\\",
        "}",
        "{",
        "\x1b",
        "\u{009b}",
        "\x07",
        "\u{001f}",
        "\n",
        "\t",
        "中",
        "😀",
        "<gradient:red:blue>",
        "</gradient>",
        "\x1b[31m",
        "<click:",
        "\x1b]52;c;",
        "&l",
        "§x",
    ];
    let mut random = 17_u64;
    for _ in 0..300 {
        let mut source = String::new();
        for _ in 0..70 {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            source.push_str(chunks[(random >> 32) as usize % chunks.len()]);
        }
        let p = logs(&source);
        assert_runs(&p);
        assert!(
            p.text
                .chars()
                .all(|ch| !ch.is_control() || matches!(ch, '\r' | '\n' | '\t'))
        );
        assert!(p.spans.len() <= MAX_SPANS);
    }
}

#[test]
fn explicit_default_after_reset_is_distinct_from_unformatted_gap() {
    let source = "plain &aA&rB<red>C</red>D[31mE[0mF<reset>G";
    let p = logs(source);
    assert_eq!(p.text, "plain ABCDEFG");
    assert!(!p.spans.iter().any(|span| span.range.contains(&0)));
    for letter in ['B', 'D', 'F', 'G'] {
        let at = p.text.find(letter).unwrap();
        assert!(
            p.spans
                .iter()
                .any(|span| span.range.contains(&at) && span.style == Style::default())
        );
    }
    let p = logs("<red>A</red>B");
    assert!(!p.spans.iter().any(|span| span.range.contains(&1)));
    let p = logs("&aA&rB\n[WARN] next");
    assert!(
        p.spans
            .iter()
            .any(|span| span.range.contains(&1) && span.style == Style::default())
    );
    assert!(!p.spans.iter().any(|span| span.range.contains(&3)));
    let p = logs("<red>A\nB</red>");
    assert_eq!(fg(&p, 2), rgb([255, 85, 85]));
}
