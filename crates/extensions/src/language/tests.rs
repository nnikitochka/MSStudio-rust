use std::io::{Cursor, ErrorKind};

use super::*;

fn request(source: &str, operation: Operation) -> Request {
    Request {
        api_version: API_VERSION,
        snapshot: Snapshot {
            request: 17,
            document: 22,
            context: 5,
        },
        source: source.to_owned(),
        profile: None,
        operation,
    }
}

fn response(request: &Request, output: Output) -> Response {
    Response {
        api_version: API_VERSION,
        snapshot: request.snapshot,
        output,
    }
}

fn empty_analysis() -> Analysis {
    Analysis {
        coverage: Coverage::Partial,
        highlights: vec![],
        diagnostics: vec![],
        folds: vec![],
        hovers: vec![],
    }
}

fn span(start: u32, end: u32) -> Span {
    Span { start, end }
}

#[test]
fn transport_preserves_utf8_and_multiple_requests_then_eof() {
    let first = request("блок:\n  строка\n", Operation::Analyze);
    let second = request("ёж", Operation::Complete { caret: 4 });
    let mut stream = Vec::new();
    first.write_frame(&mut stream).unwrap();
    second.write_frame(&mut stream).unwrap();
    let mut stream = Cursor::new(stream);
    let next = Request::read_frame(&mut stream).unwrap().unwrap();
    assert_eq!(next.source, first.source);
    let next = Request::read_frame(&mut stream).unwrap().unwrap();
    assert_eq!(next.source, second.source);
    assert_eq!(next.operation, second.operation);
    assert!(Request::read_frame(&mut stream).unwrap().is_none());
}

#[test]
fn untrusted_frame_is_bounded_before_payload_and_rejects_truncation() {
    assert_eq!(
        read_frame(&u32::MAX.to_le_bytes()[..], MAX_RESPONSE_BYTES)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
    for packet in [&[2, 0, 0][..], &[2, 0, 0, 0, b'x'][..]] {
        assert_eq!(
            read_frame(packet, MAX_RESPONSE_BYTES).unwrap_err().kind(),
            ErrorKind::UnexpectedEof
        );
    }
}

#[test]
fn rejects_stale_identity_wrong_operation_and_protocol() {
    let ask = request("x", Operation::Analyze);
    let mut reply = response(&ask, Output::Completion(None));
    assert_eq!(reply.validate(&ask), Err(ProtocolError::WrongOperation));
    reply.output = Output::Analysis(empty_analysis());
    reply.snapshot.context += 1;
    assert_eq!(reply.validate(&ask), Err(ProtocolError::Stale));
    reply.snapshot = ask.snapshot;
    reply.api_version += 1;
    assert_eq!(reply.validate(&ask), Err(ProtocolError::Version));
}

#[test]
fn validates_translated_diagnostics_and_nested_ranges() {
    let ask = request("éabc\nnext", Operation::Analyze);
    let mut analysis = empty_analysis();
    analysis.highlights.push(Highlight {
        range: span(0, 2),
        role: HighlightRole::Keyword,
    });
    analysis.diagnostics.push(Diagnostic {
        range: span(9, 9),
        severity: Severity::Warning,
        code: "synthetic.end".to_owned(),
        message: "Требуется конец блока".to_owned(),
    });
    analysis.folds = vec![span(0, 9), span(2, 8), span(3, 5)];
    analysis.hovers.push(Hover {
        range: span(2, 5),
        title: "Имя".to_owned(),
        detail: String::new(),
        documentation: "Строка 1\nСтрока 2".to_owned(),
    });
    let mut reply = response(&ask, Output::Analysis(analysis));
    let mut wire = Vec::new();
    reply.write_frame(&mut wire, &ask).unwrap();
    let decoded = Response::read_frame(&wire[..], &ask).unwrap().unwrap();
    let Output::Analysis(decoded) = decoded.output else {
        panic!("ожидаем анализ")
    };
    assert_eq!(decoded.hover_at(3).unwrap().title, "Имя");
    assert!(decoded.hover_at(5).is_none());
    let Output::Analysis(analysis) = &mut reply.output else {
        unreachable!()
    };
    analysis.highlights[0].range = span(1, 2);
    assert_eq!(reply.validate(&ask), Err(ProtocolError::InvalidSpan));
}

#[test]
fn rejects_crossing_folds_and_overlapping_hover() {
    let ask = request("0123456789", Operation::Analyze);
    let mut analysis = empty_analysis();
    analysis.folds = vec![span(0, 7), span(3, 8)];
    assert_eq!(
        response(&ask, Output::Analysis(analysis)).validate(&ask),
        Err(ProtocolError::InvalidSpan)
    );

    let mut analysis = empty_analysis();
    analysis.hovers = [(0, 3), (2, 7)]
        .into_iter()
        .map(|(start, end)| Hover {
            range: span(start, end),
            title: "Name".into(),
            detail: String::new(),
            documentation: String::new(),
        })
        .collect();
    assert_eq!(
        response(&ask, Output::Analysis(analysis)).validate(&ask),
        Err(ProtocolError::InvalidSpan)
    );
}

#[test]
fn replacement_is_exact_and_cannot_cross_lines_or_add_controls() {
    let ask = request("éjo\nsecond", Operation::Complete { caret: 4 });
    let data = |range: Span, prefix: &str, insert: &str| Completion {
        range,
        prefix: prefix.to_owned(),
        candidates: vec![Candidate {
            label: "ёж".into(),
            insert: insert.into(),
            detail: String::new(),
        }],
    };
    let validate = |items| response(&ask, Output::Completion(Some(items))).validate(&ask);
    assert_eq!(validate(data(span(0, 4), "éjo", "ёж")), Ok(()));
    assert_eq!(
        validate(data(span(0, 4), "jo", "ёж")),
        Err(ProtocolError::InvalidData)
    );
    assert_eq!(
        validate(data(span(0, 6), "éjo", "ёж")),
        Err(ProtocolError::InvalidData)
    );
    assert_eq!(
        validate(data(span(0, 4), "éjo", "ё\nж")),
        Err(ProtocolError::InvalidData)
    );
}

#[test]
fn versioned_json_rejects_unknown_fields_and_capabilities() {
    let forged = br#"{"api_version":1,"snapshot":{"request":1,"document":0,"context":0},"source":"x","operation":{"kind":"analyze","execute":"shell"}}"#;
    assert_eq!(
        Request::decode(forged).unwrap_err(),
        ProtocolError::InvalidEncoding
    );
}

#[test]
fn workspace_facts_cannot_redirect_a_reference_or_invent_its_coordinates() {
    let ask = request("α\r\n  call()", Operation::IndexDocument);
    let at = ask.source.find("call").unwrap() as u32;
    let good = FunctionCall {
        name: "call".into(),
        range: span(at, at + 4),
        arguments: vec![],
        line: 1,
        column: 2,
    };
    let check = |call: FunctionCall| {
        response(
            &ask,
            Output::Symbols(DocumentSymbols {
                calls: vec![call],
                ..Default::default()
            }),
        )
        .validate(&ask)
    };
    assert_eq!(check(good.clone()), Ok(()));
    assert!(
        check(FunctionCall {
            name: "fake".into(),
            ..good.clone()
        })
        .is_err()
    );
    assert!(
        check(FunctionCall {
            column: 30,
            ..good.clone()
        })
        .is_err()
    );
    assert!(
        check(FunctionCall {
            range: span(0, 1),
            ..good
        })
        .is_err()
    );
    let forged = br#"{"api_version":1,"snapshot":{"request":1,"document":1,"context":1},"source":"","operation":{"kind":"index_document","path":"/other"}}"#;
    assert_eq!(
        Request::decode(forged).unwrap_err(),
        ProtocolError::InvalidEncoding
    );
}

#[test]
fn workspace_completion_cannot_replace_neighboring_lines() {
    let ask = request("foo\nbar", Operation::CompleteWorkspace { caret: 1 });
    let result = |range| {
        response(
            &ask,
            Output::WorkspaceCompletion(WorkspaceCompletion {
                completion: None,
                function_insertion: Some(FunctionInsertion {
                    range,
                    prefix: "f".into(),
                    append_parenthesis: true,
                }),
            }),
        )
        .validate(&ask)
    };
    assert_eq!(result(span(0, 3)), Ok(()));
    assert_eq!(result(span(0, 7)), Err(ProtocolError::InvalidData));
}
