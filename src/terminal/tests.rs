use super::*;
use alacritty_terminal::vte::ansi::Processor;

fn palette() -> TerminalPalette {
    TerminalPalette::from_rgb(0xd1d3d9, 0x191a1c, 0x2a4371, 0xffffff)
}
#[test]
fn ansi_grid_utf8_colors_alt_screen_scrollback_and_disabled_clipboard() {
    let shared = Shared::new(Size::new(20, 4, 8, 19), palette(), || {});
    let mut term = shared.term.lock().unwrap();
    let mut parser: Processor = Processor::new();
    parser.advance(&mut *term, "\x1b[38;2;1;2;3mA界e\u{301}\x1b[0m".as_bytes());
    let frame = screen::snapshot(&term, &palette());
    assert_eq!(frame.cells[0].character, 'A');
    assert_eq!(frame.cells[0].foreground, RGB { r: 1, g: 2, b: 3 });
    assert!(frame.cells[1].flags.contains(Flags::WIDE_CHAR));
    assert!(frame.cells[2].flags.contains(Flags::WIDE_CHAR_SPACER));
    assert_eq!(frame.cells[3].combining, vec!['\u{301}']);
    parser.advance(
        &mut *term,
        b"\x1b[?1049h\x1b[?1006h\x1b[?1000h\x1b[?2004hALT",
    );
    assert!(term.mode().contains(
        Mode::ALT_SCREEN
            | Mode::SGR_MOUSE
            | Mode::MOUSE_MODE.intersection(Mode::MOUSE_REPORT_CLICK)
            | Mode::BRACKETED_PASTE
    ));
    assert!(
        screen::snapshot(&term, &palette())
            .cells
            .iter()
            .map(|c| c.character)
            .collect::<String>()
            .contains("ALT")
    );
    parser.advance(&mut *term, b"\x1b[?1049l\x1b]52;c;dGVzdA==\x07");
    assert_eq!(screen::snapshot(&term, &palette()).cells[1].character, '界');
    // Long ordinary output respects capped scrollback, only visible cells copied.
    for _ in 0..HISTORY + 100 {
        parser.advance(&mut *term, b"\r\nline");
    }
    assert!(term.grid().history_size() <= HISTORY);
    assert_eq!(screen::snapshot(&term, &palette()).cells.len(), 80);
}
#[test]
fn bounded_input_and_paste_controls_are_exact() {
    let mut q = Queue::default();
    for _ in 0..4 {
        assert!(q.push(Input::Bytes(vec![b'x'; MAX_INPUT])));
    }
    assert!(!q.push(Input::Bytes(vec![b'x'])));
    assert_eq!(q.pop().unwrap().len(), MAX_INPUT);
    assert!(q.push(Input::Bytes(vec![b'y'])));
    assert_eq!(
        Input::Paste("a\r\nb\x1b[201~\x03".into()).encode(Mode::BRACKETED_PASTE),
        b"\x1b[200~a\nb[201~\x1b[201~"
    );
    assert!(
        Input::Paste("\x1b\x03".into())
            .encode(Mode::NONE)
            .is_empty()
    );
}
#[test]
fn stop_never_overwrites_already_exited_status() {
    let shared = Shared::new(Size::default(), palette(), || {});
    shared.mail.status(Status::Exited(Some(0)));
    let session = Session {
        shared,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        signal: None,
        worker: None,
    };
    session.stop();
    assert_eq!(session.status(), Status::Exited(Some(0)));
}

#[test]
fn trim_engine_reserve_preserves_entire_history_cursor_and_selection() {
    use alacritty_terminal::index::{Column, Line, Point, Side};
    let palette = palette();
    let shared = Shared::new(Size::new(30, 7, 8, 19), palette, || {});
    let mut term = shared.term.lock().unwrap();
    let mut parser: Processor = Processor::new();
    // The alternate screen resize reproduces the upstream over-allocation.
    parser.advance(&mut *term, b"\x1b[?1049h");
    term.resize(Size::new(30, 11, 8, 19));
    parser.advance(&mut *term, b"\x1b[?1049l");
    for i in 0..HISTORY + 100 {
        parser.advance(
            &mut *term,
            format!("\r\n\x1b[31mline-{i}\x1b[0m wide 界").as_bytes(),
        );
    }
    assert_eq!(term.grid().history_size(), HISTORY);
    term.scroll_display(Scroll::Delta(900));
    let point = Point::new(Line(-900), Column(0));
    let mut selection = Selection::new(SelectionType::Simple, point, Side::Left);
    selection.update(Point::new(Line(-899), Column(7)), Side::Right);
    term.selection = Some(selection);
    let before = term.selection_to_string();
    let cursor = term.grid().cursor.point;
    let offset = term.grid().display_offset();
    let cells = (-(HISTORY as i32)..term.screen_lines() as i32)
        .flat_map(|row| (0..term.columns()).map(move |column| (Line(row), Column(column))))
        .map(|(row, column)| term.grid()[row][column].clone())
        .collect::<Vec<_>>();
    let mut reserve = HistoryReserve::default();
    reserve.trim_full(&mut term);
    assert!(reserve.trimmed);
    assert_eq!(term.grid().history_size(), HISTORY);
    assert_eq!(term.grid().cursor.point, cursor);
    assert_eq!(term.grid().display_offset(), offset);
    assert_eq!(term.selection_to_string(), before);
    for (i, (row, column)) in (-(HISTORY as i32)..term.screen_lines() as i32)
        .flat_map(|row| (0..term.columns()).map(move |column| (Line(row), Column(column))))
        .enumerate()
    {
        assert_eq!(term.grid()[row][column], cells[i]);
    }
    // More output still rotates normally and retains the full configured cap.
    parser.advance(&mut *term, b"\r\nAFTER-TRIM");
    reserve.trim_full(&mut term);
    assert_eq!(term.grid().history_size(), HISTORY);
}
