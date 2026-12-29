use super::*;
use std::path::Path;

fn site(path: &str, line: usize, column: usize) -> HoconUsageSite {
    HoconUsageSite {
        path: Arc::from(Path::new(path)),
        line,
        column,
        range: (line * 24 + column)..(line * 24 + column + 4),
        preview: Arc::from("a = ${key}"),
        preview_match: 4..10,
    }
}

#[test]
fn separate_occurrences_on_one_line_count_twice_but_offer_one_navigation_row() {
    let sites = [
        site("z.conf", 4, 1),
        site("a.conf", 4, 5),
        site("a.conf", 4, 2),
        site("a.conf", 3, 6),
    ];
    assert_eq!(&*rows(&sites, None), &[3, 2, 0]);
    assert_eq!(&*rows(&sites, Some(Path::new("a.conf"))), &[3, 2]);
    assert!(rows(&sites, Some(Path::new("other.conf"))).is_empty());
}

#[test]
fn russian_usage_count_distinguishes_zero_one_and_teens() {
    let l = Localization::russian();
    for (count, text) in [
        (0, "Нет использований"),
        (1, "1 использование"),
        (2, "2 использования"),
        (11, "11 использований"),
        (21, "21 использование"),
        (112, "112 использований"),
    ] {
        assert_eq!(label(l, count), text);
    }
    assert_eq!(partial_label(l, 1), "≥ 1 использование");
}
