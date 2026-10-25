use super::*;
use proptest::prelude::*;
use std::convert::Infallible;

fn parse(bytes: &[u8], width: usize, limit: usize) -> Vec<Result<Sse, SseError>> {
    let chunks: Vec<_> = bytes
        .chunks(width)
        .map(|b| Ok::<_, Infallible>(b.to_vec()))
        .collect();
    futures::executor::block_on(decode(stream::iter(chunks), limit).collect())
}
fn message(data: &str, id: Option<&str>, event: Option<&str>) -> Sse {
    Sse {
        data: Some(data.into()),
        id: id.map(Into::into),
        event: event.map(Into::into),
        retry: None,
    }
}
fn retry(ms: u64) -> Sse {
    Sse {
        retry: Some(ms),
        ..Sse::default()
    }
}
fn values(bytes: &[u8], width: usize) -> Vec<Sse> {
    parse(bytes, width, 4096)
        .into_iter()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn repeated_fields_extensions_and_bare_fields_follow_sse_rules() {
    let wire = b"id: old\nid: new\nid: invalid\0id\nevent: ignored\nevent: message\nunknown: x\nunknown\ndata: first\ndata\ndata: last\n\nevent: ignored\nevent\nid: old\nid\ndata: next\n\n";
    for width in 1..=wire.len() {
        assert_eq!(
            values(wire, width),
            vec![
                message("first\n\nlast", Some("new"), Some("message")),
                message("next", Some(""), None),
            ],
            "width={width}"
        );
    }
}
#[test]
fn retry_is_immediate_and_invalid_values_do_not_replace_it() {
    let wire = b"retry: 5\nretry: nope\nretry: +100\nretry: 100 \nretry: \nretry\nretry: 18446744073709551616\nretry: 0\nretry: 0007\n";
    for width in 1..=wire.len() {
        assert_eq!(values(wire, width), vec![retry(5), retry(0), retry(7)]);
    }
}
#[test]
fn control_only_blocks_and_unterminated_data_do_not_dispatch() {
    assert_eq!(
        values(
            b"id: no\nevent: message\n\n: comment\n\ndata: yes\n\ndata: no\n",
            1
        ),
        vec![message("yes", None, None)]
    );
    assert!(values(b"data: no", 1).is_empty());
    assert_eq!(values(b"data\n\n", 1), vec![message("", None, None)]);
}
#[test]
fn cr_lf_bom_and_utf8_are_independent_of_http_chunk_boundaries() {
    let mut wire = "\u{feff}data: あ💡\rdata: ".as_bytes().to_vec();
    wire.extend_from_slice(b"\xf0\x9f\n\r\nid: after\r\ndata: end\r\n\r\n");
    for width in 1..=wire.len() {
        assert_eq!(
            values(&wire, width),
            vec![
                message("あ💡\n�", None, None),
                message("end", Some("after"), None)
            ],
            "width={width}"
        );
    }
}
#[test]
fn limits_include_ignored_overwritten_and_unterminated_fields() {
    assert_eq!(
        parse(b"data: x\n\n", 1, 8)
            .into_iter()
            .next()
            .unwrap()
            .unwrap(),
        message("x", None, None)
    );
    for bytes in [
        b"data: x\n\n".as_slice(),
        b"unknownx",
        b":commentx",
        b"id: a\nid: b\n\n",
    ] {
        for width in 1..=bytes.len() {
            let output = parse(bytes, width, 7);
            assert_eq!(output.iter().filter(|r| r.is_err()).count(), 1);
            assert!(is_limit_error(output.last().unwrap().as_ref().unwrap_err()));
        }
    }
    // Blank blocks reset the budget; comments do not accumulate across lines.
    assert_eq!(
        parse(b": hi\n: hi\n: hi\ndata: x\n\ndata: y\n\n", 1, 8)
            .into_iter()
            .map(Result::unwrap)
            .collect::<Vec<_>>(),
        vec![message("x", None, None), message("y", None, None)]
    );
    assert!(Decoder::try_new(0).is_err());
    assert!(is_limit_error(
        parse(b"", 1, 0).first().unwrap().as_ref().unwrap_err()
    ));
}
#[test]
fn source_failure_is_preserved_without_flushing_an_incomplete_event() {
    let chunks = vec![
        Ok(b"data: incomplete\n".to_vec()),
        Err(std::io::Error::other("body failed")),
    ];
    let result =
        futures::executor::block_on(decode(stream::iter(chunks), 4096).collect::<Vec<_>>());
    assert_eq!(result.len(), 1);
    assert!(matches!(&result[0], Err(SseError::Body(error)) if error.to_string() == "body failed"));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]
    #[test]
    fn chunked_blocks_match_independent_message_values(
        blocks in prop::collection::vec(("[a-zあ💡]{0,12}", "[a-zあ💡]{0,12}", "[a-z]{0,8}", "[a-z]{0,5}", 0u64..10000), 1..17),
        width in 1usize..65,
        crlf in any::<bool>(),
    ) {
        let mut wire = String::new();
        let mut expected = Vec::new();
        for (a, b, id, event, ms) in blocks {
            wire.push_str(&format!("id: old\nid: {id}\nevent: ignored\nevent: {event}\nextension: ignored\nretry: invalid\nretry: {ms}\ndata: {a}\ndata: {b}\n\n"));
            expected.push(retry(ms));
            expected.push(message(&format!("{a}\n{b}"), Some(&id), (!event.is_empty()).then_some(event.as_str())));
        }
        if crlf { wire = wire.replace('\n', "\r\n"); }
        prop_assert_eq!(values(wire.as_bytes(), width), expected);
    }
}
