use super::*;

fn field(n: u8, bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![n << 3 | 2];
    let mut len = bytes.len();
    while len > 127 {
        out.push(len as u8 | 128);
        len >>= 7;
    }
    out.push(len as u8);
    out.extend(bytes);
    out
}

fn piece(symbol: &str, tag: u8, score: f32) -> Vec<u8> {
    let mut p = field(1, symbol.as_bytes());
    p.push(21);
    p.extend(score.to_le_bytes());
    p.extend([24, tag]);
    field(1, &p)
}

// Four pieces, default UNK (0), default EOS (2), no byte fallback.
// The empty double-array trie leaves all characters unchanged.
fn sample(trainer: &[u8], extra: &[u8], unit: u32) -> Vec<u8> {
    let mut map = 1024u32.to_le_bytes().to_vec();
    map.resize(1024 + 5, 0);
    map[8..12].copy_from_slice(&unit.to_le_bytes());
    let mut norm = field(1, b"nmt_nfkc");
    norm.extend(field(2, &map));
    with_normalizer(trainer, extra, &norm)
}

fn with_normalizer(trainer: &[u8], extra: &[u8], norm: &[u8]) -> Vec<u8> {
    let mut model = piece("<unk>", 2, 0.0);
    model.extend(piece("▁", 1, -1.0));
    model.extend(piece("</s>", 3, 0.0));
    model.extend(piece("a", 1, -2.0));
    model.extend(extra);
    model.extend(field(2, trainer));
    model.extend(field(3, norm));
    model
}

#[test]
fn user_defined_uses_the_embedded_mapping() {
    let mut norm = field(1, b"user_defined");
    assert!(matches!(
        Vocab::parse(with_normalizer(&[], &[], &norm)),
        Err(Error::Corrupt("SPM charsmap"))
    ));
    // At root, 'A' selects node 65. Its terminal value is at 65 XOR 1.
    let mut map = 1024u32.to_le_bytes().to_vec();
    map.resize(1028, 0);
    map[260..264].copy_from_slice(&0x8000_0000u32.to_le_bytes());
    map[264..268].copy_from_slice(&(65u32 | 0x100 | (1 << 10)).to_le_bytes());
    map.extend(b"a\0");
    norm.extend(field(2, &map));
    let vocab = Vocab::parse(with_normalizer(&[], &[], &norm)).unwrap();
    assert_eq!(vocab.normalize("AB").unwrap().0, "▁aB");
    *norm.last_mut().unwrap() = 1;
    assert!(matches!(
        Vocab::parse(with_normalizer(&[], &[], &norm)),
        Err(Error::Corrupt(_))
    ));
}

#[test]
fn parses_minimal_vocabulary_and_rejects_truncation() {
    let data = sample(&[], &[], 0);
    let parsed = Vocab::parse(data.clone()).unwrap();
    assert_eq!((parsed.len(), parsed.eos, parsed.unk), (4, 2, 0));
    assert_eq!(parsed.sorted, [3, 1]);
    for i in 0..data.len() {
        assert!(Vocab::parse(data[..i].to_owned()).is_err());
    }
}

#[test]
fn rejects_bad_piece_metadata_and_wire_types() {
    for bytes in [
        sample(&[], &piece("a", 1, -1.0), 0),
        sample(&[], &piece("", 1, 0.0), 0),
        sample(&[], &piece("b", 1, f32::NAN), 0),
        sample(&[], &piece("c", 1, f32::INFINITY), 0),
        sample(&[], &piece("<0xFF>", 6, 0.0), 0),
        sample(&[], &piece("<0x+0>", 6, 0.0), 0),
        sample(&[0xd0, 2, 0], &[], 0), // EOS collides with UNK.
        sample(&[0x98, 2, 1], &[], 0), // Byte fallback without byte entries.
        sample(&[32, 5], &[], 0),      // Inconsistent vocabulary count.
        sample(&[], &field(1, &field(1, &[0xff])), 0),
        vec![10, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 1],
        vec![255; 10],
        vec![13, 0],
        vec![9, 0],
        vec![14],
        vec![0],
    ] {
        assert!(matches!(Vocab::parse(bytes), Err(Error::Corrupt(_))));
    }
    assert!(matches!(
        Vocab::parse(sample(&[24, 2], &[], 0)),
        Err(Error::Unsupported(_))
    ));
    assert!(matches!(
        Vocab::parse(sample(&[], &piece(&"a".repeat(257), 1, 0.0), 0)),
        Err(Error::ResourceLimit(_))
    ));
    assert!(matches!(
        Vocab::parse(vec![0; MAX_VOCAB_BYTES + 1]),
        Err(Error::ResourceLimit(_))
    ));
}

#[test]
fn rejects_invalid_normalization_indices() {
    for unit in [0x8000_0001, 0x100, 0x0040_0000] {
        assert!(matches!(
            Vocab::parse(sample(&[], &[], unit)),
            Err(Error::Corrupt(_))
        ));
    }
    let mut data = sample(&[], &[], 0);
    *data.last_mut().unwrap() = 1;
    assert!(matches!(Vocab::parse(data), Err(Error::Corrupt(_))));
}

#[test]
fn malformed_protobuf_is_bounded() {
    let data = sample(&[], &[], 0);
    for i in 0..data.len() {
        let mut changed = data.clone();
        changed[i] ^= 0xff;
        // A mutation in uninterpreted metadata may still be a valid model.
        // All outcomes must finish without a panic.
        let _ = Vocab::parse(changed);
    }
}

#[test]
fn sentence_gaps_unknowns_and_empty_input() {
    let v = Vocab::parse(sample(&[], &[], 0)).unwrap();
    for text in ["", "  \r\n\t", "  \n  \n"] {
        let rows = segments(text, &v).unwrap();
        assert!(rows.is_empty());
        assert_eq!(join(text, &rows, &[]), "");
    }
    let text = "  a.\tA\r\n\na  ";
    let rows = segments(text, &v).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].ids, [1, 3, 0, 2]);
    assert_eq!(rows[0].ranges, [2..2, 2..3, 3..4, 4..4]);
    assert_eq!(
        join(text, &rows, &["X".into(), "Y".into(), "Z".into()]),
        "  X\tY\r\n\nZ  "
    );
    let unknown = segments("🤖🤖", &v).unwrap();
    assert_eq!(unknown[0].ids, [1, 0, 2]);
    assert_eq!(unknown[0].ranges, [0..0, 0..8, 8..8]);
    assert_eq!(v.decode(&unknown[0].ids).unwrap(), " ⁇ ");
    assert!(matches!(v.decode(&[4]), Err(Error::Corrupt(_))));
    assert!(matches!(
        segments(&"a".repeat(MAX_TEXT_BYTES + 1), &v),
        Err(Error::ResourceLimit(_))
    ));
    assert!(matches!(
        segments(&"a\n".repeat(MAX_SEGMENTS + 1), &v),
        Err(Error::ResourceLimit(_))
    ));
}

#[test]
fn byte_fallback_keeps_valid_utf8_ranges_across_wraps() {
    let bytes: Vec<_> = (0..256)
        .flat_map(|i| piece(&format!("<0x{i:02X}>"), 6, 0.0))
        .collect();
    let v = Vocab::parse(sample(&[0x98, 2, 1], &bytes, 0)).unwrap();
    let rows = segments("🧪\0", &v).unwrap();
    assert_eq!(rows[0].ids, [1, 244, 163, 171, 174, 4, 2]);
    assert_eq!(rows[0].ranges, [0..0, 0..0, 0..0, 0..0, 0..4, 4..5, 5..5]);
    assert_eq!(v.decode(&rows[0].ids).unwrap(), "🧪\0");
    assert_eq!(v.decode(&[244, 163]).unwrap(), "��");
    let text = format!("{}🧪", "a".repeat(124));
    let rows = segments(&text, &v).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].ids.len(), 128);
    assert_eq!(rows[0].ranges.last(), Some(&(124..124)));
    assert_eq!(rows[1].ranges, [124..124, 124..128, 128..128]);
    assert_eq!(join(&text, &rows, &["A".into(), "B".into()]), "AB");
}

#[test]
fn rejects_mapping_to_the_middle_of_utf8() {
    let mut data = sample(&[], &[], 0);
    // Root base is zero. Make the lead byte of é (0xC3) a terminal.
    let start = data.len() - 1025;
    data[start + 195 * 4..start + 196 * 4]
        .copy_from_slice(&(195u32 | 0x100 | (1 << 10)).to_le_bytes());
    data[start + 194 * 4..start + 195 * 4].copy_from_slice(&0x8000_0000u32.to_le_bytes());
    let v = Vocab::parse(data).unwrap();
    assert!(matches!(segments("é", &v), Err(Error::Corrupt(_))));
}

#[test]
#[ignore = "requires the fixed Mozilla es-en vocabulary"]
fn real_unigram() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../references/models/es-en/vocab.esen.spm"
    );
    let v = Vocab::parse(std::fs::read(path).unwrap()).unwrap();
    for (text, normalized, ids, decoded) in [
        ("xAAA", "▁xAAA", vec![1766, 10649, 398, 0], "xAAA"),
        (
            "Hola, mundo.",
            "▁Hola,▁mundo.",
            vec![13476, 263, 507, 264, 0],
            "Hola, mundo.",
        ),
        ("A\u{301} Ａ", "▁Á▁A", vec![278, 202, 136, 329, 0], "Á A"),
        (
            "__source__ __target__ __done__ __start__ __end__",
            "▁__source__▁__target__▁__done__▁__start__▁__end__",
            vec![278, 2, 278, 3, 278, 4, 278, 5, 278, 6, 0],
            "__source__ __target__ __done__ __start__ __end__",
        ),
        ("🧪", "▁🧪", vec![278, 247, 166, 174, 177, 0], "🧪"),
    ] {
        assert_eq!(v.normalize(text).unwrap().0, normalized);
        assert_eq!(segments(text, &v).unwrap()[0].ids, ids);
        assert_eq!(v.decode(&ids).unwrap(), decoded);
    }
    for n in 126usize..=129 {
        let text = vec!["la"; n].join(" ");
        let rows = segments(&text, &v).unwrap();
        assert_eq!(rows.len(), n.div_ceil(127));
        assert_eq!(rows[0].ids.len(), n.min(127) + 1);
        assert_eq!(rows.iter().map(|r| r.ids.len() - 1).sum::<usize>(), n);
        assert!(rows.iter().all(|s| s.ids.last() == Some(&0)));
    }
}

#[test]
fn splitter_uses_the_pinned_unicode_lookahead() {
    let v = Vocab::parse(sample(&[], &[], 0)).unwrap();
    for (input, count) in [
        ("a。\u{fe0f}”さ", 1),
        ("a。中文", 2),
        ("a。\u{fe0f}中文", 2),
        ("A. él.", 2),
        ("A. ¿el?", 1),
        ("A. 😀 hola", 2),
        ("A.[23] Hola", 2),
        ("A.[２３] Hola", 2),
        ("A.[３] Hola", 1),
    ] {
        assert_eq!(segments(input, &v).unwrap().len(), count, "{input:?}");
    }
}
