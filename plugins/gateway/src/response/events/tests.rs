use super::*;

#[test]
fn fragmented_and_mixed_delimiters_preserve_exactly_one_block_per_callback() {
    let expected: [&[u8]; 7] = [
        b": keepalive\r\n\r\n",
        b"\r\n",
        b"data: {\"tool\":\rdata: true}\r\r",
        "data: \"示例\"\n\n".as_bytes(),
        b"event: ping\r\ndata: {}\n\r\n",
        b"\n",
        b"data: [DONE]\r\r",
    ];
    let stream = expected.concat();
    for size in 1..=stream.len() {
        let mut parser = Blocks::default();
        let mut blocks = Vec::new();
        let mut accept = |block: &[u8]| {
            blocks.push(block.to_vec());
            Ok(true)
        };
        for piece in stream.chunks(size) {
            assert!(parser.feed(piece, false, &mut accept).unwrap());
        }
        assert!(parser.feed(&[], true, &mut accept).unwrap());
        assert_eq!(blocks, expected);
    }
}

#[test]
fn no_truncated_tail_invalid_encoding_or_denied_block_can_escape() {
    for bad in [
        b"data: {}".as_slice(),
        b"data: {}\n",
        b"data: {}\r",
        b"data: \xFF\n\n",
    ] {
        let mut parser = Blocks::default();
        assert!(!parser.feed(bad, true, |_| panic!()).unwrap());
    }
    let first = b"data: 1\r\n\r\n";
    let mut seen = Vec::new();
    let mut parser = Blocks::default();
    assert!(
        !parser
            .feed(b"data: 1\r\n\r\ndata: 2\n\ndata: 3\n\n", true, |block| {
                seen.push(block.to_vec());
                Ok(block == first)
            })
            .unwrap()
    );
    assert_eq!(seen, [first.as_slice(), b"data: 2\n\n"]);
}

#[test]
fn byte_limit_includes_delimiters_across_reads_and_resets_at_each_block() {
    let mut full = vec![b'x'; BLOCK_LIMIT - 4];
    full.extend_from_slice(b"\r\n\r\n");
    let mut parser = Blocks::default();
    assert!(parser.feed(&full, false, |b| Ok(b == full)).unwrap());
    assert!(parser.feed(&full, false, |b| Ok(b == full)).unwrap());
    assert!(parser.feed(b"x", false, |_| panic!()).unwrap());
    assert!(!parser.feed(&full, false, |_| panic!()).unwrap());
    assert!(parser.bytes.len() <= BLOCK_LIMIT);
}

#[test]
fn host_cancellation_is_not_reclassified_as_a_filter_decision() {
    let mut parser = Blocks::default();
    let result = parser.feed(b": a\n\n: b\n\n", false, |_| anyhow::bail!("closed"));
    assert!(result.is_err());
    assert_eq!(parser.bytes, b": a\n\n");
}
