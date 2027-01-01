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
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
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

#[test]
fn compact_history_matches_dense_cells_rotation_selection_reflow_and_alt_screen() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::{Column, Line, Point, Side};

    let size = Size::new(139, 11, 8, 19);
    let config = |compact_history| Config {
        scrolling_history: HISTORY,
        compact_history,
        osc52: Osc52::Disabled,
        ..Default::default()
    };
    let mut dense = Term::new(config(false), &size, VoidListener);
    let mut cold = Term::new(config(true), &size, VoidListener);
    let mut parsers: (Processor, Processor) = (Processor::new(), Processor::new());
    let mut advance =
        |dense: &mut Term<VoidListener>, cold: &mut Term<VoidListener>, bytes: &[u8]| {
            parsers.0.advance(dense, bytes);
            parsers.1.advance(cold, bytes);
        };
    let equivalent = |dense: &Term<VoidListener>, cold: &Term<VoidListener>| {
        assert_eq!(dense.mode(), cold.mode());
        assert_eq!(dense.columns(), cold.columns());
        assert_eq!(dense.screen_lines(), cold.screen_lines());
        assert_eq!(dense.history_size(), cold.history_size());
        assert_eq!(dense.grid().display_offset(), cold.grid().display_offset());
        assert_eq!(dense.grid().cursor, cold.grid().cursor);
        assert_eq!(dense.grid().saved_cursor, cold.grid().saved_cursor);
        assert_eq!(dense.selection_to_string(), cold.selection_to_string());
        for line in dense.grid().topmost_line().0..dense.screen_lines() as i32 {
            for column in 0..dense.columns() {
                let point = Point::new(Line(line), Column(column));
                // Equality includes exact colors, flags, combining marks,
                // underline color and hyperlink metadata, not visible glyphs alone.
                assert_eq!(dense.grid()[point], cold.grid()[point], "{point:?}");
            }
        }
        let dense_view = dense.grid().display_iter();
        let cold_view = cold.grid().display_iter();
        assert!(dense_view.eq(cold_view));
    };

    for i in 0..HISTORY + 1100 {
        let row = if i % 23 == 0 {
            // A wide glyph at a wrap boundary, including the leading spacer.
            format!("\r\n{}界 WRAPPED", "z".repeat(138))
        } else if i % 19 == 0 {
            // Rare extended cell payloads can deliberately remain dense.
            format!(
                "\r\n\x1b[58:2::1:2:3m\x1b[4m\x1b]8;id=known;https://example.invalid/test\x1b\\e\u{301}界 row {i}\x1b]8;;\x1b\\\x1b[0m"
            )
        } else if i % 17 == 0 {
            // Tabs, colored trailing blank cells, inverse and truecolor.
            format!("\r\n\x1b[38;2;10;20;30m\x1b[48;5;52m\x1b[7mrow {i}\t界      \x1b[K\x1b[0m")
        } else {
            format!("\r\n\x1b[1;31mLINE {i}\x1b[0m {}", "x".repeat(70))
        };
        advance(&mut dense, &mut cold, row.as_bytes());
    }
    assert_eq!(cold.history_size(), HISTORY);
    equivalent(&dense, &cold);
    let dense_bytes = dense.grid().history_storage().1;
    let (compact_rows, compact_bytes) = cold.grid().history_storage();
    eprintln!(
        "history payload: {compact_rows}/{} compact, {dense_bytes} -> {compact_bytes} bytes",
        cold.history_size()
    );
    assert!(compact_rows > 2600, "only {compact_rows} compact rows");
    assert!(
        compact_bytes * 2 < dense_bytes,
        "not a meaningful storage saving: {compact_bytes} vs {dense_bytes}"
    );

    // Oldest cold rows, hot/cold boundary and a selection spanning both.
    for offset in [HISTORY, 1700, 40, 31, 0] {
        for term in [&mut dense, &mut cold] {
            term.scroll_display(Scroll::Top);
            term.scroll_display(Scroll::Delta(offset as i32 - HISTORY as i32));
            let start = Point::new(Line(-42), Column(1));
            let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
            selection.update(Point::new(Line(-28), Column(17)), Side::Right);
            term.selection = Some(selection);
        }
        equivalent(&dense, &cold);
    }
    // Read/selection must not materialize or copy cold rows.
    assert_eq!(cold.grid().history_storage(), (compact_rows, compact_bytes));

    // Clear/scroll a subregion, force history rotation and keep a non-bottom
    // display offset while output continues at the configured cap.
    for term in [&mut dense, &mut cold] {
        term.scroll_display(Scroll::Delta(900));
    }
    advance(
        &mut dense,
        &mut cold,
        b"\x1b[1;7r\x1b[1;1H\x1b[3S\x1b[3;8r\x1b[5;1H\x1b[2S\x1b[2T\x1b[r\x1b[11;1H\r\nMORE\r\nEND",
    );
    equivalent(&dense, &cold);
    assert_eq!(cold.history_size(), HISTORY);
    // Compare the primary grid while inactive (resizes reflow primary but
    // not alternate); height/width changes use the upstream reflow logic.
    advance(&mut dense, &mut cold, b"\x1b[?1049hALT\r\n\x1b[31mCOLOR");
    for term in [&mut dense, &mut cold] {
        term.resize(Size::new(85, 23, 8, 19));
    }
    equivalent(&dense, &cold);
    advance(&mut dense, &mut cold, b"\x1b[?1049l");
    equivalent(&dense, &cold);
    for size in [
        Size::new(85, 7, 8, 19),
        Size::new(220, 7, 8, 19),
        Size::new(220, 95, 8, 19),
        Size::new(139, 11, 8, 19),
    ] {
        for term in [&mut dense, &mut cold] {
            term.resize(size);
        }
        equivalent(&dense, &cold);
    }
    advance(&mut dense, &mut cold, b"\x1b[2J\x1b[3Jfresh\r\n");
    equivalent(&dense, &cold);
    for _ in 0..HISTORY + 10 {
        advance(&mut dense, &mut cold, b"log again\r\n");
    }
    equivalent(&dense, &cold);
    assert_eq!(cold.history_size(), HISTORY);
    assert!(cold.grid().history_storage().0 > 2900);
}

#[test]
fn scrollback_actions_keep_selection_snap_to_live_history_and_follow_at_bottom() {
    let palette = palette();
    let shared = Shared::new(Size::new(30, 5, 8, 19), palette, || {});
    let mut term = shared.term.lock().unwrap();
    let mut parser: Processor = Processor::new();
    for i in 0..30 {
        parser.advance(&mut *term, format!("line {i}\r\n").as_bytes());
    }
    let history = term.grid().history_size();
    assert!(history > 5);
    ScrollbackAction::TopLine(0).apply(&mut term);
    let frame = screen::snapshot(&term, &palette);
    assert_eq!(frame.history_size, history);
    assert_eq!(frame.scroll_offset, history);
    ScrollbackAction::PageDown.apply(&mut term);
    assert_eq!(term.grid().display_offset(), history - 5);
    ViewOp::Select(
        CellPosition {
            row: 0,
            column: 0,
            right_half: false,
        },
        true,
    )
    .apply(&mut term);
    ViewOp::Select(
        CellPosition {
            row: 0,
            column: 3,
            right_half: true,
        },
        false,
    )
    .apply(&mut term);
    let selection = term.selection_to_string();
    assert_eq!(selection.as_deref(), Some("line"));
    let oldest_visible = screen::snapshot(&term, &palette).cells[0].character;
    parser.advance(&mut *term, b"next output\r\n");
    assert_eq!(term.grid().history_size(), history + 1);
    assert_eq!(term.grid().display_offset(), history - 4);
    assert_eq!(
        screen::snapshot(&term, &palette).cells[0].character,
        oldest_visible
    );
    assert_eq!(term.selection_to_string(), selection);
    ScrollbackAction::Bottom.apply(&mut term);
    assert_eq!(term.grid().display_offset(), 0);
    assert_eq!(term.selection_to_string(), selection);
    parser.advance(&mut *term, b"follow output\r\n");
    assert_eq!(term.grid().display_offset(), 0);
    ScrollbackAction::TopLine(7).apply(&mut term);
    assert_eq!(term.grid().display_offset(), term.grid().history_size() - 7);
    parser.advance(&mut *term, b"\x1b[?1049h\x1b[?1006h\x1b[?1000h");
    let alternate = screen::snapshot(&term, &palette);
    assert!(alternate.mode.contains(Mode::ALT_SCREEN));
    assert_eq!(alternate.history_size, 0);
    ScrollbackAction::TopLine(0).apply(&mut term);
    ScrollbackAction::PageUp.apply(&mut term);
    assert_eq!(term.grid().display_offset(), 0);
    assert!(shared.mail.queue.lock().unwrap().input.is_empty());
}

#[test]
fn scrollback_queue_keeps_order_across_clamped_endpoints() {
    let shared = Shared::new(Size::new(30, 5, 8, 19), palette(), || {});
    let session = Session {
        shared,
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        signal: None,
        worker: None,
    };
    {
        let mut term = session.shared.term.lock().unwrap();
        let mut parser: Processor = Processor::new();
        for _ in 0..50 {
            parser.advance(&mut *term, b"row\r\n");
        }
    }
    // Queue requests before the worker can acquire a viewport; this includes
    // rapid wheel reversals at the end of the range.
    session.scrollback(ScrollbackAction::Lines(-5));
    session.scrollback(ScrollbackAction::Lines(2));
    session.scrollback(ScrollbackAction::Lines(3));
    let ops = std::mem::take(&mut session.shared.mail.queue.lock().unwrap().view);
    assert_eq!(ops.len(), 2);
    let mut term = session.shared.term.lock().unwrap();
    for op in ops {
        op.apply(&mut term);
    }
    assert_eq!(term.grid().display_offset(), 5);
    term.scroll_display(Scroll::Top);
    let history = term.grid().history_size();
    drop(term);
    session.scroll(5);
    session.scroll(-3);
    let ops = std::mem::take(&mut session.shared.mail.queue.lock().unwrap().view);
    assert_eq!(ops.len(), 2);
    let mut term = session.shared.term.lock().unwrap();
    for op in ops {
        op.apply(&mut term);
    }
    assert_eq!(term.grid().display_offset(), history - 3);
    drop(term);
    session.scrollback(ScrollbackAction::TopLine(2));
    session.scrollback(ScrollbackAction::Bottom);
    let ops = std::mem::take(&mut session.shared.mail.queue.lock().unwrap().view);
    assert_eq!(ops.len(), 1);
    let mut term = session.shared.term.lock().unwrap();
    for op in ops {
        op.apply(&mut term);
    }
    assert_eq!(term.grid().display_offset(), 0);
}

#[test]
fn selection_advance_keeps_real_lead_anchor_and_relative_viewport() {
    let shared = Shared::new(Size::new(30, 5, 8, 19), palette(), || {});
    let mut term = shared.term.lock().unwrap();
    let mut parser: Processor = Processor::new();
    for i in 0..25 {
        parser.advance(&mut *term, format!("ROW{i:03}\r\n").as_bytes());
    }
    let start = CellPosition {
        row: 3,
        column: 3,
        right_half: false,
    };
    ViewOp::Select(start, true).apply(&mut term);
    assert_eq!(screen::snapshot(&term, &palette()).selection_line, Some(3));
    ViewOp::AdvanceSelection(-2, 0).apply(&mut term);
    assert_eq!(
        term.selection.as_ref().unwrap().endpoint(),
        (Point::new(Line(1), Column(3)), Side::Left)
    );
    assert_eq!(term.grid().display_offset(), 0);
    ViewOp::AdvanceSelection(-3, 0).apply(&mut term);
    assert_eq!(
        term.selection.as_ref().unwrap().endpoint(),
        (Point::new(Line(-2), Column(3)), Side::Left)
    );
    assert_eq!(term.grid().display_offset(), 3); // one row above lead
    let selected = term.selection_to_string().unwrap();
    assert!(selected.contains("ROW020"), "{selected}");
    // New output rotates both real selection endpoints and the viewport. The
    // next timer step starts from rotated lead, not a stale UI coordinate.
    parser.advance(&mut *term, b"next\r\n");
    assert_eq!(term.selection.as_ref().unwrap().endpoint().0.line, Line(-3));
    assert_eq!(term.selection_to_string().unwrap(), selected);
    ViewOp::AdvanceSelection(-2, 0).apply(&mut term);
    assert_eq!(term.selection.as_ref().unwrap().endpoint().0.line, Line(-5));
    let longer = term.selection_to_string().unwrap();
    assert!(longer.ends_with(&selected), "{longer:?} vs {selected:?}");
    // Return down through the original anchor, preserving direction and
    // side. Both extreme requests clamp to actual physical history bounds.
    ViewOp::AdvanceSelection(-i32::MAX, 0).apply(&mut term);
    assert_eq!(
        term.selection.as_ref().unwrap().endpoint().0.line,
        term.topmost_line()
    );
    assert_eq!(term.grid().display_offset(), term.grid().history_size());
    ViewOp::AdvanceSelection(i32::MAX, 0).apply(&mut term);
    assert_eq!(
        term.selection.as_ref().unwrap().endpoint(),
        (Point::new(term.bottommost_line(), Column(3)), Side::Left)
    );
    assert_eq!(term.grid().display_offset(), 0);
    assert!(shared.mail.queue.lock().unwrap().input.is_empty());
    // An alternate-buffer switch rejects an already queued history operation.
    parser.advance(&mut *term, b"\x1b[?1049h\x1b[?1006h\x1b[?1000hALT");
    ViewOp::Select(start, true).apply(&mut term);
    let lead = term.selection.as_ref().unwrap().endpoint();
    ViewOp::AdvanceSelection(-9, 0).apply(&mut term);
    assert_eq!(term.selection.as_ref().unwrap().endpoint(), lead);
    assert_eq!(term.grid().display_offset(), 0);
}

#[test]
fn selection_advance_is_an_ordered_view_operation_not_pty_input() {
    let shared = Shared::new(Size::new(30, 5, 8, 19), palette(), || {});
    let session = Session {
        shared,
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        signal: None,
        worker: None,
    };
    let start = CellPosition {
        row: 3,
        column: 4,
        right_half: true,
    };
    session.select(start, true);
    session.advance_selection(-4);
    session.advance_selection(2);
    session.select(CellPosition { row: 0, ..start }, false);
    let mut queue = session.shared.mail.queue.lock().unwrap();
    assert!(queue.input.is_empty());
    let ops = std::mem::take(&mut queue.view);
    assert!(matches!(ops[0], ViewOp::Select(_, true)));
    assert!(matches!(ops[1], ViewOp::AdvanceSelection(-4, 0)));
    assert!(matches!(ops[2], ViewOp::AdvanceSelection(2, 0)));
    assert!(matches!(ops[3], ViewOp::Select(_, false)));
    assert_eq!(ops.len(), 4);
}

#[test]
fn canceled_timed_steps_are_rejected_even_after_worker_takes_batch() {
    let shared = Shared::new(Size::new(30, 5, 8, 19), palette(), || {});
    let session = Session {
        shared,
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        signal: None,
        worker: None,
    };
    let start = CellPosition {
        row: 3,
        column: 4,
        right_half: true,
    };
    session.select(start, true);
    session.advance_selection(-4);
    let batch = std::mem::take(&mut session.shared.mail.queue.lock().unwrap().view);
    session.cancel_selection_advance();
    session.select(CellPosition { row: 2, ..start }, false);
    let later = std::mem::take(&mut session.shared.mail.queue.lock().unwrap().view);
    let mut term = session.shared.term.lock().unwrap();
    for op in batch.into_iter().chain(later) {
        op.apply_current(&mut term, &session.shared.mail.selection_epoch);
    }
    assert_eq!(
        term.selection.as_ref().unwrap().endpoint(),
        (Point::new(Line(2), Column(4)), Side::Right)
    );
    assert_eq!(term.grid().display_offset(), 0);
}

#[test]
fn clipboard_copies_wrapped_wide_glyph_instead_of_the_previous_row() {
    // At right edge of first physical row, before CJK glyph moves to row 1.
    let shared = Shared::new(Size::new(4, 3, 8, 19), palette(), || {});
    let mut term = shared.term.lock().unwrap();
    let mut parser: Processor = Processor::new();
    parser.advance(&mut *term, "abc界\u{301}".as_bytes());
    let start = Point::new(Line(0), Column(3));
    let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
    selection.update(start, Side::Right);
    term.selection = Some(selection);
    assert_eq!(
        term.selection_to_string_limited(5).unwrap().as_deref(),
        Some("界\u{301}")
    );
    assert!(term.selection_to_string_limited(4).is_err());
}

#[test]
fn clipboard_budget_counts_retained_utf8_not_trimmed_block_whitespace() {
    let shared = Shared::new(Size::new(8, 3, 8, 19), palette(), || {});
    let mut term = shared.term.lock().unwrap();
    let mut parser: Processor = Processor::new();
    parser.advance(&mut *term, "a  X\r\nб".as_bytes());
    for (kind, column, expected) in [
        (SelectionType::Block, 2, "a\nб"),
        (SelectionType::Simple, 7, "a  X\nб"),
        (SelectionType::Lines, 7, "a  X\nб\n"),
    ] {
        let mut selection = Selection::new(kind, Point::new(Line(0), Column(0)), Side::Left);
        selection.update(Point::new(Line(1), Column(column)), Side::Right);
        term.selection = Some(selection);
        assert!(
            term.selection_to_string_limited(expected.len() - 1)
                .is_err()
        );
        assert_eq!(
            term.selection_to_string_limited(expected.len())
                .unwrap()
                .as_deref(),
            Some(expected)
        );
    }
}

#[test]
fn terminal_copy_rejects_full_scrollback_and_keeps_it_navigable() {
    let shared = Shared::new(Size::new(300, 8, 8, 19), palette(), || {});
    shared.mail.status(Status::Exited(Some(0)));
    let session = Session {
        shared,
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        signal: None,
        worker: None,
    };
    {
        let mut term = session.shared.term.lock().unwrap();
        let mut parser: Processor = Processor::new();
        let row = format!("{}\r\n", "я".repeat(299));
        for _ in 0..3008 {
            parser.advance(&mut *term, row.as_bytes());
        }
    }
    session.select_all();
    assert_eq!(session.selection(), SelectionText::TooLarge);
    let mut term = session.shared.term.lock().unwrap();
    assert_eq!(term.grid().history_size(), 3000);
    let mut selection = Selection::new(
        SelectionType::Simple,
        Point::new(term.topmost_line(), Column(0)),
        Side::Left,
    );
    selection.update(Point::new(term.topmost_line(), Column(2)), Side::Right);
    term.selection = Some(selection);
    drop(term);
    assert_eq!(session.selection(), SelectionText::Text("яяя".to_owned()));
}

fn saved_session(size: Size, status: Status) -> Session {
    let shared = Shared::new(size, palette(), || {});
    shared.mail.status(status);
    Session {
        shared,
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        signal: None,
        worker: None,
    }
}

fn wait_saved_resize(session: &Session, expected: Size) -> Screen {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        {
            let queue = session.shared.mail.queue.lock().unwrap();
            if !queue.saved_reflow {
                assert_eq!(queue.size, expected);
                assert!(queue.resize.is_none() && queue.resizing.is_none());
                assert!(queue.view.is_empty());
                break;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "saved resize timed out"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let screen = session.screen(true).unwrap();
    assert_eq!(
        (screen.columns, screen.rows),
        (expected.columns as usize, expected.rows as usize)
    );
    assert!(session.worker_done());
    screen
}

#[test]
fn saved_terminal_resize_matches_live_vt_reflow_and_preserves_history() {
    use alacritty_terminal::event::VoidListener;
    let initial = Size::new(84, 9, 8, 19);
    let session = saved_session(initial, Status::Exited(Some(0)));
    let config = Config {
        scrolling_history: HISTORY,
        compact_history: true,
        ..Default::default()
    };
    let mut reference = Term::new(config, &initial, VoidListener);
    {
        let mut term = session.shared.term.lock().unwrap();
        let (mut parser, mut oracle): (Processor, Processor) = (Processor::new(), Processor::new());
        for i in 0..550 {
            let row = format!("ROW-{i:04} \x1b[31m{}界e\u{301}\x1b[0m\r\n", "x".repeat(91));
            parser.advance(&mut *term, row.as_bytes());
            oracle.advance(&mut reference, row.as_bytes());
        }
    }
    session.scroll(120);
    reference.scroll_display(Scroll::Delta(120));
    for size in [
        Size::new(84, 31, 8, 19),
        Size::new(84, 4, 8, 19),
        Size::new(48, 4, 8, 19),
        Size::new(150, 21, 8, 19),
        initial,
    ] {
        session.resize(size);
        let screen = wait_saved_resize(&session, size);
        reference.resize(size);
        let term = session.shared.term.lock().unwrap();
        assert_eq!(term.history_size(), reference.history_size());
        assert_eq!(
            term.grid().display_offset(),
            reference.grid().display_offset()
        );
        assert_eq!(
            screen.cells.len(),
            size.columns as usize * size.rows as usize
        );
        for line in reference.topmost_line().0..reference.screen_lines() as i32 {
            for col in 0..reference.columns() {
                let point = Point::new(Line(line), Column(col));
                assert_eq!(term.grid()[point], reference.grid()[point], "{point:?}");
            }
        }
        drop(term);
        session.resize(size);
        assert!(!session.shared.mail.queue.lock().unwrap().saved_reflow);
    }
    session.scrollback(ScrollbackAction::Bottom);
    let screen = session.screen(true).unwrap();
    assert_eq!(screen.scroll_offset, 0);
    assert_eq!(session.status(), Status::Exited(Some(0)));
    assert!(!session.input(Input::Bytes(b"no process".to_vec())));
}

#[test]
fn saved_reflow_coalesces_return_to_old_size_and_orders_pending_view() {
    let initial = Size::new(60, 8, 8, 19);
    let session = saved_session(initial, Status::Exited(Some(7)));
    let mut term = session.shared.term.lock().unwrap();
    let mut parser: Processor = Processor::new();
    for i in 0..100 {
        parser.advance(&mut *term, format!("{i:04} ROW\r\n").as_bytes());
    }
    let changed = Size::new(40, 20, 8, 19);
    // Worker cannot reflow while this lock is held, but UI must not wait.
    session.resize(changed);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while session.shared.mail.queue.lock().unwrap().resizing != Some(changed) {
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    session.resize(initial);
    session.scroll(12);
    session.scroll(-3);
    assert_eq!(
        session.shared.mail.queue.lock().unwrap().resize,
        Some(initial)
    );
    assert!(session.screen(true).is_none());
    drop(term);
    let screen = wait_saved_resize(&session, initial);
    assert_eq!(screen.scroll_offset, 9);
    assert!(!session.shared.mail.view_pending.load(Ordering::Acquire));
    assert_eq!(session.status(), Status::Exited(Some(7)));
}

#[test]
fn resize_queued_at_pty_exit_and_failed_session_do_not_need_a_process() {
    let initial = Size::default();
    let session = saved_session(initial, Status::Starting);
    let target = Size::new(100, 12, 9, 18);
    session.resize(target);
    session.shared.finish_pty(Status::Exited(Some(0)));
    session.resize(target);
    wait_saved_resize(&session, target);
    assert_eq!(session.status(), Status::Exited(Some(0)));

    let failed = saved_session(initial, Status::Failed(Failure::Pty));
    failed.resize(target);
    wait_saved_resize(&failed, target);
    assert_eq!(failed.status(), Status::Failed(Failure::Pty));
}

#[test]
fn select_all_uses_entire_history_in_live_and_saved_sessions() {
    let size = Size::new(12, 4, 8, 19);
    let expected = (0..30)
        .map(|i| format!("ROW{i:02} 0123456789界e\u{301}"))
        .collect::<Vec<_>>()
        .join("\n");
    for status in [Status::Starting, Status::Exited(Some(0))] {
        let session = saved_session(size, status.clone());
        {
            let mut term = session.shared.term.lock().unwrap();
            let mut parser: Processor = Processor::new();
            let ansi = format!("\x1b[31m{}\x1b[0m", expected.replace('\n', "\r\n"));
            parser.advance(&mut *term, ansi.as_bytes());
            assert!(term.history_size() > 0);
        }
        let apply_queued_view = || {
            let view = std::mem::take(&mut session.shared.mail.queue.lock().unwrap().view);
            session.shared.apply_view(view);
        };
        session.scroll(7);
        apply_queued_view();
        let before = session.screen(true).unwrap();
        assert_eq!(before.scroll_offset, 7);
        session.select_all();
        if status.live() {
            assert_eq!(session.selection(), SelectionText::Busy);
        }
        apply_queued_view();
        assert_eq!(session.selection(), SelectionText::Text(expected.clone()));
        let selected = session.screen(true).unwrap();
        assert_eq!(selected.scroll_offset, before.scroll_offset);
        assert_eq!(selected.history_size, before.history_size);
        assert!(
            selected
                .cells
                .iter()
                .all(|cell| cell.background == palette().selection)
        );
        assert!(session.shared.mail.queue.lock().unwrap().input.is_empty());
        // Нормальное выделение мышью заменяет полное; ввод продолжает
        // возвращать вид к нижнему краю и снимать выделение, как до правки.
        session.select(
            CellPosition {
                row: 1,
                column: 0,
                right_half: false,
            },
            true,
        );
        session.select(
            CellPosition {
                row: 1,
                column: 2,
                right_half: true,
            },
            false,
        );
        apply_queued_view();
        assert!(
            matches!(session.selection(), SelectionText::Text(text) if text.len() < expected.len())
        );
        session.bottom();
        apply_queued_view();
        assert_eq!(session.selection(), SelectionText::Empty);
        assert_eq!(session.screen(true).unwrap().scroll_offset, 0);
    }
}

#[test]
fn explicit_select_all_does_not_expose_inactive_screen_history() {
    let session = saved_session(Size::new(20, 3, 8, 19), Status::Exited(Some(0)));
    {
        let mut term = session.shared.term.lock().unwrap();
        let mut parser: Processor = Processor::new();
        parser.advance(&mut *term, b"PRIVATE-MAIN\r\n\x1b[?1049hALT-SCREEN");
    }
    session.select_all();
    assert!(matches!(session.selection(), SelectionText::Text(text)
        if text.contains("ALT-SCREEN") && !text.contains("PRIVATE-MAIN")));
}
