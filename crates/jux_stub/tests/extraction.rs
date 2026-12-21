//! Declaration parity, validated storage and corruption recovery.

use jux_base::{Digest, SpecChannel};
use jux_stub::{StubStore, extract};
use jux_syntax::{ParseMode, parse};
use std::fmt::Write as _;

#[test]
fn declarations_and_anchors_match_across_parse_modes() {
    let source = "package p; import java.util.List; record R(String s) { int a = 2; void m() { int x = 1; } class N {} }";
    let full = extract(&parse(source, ParseMode::Full).syntax(), source);
    let lazy = extract(&parse(source, ParseMode::Chameleon).syntax(), source);
    assert_eq!(full.0, lazy.0);
    assert_eq!(full.1, lazy.1);
    assert_eq!(lazy.0.types[0].components[0].name, "s");
    assert_eq!(lazy.0.types[1].parent, Some(0));
    assert_eq!(lazy.1.body_anchors.len(), lazy.2.len());
    for (anchor, green) in lazy.1.body_anchors.iter().zip(&lazy.2) {
        let start = anchor.base.as_usize();
        assert_eq!(
            &source[start..start + green.full_len() as usize],
            green.to_full_string()
        );
    }
}

#[test]
fn corrupt_cache_is_discarded_and_can_be_rebuilt() {
    let dir = tempfile::tempdir().expect("create cache directory");
    let store = StubStore::new(dir.path().to_path_buf());
    let source = "class A {}";
    let shape = extract(&parse(source, ParseMode::Chameleon).syntax(), source).0;
    let digest = Digest::hash(source.as_bytes());
    let channel = SpecChannel::default();
    store.save(digest, &channel, &shape).expect("save shape");
    assert_eq!(store.load(digest, &channel), Some(shape.clone()));
    let entry = dir
        .path()
        .join(Digest::hash(channel.cache_namespace().as_bytes()).to_hex())
        .join(digest.to_hex());
    std::fs::write(&entry, b"corrupt").expect("corrupt cache");
    assert_eq!(store.load(digest, &channel), None);
    store.save(digest, &channel, &shape).expect("rebuild shape");
    assert_eq!(store.load(digest, &channel), Some(shape));
}

#[test]
fn module_pack_round_trips_and_recovers_corruption() {
    let dir = tempfile::tempdir().expect("create cache directory");
    let store = StubStore::new(dir.path().to_path_buf());
    let channel = SpecChannel::default();
    let first = "class A {}";
    let second = "record B(int x) {}";
    let entries: Vec<_> = [first, second]
        .into_iter()
        .map(|source| {
            (
                Digest::hash(source.as_bytes()),
                extract(&parse(source, ParseMode::Chameleon).syntax(), source).0,
            )
        })
        .collect();
    let borrowed: Vec<_> = entries
        .iter()
        .map(|(digest, shape)| (*digest, shape))
        .collect();
    assert_eq!(
        store
            .save_pack_if_large(&channel, &borrowed)
            .expect("small pack check"),
        None
    );
    let key = store
        .save_pack(&channel, &borrowed)
        .expect("save module pack");
    let pack = store.load_pack(key, &channel).expect("load module pack");
    for (digest, shape) in &entries {
        assert_eq!(pack.get(*digest).as_ref(), Some(shape));
    }
    drop(pack);
    let path = dir
        .path()
        .join(Digest::hash(channel.cache_namespace().as_bytes()).to_hex())
        .join(key.to_hex())
        .with_extension("pack");
    std::fs::write(&path, b"damaged").expect("damage pack");
    assert!(store.load_pack(key, &channel).is_none());
    assert!(!path.exists());
}

#[test]
fn module_pack_rejects_payload_corruption_after_publication() {
    let dir = tempfile::tempdir().expect("create cache directory");
    let store = StubStore::new(dir.path().to_path_buf());
    let channel = SpecChannel::default();
    let source = "class A { int x() { return 1; } }";
    let shape = extract(&parse(source, ParseMode::Chameleon).syntax(), source).0;
    let digest = Digest::hash(source.as_bytes());
    let key = store
        .save_pack(&channel, &[(digest, &shape)])
        .expect("save module pack");
    let path = dir
        .path()
        .join(Digest::hash(channel.cache_namespace().as_bytes()).to_hex())
        .join(key.to_hex())
        .with_extension("pack");
    let mut bytes = std::fs::read(&path).expect("read pack");
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(&path, bytes).expect("corrupt pack");
    assert!(store.load_pack(key, &channel).is_none());
    assert!(!path.exists(), "corrupt pack must be discarded");
}

#[test]
fn large_single_stub_round_trips_and_recovers_payload_corruption() {
    let dir = tempfile::tempdir().expect("create cache directory");
    let store = StubStore::new(dir.path().to_path_buf());
    let mut source = String::from("class Big {\n");
    for index in 0..1200 {
        writeln!(
            source,
            "  java.util.List<String> method{index}(int a, java.util.Map<String, Integer> b) {{ return null; }}"
        )
        .expect("write source");
    }
    source.push_str("}\n");
    let shape = extract(&parse(&source, ParseMode::Chameleon).syntax(), &source).0;
    let digest = Digest::hash(source.as_bytes());
    let channel = SpecChannel::default();
    store.save(digest, &channel, &shape).expect("save shape");
    let entry = dir
        .path()
        .join(Digest::hash(channel.cache_namespace().as_bytes()).to_hex())
        .join(digest.to_hex());
    assert!(
        std::fs::metadata(&entry).expect("stub metadata").len() >= 64 * 1024,
        "fixture must exercise the large-entry read path"
    );
    assert_eq!(store.load(digest, &channel), Some(shape.clone()));
    let mut bytes = std::fs::read(&entry).expect("read stub");
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(&entry, bytes).expect("corrupt stub");
    assert_eq!(store.load(digest, &channel), None);
    assert!(!entry.exists(), "corrupt single stub must be discarded");
    store.save(digest, &channel, &shape).expect("rebuild shape");
    assert_eq!(store.load(digest, &channel), Some(shape));
}

#[test]
fn declaration_shape_ignores_signature_trivia() {
    let a = "class A { java.util.List<String> f(java.util.List<String> x) { return x; } }";
    let b = "class A { java . /* comment */ util . List < String > f(java.util.List < String > x) { return x; } }";
    assert_eq!(
        extract(&parse(a, ParseMode::Chameleon).syntax(), a).0,
        extract(&parse(b, ParseMode::Chameleon).syntax(), b).0
    );
}

#[test]
fn overload_shapes_ignore_body_edits_but_name_ranges_follow_utf8_offsets() {
    let source = "// café\nclass A { int first() { return 1; } int second(int x) { return x; } long second(String x) { return 2; } }";
    let edited = source.replace("return 1;", "// 中文 🚀\nreturn 42;");
    let baseline = extract(&parse(source, ParseMode::Full).syntax(), source).0;
    for mode in [ParseMode::Full, ParseMode::Chameleon] {
        let (shape, map, _) = extract(&parse(&edited, mode).syntax(), &edited);
        assert_eq!(shape, baseline);
        for (index, parameter) in [(1, "int"), (2, "String")] {
            assert_eq!(shape.types[0].methods[index].params[0].ty, parameter);
            let name = map.method_spans[0][index].name_range;
            assert_eq!(name.slice(&edited), Some("second"));
            assert_eq!(
                name.start().as_usize(),
                edited
                    .find(&format!("second({parameter}"))
                    .expect("overload")
            );
        }
    }
}

#[test]
fn javadoc_ranges_cover_markdown_runs_and_classic_comments() {
    let source = concat!(
        "/// Type docs.\n",
        "///\n",
        "/// More type docs.\n",
        "@Deprecated\n",
        "class A {\n",
        "    /**\n",
        "     * Classic method docs.\n",
        "     */\n",
        "    @Deprecated\n",
        "    void annotated() {}\n",
        "\n",
        "    /// Markdown field docs.\n",
        "    @Deprecated\n",
        "    int value;\n",
        "\n",
        "    /** Normal docs. */\n",
        "    void plain() {}\n",
        "}\n",
    );
    let parsed = parse(source, ParseMode::Full);
    assert!(parsed.ok(), "errors: {:?}", parsed.errors());
    let (_, map, _) = extract(&parsed.syntax(), source);
    assert_eq!(
        map.type_spans[0]
            .javadoc_range
            .and_then(|range| range.slice(source)),
        Some("/// Type docs.\n///\n/// More type docs.")
    );
    assert_eq!(
        map.method_spans[0][0]
            .javadoc_range
            .and_then(|range| range.slice(source)),
        Some("/**\n     * Classic method docs.\n     */")
    );
    assert_eq!(
        map.field_spans[0][0]
            .javadoc_range
            .and_then(|range| range.slice(source)),
        Some("/// Markdown field docs.")
    );
    assert_eq!(
        map.method_spans[0][1]
            .javadoc_range
            .and_then(|range| range.slice(source)),
        Some("/** Normal docs. */")
    );
}

#[test]
fn javadoc_ranges_respect_boundaries_and_trivia_kinds() {
    let source = concat!(
        "class B {\n",
        "    /// detached first\n",
        "\n",
        "    /// attached second\n",
        "    void splitLines() {}\n",
        "\n",
        "    /// before other comment\n",
        "    // note\n",
        "    void commentBetween() {}\n",
        "\n",
        "    /// first\n",
        "    // note\n",
        "    /// second\n",
        "    void commentInsideRun() {}\n",
        "\n",
        "    /// separated from declaration\n",
        "\n",
        "    void blankBefore() {}\n",
        "\n",
        "    /**/\n",
        "    void emptyBlock() {}\n",
        "\n",
        "    /**/\n",
        "    /// after empty block\n",
        "    void afterBlock() {}\n",
        "}\n",
    );
    let parsed = parse(source, ParseMode::Full);
    assert!(parsed.ok(), "errors: {:?}", parsed.errors());
    let (_, map, _) = extract(&parsed.syntax(), source);
    let spans = &map.method_spans[0];
    assert_eq!(
        spans[0].javadoc_range.and_then(|range| range.slice(source)),
        Some("/// attached second")
    );
    assert!(spans[1].javadoc_range.is_none());
    assert_eq!(
        spans[2].javadoc_range.and_then(|range| range.slice(source)),
        Some("/// second")
    );
    assert!(spans[3].javadoc_range.is_none());
    assert!(spans[4].javadoc_range.is_none());
    assert_eq!(
        spans[5].javadoc_range.and_then(|range| range.slice(source)),
        Some("/// after empty block")
    );
}
