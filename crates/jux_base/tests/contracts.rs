//! Integration and contract tests for `jux_base`.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use jux_base::{
    Arena, CompilationView, Digest, DigestHasher, DisplayCol, FileId, Idx, IdxRange,
    InvalidRangeError, InvalidReleaseTargetError, InvalidSpecChannelError, LineCol, LineIndex,
    LspPosition, ParseDigestError, PlatformApiError, PlatformApiMode, ReleaseTarget, Sha256Digest,
    Sha256Hasher, SourceVisibility, SpecChannel, Utf8Offset, Utf8Range, Utf16Offset, Utf16Range,
};

fn assert_invalid_interior_offsets(
    index: &LineIndex,
    byte_idx: usize,
    ch: char,
    ref_utf16: u32,
    ref_line: u32,
    ref_utf16_col: u32,
) {
    // Interior bytes of multi-byte UTF-8 chars must be rejected.
    for interior in 1..ch.len_utf8() {
        let bad_utf8 = Utf8Offset::try_from_usize(byte_idx + interior).expect("fits");
        assert_eq!(index.utf8_to_utf16(bad_utf8), None, "mid-utf8 {bad_utf8}");
        assert_eq!(index.utf8_to_lsp(bad_utf8), None, "mid-utf8 lsp {bad_utf8}");
        assert_eq!(
            index.line_col(bad_utf8),
            None,
            "mid-utf8 line_col {bad_utf8}"
        );
    }

    // Trailing surrogate of a UTF-16 surrogate pair must be rejected.
    if ch.len_utf16() == 2 {
        let low_surrogate_doc = Utf16Offset::new(ref_utf16 + 1);
        assert_eq!(
            index.utf16_to_utf8(low_surrogate_doc),
            None,
            "low surrogate {low_surrogate_doc}"
        );
        let low_surrogate_lsp = LspPosition::new(ref_line, ref_utf16_col + 1);
        assert_eq!(
            index.lsp_to_utf8(low_surrogate_lsp),
            None,
            "low surrogate LSP {low_surrogate_lsp}"
        );
    }
}

#[test]
fn line_index_bijection_over_mixed_ascii_cjk_emoji_and_line_endings() {
    let text = "class Demo {\r\n    String s = \"你好🚀世界\";\n    int x = 1;\r    // 末行🔥\n";
    let index = LineIndex::new(text);

    assert_eq!(
        index.utf8_len(),
        Utf8Offset::try_from_usize(text.len()).expect("len fits")
    );
    let expected_utf16_len: usize = text.encode_utf16().count();
    assert_eq!(
        index.utf16_len(),
        Utf16Offset::try_from_usize(expected_utf16_len).expect("utf16 len fits")
    );
    assert_eq!(index.line_count(), 5);

    // Walk every valid UTF-8 character boundary (plus EOF) and compare against
    // a reference UTF-16 & line/col scan.
    let mut ref_utf16: u32 = 0;
    let mut ref_line: u32 = 0;
    let mut ref_utf8_col: u32 = 0;
    let mut ref_utf16_col: u32 = 0;

    let mut chars = text.char_indices().peekable();
    while let Some((byte_idx, ch)) = chars.next() {
        let utf8 = Utf8Offset::try_from_usize(byte_idx).expect("offset fits");
        let utf16 = Utf16Offset::new(ref_utf16);
        let line_col = LineCol::new(ref_line, ref_utf8_col);
        let lsp = LspPosition::new(ref_line, ref_utf16_col);

        assert_eq!(index.utf8_to_utf16(utf8), Some(utf16));
        assert_eq!(index.utf16_to_utf8(utf16), Some(utf8));
        assert_eq!(index.line_col(utf8), Some(line_col));
        assert_eq!(index.offset_of_line_col(line_col), Some(utf8));
        assert_eq!(index.utf8_to_lsp(utf8), Some(lsp));
        assert_eq!(index.lsp_to_utf8(lsp), Some(utf8));

        assert_invalid_interior_offsets(&index, byte_idx, ch, ref_utf16, ref_line, ref_utf16_col);

        let u8_len = u32::try_from(ch.len_utf8()).expect("char len <= 4");
        let u16_len = u32::try_from(ch.len_utf16()).expect("char utf16 len <= 2");
        ref_utf16 += u16_len;

        if ch == '\n' {
            ref_line += 1;
            ref_utf8_col = 0;
            ref_utf16_col = 0;
        } else if ch == '\r' {
            if matches!(chars.peek(), Some(&(_, '\n'))) {
                // Next iteration visits '\n' on the same line (between '\r' and '\n').
                ref_utf8_col += u8_len;
                ref_utf16_col += u16_len;
            } else {
                // Standalone '\r' terminates the line immediately.
                ref_line += 1;
                ref_utf8_col = 0;
                ref_utf16_col = 0;
            }
        } else {
            ref_utf8_col += u8_len;
            ref_utf16_col += u16_len;
        }
    }

    // Check EOF position as well.
    let eof_utf8 = index.utf8_len();
    let eof_utf16 = index.utf16_len();
    assert_eq!(index.utf8_to_utf16(eof_utf8), Some(eof_utf16));
    assert_eq!(index.utf16_to_utf8(eof_utf16), Some(eof_utf8));
    assert_eq!(index.utf8_to_lsp(eof_utf8), Some(LspPosition::new(4, 0)));
    assert_eq!(index.lsp_to_utf8(LspPosition::new(4, 0)), Some(eof_utf8));
}

#[test]
fn line_index_handles_empty_and_display_columns() {
    let empty = LineIndex::new("");
    assert_eq!(empty.line_count(), 1);
    assert_eq!(
        empty.utf8_to_utf16(Utf8Offset::ZERO),
        Some(Utf16Offset::ZERO)
    );
    assert_eq!(
        empty.utf16_to_utf8(Utf16Offset::ZERO),
        Some(Utf8Offset::ZERO)
    );
    assert_eq!(
        empty.utf8_to_lsp(Utf8Offset::ZERO),
        Some(LspPosition::new(0, 0))
    );
    assert_eq!(
        empty.display_col("", Utf8Offset::ZERO),
        Some(DisplayCol::ZERO)
    );

    // "你好🚀x": 你(2 cols, 3 bytes) + 好(2 cols, 3 bytes) + 🚀(2 cols, 4 bytes) => x at byte 10, col 6.
    let line = "你好🚀x";
    let idx = LineIndex::new(line);
    let x_offset = Utf8Offset::new(10);
    assert_eq!(idx.display_col(line, x_offset), Some(DisplayCol::new(6)));
    assert_eq!(idx.utf8_to_utf16(x_offset), Some(Utf16Offset::new(4)));
    assert_eq!(idx.utf8_to_lsp(x_offset), Some(LspPosition::new(0, 4)));

    // Tab stops: "\ta" -> 'a' at display col 4 with default tab width 4.
    let tabbed = "\ta";
    let tab_idx = LineIndex::new(tabbed);
    assert_eq!(
        tab_idx.display_col(tabbed, Utf8Offset::new(1)),
        Some(DisplayCol::new(4))
    );
    assert_eq!(
        tab_idx.display_col_with_tab_width(tabbed, Utf8Offset::new(1), 8),
        Some(DisplayCol::new(8))
    );
}

#[test]
fn display_columns_measure_sequences_and_control_boundaries() {
    for (prefix, tab_width, columns) in [
        ("👩‍💻\t", 4, 4),
        ("👩‍💻\t", 8, 8),
        ("👩‍💻\t", 0, 3),
        ("1️⃣", 4, 2),
        ("✈️", 4, 2),
        ("e\u{301}", 4, 1),
        ("中", 4, 2),
        ("abc", 4, 3),
        ("", 4, 0),
        ("👩‍💻\u{1}\t", 4, 4),
    ] {
        let text = format!("first\n\n{prefix}badToken");
        let index = LineIndex::new(&text);
        let start = text.find("badToken").expect("token exists");
        let offset = Utf8Offset::try_from_usize(start).expect("fits");
        assert_eq!(
            index.display_col_with_tab_width(&text, offset, tab_width),
            Some(DisplayCol::new(columns)),
            "{prefix:?}"
        );
    }
    let text = "👩‍💻";
    assert_eq!(
        LineIndex::new(text).display_col(text, Utf8Offset::new(1)),
        None
    );
}

#[test]
fn ranges_validate_invariants_and_operations() {
    assert_eq!(
        Utf8Range::try_new(Utf8Offset::new(10), Utf8Offset::new(5)),
        Err(InvalidRangeError { start: 10, end: 5 })
    );
    assert_eq!(
        Utf16Range::try_new(Utf16Offset::new(7), Utf16Offset::new(3)),
        Err(InvalidRangeError { start: 7, end: 3 })
    );

    let a = Utf8Range::new(Utf8Offset::new(2), Utf8Offset::new(8));
    let b = Utf8Range::new(Utf8Offset::new(5), Utf8Offset::new(12));
    assert_eq!(
        a.intersect(b),
        Some(Utf8Range::new(Utf8Offset::new(5), Utf8Offset::new(8)))
    );
    assert_eq!(
        a.cover(b),
        Utf8Range::new(Utf8Offset::new(2), Utf8Offset::new(12))
    );

    let text = "你好🚀";
    let emoji_range = Utf8Range::new(Utf8Offset::new(6), Utf8Offset::new(10));
    assert_eq!(emoji_range.slice(text), Some("🚀"));
    let broken_range = Utf8Range::new(Utf8Offset::new(1), Utf8Offset::new(4));
    assert_eq!(broken_range.slice(text), None);
}

#[test]
fn compilation_view_default_matches_java_25_contract() {
    let view = CompilationView::default();
    assert_eq!(view.release, ReleaseTarget::JAVA_25);
    assert_eq!(view.source_level, ReleaseTarget::JAVA_25);
    assert_eq!(
        view.mode,
        PlatformApiMode::CurrentRelease(ReleaseTarget::JAVA_25)
    );
    assert_eq!(view.source_visibility, SourceVisibility::Transitive);
    assert!(!view.complete);
    assert!(!view.lombok);
}

#[test]
fn idx_is_send_sync_copy_regardless_of_marker_type() {
    struct NotSendOrSync {
        _inner: Rc<Cell<u32>>,
    }

    const fn assert_traits<T: Copy + Eq + Ord + Send + Sync + 'static>() {}
    assert_traits::<Idx<NotSendOrSync>>();

    let first: Idx<NotSendOrSync> = Idx::from_raw(1);
    let second: Idx<NotSendOrSync> = Idx::try_from_usize(2).expect("2 fits in u32");
    assert!(first < second);
    assert_eq!(first.as_usize(), 1);
    assert_eq!(second.into_raw(), 2);

    let mut set = HashSet::new();
    set.insert(first);
    set.insert(second);
    assert_eq!(set.len(), 2);

    let file = FileId::new(7);
    assert_eq!(file.to_string(), "file#7");
}

#[test]
fn release_target_spec_channel_and_platform_api_mode_enforce_contracts() {
    // ReleaseTarget parsing & major versions
    assert_eq!("7".parse::<ReleaseTarget>(), Ok(ReleaseTarget::JAVA_7));
    assert_eq!("1.7".parse::<ReleaseTarget>(), Ok(ReleaseTarget::JAVA_7));
    assert_eq!(ReleaseTarget::JAVA_7.classfile_major_version(), 51);
    assert_eq!("8".parse::<ReleaseTarget>(), Ok(ReleaseTarget::JAVA_8));
    assert_eq!("1.8".parse::<ReleaseTarget>(), Ok(ReleaseTarget::JAVA_8));
    assert_eq!("17".parse::<ReleaseTarget>(), Ok(ReleaseTarget::JAVA_17));
    assert_eq!("21".parse::<ReleaseTarget>(), Ok(ReleaseTarget::JAVA_21));
    assert_eq!("25".parse::<ReleaseTarget>(), Ok(ReleaseTarget::JAVA_25));

    assert_eq!(ReleaseTarget::JAVA_8.classfile_major_version(), 52);
    assert_eq!(ReleaseTarget::JAVA_17.classfile_major_version(), 61);
    assert_eq!(ReleaseTarget::JAVA_21.classfile_major_version(), 65);
    assert_eq!(ReleaseTarget::JAVA_25.classfile_major_version(), 69);

    assert!(ReleaseTarget::JAVA_25.is_stable());
    assert!(ReleaseTarget::JAVA_25.is_lts());
    let jdk29 = ReleaseTarget::try_new(29).expect("29 >= 8");
    assert!(!jdk29.is_stable());

    assert_eq!(
        ReleaseTarget::try_new(6),
        Err(InvalidReleaseTargetError::TooOld { feature: 6 })
    );
    assert!(matches!(
        "1.17".parse::<ReleaseTarget>(),
        Err(InvalidReleaseTargetError::Parse { .. })
    ));

    // SpecChannel isolation
    let stable = SpecChannel::Stable;
    let valhalla =
        SpecChannel::experimental("valhalla", "jdk-29-valhalla-ea+12").expect("valid channel");
    assert_eq!(stable.cache_namespace(), "stable");
    assert_eq!(
        valhalla.cache_namespace(),
        "experimental:valhalla:jdk-29-valhalla-ea+12"
    );
    assert!(matches!(
        SpecChannel::experimental("", "b1"),
        Err(InvalidSpecChannelError::InvalidProfile { .. })
    ));
    assert!(matches!(
        SpecChannel::experimental("valhalla", "bad:id"),
        Err(InvalidSpecChannelError::InvalidBuildId { .. })
    ));

    let mut h_stable = DigestHasher::new_domain("abi");
    stable.hash_into(&mut h_stable);
    let mut h_exp = DigestHasher::new_domain("abi");
    valhalla.hash_into(&mut h_exp);
    assert_ne!(h_stable.finalize(), h_exp.finalize());

    // JEP 247 PlatformApiMode three-way distinction on JDK 21
    let rel8 = PlatformApiMode::for_release(ReleaseTarget::JAVA_21, ReleaseTarget::JAVA_8)
        .expect("release 8 on JDK 21");
    assert_eq!(
        rel8,
        PlatformApiMode::HistoricalRelease(ReleaseTarget::JAVA_8)
    );
    assert!(rel8.uses_ct_sym());
    assert!(!rel8.uses_host_jimage());

    let rel21 = PlatformApiMode::for_release(ReleaseTarget::JAVA_21, ReleaseTarget::JAVA_21)
        .expect("release 21 on JDK 21");
    assert_eq!(
        rel21,
        PlatformApiMode::CurrentRelease(ReleaseTarget::JAVA_21)
    );
    assert!(!rel21.uses_ct_sym());
    assert!(rel21.uses_host_jimage());

    let st8 = PlatformApiMode::for_source_target(ReleaseTarget::JAVA_8, ReleaseTarget::JAVA_8)
        .expect("-source 8 -target 8");
    assert_eq!(
        st8,
        PlatformApiMode::SourceTargetOnly {
            source: ReleaseTarget::JAVA_8,
            target: ReleaseTarget::JAVA_8,
        }
    );
    assert!(!st8.uses_ct_sym());
    assert!(st8.uses_host_jimage());

    // Invalid combinations rejected
    assert_eq!(
        PlatformApiMode::for_release(ReleaseTarget::JAVA_21, ReleaseTarget::JAVA_25),
        Err(PlatformApiError::ReleaseExceedsHostJdk {
            host_jdk: ReleaseTarget::JAVA_21,
            target: ReleaseTarget::JAVA_25,
        })
    );
    assert_eq!(
        PlatformApiMode::for_source_target(ReleaseTarget::JAVA_17, ReleaseTarget::JAVA_8),
        Err(PlatformApiError::SourceExceedsTarget {
            source_release: ReleaseTarget::JAVA_17,
            target_release: ReleaseTarget::JAVA_8,
        })
    );

    // Distinct cache digests for all four modes
    let modes = [rel8, rel21, st8, PlatformApiMode::ExplicitBootClasspath];
    let digests: HashSet<Digest> = modes
        .into_iter()
        .map(|mode| {
            let mut h = DigestHasher::new_domain("platform");
            mode.hash_into(&mut h);
            h.finalize()
        })
        .collect();
    assert_eq!(digests.len(), 4);
}

#[test]
fn release_target_rejects_classfile_major_overflow() {
    // Classfile major is feature + 44; 65491 + 44 == u16::MAX.
    const MAX_FEATURE: u16 = u16::MAX - 44;
    assert_eq!(MAX_FEATURE, 65491);

    let max_target = ReleaseTarget::try_new(MAX_FEATURE).expect("max representable target");
    assert_eq!(max_target.classfile_major_version(), u16::MAX);
    assert_eq!("65491".parse::<ReleaseTarget>(), Ok(max_target));

    assert!(matches!(
        ReleaseTarget::try_new(MAX_FEATURE + 1),
        Err(InvalidReleaseTargetError::TooNew {
            feature,
            max
        }) if feature == MAX_FEATURE + 1 && max == MAX_FEATURE
    ));
    assert!(matches!(
        ReleaseTarget::try_new(u16::MAX),
        Err(InvalidReleaseTargetError::TooNew { .. })
    ));
    assert!(matches!(
        "65535".parse::<ReleaseTarget>(),
        Err(InvalidReleaseTargetError::TooNew { .. })
    ));
}

#[cfg(feature = "serde")]
#[test]
fn release_target_serde_rejects_unrepresentable_feature() {
    let max_target: ReleaseTarget =
        serde_json::from_str("65491").expect("max representable feature deserializes");
    assert_eq!(
        max_target,
        ReleaseTarget::try_new(65491).expect("65491 is valid")
    );
    assert_eq!(
        serde_json::to_string(&max_target).expect("serialize max target"),
        "65491"
    );
    assert_eq!(
        serde_json::to_string(&ReleaseTarget::JAVA_25).expect("serialize Java 25"),
        "25"
    );

    for json in ["65492", "65535"] {
        let error = serde_json::from_str::<ReleaseTarget>(json)
            .expect_err("feature whose classfile major overflows u16 must be rejected");
        assert!(
            error
                .to_string()
                .contains("unsupported Java release target"),
            "unexpected error for {json}: {error}"
        );
    }
    assert!(serde_json::from_str::<ReleaseTarget>("6").is_err());
}

#[cfg(feature = "serde")]
#[test]
fn spec_channel_serde_rejects_invalid_segments() {
    let expected =
        SpecChannel::experimental("valhalla", "jdk-29-valhalla-ea+12").expect("valid channel");
    let serialized = serde_json::to_string(&expected).expect("serialize experimental channel");
    assert_eq!(
        serialized,
        r#"{"Experimental":{"profile":"valhalla","build_id":"jdk-29-valhalla-ea+12"}}"#
    );

    let parsed: SpecChannel = serde_json::from_str(&serialized).expect("round trip");
    assert_eq!(parsed, expected);
    assert_eq!(
        parsed.cache_namespace(),
        "experimental:valhalla:jdk-29-valhalla-ea+12"
    );
    assert_eq!(
        parsed.to_string(),
        "experimental:valhalla:jdk-29-valhalla-ea+12"
    );
    assert!(!parsed.is_stable());

    let stable_json = serde_json::to_string(&SpecChannel::Stable).expect("serialize stable");
    assert_eq!(stable_json, r#""Stable""#);
    assert_eq!(
        serde_json::from_str::<SpecChannel>(&stable_json).expect("stable round trip"),
        SpecChannel::Stable
    );

    let invalid_profile =
        serde_json::from_str::<SpecChannel>(r#"{"Experimental":{"profile":"a:b","build_id":"c"}}"#)
            .expect_err("profile with namespace separator must be rejected");
    assert!(
        invalid_profile
            .to_string()
            .contains("invalid experimental spec channel profile"),
        "unexpected error: {invalid_profile}"
    );

    let invalid_build = serde_json::from_str::<SpecChannel>(
        r#"{"Experimental":{"profile":"valhalla","build_id":"bad build"}}"#,
    )
    .expect_err("build id with whitespace must be rejected");
    assert!(
        invalid_build
            .to_string()
            .contains("invalid experimental spec channel build_id"),
        "unexpected error: {invalid_build}"
    );

    // Direct construction of malformed payloads is impossible outside this
    // module: ExperimentalChannel fields are private and its only constructor
    // validates via SpecChannel::experimental.
}

#[test]
fn digests_round_trip_hex_and_prevent_concatenation_collisions() {
    // Known empty-input test vectors
    let empty_blake3 = Digest::hash(b"");
    assert_eq!(
        empty_blake3.to_hex(),
        "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
    );
    assert_eq!(empty_blake3.to_hex().parse::<Digest>(), Ok(empty_blake3));

    let empty_sha256 = Sha256Digest::hash(b"");
    assert_eq!(
        empty_sha256.to_hex(),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        empty_sha256.to_hex().parse::<Sha256Digest>(),
        Ok(empty_sha256)
    );

    let mut sha = Sha256Hasher::new();
    sha.update(b"hel").update(b"lo");
    assert_eq!(sha.finalize(), Sha256Digest::hash(b"hello"));

    // Invalid hex errors
    assert_eq!(
        "abcd".parse::<Digest>(),
        Err(ParseDigestError::InvalidLength { actual: 4 })
    );
    let mut bad_hex = empty_blake3.to_hex();
    bad_hex.replace_range(5..6, "z");
    assert_eq!(
        bad_hex.parse::<Digest>(),
        Err(ParseDigestError::InvalidHex { offset: 5 })
    );

    // Length-prefixed framing prevents ("ab", "c") == ("a", "bc") collisions.
    let mut h1 = DigestHasher::new();
    h1.update_str("ab").update_str("c");
    let mut h2 = DigestHasher::new();
    h2.update_str("a").update_str("bc");
    assert_ne!(h1.finalize(), h2.finalize());
}

#[test]
fn line_index_simd_fast_path_handles_pure_ascii_and_edge_terminators() {
    // Pure-ASCII multi-line file with LF, CRLF, standalone CR, and consecutive CR+CRLF.
    let ascii = "package demo;\nclass A {\r\n    int a = 1;\r\r\n    int b = 2;\r}";
    let idx = LineIndex::new(ascii);
    assert_eq!(idx.line_count(), 6);
    assert_eq!(idx.utf8_len().as_u32(), idx.utf16_len().as_u32());
    assert_eq!(
        idx.line_range(0).and_then(|r| r.slice(ascii)),
        Some("package demo;")
    );
    assert_eq!(
        idx.line_range(1).and_then(|r| r.slice(ascii)),
        Some("class A {")
    );
    assert_eq!(
        idx.line_range(2).and_then(|r| r.slice(ascii)),
        Some("    int a = 1;")
    );
    assert_eq!(idx.line_range(3).and_then(|r| r.slice(ascii)), Some(""));
    assert_eq!(
        idx.line_range(4).and_then(|r| r.slice(ascii)),
        Some("    int b = 2;")
    );
    assert_eq!(idx.line_range(5).and_then(|r| r.slice(ascii)), Some("}"));

    // Non-ASCII right at start and end of a line without trailing newline.
    let non_ascii = "🚀mid你";
    let na_idx = LineIndex::new(non_ascii);
    assert_eq!(na_idx.line_count(), 1);
    assert_eq!(na_idx.utf8_len(), Utf8Offset::new(10));
    assert_eq!(na_idx.utf16_len(), Utf16Offset::new(6));
    assert_eq!(
        na_idx.utf8_to_utf16(Utf8Offset::new(4)),
        Some(Utf16Offset::new(2))
    );
    assert_eq!(
        na_idx.utf16_to_utf8(Utf16Offset::new(5)),
        Some(Utf8Offset::new(7))
    );
}

#[test]
fn arena_and_idx_range_compact_storage_and_iteration() {
    assert_eq!(std::mem::size_of::<Idx<String>>(), 4);
    assert_eq!(std::mem::size_of::<IdxRange<String>>(), 8);

    let mut arena: Arena<String> = Arena::with_capacity(4);
    assert!(arena.is_empty());

    let first = arena.alloc("alpha".to_owned());
    let range = arena.alloc_iter(["beta".to_owned(), "gamma".to_owned(), "delta".to_owned()]);
    assert_eq!(arena.len(), 4);
    assert_eq!(arena[first], "alpha");
    assert_eq!(&arena[range], &["beta", "gamma", "delta"]);
    assert_eq!(range.len(), 3);
    assert!(!range.is_empty());
    assert!(range.contains(Idx::from_raw(1)));
    assert!(!range.contains(first));
    assert!(!range.contains(Idx::from_raw(4)));

    let forward: Vec<u32> = range.iter().map(Idx::into_raw).collect();
    let backward: Vec<u32> = range.iter().rev().map(Idx::into_raw).collect();
    assert_eq!(forward, vec![1, 2, 3]);
    assert_eq!(backward, vec![3, 2, 1]);

    let entries: Vec<(u32, &str)> = arena
        .iter()
        .map(|(i, v)| (i.into_raw(), v.as_str()))
        .collect();
    assert_eq!(
        entries,
        vec![(0, "alpha"), (1, "beta"), (2, "gamma"), (3, "delta")]
    );
    let rev_entries: Vec<(u32, &str)> = arena
        .iter()
        .rev()
        .map(|(i, v)| (i.into_raw(), v.as_str()))
        .collect();
    assert_eq!(
        rev_entries,
        vec![(3, "delta"), (2, "gamma"), (1, "beta"), (0, "alpha")]
    );

    assert_eq!(
        IdxRange::<String>::try_new(Idx::from_raw(3), Idx::from_raw(1)),
        Err(InvalidRangeError { start: 3, end: 1 })
    );
    assert_eq!(
        arena.get_range(IdxRange::new(Idx::from_raw(0), Idx::from_raw(5))),
        None
    );

    arena.shrink_to_fit();
    assert_eq!(arena.values().len(), 4);
}
