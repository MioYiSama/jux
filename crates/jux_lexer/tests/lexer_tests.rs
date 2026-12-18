//! Integration and property tests for `jux_lexer`.

use jux_lexer::{
    TokenKind, decode_unicode_escapes, has_unicode_escape_candidate, tokenize, tokenize_for_parser,
    tokenize_spanned,
};
use proptest::prelude::*;

fn kinds_and_texts(src: &str) -> Vec<(TokenKind, &str)> {
    tokenize_spanned(src)
        .into_iter()
        .map(|st| {
            (
                st.token.kind,
                st.range.slice(src).expect("valid token slice"),
            )
        })
        .collect()
}

fn assert_lossless(src: &str) {
    let tokens = tokenize(src);
    let mut reconstructed = String::with_capacity(src.len());
    let mut offset = 0usize;
    for tok in &tokens {
        let len = tok.len as usize;
        assert!(len > 0, "zero-length token emitted for {src:?}: {tok:?}");
        let slice = &src[offset..offset + len];
        reconstructed.push_str(slice);
        offset += len;
    }
    assert_eq!(offset, src.len(), "byte length mismatch for {src:?}");
    assert_eq!(reconstructed, src, "round-trip mismatch for {src:?}");
}

#[test]
fn identifier_properties_match_java() {
    for (plain, escaped) in [
        ("֏", r"\u058F"),
        ("＄", r"\uFF04"),
        ("‿", r"\u203F"),
        ("𐐀", r"\uD801\uDC00"),
    ] {
        for start in [plain, escaped] {
            let src = format!("{start}name");
            assert_eq!(
                kinds_and_texts(&src),
                vec![(TokenKind::Ident, src.as_str())]
            );
            assert_lossless(&src);
        }
    }
    for (plain, escaped) in [("ा", r"\u093E"), ("‌", r"\u200C"), ("\x01", r"\u0001")] {
        for start in ["a", "֏"] {
            for part in [plain, escaped] {
                let src = format!("{start}{part}z");
                assert_eq!(
                    kinds_and_texts(&src),
                    vec![(TokenKind::Ident, src.as_str())]
                );
                assert_lossless(&src);
            }
        }
    }
    for (plain, escaped) in [("²", r"\u00B2"), ("😀", r"\uD83D\uDE00")] {
        for start in ["a", "֏"] {
            for invalid in [plain, escaped] {
                let src = format!("{start}{invalid}z");
                assert_eq!(
                    kinds_and_texts(&src),
                    vec![
                        (TokenKind::Ident, start),
                        (TokenKind::Error, invalid),
                        (TokenKind::Ident, "z")
                    ]
                );
                assert_lossless(&src);
            }
        }
    }
    for invalid in ["ा", r"\u093E", "😀", r"\uD83D\uDE00"] {
        let src = format!("{invalid}x");
        assert_eq!(
            kinds_and_texts(&src),
            vec![(TokenKind::Error, invalid), (TokenKind::Ident, "x")]
        );
        assert_lossless(&src);
    }
    let src = "$ _ class $x _x";
    assert_eq!(
        kinds_and_texts(src),
        vec![
            (TokenKind::Ident, "$"),
            (TokenKind::Whitespace, " "),
            (TokenKind::UnderscoreKw, "_"),
            (TokenKind::Whitespace, " "),
            (TokenKind::ClassKw, "class"),
            (TokenKind::Whitespace, " "),
            (TokenKind::Ident, "$x"),
            (TokenKind::Whitespace, " "),
            (TokenKind::Ident, "_x")
        ]
    );
    assert_lossless(src);
}

#[test]
fn empty_and_whitespace_variants() {
    assert_eq!(tokenize(""), Vec::new());
    let src = "  \t\x0C\n\r\n\r ";
    assert_lossless(src);
    let toks = kinds_and_texts(src);
    assert_eq!(
        toks,
        vec![
            (TokenKind::Whitespace, "  \t\x0C"),
            (TokenKind::Newline, "\n"),
            (TokenKind::Newline, "\r\n"),
            (TokenKind::Newline, "\r"),
            (TokenKind::Whitespace, " "),
        ]
    );
}

#[test]
fn comments_and_markdown_javadoc() {
    let src = "// line\n/// markdown doc\n/* block *//*!*/ /**/ /** javadoc */\n/* unterminated";
    assert_lossless(src);
    let toks = kinds_and_texts(src);
    assert_eq!(
        toks,
        vec![
            (TokenKind::LineComment, "// line"),
            (TokenKind::Newline, "\n"),
            (TokenKind::MarkdownDocComment, "/// markdown doc"),
            (TokenKind::Newline, "\n"),
            (TokenKind::BlockComment, "/* block */"),
            (TokenKind::BlockComment, "/*!*/"),
            (TokenKind::Whitespace, " "),
            (TokenKind::BlockComment, "/**/"),
            (TokenKind::Whitespace, " "),
            (TokenKind::DocComment, "/** javadoc */"),
            (TokenKind::Newline, "\n"),
            (TokenKind::BlockComment, "/* unterminated"),
        ]
    );
    let spanned = tokenize_spanned(src);
    assert!(spanned.last().expect("non-empty").token.is_unterminated());
}

#[test]
fn contextual_keywords_remain_identifiers() {
    let src = "var yield record sealed permits when module open requires exports opens uses provides to with transitive value non-sealed";
    assert_lossless(src);
    let non_ws: Vec<_> = kinds_and_texts(src)
        .into_iter()
        .filter(|(k, _)| !k.is_trivia())
        .collect();
    for (kind, text) in &non_ws {
        if *text == "-" {
            assert_eq!(*kind, TokenKind::Minus);
        } else {
            assert_eq!(
                *kind,
                TokenKind::Ident,
                "contextual keyword {text:?} must stay Ident"
            );
        }
    }
}

#[test]
fn reserved_keywords_and_underscore() {
    let src =
        "class interface enum public private protected static final synchronized _ true false null";
    assert_lossless(src);
    let kinds: Vec<_> = tokenize(src)
        .into_iter()
        .filter(|t| !t.kind.is_trivia())
        .map(|t| t.kind)
        .collect();
    assert_eq!(
        kinds,
        vec![
            TokenKind::ClassKw,
            TokenKind::InterfaceKw,
            TokenKind::EnumKw,
            TokenKind::PublicKw,
            TokenKind::PrivateKw,
            TokenKind::ProtectedKw,
            TokenKind::StaticKw,
            TokenKind::FinalKw,
            TokenKind::SynchronizedKw,
            TokenKind::UnderscoreKw,
            TokenKind::TrueKw,
            TokenKind::FalseKw,
            TokenKind::NullKw,
        ]
    );
}

#[test]
fn malformed_literals_are_flagged_losslessly() {
    for (literal, kind, malformed) in [
        ("0x", TokenKind::IntLiteral, true),
        ("0b", TokenKind::IntLiteral, true),
        ("1e+", TokenKind::FloatLiteral, true),
        ("0x1.2", TokenKind::FloatLiteral, true),
        ("08", TokenKind::IntLiteral, true),
        ("1_", TokenKind::IntLiteral, true),
        ("0b_1", TokenKind::IntLiteral, true),
        ("''", TokenKind::CharLiteral, true),
        ("'ab'", TokenKind::CharLiteral, true),
        ("'\\q'", TokenKind::CharLiteral, true),
        ("\"\\q\"", TokenKind::StringLiteral, true),
        ("\"\"\"\n\\!\n\"\"\"", TokenKind::TextBlockLiteral, true),
        (
            "\"\"\"not a text block\"\"\"",
            TokenKind::TextBlockLiteral,
            true,
        ),
        (
            "\"\"\"\n\\s\\141\\\ncontinued\n\"\"\"",
            TokenKind::TextBlockLiteral,
            false,
        ),
        (".1e+", TokenKind::FloatLiteral, true),
        ("0_7", TokenKind::IntLiteral, false),
        ("1__2", TokenKind::IntLiteral, false),
        ("1.e2", TokenKind::FloatLiteral, false),
        ("0x1.fp3", TokenKind::FloatLiteral, false),
        ("'\\141'", TokenKind::CharLiteral, false),
        ("'\\u0061'", TokenKind::CharLiteral, false),
    ] {
        for tokens in [tokenize(literal), tokenize_for_parser(literal)] {
            assert_eq!(tokens.len(), 1, "{literal:?}");
            assert_eq!(tokens[0].kind, kind, "{literal:?}");
            assert_eq!(tokens[0].len as usize, literal.len(), "{literal:?}");
            assert_eq!(tokens[0].is_malformed_literal(), malformed, "{literal:?}");
        }
        assert_lossless(literal);
    }
}

#[test]
fn numeric_literals_full_coverage() {
    let src =
        "0 42 1_000_000L 0xFF_00l 0b1010_0101 0777 3.14 .5 1. 1e10 2.5e-3f 1.0d 0x1.fp+3 0x1p-2f";
    assert_lossless(src);
    let non_ws: Vec<_> = kinds_and_texts(src)
        .into_iter()
        .filter(|(k, _)| !k.is_trivia())
        .collect();
    assert_eq!(
        non_ws,
        vec![
            (TokenKind::IntLiteral, "0"),
            (TokenKind::IntLiteral, "42"),
            (TokenKind::IntLiteral, "1_000_000L"),
            (TokenKind::IntLiteral, "0xFF_00l"),
            (TokenKind::IntLiteral, "0b1010_0101"),
            (TokenKind::IntLiteral, "0777"),
            (TokenKind::FloatLiteral, "3.14"),
            (TokenKind::FloatLiteral, ".5"),
            (TokenKind::FloatLiteral, "1."),
            (TokenKind::FloatLiteral, "1e10"),
            (TokenKind::FloatLiteral, "2.5e-3f"),
            (TokenKind::FloatLiteral, "1.0d"),
            (TokenKind::FloatLiteral, "0x1.fp+3"),
            (TokenKind::FloatLiteral, "0x1p-2f"),
        ]
    );
}

#[test]
fn strings_chars_text_blocks_and_unterminated_recovery() {
    let src = concat!(
        "\"hello \\\"world\\\"\"\n",
        "\"unterminated line\n",
        "int after = 'a';\n",
        "'unterminated\n",
        "String tb = \"\"\"   \n",
        "    line 1 \\\"\"\"\\s\n",
        "    line 2 \\\n",
        "    cont\n",
        "    \"\"\";\n",
    );
    assert_lossless(src);
    let spanned: Vec<_> = tokenize_spanned(src)
        .into_iter()
        .filter(|st| !st.token.kind.is_trivia())
        .collect();

    assert_eq!(spanned[0].token.kind, TokenKind::StringLiteral);
    assert!(!spanned[0].token.is_unterminated());

    assert_eq!(spanned[1].token.kind, TokenKind::StringLiteral);
    assert!(spanned[1].token.is_unterminated());
    assert_eq!(spanned[1].range.slice(src), Some("\"unterminated line"));

    // Next line recovers immediately after the newline.
    assert_eq!(spanned[2].token.kind, TokenKind::IntKw);
    assert_eq!(spanned[3].range.slice(src), Some("after"));
    assert_eq!(spanned[5].token.kind, TokenKind::CharLiteral);
    assert!(!spanned[5].token.is_unterminated());

    // Unterminated char recovers before next line.
    assert_eq!(spanned[7].token.kind, TokenKind::CharLiteral);
    assert!(spanned[7].token.is_unterminated());

    // Text block recognized cleanly with escapes and line continuation.
    let tb = spanned
        .iter()
        .find(|st| st.token.kind == TokenKind::TextBlockLiteral)
        .expect("text block token");
    assert!(!tb.token.is_unterminated());
}

#[test]
fn unicode_escapes_jls_3_3_fast_and_slow_paths() {
    assert!(!has_unicode_escape_candidate("public class Foo {}"));
    assert!(has_unicode_escape_candidate("\\u0063lass Foo {}"));

    // `\u0063lass` -> `class`, `\uuuu0046oo` -> `Foo`, surrogate pair `\uD83D\uDE80` -> `🚀`
    let src = "\\u0063lass \\uuuu0046oo { String s = \"\\\\u0041\\uD83D\\uDE80\"; }";
    assert_lossless(src);
    let spanned: Vec<_> = tokenize_spanned(src)
        .into_iter()
        .filter(|st| !st.token.kind.is_trivia())
        .collect();

    assert_eq!(spanned[0].token.kind, TokenKind::ClassKw);
    assert_eq!(spanned[0].range.slice(src), Some("\\u0063lass"));
    assert!(spanned[0].token.has_unicode_escape());

    assert_eq!(spanned[1].token.kind, TokenKind::Ident);
    assert_eq!(spanned[1].range.slice(src), Some("\\uuuu0046oo"));
    assert!(spanned[1].token.has_unicode_escape());
    assert_eq!(
        decode_unicode_escapes(spanned[1].range.slice(src).expect("slice")),
        "Foo"
    );

    // Even backslash `\\u0041` is NOT decoded as `A`, while `\uD83D\uDE80` IS decoded as `🚀`.
    let str_tok = spanned
        .iter()
        .find(|st| st.token.kind == TokenKind::StringLiteral)
        .expect("string literal");
    assert_eq!(
        decode_unicode_escapes(str_tok.range.slice(src).expect("slice")),
        "\"\\\\u0041🚀\""
    );
}

#[test]
fn malformed_unicode_escapes_are_lossless_and_flagged() {
    let src = "String s = \"\\u12\"; int x = 1;";
    assert_lossless(src);
    let spanned = tokenize_spanned(src);
    let has_malformed = spanned
        .iter()
        .any(|st| st.token.has_malformed_unicode_escape());
    assert!(has_malformed, "expected malformed unicode escape flag");

    // Lone UTF-16 surrogates in Java `char` literals are valid per JLS §3.3!
    let surrogate_src = "char hi = '\\uD835', lo = '\\uDD04';";
    assert_lossless(surrogate_src);
    let sur_spanned = tokenize_spanned(surrogate_src);
    assert!(
        sur_spanned
            .iter()
            .all(|st| !st.token.has_malformed_unicode_escape()),
        "lone UTF-16 surrogate char literals are valid in JLS 3.3"
    );
}

#[test]
fn operators_and_punctuation_longest_match() {
    let src = "... . :: : -> -- -= - ++ += + == = != ! && &= & || |= | *= * /= / %= % ^= ^ <<= << <= < >>>= >>> >>= >> >= > () {} [] ; , @ ~ ?";
    assert_lossless(src);
    let non_ws: Vec<_> = tokenize(src)
        .into_iter()
        .filter(|t| !t.kind.is_trivia())
        .map(|t| t.kind)
        .collect();
    assert_eq!(
        non_ws,
        vec![
            TokenKind::DotDotDot,
            TokenKind::Dot,
            TokenKind::ColonColon,
            TokenKind::Colon,
            TokenKind::Arrow,
            TokenKind::MinusMinus,
            TokenKind::MinusEq,
            TokenKind::Minus,
            TokenKind::PlusPlus,
            TokenKind::PlusEq,
            TokenKind::Plus,
            TokenKind::EqEq,
            TokenKind::Eq,
            TokenKind::BangEq,
            TokenKind::Bang,
            TokenKind::AmpAmp,
            TokenKind::AmpEq,
            TokenKind::Amp,
            TokenKind::PipePipe,
            TokenKind::PipeEq,
            TokenKind::Pipe,
            TokenKind::StarEq,
            TokenKind::Star,
            TokenKind::SlashEq,
            TokenKind::Slash,
            TokenKind::PercentEq,
            TokenKind::Percent,
            TokenKind::CaretEq,
            TokenKind::Caret,
            TokenKind::ShlEq,
            TokenKind::Shl,
            TokenKind::LtEq,
            TokenKind::Lt,
            TokenKind::UshrEq,
            TokenKind::Ushr,
            TokenKind::ShrEq,
            TokenKind::Shr,
            TokenKind::GtEq,
            TokenKind::Gt,
            TokenKind::LParen,
            TokenKind::RParen,
            TokenKind::LBrace,
            TokenKind::RBrace,
            TokenKind::LBracket,
            TokenKind::RBracket,
            TokenKind::Semi,
            TokenKind::Comma,
            TokenKind::At,
            TokenKind::Tilde,
            TokenKind::Question,
        ]
    );
}

#[test]
fn unicode_identifiers_and_cjk_emoji_in_comments() {
    let src = "int 变量名 = 1; // 中文 🚀\nString 名前 = \"🚀\";";
    assert_lossless(src);
    let non_ws: Vec<_> = kinds_and_texts(src)
        .into_iter()
        .filter(|(k, _)| !k.is_trivia())
        .collect();
    assert_eq!(non_ws[1], (TokenKind::Ident, "变量名"));
    assert_eq!(non_ws[6], (TokenKind::Ident, "名前"));
}

fn parser_token_details(src: &str) -> Vec<(TokenKind, &str, u32, bool)> {
    let tokens = tokenize_for_parser(src);
    let mut out = Vec::with_capacity(tokens.len());
    let mut offset = 0usize;
    for tok in tokens {
        let len = tok.len as usize;
        assert!(
            len > 0,
            "zero-length parser token emitted for {src:?}: {tok:?}"
        );
        let slice = &src[offset..offset + len];
        offset += len;
        out.push((tok.kind, slice, tok.len, tok.has_unicode_escape()));
    }
    assert_eq!(
        offset,
        src.len(),
        "parser token byte length mismatch for {src:?}"
    );
    out
}

type ExpectedAtom<'a> = (TokenKind, &'a str, u32, bool);

fn assert_right_angle_split_case(
    src: &str,
    expected_std_kind: TokenKind,
    expected_std_escaped: bool,
    expected_atoms: &[ExpectedAtom<'_>],
) {
    assert_lossless(src);
    let std_tokens = tokenize_spanned(src);
    assert_eq!(
        std_tokens.len(),
        1,
        "standard tokenize must keep longest-match single token for {src:?}, got {std_tokens:?}"
    );
    assert_eq!(std_tokens[0].token.kind, expected_std_kind, "input {src:?}");
    assert_eq!(
        std_tokens[0].range.slice(src),
        Some(src),
        "standard range mismatch for {src:?}"
    );
    assert_eq!(
        std_tokens[0].token.len as usize,
        src.len(),
        "standard len mismatch for {src:?}"
    );
    assert_eq!(
        std_tokens[0].token.has_unicode_escape(),
        expected_std_escaped,
        "standard escape flag mismatch for {src:?}"
    );

    let parser_tokens = parser_token_details(src);
    assert_eq!(
        parser_tokens, expected_atoms,
        "parser atom mismatch for {src:?}"
    );
}

#[test]
fn escaped_right_angle_plain_compound_operators_split_in_parser_stream() {
    assert_right_angle_split_case(
        ">>",
        TokenKind::Shr,
        false,
        &[
            (TokenKind::Gt, ">", 1, false),
            (TokenKind::Gt, ">", 1, false),
        ],
    );
    assert_right_angle_split_case(
        ">>>",
        TokenKind::Ushr,
        false,
        &[
            (TokenKind::Gt, ">", 1, false),
            (TokenKind::Gt, ">", 1, false),
            (TokenKind::Gt, ">", 1, false),
        ],
    );
    assert_right_angle_split_case(
        ">=",
        TokenKind::GtEq,
        false,
        &[
            (TokenKind::Gt, ">", 1, false),
            (TokenKind::Eq, "=", 1, false),
        ],
    );
    assert_right_angle_split_case(
        ">>=",
        TokenKind::ShrEq,
        false,
        &[
            (TokenKind::Gt, ">", 1, false),
            (TokenKind::Gt, ">", 1, false),
            (TokenKind::Eq, "=", 1, false),
        ],
    );
    assert_right_angle_split_case(
        ">>>=",
        TokenKind::UshrEq,
        false,
        &[
            (TokenKind::Gt, ">", 1, false),
            (TokenKind::Gt, ">", 1, false),
            (TokenKind::Gt, ">", 1, false),
            (TokenKind::Eq, "=", 1, false),
        ],
    );
}

#[test]
fn escaped_right_angle_unicode_compound_operators_split_in_parser_stream() {
    assert_right_angle_split_case(
        r">\u003e",
        TokenKind::Shr,
        true,
        &[
            (TokenKind::Gt, ">", 1, false),
            (TokenKind::Gt, r"\u003e", 6, true),
        ],
    );
    assert_right_angle_split_case(
        r"\u003e>",
        TokenKind::Shr,
        true,
        &[
            (TokenKind::Gt, r"\u003e", 6, true),
            (TokenKind::Gt, ">", 1, false),
        ],
    );
    assert_right_angle_split_case(
        r"\u003e\u003e\u003e",
        TokenKind::Ushr,
        true,
        &[
            (TokenKind::Gt, r"\u003e", 6, true),
            (TokenKind::Gt, r"\u003e", 6, true),
            (TokenKind::Gt, r"\u003e", 6, true),
        ],
    );
    assert_right_angle_split_case(
        r">\uuuu003E>",
        TokenKind::Ushr,
        true,
        &[
            (TokenKind::Gt, ">", 1, false),
            (TokenKind::Gt, r"\uuuu003E", 9, true),
            (TokenKind::Gt, ">", 1, false),
        ],
    );
    assert_right_angle_split_case(
        r">\u003d",
        TokenKind::GtEq,
        true,
        &[
            (TokenKind::Gt, ">", 1, false),
            (TokenKind::Eq, r"\u003d", 6, true),
        ],
    );
    assert_right_angle_split_case(
        r"\u003e=",
        TokenKind::GtEq,
        true,
        &[
            (TokenKind::Gt, r"\u003e", 6, true),
            (TokenKind::Eq, "=", 1, false),
        ],
    );
    assert_right_angle_split_case(
        r"\u003e\uuu003D",
        TokenKind::GtEq,
        true,
        &[
            (TokenKind::Gt, r"\u003e", 6, true),
            (TokenKind::Eq, r"\uuu003D", 8, true),
        ],
    );
    assert_right_angle_split_case(
        r"\u003e>\u003d",
        TokenKind::ShrEq,
        true,
        &[
            (TokenKind::Gt, r"\u003e", 6, true),
            (TokenKind::Gt, ">", 1, false),
            (TokenKind::Eq, r"\u003d", 6, true),
        ],
    );
    assert_right_angle_split_case(
        r">\uuuu003e>\uuu003d",
        TokenKind::UshrEq,
        true,
        &[
            (TokenKind::Gt, ">", 1, false),
            (TokenKind::Gt, r"\uuuu003e", 9, true),
            (TokenKind::Gt, ">", 1, false),
            (TokenKind::Eq, r"\uuu003d", 8, true),
        ],
    );
}

#[test]
fn escaped_right_angle_preceding_non_ascii_and_invalid_escapes() {
    let generic_src = "// 中文🚀\nList<List<T>\\u003e";
    assert_lossless(generic_src);

    let std_non_trivia: Vec<_> = tokenize_spanned(generic_src)
        .into_iter()
        .filter(|st| !st.token.kind.is_trivia())
        .map(|st| {
            (
                st.token.kind,
                st.range.slice(generic_src).expect("valid slice"),
                st.token.len,
                st.token.has_unicode_escape(),
            )
        })
        .collect();
    assert_eq!(
        std_non_trivia.last(),
        Some(&(TokenKind::Shr, r">\u003e", 7, true)),
        "standard lexer must emit a single Shr token after non-ASCII trivia"
    );

    let parser_non_trivia: Vec<_> = parser_token_details(generic_src)
        .into_iter()
        .filter(|(k, _, _, _)| !k.is_trivia())
        .collect();
    assert_eq!(
        &parser_non_trivia[parser_non_trivia.len() - 2..],
        &[
            (TokenKind::Gt, ">", 1, false),
            (TokenKind::Gt, r"\u003e", 6, true),
        ],
        "parser lexer must emit exact per-atom slices and escape flags after non-ASCII trivia"
    );

    // Malformed escape after `>` must remain malformed and never turn into a valid second `>`.
    let malformed = r">\u12";
    let malformed_tokens = tokenize_for_parser(malformed);
    assert_eq!(malformed_tokens[0].kind, TokenKind::Gt);
    assert_eq!(malformed_tokens[0].len, 1);
    assert!(!malformed_tokens[0].has_unicode_escape());
    assert!(!malformed_tokens[0].has_malformed_unicode_escape());
    assert!(
        malformed_tokens[1..]
            .iter()
            .any(|t| t.has_malformed_unicode_escape()),
        "malformed escape must stay flagged: {malformed_tokens:?}"
    );
    assert_eq!(
        malformed_tokens
            .iter()
            .filter(|t| t.kind == TokenKind::Gt)
            .count(),
        1
    );

    // Even backslashes (`\\u003e`) and translated backslash (`\u005cu003e`) are not `>` per JLS §3.3.
    for non_escape in [r">\\u003e", r">\u005cu003e"] {
        let details = parser_token_details(non_escape);
        assert_eq!(
            details
                .iter()
                .filter(|(k, _, _, _)| *k == TokenKind::Gt)
                .count(),
            1,
            "ineligible escape must not become Gt in {non_escape:?}: {details:?}"
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn proptest_arbitrary_utf8_is_lossless_and_never_panics(src in ".*") {
        assert_lossless(&src);
    }

    #[test]
    fn proptest_java_like_fragments_with_unicode_escapes(
        src in r#"[a-zA-Z0-9_ \t\r\n"'\(\)\{\}\[\];,\.\+\-\*/=<>!&\|\^~?:@\\u0-9a-fA-F🚀中]{0,256}"#
    ) {
        assert_lossless(&src);
    }
}
