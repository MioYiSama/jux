//! Comprehensive M1A formatter gate tests: golden formatting, Java 8–25 coverage,
//! zero-comment-loss accounting, `@formatter:off`, fault-tolerant `ERROR` preservation,
//! pure-syntax import sorting, modifier normalization, config resolution, and proptest.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use jux_fmt::{
    ConfigError, FormatOptions, FormatSession, ImportGroup, IndentStyle, LineEnding, StylePreset,
    format_source, format_source_checked,
};
use jux_syntax::{ParseMode, SyntaxElement, SyntaxKind, SyntaxNode, parse};
use proptest::prelude::*;
use tempfile::TempDir;

/// Formats `src`, verifies zero-comment-loss via `format_source_checked`, and verifies
/// strict idempotency `fmt(fmt(src)) == fmt(src)`.
fn format_and_verify_idempotent(src: &str, options: &FormatOptions) -> String {
    let first = format_source_checked(src, options)
        .unwrap_or_else(|e| panic!("first pass dropped comments: {e}\nSRC:\n{src}"));
    let second = format_source_checked(&first.output, options)
        .unwrap_or_else(|e| panic!("second pass dropped comments: {e}\nOUT:\n{}", first.output));
    assert_eq!(
        second.output, first.output,
        "formatter is NOT idempotent!\n--- FIRST PASS ---\n{}\n--- SECOND PASS ---\n{}",
        first.output, second.output
    );
    assert!(!second.changed, "second pass must report changed == false");
    first.output
}

#[test]
fn golden_google_style_unformatted_class_with_comments_imports_and_unicode() {
    let input = r#"// Copyright 2026 Acme Corp.

import java.util.List;
import static java.util.Collections.emptyList;
import java.io.IOException;
import com.acme.UnusedHelper;
import static java.lang.Math.max;

/**
* Computes greeting messages.
* Handles 中文 and 🚀 emoji!
*/
@Deprecated
static   public  final class   Greeter<T extends Comparable<T>&java.io.Serializable>  implements  Runnable{
private final   static int   MAX_LEN=42;
private   String   prefix="你好🚀";

/// Markdown Javadoc for `greet`.
///
/// - Preserves bullet lists!
@Override
final public   @SuppressWarnings("unchecked")  void   run( ){
// leading comment before if
if(prefix!=null){int x=max(1,2);System.out.println(prefix+x);}else{System.out.println(emptyList());}
}

public   List<String>   chain(List<String> items)throws IOException{
return items.stream().filter(s->s!=null&&!s.isEmpty()).map(String::trim).map(s->prefix+":"+s).toList();
}

void emptyWithComment(){
// intentionally left empty
}
}
"#;

    let expected = r#"// Copyright 2026 Acme Corp.

import static java.lang.Math.max;
import static java.util.Collections.emptyList;

import com.acme.UnusedHelper;
import java.io.IOException;
import java.util.List;

/**
 * Computes greeting messages.
 * Handles 中文 and 🚀 emoji!
 */
@Deprecated
public static final class Greeter<T extends Comparable<T> & java.io.Serializable>
    implements Runnable {
  private static final int MAX_LEN = 42;
  private String prefix = "你好🚀";

  /// Markdown Javadoc for `greet`.
  ///
  /// - Preserves bullet lists!
  @Override
  public final @SuppressWarnings("unchecked") void run() {
    // leading comment before if
    if (prefix != null) {
      int x = max(1, 2);
      System.out.println(prefix + x);
    } else {
      System.out.println(emptyList());
    }
  }

  public List<String> chain(List<String> items) throws IOException {
    return items.stream()
        .filter(s -> s != null && !s.isEmpty())
        .map(String::trim)
        .map(s -> prefix + ":" + s)
        .toList();
  }

  void emptyWithComment() {
    // intentionally left empty
  }
}
"#;

    let opts = FormatOptions::from_preset(StylePreset::Google);
    let out = format_and_verify_idempotent(input, &opts);
    assert_eq!(out, expected);
    // Explicitly assert unused import was NOT removed (M1A Non-Goal invariant).
    assert!(out.contains("import com.acme.UnusedHelper;"));
}

#[test]
fn presets_palantir_and_standard_apply_distinct_indents_and_import_orders() {
    let input = r"import static java.lang.Math.min;
import com.example.App;
import jakarta.inject.Inject;
import javax.sql.DataSource;
import java.util.Map;

public class Demo {
void work(){if(true){min(1,2);}}
}
";

    // Palantir: 4 spaces, non-static first then static.
    let palantir =
        format_and_verify_idempotent(input, &FormatOptions::from_preset(StylePreset::Palantir));
    assert_eq!(
        palantir,
        r"import com.example.App;
import jakarta.inject.Inject;
import java.util.Map;
import javax.sql.DataSource;

import static java.lang.Math.min;

public class Demo {
    void work() {
        if (true) {
            min(1, 2);
        }
    }
}
"
    );

    // Standard: 4 spaces, java -> javax -> jakarta -> * -> static.
    let standard =
        format_and_verify_idempotent(input, &FormatOptions::from_preset(StylePreset::Standard));
    assert_eq!(
        standard,
        r"import java.util.Map;

import javax.sql.DataSource;

import jakarta.inject.Inject;

import com.example.App;

import static java.lang.Math.min;

public class Demo {
    void work() {
        if (true) {
            min(1, 2);
        }
    }
}
"
    );
}

const JAVA_SYNTAX_FIXTURES: &[(&str, &str)] = &[
    (
        "java_17_records_sealed_switch",
        r#"package com.example.modern;

public sealed interface Shape permits Circle, Rect {
double area();
}

public record Circle(double radius) implements Shape {
public Circle{if(radius<0){throw new IllegalArgumentException("neg");}}
@Override public double area(){return Math.PI*radius*radius;}
}

public non-sealed class Rect implements Shape {
private final double w,h;
public Rect(double w,double h){this.w=w;this.h=h;}
@Override public double area(){return w*h;}
String label(Object o){
return switch(o){
case null,default->"other";
case Circle(double r) when r>10.0->{yield "big";}
case Circle c->"small";
case String s->s.trim();
};
}
}
"#,
    ),
    (
        "java_25_jep_456_467_511_513",
        r#"import module java.base;

/// # Modern Java 25 Class
///
/// Exercises JEP 511, 467, 456, 513, and primitive patterns.
public class Child extends Parent {
private final int v;
public Child(int raw,List<String> items){
if(raw<0){throw new IllegalArgumentException("bad");}
int c=raw*2;
this.v=c;
super(c);
for(var _:items){var _=c;}
}
int classify(Object x){
if(x instanceof int i){return i;}
return switch(x){
case int n when n>10->n;
case Point(int a,_)->a;
case _->0;
};
}
}
"#,
    ),
    (
        "java_25_jep_512_compact_source",
        r#"import module java.base;

String greeting="Hello, Java 25!";
record Point(int x,int y){}

/// Compact main method.
void main(){
var p=new Point(3,4);
IO.println(greeting+" "+p);
}
"#,
    ),
    (
        "java_9_module_info",
        r"import java.sql.Driver;

@Deprecated
open module com.example.app{
requires transitive java.logging;
requires static java.sql;
exports com.example.api to com.example.client,com.example.test;
opens com.example.internal;
uses Driver;
provides Driver with com.example.MyDriver,com.example.BackupDriver;
}
",
    ),
    (
        "enums_annotations_try_catch_labels",
        r#"public enum Color implements Runnable {
RED(1){@Override public void run(){}},
GREEN(2),;
private final int code;
Color(int code){this.code=code;}
@Override public void run(){
try(AutoCloseable r=()->{}){
outer:for(int i=0;i<10;i++){if(i==5)break outer;continue;}
}catch(IllegalArgumentException|IllegalStateException e){
assert e!=null:"msg";
throw e;
}finally{
System.out.println(code);
}
}
}

public @interface CustomAnn {
String value() default "ok";
int[] nums() default {1,2,3};
}
"#,
    ),
];

#[test]
fn java_8_through_25_syntax_formats_cleanly_and_idempotently() {
    for preset in [
        StylePreset::Google,
        StylePreset::Palantir,
        StylePreset::Standard,
    ] {
        let opts = FormatOptions::from_preset(preset);
        for &(name, src) in JAVA_SYNTAX_FIXTURES {
            let formatted = format_and_verify_idempotent(src, &opts);
            assert!(
                !formatted.is_empty(),
                "[{name} / {preset:?}] formatted output must not be empty"
            );
            // Re-parsing the formatted output must produce 0 syntax errors!
            let reparsed = jux_syntax::parse(&formatted, jux_syntax::ParseMode::Full);
            assert!(
                reparsed.errors().is_empty(),
                "[{name} / {preset:?}] formatted output has syntax errors: {:?}\n{formatted}",
                reparsed.errors()
            );
        }
    }
}

#[test]
fn all_comment_positions_are_preserved_with_zero_loss() {
    let src = r"// file header line 1
// file header line 2

/* block before package */
package com.example.comments; // trailing on package

import java.util.List; // trailing on import
// leading on class
public class CommentTorture {
  // leading field comment
  int a = 1; // trailing field comment
  /* inline */ int b = /* mid */ 2 /* end */;

  void method(
      // param a comment
      int a, // trailing comma comment
      /* inline param */ int b
  ) {
    // before empty block
    if (a > 0) {
      // dangling inside if
    }
    int[] arr = {
      // dangling inside array
    };
    int[] nums = {
      1, // one
      2, // two
      // trailing inside non-empty array
    };
    // trailing comment inside method body
  }

  class EmptyClass {
    // dangling inside empty class
  }

  enum EmptyEnum {
    // dangling inside empty enum
  }
  // dangling inside outer class
}
// trailing comment at EOF
";

    let opts = FormatOptions::from_preset(StylePreset::Google);
    let formatted = format_and_verify_idempotent(src, &opts);

    // Every single unique comment marker must appear verbatim in formatted output!
    for marker in [
        "file header line 1",
        "file header line 2",
        "block before package",
        "trailing on package",
        "trailing on import",
        "leading on class",
        "leading field comment",
        "trailing field comment",
        "/* inline */",
        "/* mid */",
        "/* end */",
        "param a comment",
        "trailing comma comment",
        "/* inline param */",
        "before empty block",
        "dangling inside if",
        "dangling inside array",
        "// one",
        "// two",
        "trailing inside non-empty array",
        "trailing comment inside method body",
        "dangling inside empty class",
        "dangling inside empty enum",
        "dangling inside outer class",
        "trailing comment at EOF",
    ] {
        assert!(
            formatted.contains(marker),
            "missing comment marker `{marker}` in:\n{formatted}"
        );
    }
}

#[test]
fn formatter_off_on_protection_zones_stay_verbatim_and_idempotent() {
    let src = r"public class Matrix {
  int   before=1;
  // @formatter:off
  int   rawA=   10;
  int   rawB =      20;
  // @formatter:on
  int   after=2;

  void build() {
    int   x=1;
    // @formatter:off
    int[][] m = {
      {1,   0,   0},
      {0,   1,   0},
      {0,   0,   1},
    };
    // @formatter:on
    int   y=2;
  }
}
";

    let opts = FormatOptions::from_preset(StylePreset::Google);
    let formatted = format_and_verify_idempotent(src, &opts);

    // Outside protection zones: formatted!
    assert!(formatted.contains("  int before = 1;"));
    assert!(formatted.contains("  int after = 2;"));
    assert!(formatted.contains("    int x = 1;"));
    assert!(formatted.contains("    int y = 2;"));

    // Inside protection zones: preserved verbatim!
    assert!(formatted.contains("int   rawA=   10;"));
    assert!(formatted.contains("int   rawB =      20;"));
    assert!(formatted.contains("{1,   0,   0},"));
    assert!(formatted.contains("{0,   1,   0},"));
    assert!(formatted.contains("{0,   0,   1},"));
}

#[derive(Debug, Clone, Copy)]
struct ProtectedBoundaryCase {
    name: &'static str,
    src: &'static str,
    protected_slice: &'static str,
    closed: bool,
    expected_formatted_siblings: &'static [&'static str],
    expected_once_fragments: &'static [&'static str],
    expected_classes: usize,
    expected_fields: usize,
    expected_methods: usize,
}

fn non_trivia_tokens(node: &jux_syntax::SyntaxNode) -> Vec<String> {
    node.descendants_with_tokens()
        .filter_map(|elem| match elem {
            jux_syntax::SyntaxElement::Token(tok) if tok.kind() != jux_syntax::SyntaxKind::Eof => {
                Some(tok.text().to_owned())
            }
            _ => None,
        })
        .collect()
}

fn assert_protected_boundary_cases(cases: &[ProtectedBoundaryCase]) {
    let opts = FormatOptions::from_preset(StylePreset::Google);

    for case in cases {
        assert!(
            case.src.contains(case.protected_slice),
            "[{}] test fixture bug: src does not contain expected protected_slice",
            case.name
        );

        let original_parsed = jux_syntax::parse(case.src, jux_syntax::ParseMode::Full);
        assert!(
            original_parsed.errors().is_empty(),
            "[{}] test fixture must be valid Java: {:?}",
            case.name,
            original_parsed.errors()
        );
        let original_tokens = non_trivia_tokens(&original_parsed.syntax());

        let formatted = format_and_verify_idempotent(case.src, &opts);

        assert_eq!(
            formatted.matches(case.protected_slice).count(),
            1,
            "[{}] protected slice must appear exactly once:\n--- EXPECTED SLICE ---\n{}\n--- OUTPUT ---\n{}",
            case.name,
            case.protected_slice,
            formatted
        );
        assert_eq!(
            formatted.matches("@formatter:off").count(),
            1,
            "[{}] @formatter:off marker must appear exactly once:\n{formatted}",
            case.name
        );
        if case.closed {
            assert!(case.protected_slice.contains("@formatter:off"));
            assert!(case.protected_slice.contains("@formatter:on"));
            assert_eq!(
                formatted.matches("@formatter:on").count(),
                1,
                "[{}] @formatter:on marker must appear exactly once:\n{formatted}",
                case.name
            );
        }

        for sibling in case.expected_formatted_siblings {
            assert!(
                formatted.contains(sibling),
                "[{}] outside sibling was not formatted as expected `{sibling}`:\n{formatted}",
                case.name
            );
        }

        for fragment in case.expected_once_fragments {
            assert_eq!(
                formatted.matches(fragment).count(),
                1,
                "[{}] expected fragment `{fragment}` exactly once:\n{formatted}",
                case.name
            );
        }

        let reparsed = jux_syntax::parse(&formatted, jux_syntax::ParseMode::Full);
        assert!(
            reparsed.errors().is_empty(),
            "[{}] reparsed formatted output has syntax errors: {:?}\n{formatted}",
            case.name,
            reparsed.errors()
        );

        let root = reparsed.syntax();
        let classes = root
            .descendants()
            .filter(|n| n.kind() == jux_syntax::SyntaxKind::ClassDecl)
            .count();
        let fields = root
            .descendants()
            .filter(|n| n.kind() == jux_syntax::SyntaxKind::FieldDecl)
            .count();
        let methods = root
            .descendants()
            .filter(|n| n.kind() == jux_syntax::SyntaxKind::MethodDecl)
            .count();
        assert_eq!(
            classes, case.expected_classes,
            "[{}] class count mismatch:\n{formatted}",
            case.name
        );
        assert_eq!(
            fields, case.expected_fields,
            "[{}] field count mismatch:\n{formatted}",
            case.name
        );
        assert_eq!(
            methods, case.expected_methods,
            "[{}] method count mismatch:\n{formatted}",
            case.name
        );
        assert_eq!(
            non_trivia_tokens(&root),
            original_tokens,
            "[{}] non-trivia token stream changed (dropped or duplicated tokens!):\n{formatted}",
            case.name
        );
    }
}

const PROTECTED_BOUNDARY_CASES: &[ProtectedBoundaryCase] = &[
    ProtectedBoundaryCase {
        name: "a_split_field_declaration",
        src: concat!(
            "public class SplitField {\n",
            "  int   before=0;\n",
            "  // leading note before off\n",
            "  // @formatter:off\n",
            "  int   x   =\n",
            "  // @formatter:on\n",
            "      1; // trailing note after field\n",
            "  int   after=2;\n",
            "}\n",
        ),
        protected_slice: "// @formatter:off\n  int   x   =\n  // @formatter:on",
        closed: true,
        expected_formatted_siblings: &["  int before = 0;", "  int after = 2;"],
        expected_once_fragments: &[
            "// leading note before off",
            "1;",
            "// trailing note after field",
        ],
        expected_classes: 1,
        expected_fields: 3,
        expected_methods: 0,
    },
    ProtectedBoundaryCase {
        name: "b_top_level_class_cross_boundary",
        src: concat!(
            "package   com.example;\n",
            "\n",
            "// @formatter:off\n",
            "public   class   TopCross {\n",
            "  int   raw=   1;\n",
            "  // @formatter:on\n",
            "  int   inside=2;\n",
            "  int   value(){return   42;}\n",
            "}\n",
            "\n",
            "class   Sibling{int   z=3;}\n",
        ),
        protected_slice: concat!(
            "// @formatter:off\n",
            "public   class   TopCross {\n",
            "  int   raw=   1;\n",
            "  // @formatter:on",
        ),
        closed: true,
        expected_formatted_siblings: &["package com.example;", "class Sibling {\n  int z = 3;\n}"],
        expected_once_fragments: &["inside", "value", "42"],
        expected_classes: 2,
        expected_fields: 3,
        expected_methods: 1,
    },
    ProtectedBoundaryCase {
        name: "c_member_to_next_member_crlf_unicode",
        src: concat!(
            "public class MultiMember {\r\n",
            "  int   before=1;\r\n",
            "  // 前导中文注释\r\n",
            "  // @formatter:off\r\n",
            "  int   first=   10;\r\n",
            "  int   second   =\r\n",
            "  // 保护结束 🚀 @formatter:on\r\n",
            "      20; // 尾随中文注释\r\n",
            "  int   after=30;\r\n",
            "}\r\n",
        ),
        protected_slice: concat!(
            "// @formatter:off\r\n",
            "  int   first=   10;\r\n",
            "  int   second   =\r\n",
            "  // 保护结束 🚀 @formatter:on",
        ),
        closed: true,
        expected_formatted_siblings: &["  int before = 1;\r\n", "  int after = 30;\r\n"],
        expected_once_fragments: &["// 前导中文注释", "second", "20;", "// 尾随中文注释"],
        expected_classes: 1,
        expected_fields: 4,
        expected_methods: 0,
    },
    ProtectedBoundaryCase {
        name: "d_multi_complete_siblings",
        src: concat!(
            "public class MultiSibling {\n",
            "  int   before=0;\n",
            "  // @formatter:off\n",
            "  int   a=   1;\n",
            "  int   b=   2;\n",
            "  void   keepRaw(){int   k=   3;}\n",
            "  // @formatter:on\n",
            "  int   after=4;\n",
            "}\n",
        ),
        protected_slice: concat!(
            "// @formatter:off\n",
            "  int   a=   1;\n",
            "  int   b=   2;\n",
            "  void   keepRaw(){int   k=   3;}\n",
            "  // @formatter:on",
        ),
        closed: true,
        expected_formatted_siblings: &["  int before = 0;", "  int after = 4;"],
        expected_once_fragments: &["keepRaw", "int   a=   1;", "int   b=   2;"],
        expected_classes: 1,
        expected_fields: 4,
        expected_methods: 1,
    },
    ProtectedBoundaryCase {
        name: "e1_unclosed_to_eof_top_level",
        src: concat!(
            "class   Before{int   a=1;}\n",
            "\n",
            "// @formatter:off\n",
            "class   UnclosedTop {\n",
            "  int   raw=   9;\n",
            "  int   calc(){return   7;}\n",
            "}\n",
        ),
        protected_slice: concat!(
            "// @formatter:off\n",
            "class   UnclosedTop {\n",
            "  int   raw=   9;\n",
            "  int   calc(){return   7;}\n",
            "}",
        ),
        closed: false,
        expected_formatted_siblings: &["class Before {\n  int a = 1;\n}"],
        expected_once_fragments: &["UnclosedTop", "calc", "7"],
        expected_classes: 2,
        expected_fields: 2,
        expected_methods: 1,
    },
    ProtectedBoundaryCase {
        name: "e2_unclosed_to_eof_inside_class_body",
        src: concat!(
            "public class UnclosedMember {\n",
            "  int   before=1;\n",
            "  // @formatter:off\n",
            "  int   raw=   2;\n",
            "  int   tail(){return   3;}\n",
            "}\n",
        ),
        protected_slice: concat!(
            "// @formatter:off\n",
            "  int   raw=   2;\n",
            "  int   tail(){return   3;}\n",
            "}",
        ),
        closed: false,
        expected_formatted_siblings: &["  int before = 1;"],
        expected_once_fragments: &["tail", "3"],
        expected_classes: 1,
        expected_fields: 2,
        expected_methods: 1,
    },
    ProtectedBoundaryCase {
        name: "f_statement_split_inside_method",
        src: concat!(
            "public class StmtSplit {\n",
            "  void run() {\n",
            "    int   before=1;\n",
            "    // @formatter:off\n",
            "    int   x   =\n",
            "    // @formatter:on\n",
            "        2;\n",
            "    int   after=3;\n",
            "  }\n",
            "}\n",
        ),
        protected_slice: "// @formatter:off\n    int   x   =\n    // @formatter:on",
        closed: true,
        expected_formatted_siblings: &["    int before = 1;", "    int after = 3;"],
        expected_once_fragments: &["2;"],
        expected_classes: 1,
        expected_fields: 0,
        expected_methods: 1,
    },
    ProtectedBoundaryCase {
        name: "g_cross_nested_methods_lifted_to_class_body",
        src: concat!(
            "public class CrossMethods {\n",
            "  int   before=1;\n",
            "  void   a() {\n",
            "    int   a0=0;\n",
            "    // @formatter:off\n",
            "    int   a1=   1;\n",
            "  }\n",
            "  void   b() {\n",
            "    int   b0=   2;\n",
            "    // @formatter:on\n",
            "    int   b1=3;\n",
            "  }\n",
            "  int   after=4;\n",
            "}\n",
        ),
        protected_slice: concat!(
            "// @formatter:off\n",
            "    int   a1=   1;\n",
            "  }\n",
            "  void   b() {\n",
            "    int   b0=   2;\n",
            "    // @formatter:on",
        ),
        closed: true,
        expected_formatted_siblings: &["  int before = 1;", "  int after = 4;"],
        expected_once_fragments: &["a0", "b1"],
        expected_classes: 1,
        expected_fields: 2,
        expected_methods: 2,
    },
    ProtectedBoundaryCase {
        name: "h_unclosed_to_eof_inside_method_block",
        src: concat!(
            "public class UnclosedBlock {\n",
            "  int   before=1;\n",
            "  void   run() {\n",
            "    int   x=2;\n",
            "    // @formatter:off\n",
            "    int   raw=   3;\n",
            "  }\n",
            "  int   tail=4;\n",
            "}\n",
        ),
        protected_slice: concat!(
            "// @formatter:off\n",
            "    int   raw=   3;\n",
            "  }\n",
            "  int   tail=4;\n",
            "}",
        ),
        closed: false,
        expected_formatted_siblings: &["  int before = 1;"],
        expected_once_fragments: &["tail", "4"],
        expected_classes: 1,
        expected_fields: 2,
        expected_methods: 1,
    },
];

#[test]
fn protected_boundary_crossing_preserves_every_fragment_once() {
    assert_protected_boundary_cases(PROTECTED_BOUNDARY_CASES);
}

const PROTECTED_EOF_CASES: &[(&str, &str, &str, &str)] = &[
    (
        "top",
        "class   Before{int   a=1;}\n",
        "// @formatter:off\nclass   Raw{int   x=2;}",
        "class Before {",
    ),
    (
        "class",
        "class Example {\nint   before=1;\n",
        "// @formatter:off\nint   raw=2;\n}",
        "int before = 1;",
    ),
    (
        "method",
        "class Example {\nvoid method(){\nint   before=1;\n",
        "// @formatter:off\nint   raw=2;\n}\n}",
        "int before = 1;",
    ),
    (
        "comment",
        "class   Before{int   a=1;}\n",
        "// @formatter:off\n// raw comment",
        "class Before {",
    ),
    (
        "only_comments",
        "",
        "// @formatter:off\r\n// raw comment",
        "",
    ),
    (
        "first_member",
        "class Example {\n",
        "// @formatter:off\nint   raw=2;\n}",
        "class Example {",
    ),
    (
        "first_statement",
        "class Example {void method(){\n",
        "// @formatter:off\nint   raw=2;\n}}",
        "void method() {",
    ),
    (
        "nested_if",
        "class Example {void method(){if(true){int   before=1;\n",
        "// @formatter:off\nint   raw=2;\n}}}",
        "int before = 1;",
    ),
    (
        "closing_brace",
        "class Example {void method(){int   before=1;\n// preceding comment\n",
        "// @formatter:off\n}}",
        "// preceding comment",
    ),
    (
        "inline",
        "class Example {int   before=1; ",
        "// @formatter:off\nint   raw=2;\n}",
        "int before = 1;",
    ),
];

#[test]
#[expect(
    clippy::print_stdout,
    reason = "show the EOF byte matrix for policy verification"
)]
fn protected_eof_contract() {
    let endings = [
        ("none", ""),
        ("lf", "\n"),
        ("crlf", "\r\n"),
        ("cr", "\r"),
        ("two_lf", "\n\n"),
        ("space_tab", " \t"),
    ];
    let modes = [
        ("lf", LineEnding::Lf),
        ("crlf", LineEnding::Crlf),
        ("auto", LineEnding::Auto),
    ];
    for &(case, prefix, protected, formatted_prefix) in PROTECTED_EOF_CASES {
        for (ending, tail) in endings {
            let src = format!("{prefix}{protected}{tail}");
            let input = &src[src.find("// @formatter:off").expect("fixture has marker")..];
            for (mode, line_ending) in modes {
                let mut opts = FormatOptions::from_preset(StylePreset::Google);
                opts.line_ending = line_ending;
                let first = format_source_checked(&src, &opts)
                    .expect("comments preserved")
                    .output;
                let second = format_source_checked(&first, &opts)
                    .expect("comments preserved again")
                    .output;
                let output = first.find("// @formatter:off").map(|i| &first[i..]);
                println!(
                    "case={case} ending={ending} mode={mode} input={input:?} output={output:?}"
                );
                assert_eq!(output, Some(input), "{case} {ending} {mode}");
                assert_eq!(first, second, "idempotency: {case} {ending} {mode}");
                assert_eq!(
                    first.matches("@formatter:off").count(),
                    1,
                    "{case} {ending} {mode}"
                );
                assert!(
                    first.contains(formatted_prefix),
                    "prefix: {case} {ending} {mode}"
                );
            }
        }
    }
    for line_ending in [LineEnding::Lf, LineEnding::Crlf, LineEnding::Auto] {
        let mut opts = FormatOptions::from_preset(StylePreset::Google);
        opts.line_ending = line_ending;
        let src = "class Example {\nint   before=1;\n// @formatter:off\nint   raw=2;\n// @formatter:on\nint   after=3;\n}";
        let output = format_and_verify_idempotent(src, &opts);
        assert!(output.contains("int after = 3;"));
        assert_eq!(output.matches("@formatter:off").count(), 1);
        assert!(output.ends_with(opts.line_ending.resolve(src)));
    }
}

#[test]
fn protected_eof_absorbed_after_closed_cross_boundary_region() {
    let src = concat!(
        "class A {\nint   before=0;\nvoid f(){\n",
        "// @formatter:off\nint  a=1;\n}\nvoid g(){\n",
        "// @formatter:on\nint  b=2;\n",
        "// @formatter:off\nint  c=3;\n}\n} \t",
    );
    let opts = FormatOptions::from_preset(StylePreset::Google);
    let first = format_source_checked(src, &opts)
        .expect("comments preserved")
        .output;
    let second = format_source_checked(&first, &opts)
        .expect("comments preserved again")
        .output;
    let input_tail = &src[src.rfind("// @formatter:off").expect("last marker")..];
    let output_tail = &first[first
        .rfind("// @formatter:off")
        .expect("last marker preserved")..];
    assert_eq!(output_tail, input_tail);
    assert_eq!(first, second);
    assert_eq!(first.matches("@formatter:off").count(), 2);
    assert_eq!(first.matches("@formatter:on").count(), 1);
    assert!(first.contains("int before = 0;"));
}

const PROTECTED_BOUNDARY_EDGE_CASES: &[ProtectedBoundaryCase] = &[
    ProtectedBoundaryCase {
        name: "comment_only_protected_before_field",
        src: concat!(
            "public class CommentOnly {\n",
            "  int   before=0;\n",
            "  // @formatter:off\n",
            "  // raw   comment   spacing\n",
            "  // @formatter:on\n",
            "  int   after=1;\n",
            "}\n",
        ),
        protected_slice: "// @formatter:off\n  // raw   comment   spacing\n  // @formatter:on",
        closed: true,
        expected_formatted_siblings: &["  int before = 0;", "  int after = 1;"],
        expected_once_fragments: &["// raw   comment   spacing"],
        expected_classes: 1,
        expected_fields: 2,
        expected_methods: 0,
    },
    ProtectedBoundaryCase {
        name: "unclosed_inside_class_followed_by_sibling_class",
        src: concat!(
            "class   First{int   a=1;}\n",
            "\n",
            "class   Middle {\n",
            "  int   m1=2;\n",
            "  // @formatter:off\n",
            "  int   m2=   3;\n",
            "}\n",
            "\n",
            "class   Last {\n",
            "  int   z=   4;\n",
            "}\n",
        ),
        protected_slice: concat!(
            "// @formatter:off\n",
            "  int   m2=   3;\n",
            "}\n",
            "\n",
            "class   Last {\n",
            "  int   z=   4;\n",
            "}",
        ),
        closed: false,
        expected_formatted_siblings: &["class First {\n  int a = 1;\n}"],
        expected_once_fragments: &["Middle", "Last", "m2", "4"],
        expected_classes: 3,
        expected_fields: 4,
        expected_methods: 0,
    },
    ProtectedBoundaryCase {
        name: "jep512_compact_source_unclosed_in_main_block",
        src: concat!(
            "int   before=1;\n",
            "\n",
            "void   main() {\n",
            "  int   x=2;\n",
            "  // @formatter:off\n",
            "  int   raw=   3;\n",
            "}\n",
        ),
        protected_slice: "// @formatter:off\n  int   raw=   3;\n}",
        closed: false,
        expected_formatted_siblings: &["int before = 1;"],
        expected_once_fragments: &["main", "raw", "3"],
        expected_classes: 0,
        expected_fields: 1,
        expected_methods: 1,
    },
    ProtectedBoundaryCase {
        name: "if_block_escaping_to_next_statement",
        src: concat!(
            "public class IfEscape {\n",
            "  void run(boolean flag) {\n",
            "    int   before=1;\n",
            "    if (flag) {\n",
            "      // @formatter:off\n",
            "      int   a=   2;\n",
            "    }\n",
            "    int   b=   3;\n",
            "    // @formatter:on\n",
            "    int   after=4;\n",
            "  }\n",
            "}\n",
        ),
        protected_slice: concat!(
            "// @formatter:off\n",
            "      int   a=   2;\n",
            "    }\n",
            "    int   b=   3;\n",
            "    // @formatter:on",
        ),
        closed: true,
        expected_formatted_siblings: &["    int before = 1;", "    int after = 4;"],
        expected_once_fragments: &["if (flag)", "int   b=   3;"],
        expected_classes: 1,
        expected_fields: 0,
        expected_methods: 1,
    },
    ProtectedBoundaryCase {
        name: "trailing_off_comment_on_field",
        src: concat!(
            "public class TrailingOff {\n",
            "  int   before=0;\n",
            "  int   a=1; // @formatter:off\n",
            "  int   b=   2;\n",
            "  // @formatter:on\n",
            "  int   after=3;\n",
            "}\n",
        ),
        protected_slice: "// @formatter:off\n  int   b=   2;\n  // @formatter:on",
        closed: true,
        expected_formatted_siblings: &["  int before = 0;", "  int after = 3;"],
        expected_once_fragments: &["int   a=1;", "int   b=   2;"],
        expected_classes: 1,
        expected_fields: 4,
        expected_methods: 0,
    },
    ProtectedBoundaryCase {
        name: "unclosed_inside_enum_members",
        src: concat!(
            "public enum Status {\n",
            "  OK,\n",
            "  ERR;\n",
            "\n",
            "  int   before=1;\n",
            "  // @formatter:off\n",
            "  int   raw=   2;\n",
            "}\n",
        ),
        protected_slice: "// @formatter:off\n  int   raw=   2;\n}",
        closed: false,
        expected_formatted_siblings: &["  int before = 1;"],
        expected_once_fragments: &["OK", "ERR", "raw"],
        expected_classes: 0,
        expected_fields: 2,
        expected_methods: 0,
    },
];

#[test]
fn protected_boundary_edge_cases_comment_only_chained_compact_and_enum() {
    assert_protected_boundary_cases(PROTECTED_BOUNDARY_EDGE_CASES);

    let opts = FormatOptions::from_preset(StylePreset::Google);
    // Chained regions: a split field whose trailing trivia starts a second protected zone.
    let chained = concat!(
        "public class Chained {\n",
        "  int   before=0;\n",
        "  // @formatter:off\n",
        "  int   x   =\n",
        "  // @formatter:on\n",
        "      1; // @formatter:off\n",
        "  int   y=   2;\n",
        "  // @formatter:on\n",
        "  int   after=3;\n",
        "}\n",
    );
    let chained_orig =
        non_trivia_tokens(&jux_syntax::parse(chained, jux_syntax::ParseMode::Full).syntax());
    let chained_out = format_and_verify_idempotent(chained, &opts);
    assert!(chained_out.contains("  int before = 0;"));
    assert!(chained_out.contains("  int after = 3;"));
    assert_eq!(chained_out.matches("@formatter:off").count(), 2);
    assert_eq!(chained_out.matches("@formatter:on").count(), 2);
    assert_eq!(
        chained_out
            .matches("// @formatter:off\n  int   x   =\n  // @formatter:on")
            .count(),
        1
    );
    assert_eq!(
        chained_out
            .matches("// @formatter:off\n  int   y=   2;\n  // @formatter:on")
            .count(),
        1
    );
    let chained_reparsed = jux_syntax::parse(&chained_out, jux_syntax::ParseMode::Full);
    assert!(
        chained_reparsed.errors().is_empty(),
        "chained reparsed errors: {:?}\n{chained_out}",
        chained_reparsed.errors()
    );
    assert_eq!(non_trivia_tokens(&chained_reparsed.syntax()), chained_orig);
}

#[test]
fn error_nodes_are_preserved_verbatim_while_valid_siblings_format() {
    let broken = r"public class Partial {
  public   void   beforeError(int   x){return;}

  // comment before broken member
  public   void   brokenMethod(int   a, ) { int bad = @@@; }

  public   int   afterError(int   a,int   b){
  return   a+b;
  }
}
";

    let opts = FormatOptions::from_preset(StylePreset::Google);
    let res = format_source_checked(broken, &opts).expect("zero comment loss on broken code");
    assert!(
        res.syntax_error_count > 0,
        "fixture must contain real syntax errors"
    );
    assert!(res.output.contains("public void beforeError(int x) {"));
    assert!(res.output.contains("public int afterError(int a, int b) {"));
    assert!(res.output.contains("return a + b;"));
    assert!(res.output.contains("// comment before broken member"));
    assert!(res.output.contains("@@@"));

    // Idempotent even with syntax errors!
    let second = format_source_checked(&res.output, &opts).expect("second pass comment check");
    assert_eq!(second.output, res.output);

    // Severely unclosed braces must also never panic, never drop comments, and stay idempotent.
    let unclosed = "public class Unclosed {\n  // keep me\n  void f(int a, ) {{{ @@@\n";
    let u1 = format_source_checked(unclosed, &opts).expect("unclosed comment check");
    let u2 = format_source_checked(&u1.output, &opts).expect("unclosed second pass");
    assert_eq!(u1.output, u2.output);
    assert!(u1.output.contains("// keep me"));
}

#[test]
fn config_resolution_respects_jux_toml_and_editorconfig_precedence() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();
    let sub = root.join("src/main/java/com/acme");
    fs::create_dir_all(&sub).expect("create dirs");

    // Root `.editorconfig` sets indent_size = 4, max_line_length = 88, end_of_line = crlf.
    fs::write(
        root.join(".editorconfig"),
        "root = true\n\n[*.java]\nindent_style = space\nindent_size = 4\nmax_line_length = 88\nend_of_line = crlf\n",
    )
    .expect("write .editorconfig");

    let file = sub.join("App.java");
    fs::write(&file, "class App {}\n").expect("write java");

    let opts_ec = FormatOptions::resolve_for_path(&file).expect("resolve from .editorconfig");
    assert_eq!(opts_ec.indent_style, IndentStyle::Spaces);
    assert_eq!(opts_ec.indent_width, 4);
    assert_eq!(opts_ec.line_width, 88);
    assert_eq!(opts_ec.line_ending, LineEnding::Crlf);

    // Adding `jux.toml` overrides `.editorconfig` for explicitly specified keys, while
    // keeping `.editorconfig` values for unspecified keys!
    fs::write(
        root.join("jux.toml"),
        r#"[fmt]
style = "palantir"
line-width = 110
import-order = ["java", "*", "static"]
"#,
    )
    .expect("write jux.toml");

    let opts_both = FormatOptions::resolve_for_path(&file).expect("resolve with jux.toml");
    assert_eq!(opts_both.style, StylePreset::Palantir);
    assert_eq!(opts_both.line_width, 110);
    assert_eq!(opts_both.indent_width, 4);
    assert_eq!(opts_both.line_ending, LineEnding::Crlf);
    assert_eq!(
        opts_both.import_order,
        vec![
            ImportGroup::Prefix("java".to_owned()),
            ImportGroup::Wildcard,
            ImportGroup::Static,
        ]
    );

    // Direct TOML parsing helper check
    let direct = FormatOptions::from_jux_toml_str(
        "[fmt]\nstyle = \"standard\"\nindent-width = 2\n",
        Path::new("jux.toml"),
    )
    .expect("parse jux.toml");
    assert_eq!(direct.style, StylePreset::Standard);
    assert_eq!(direct.indent_width, 2);
    assert_eq!(direct.continuation_indent_width, 4);
}

#[test]
fn config_accepts_all_supported_fmt_keys_and_rejects_unknown_keys() {
    let all_supported = r#"[fmt]
style = "standard"
line-width = 90
indent-width = 3
continuation-indent-width = 5
indent-style = "tabs"
line-ending = "lf"
import-order = ["java", "*", "static"]
"#;
    let opts = FormatOptions::from_jux_toml_str(all_supported, Path::new("jux.toml"))
        .expect("all documented [fmt] keys must be accepted");
    assert_eq!(opts.style, StylePreset::Standard);
    assert_eq!(opts.line_width, 90);
    assert_eq!(opts.indent_width, 3);
    assert_eq!(opts.continuation_indent_width, 5);
    assert_eq!(opts.indent_style, IndentStyle::Tabs);
    assert_eq!(opts.line_ending, LineEnding::Lf);
    assert_eq!(
        opts.import_order,
        vec![
            ImportGroup::Prefix("java".to_owned()),
            ImportGroup::Wildcard,
            ImportGroup::Static,
        ]
    );

    // Unknown keys are rejected instead of silently ignored, and underscore spellings
    // of supported options suggest the kebab-case key.
    for (text, key, suggestion) in [
        ("[fmt]\nline_width = 90\n", "line_width", "line-width"),
        ("[fmt]\nindent_width = 2\n", "indent_width", "indent-width"),
    ] {
        let msg = FormatOptions::from_jux_toml_str(text, Path::new("jux.toml"))
            .expect_err("unknown [fmt] keys must be rejected")
            .to_string();
        assert!(
            msg.contains(&format!("unknown formatting option `{key}`")),
            "{text}: {msg}"
        );
        assert!(
            msg.contains(&format!("did you mean `{suggestion}`?")),
            "{text}: {msg}"
        );
    }

    let unknown =
        FormatOptions::from_jux_toml_str("[fmt]\nindentation = 2\n", Path::new("jux.toml"))
            .expect_err("unknown [fmt] keys must be rejected")
            .to_string();
    assert!(
        unknown.contains("unknown formatting option `indentation`"),
        "{unknown}"
    );
    assert!(unknown.contains("expected one of"), "{unknown}");
    assert!(unknown.contains("line-width"), "{unknown}");

    // Unrelated top-level tables in a standalone config are not rejected.
    let standalone = FormatOptions::from_jux_toml_str(
        "[other]\nvalue = 42\n[fmt]\nline-width = 101\n",
        Path::new("jux.toml"),
    )
    .expect("unrelated top-level tables must remain opaque");
    assert_eq!(standalone.line_width, 101);
}

#[test]
fn config_rejects_workspace_fmt_with_manifest_hint_in_parser_and_resolve() {
    let workspace_fmt = "[workspace]\nmembers = [\"app\"]\n[workspace.fmt]\nline-width = 80\n";
    let workspace_msg = FormatOptions::from_jux_toml_str(workspace_fmt, Path::new("jux.toml"))
        .expect_err("[workspace.fmt] must be rejected")
        .to_string();
    assert_eq!(
        workspace_msg,
        "workspace.fmt: unknown manifest key\nhint: use top-level [fmt] or .editorconfig"
    );

    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();
    let sub = root.join("module/src");
    fs::create_dir_all(&sub).expect("create module/src");
    let file = sub.join("App.java");
    fs::write(&file, "class App {}\n").expect("write App.java");

    fs::write(root.join("jux.toml"), "[fmt]\nline_width = 88\n").expect("write unknown key");
    let resolve_msg = FormatOptions::resolve_for_path(&file)
        .expect_err("resolve_for_path must reject unknown [fmt] keys")
        .to_string();
    assert!(
        resolve_msg.contains("did you mean `line-width`?"),
        "{resolve_msg}"
    );

    fs::write(root.join("jux.toml"), workspace_fmt).expect("write workspace fmt");
    let resolve_workspace_msg = FormatOptions::resolve_for_path(&file)
        .expect_err("resolve_for_path must reject [workspace.fmt]")
        .to_string();
    assert_eq!(
        resolve_workspace_msg,
        "workspace.fmt: unknown manifest key\nhint: use top-level [fmt] or .editorconfig"
    );

    // A workspace root manifest still rejects `[workspace.fmt]` when a nested module has
    // its own nearer `jux.toml`.
    fs::write(root.join("module/jux.toml"), "[fmt]\nline-width = 77\n")
        .expect("write module config");
    let nested_msg = FormatOptions::resolve_for_path(&file)
        .expect_err("ancestor [workspace.fmt] must be rejected")
        .to_string();
    assert_eq!(nested_msg, resolve_workspace_msg);
}

#[test]
fn config_resolution_handles_virtual_paths_directories_and_empty_path_error() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();
    let sub = root.join("module/src");
    fs::create_dir_all(&sub).expect("create module/src");

    fs::write(
        root.join(".editorconfig"),
        "root = true\n\n[*.java]\nindent_style = space\nindent_size = 4\nend_of_line = crlf\n",
    )
    .expect("write .editorconfig");
    fs::write(
        root.join("jux.toml"),
        "[fmt]\nimport-order = [\"java\", \"*\", \"static\"]\n",
    )
    .expect("write jux.toml");

    let existing_file = sub.join("Existing.java");
    fs::write(&existing_file, "class Existing {}\n").expect("write Existing.java");
    let expected = FormatOptions::resolve_for_path(&existing_file).expect("resolve existing file");

    // Directory target resolves the same ancestor config as a file inside it.
    let from_dir = FormatOptions::resolve_for_path(&sub).expect("resolve directory");
    assert_eq!(from_dir, expected);

    // Non-existent nested virtual path resolves the same ancestor config without creating anything.
    let virtual_file = sub.join("nonexistent_pkg/New.java");
    assert!(!virtual_file.exists());
    let from_virtual = FormatOptions::resolve_for_path(&virtual_file).expect("resolve virtual");
    assert_eq!(from_virtual, expected);
    assert!(!virtual_file.exists());
    assert!(!virtual_file.parent().expect("parent").exists());

    // Empty path cannot be made absolute and maps to `ConfigError::Io`.
    let empty_err = FormatOptions::resolve_for_path(Path::new(""))
        .expect_err("empty path must fail with ConfigError::Io");
    match empty_err {
        ConfigError::Io { path, .. } => assert_eq!(path, Path::new("")),
        other => panic!("expected ConfigError::Io for empty path, got {other:?}"),
    }
}

#[test]
fn format_session_reuses_bump_arena_across_many_files() {
    let mut session = FormatSession::new();
    let opts = FormatOptions::default();
    for i in 0..50 {
        let src = format!("public class C{i} {{ int x = {i}; // c{i}\n }}\n");
        let r1 = session.format(&src, &opts);
        let r2 = session.format(&r1.output, &opts);
        assert_eq!(r1.output, r2.output);
        assert!(!r2.changed);
        assert_eq!(r1.comment_count, 1);
    }
}

#[test]
fn deep_nesting_and_full_java_8_disambiguation_showcase_stay_linear_and_idempotent() {
    // 1. 400-level nested parens must not overflow stack or go quadratic.
    let mut deep = String::from("class Deep { int x = ");
    for _ in 0..400 {
        deep.push('(');
    }
    deep.push('1');
    for _ in 0..400 {
        deep.push(')');
    }
    deep.push_str("; }\n");
    let opts = FormatOptions::default();
    let d1 = format_and_verify_idempotent(&deep, &opts);
    assert!(d1.contains("class Deep"));

    // 2. Complex Java 8 generics, receiver params, intersection casts, varargs annotations,
    //    class literals, method refs, anonymous classes, and c-style arrays.
    let java8 = r#"@Deprecated
package com.example.java8;

import java.util.*;
import static java.util.Collections.emptyList;

@SuppressWarnings({"unchecked", "rawtypes"})
public abstract class GenericShowcase<K extends Comparable<? super K> & java.io.Serializable, V>
    extends Object
    implements Map.Entry<K, List<Set<V>>>, Iterable<V> {
  private static final double HEX_FLOAT = 0x1.fp+3d;
  int cStyleArray[] = {1, 2, 3,};

  public <T extends V> List<@NonNull T> transform(
      GenericShowcase<K, V> this,
      final @NonNull List<? extends T> input,
      String @A [] @B ... extras)
      throws IllegalStateException, java.io.IOException {
    int neg = (int) -1;
    int sub = (neg) - 2;
    Runnable r = (Runnable & java.io.Serializable) () -> { System.out.println("run"); };
    java.util.function.Function<List<String>, Integer> m1 = List<String>::size;
    Class<?> c2 = int[].class;
    List<T> out = Collections.<T>emptyList();
    return out;
  }

  public int legacyReturnArray()[] {
    return new int[]{1, 2};
  }
}
"#;
    let formatted = format_and_verify_idempotent(java8, &opts);
    let reparsed = jux_syntax::parse(&formatted, jux_syntax::ParseMode::Full);
    assert!(
        reparsed.errors().is_empty(),
        "formatted Java 8 showcase had syntax errors: {:?}\n{formatted}",
        reparsed.errors()
    );
}

fn return_expr_token_kinds(src: &str) -> Vec<SyntaxKind> {
    let parsed = parse(src, ParseMode::Full);
    assert!(
        parsed.errors().is_empty(),
        "source had unexpected syntax errors: {:?}\n{src}",
        parsed.errors()
    );
    let return_stmt = parsed
        .syntax()
        .descendants()
        .find(|n| n.kind() == SyntaxKind::ReturnStmt)
        .unwrap_or_else(|| panic!("expected a ReturnStmt in:\n{src}"));
    let expr = return_stmt
        .children()
        .next()
        .unwrap_or_else(|| panic!("expected return expression in:\n{src}"));
    expr.descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .map(|t| t.kind())
        .collect()
}

fn return_expr_prefix_op_kinds(src: &str) -> Vec<SyntaxKind> {
    let parsed = parse(src, ParseMode::Full);
    assert!(
        parsed.errors().is_empty(),
        "source had unexpected syntax errors: {:?}\n{src}",
        parsed.errors()
    );
    let return_stmt = parsed
        .syntax()
        .descendants()
        .find(|n| n.kind() == SyntaxKind::ReturnStmt)
        .unwrap_or_else(|| panic!("expected a ReturnStmt in:\n{src}"));
    let expr = return_stmt
        .children()
        .next()
        .unwrap_or_else(|| panic!("expected return expression in:\n{src}"));
    expr.descendants()
        .filter(|n| n.kind() == SyntaxKind::PrefixExpr)
        .filter_map(|n| n.child_tokens().next().map(|t| t.kind()))
        .collect()
}

struct PrefixBoundaryCase {
    name: &'static str,
    src: &'static str,
    expected_ops: &'static [SyntaxKind],
    expected_tokens: &'static [SyntaxKind],
    expected_snippet: &'static str,
}

fn assert_prefix_boundary_cases(cases: &[PrefixBoundaryCase]) {
    let opts = FormatOptions::from_preset(StylePreset::Google);
    for case in cases {
        let before_ops = return_expr_prefix_op_kinds(case.src);
        let before_tokens = return_expr_token_kinds(case.src);
        assert_eq!(
            before_ops, case.expected_ops,
            "[{}] parser unexpectedly split original prefix operators",
            case.name
        );
        assert_eq!(
            before_tokens, case.expected_tokens,
            "[{}] parser unexpectedly split original return tokens",
            case.name
        );

        let formatted = format_and_verify_idempotent(case.src, &opts);
        let after_ops = return_expr_prefix_op_kinds(&formatted);
        let after_tokens = return_expr_token_kinds(&formatted);
        assert_eq!(
            after_ops, before_ops,
            "[{}] formatting altered prefix operator sequence:\n{formatted}",
            case.name
        );
        assert_eq!(
            after_tokens, before_tokens,
            "[{}] formatting altered return token sequence:\n{formatted}",
            case.name
        );
        assert!(
            formatted.contains(case.expected_snippet),
            "[{}] expected `{}` in:\n{formatted}",
            case.name,
            case.expected_snippet
        );
    }
}

/// Parses `src`, asserts it has 0 syntax errors, and extracts the ordered sequence of
/// non-trivia token texts from the expression of the first `ReturnStmt`.
fn extract_return_expr_tokens(src: &str) -> Vec<String> {
    let parsed = parse(src, ParseMode::Full);
    assert!(
        parsed.errors().is_empty(),
        "expected valid Java without syntax errors: {:?}\nSRC:\n{src}",
        parsed.errors()
    );
    let return_stmt = parsed
        .syntax()
        .descendants()
        .find(|n| n.kind() == SyntaxKind::ReturnStmt)
        .unwrap_or_else(|| panic!("expected a ReturnStmt in:\n{src}"));
    let expr = return_stmt
        .children()
        .next()
        .unwrap_or_else(|| panic!("expected an expression inside ReturnStmt in:\n{src}"));
    expr.descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .filter(|tok| !tok.kind().is_trivia() && tok.kind() != SyntaxKind::Eof)
        .map(|tok| tok.text().to_owned())
        .collect()
}

/// Formats `src` under both wide and narrow line widths, asserting idempotency,
/// zero comment loss, valid syntax, and identical ordered non-trivia token sequences
/// for the return expression across input, wide output, and narrow output.
fn assert_call_chain_order_preserved(src: &str, expected_tokens: &[&str]) -> (String, String) {
    let input_tokens = extract_return_expr_tokens(src);
    let expected: Vec<String> = expected_tokens.iter().map(|&s| s.to_owned()).collect();
    assert_eq!(
        input_tokens, expected,
        "unexpected input token sequence for:\n{src}"
    );

    let mut wide_opts = FormatOptions::from_preset(StylePreset::Google);
    wide_opts.line_width = 120;
    let wide = format_and_verify_idempotent(src, &wide_opts);
    let wide_tokens = extract_return_expr_tokens(&wide);
    assert_eq!(
        wide_tokens, input_tokens,
        "wide formatting reordered call chain tokens!\nINPUT:\n{src}\nWIDE:\n{wide}"
    );

    let mut narrow_opts = FormatOptions::from_preset(StylePreset::Google);
    narrow_opts.line_width = 32;
    let narrow = format_and_verify_idempotent(src, &narrow_opts);
    let narrow_tokens = extract_return_expr_tokens(&narrow);
    assert_eq!(
        narrow_tokens, input_tokens,
        "narrow formatting reordered call chain tokens!\nINPUT:\n{src}\nNARROW:\n{narrow}"
    );
    assert_eq!(
        narrow_tokens, wide_tokens,
        "wide vs narrow outputs must differ only in trivia!\nWIDE:\n{wide}\nNARROW:\n{narrow}"
    );

    let mut ultra_narrow_opts = FormatOptions::from_preset(StylePreset::Google);
    ultra_narrow_opts.line_width = 20;
    let ultra_narrow = format_and_verify_idempotent(src, &ultra_narrow_opts);
    let ultra_narrow_tokens = extract_return_expr_tokens(&ultra_narrow);
    assert_eq!(
        ultra_narrow_tokens, input_tokens,
        "ultra-narrow formatting reordered call chain tokens!\nINPUT:\n{src}\nULTRA_NARROW:\n{ultra_narrow}"
    );

    (wide, narrow)
}

#[test]
fn empty_catch_keeps_a_distinct_closing_line() {
    let src = "class C { void f() { try { work(); } catch (RuntimeException e) {} } }";
    let output = format_and_verify_idempotent(src, &FormatOptions::default());
    assert!(
        output.contains("catch (RuntimeException e) {\n    }"),
        "{output}"
    );
}

#[test]
fn enum_constant_blank_lines_remain_stable() {
    let src = r"enum Calls {
  FIRST,

  /* resource calls */
  /** The next call. */
  SECOND,

  THIRD,
  FOURTH;
}
";
    let opts = FormatOptions::from_preset(StylePreset::Google);
    let out = format_and_verify_idempotent(src, &opts);
    assert!(out.contains("FIRST,\n\n  /* resource calls */"), "{out}");
    assert!(out.contains("SECOND,\n\n  THIRD,\n  FOURTH;"), "{out}");
    assert_eq!(
        non_trivia_tokens(&parse(src, ParseMode::Full).syntax()),
        non_trivia_tokens(&parse(&out, ParseMode::Full).syntax())
    );
}

#[test]
fn call_chain_preserves_comment_order_after_dot() {
    for src in [
        "class C { Object f() { return factory(). // first\n// second\nfinish(); } }",
        "class C { Object f() { return root.start(). // first\n// second\nfinish(); } }",
        "class C { Object f() { return root.start(). /* first */\n// second\nfinish(); } }",
    ] {
        let mut opts = FormatOptions::from_preset(StylePreset::Google);
        for width in [32, 120] {
            opts.line_width = width;
            let out = format_and_verify_idempotent(src, &opts);
            assert_eq!(
                extract_return_expr_tokens(src),
                extract_return_expr_tokens(&out)
            );
            let first = out.find("first").expect("first comment preserved");
            let second = out.find("// second").expect("second comment preserved");
            let finish = out.find("finish").expect("method preserved");
            assert!(
                first < second && second < finish,
                "comment order changed:\n{out}"
            );
            assert!(out[first..second].contains('\n'), "comments merged:\n{out}");
        }
    }
}

#[test]
fn call_chain_order_preserves_receiverless_factory_and_argument_ownership() {
    let src = r"class ChainOrder {
  Object build(Object a, Object b, Object c) {
    return factory(a).first(b).last(c);
  }
}
";
    let (wide, narrow) = assert_call_chain_order_preserved(
        src,
        &[
            "factory", "(", "a", ")", ".", "first", "(", "b", ")", ".", "last", "(", "c", ")",
        ],
    );
    assert!(
        wide.contains("return factory(a).first(b).last(c);"),
        "wide output should keep short chain on one line:\n{wide}"
    );
    assert!(
        narrow.contains("return factory(a)\n        .first(b)\n        .last(c);"),
        "narrow output should break after factory(a) without moving arguments:\n{narrow}"
    );
}

#[test]
fn call_chain_order_preserves_zero_arg_factory_mixed_fields_and_explicit_type_args() {
    let zero_arg = r"class ZeroArgFactory {
  Object build(Object beta, Object gamma) {
    return factory().first(beta).last(gamma);
  }
}
";
    let (_wide, narrow) = assert_call_chain_order_preserved(
        zero_arg,
        &[
            "factory", "(", ")", ".", "first", "(", "beta", ")", ".", "last", "(", "gamma", ")",
        ],
    );
    assert!(
        narrow.contains("return factory()\n        .first(beta)\n        .last(gamma);"),
        "narrow zero-arg factory output:\n{narrow}"
    );

    let mixed_fields = r"class MixedFields {
  Object build(Object alpha, Object beta, Object gamma) {
    return factory(alpha).fieldOne.first(beta).fieldTwo.last(gamma);
  }
}
";
    assert_call_chain_order_preserved(
        mixed_fields,
        &[
            "factory", "(", "alpha", ")", ".", "fieldOne", ".", "first", "(", "beta", ")", ".",
            "fieldTwo", ".", "last", "(", "gamma", ")",
        ],
    );

    let receiver_mixed_fields = r"class ReceiverMixedFields {
  Object build(Object rootObj, Object beta, Object gamma) {
    return rootObj.fieldOne.first(beta).fieldTwo.last(gamma);
  }
}
";
    assert_call_chain_order_preserved(
        receiver_mixed_fields,
        &[
            "rootObj", ".", "fieldOne", ".", "first", "(", "beta", ")", ".", "fieldTwo", ".",
            "last", "(", "gamma", ")",
        ],
    );

    let explicit_type_args = r"class ExplicitTypeArgs {
  Object build(Object alpha, Object beta, Object gamma) {
    return factory(alpha).<String>first(beta).<Integer>last(gamma);
  }
}
";
    let (_wide, narrow) = assert_call_chain_order_preserved(
        explicit_type_args,
        &[
            "factory", "(", "alpha", ")", ".", "<", "String", ">", "first", "(", "beta", ")", ".",
            "<", "Integer", ">", "last", "(", "gamma", ")",
        ],
    );
    assert!(
        narrow.contains(
            "return factory(alpha)\n        .<String>first(beta)\n        .<Integer>last(gamma);"
        ),
        "narrow explicit type-args output:\n{narrow}"
    );
}

#[test]
fn call_chain_order_preserves_receiver_stream_golden_and_commented_argument() {
    let stream_src = r#"class StreamChain {
  java.util.List<String> chain(java.util.List<String> items, String prefix) {
    return items.stream().filter(s -> s != null && !s.isEmpty()).map(String::trim).map(s -> prefix + ":" + s).toList();
  }
}
"#;
    let opts = FormatOptions::from_preset(StylePreset::Google);
    let before_tokens = extract_return_expr_tokens(stream_src);
    let formatted = format_and_verify_idempotent(stream_src, &opts);
    let after_tokens = extract_return_expr_tokens(&formatted);
    assert_eq!(after_tokens, before_tokens);
    let expected_stream = r#"class StreamChain {
  java.util.List<String> chain(java.util.List<String> items, String prefix) {
    return items.stream()
        .filter(s -> s != null && !s.isEmpty())
        .map(String::trim)
        .map(s -> prefix + ":" + s)
        .toList();
  }
}
"#;
    assert_eq!(formatted, expected_stream);

    let commented_src = r"class CommentedFactoryArg {
  Object build(Object alpha, Object beta, Object gamma) {
    return factory(/* factory-arg */ alpha).first(beta).last(gamma);
  }
}
";
    let (wide, narrow) = assert_call_chain_order_preserved(
        commented_src,
        &[
            "factory", "(", "alpha", ")", ".", "first", "(", "beta", ")", ".", "last", "(",
            "gamma", ")",
        ],
    );
    for (label, out) in [("wide", &wide), ("narrow", &narrow)] {
        let factory_pos = out.find("factory(").expect("factory(");
        let marker_pos = out.find("/* factory-arg */").expect("marker comment");
        let alpha_pos = out[factory_pos..].find("alpha").expect("alpha") + factory_pos;
        let first_pos = out.find(".first(beta)").expect(".first(beta)");
        let last_pos = out.find(".last(gamma)").expect(".last(gamma)");
        assert!(
            factory_pos < marker_pos
                && marker_pos < alpha_pos
                && alpha_pos < first_pos
                && first_pos < last_pos,
            "[{label}] comment or argument shifted out of order:\n{out}"
        );
    }
}

#[test]
fn prefix_token_boundary_preserves_adjacent_unary_operators() {
    let cases = [
        PrefixBoundaryCase {
            name: "double_minus_ident",
            src: "class T {\n  int m(int x) {\n    return - -x;\n  }\n}\n",
            expected_ops: &[SyntaxKind::Minus, SyntaxKind::Minus],
            expected_tokens: &[SyntaxKind::Minus, SyntaxKind::Minus, SyntaxKind::Ident],
            expected_snippet: "return - -x;",
        },
        PrefixBoundaryCase {
            name: "double_plus_ident",
            src: "class T {\n  int m(int x) {\n    return + +x;\n  }\n}\n",
            expected_ops: &[SyntaxKind::Plus, SyntaxKind::Plus],
            expected_tokens: &[SyntaxKind::Plus, SyntaxKind::Plus, SyntaxKind::Ident],
            expected_snippet: "return + +x;",
        },
        PrefixBoundaryCase {
            name: "double_minus_literal",
            src: "class T {\n  int m() {\n    return - -1;\n  }\n}\n",
            expected_ops: &[SyntaxKind::Minus, SyntaxKind::Minus],
            expected_tokens: &[SyntaxKind::Minus, SyntaxKind::Minus, SyntaxKind::IntLiteral],
            expected_snippet: "return - -1;",
        },
        PrefixBoundaryCase {
            name: "minus_then_decrement",
            src: "class T {\n  int m(int x) {\n    return - --x;\n  }\n}\n",
            expected_ops: &[SyntaxKind::Minus, SyntaxKind::MinusMinus],
            expected_tokens: &[SyntaxKind::Minus, SyntaxKind::MinusMinus, SyntaxKind::Ident],
            expected_snippet: "return - --x;",
        },
        PrefixBoundaryCase {
            name: "plus_then_increment",
            src: "class T {\n  int m(int x) {\n    return + ++x;\n  }\n}\n",
            expected_ops: &[SyntaxKind::Plus, SyntaxKind::PlusPlus],
            expected_tokens: &[SyntaxKind::Plus, SyntaxKind::PlusPlus, SyntaxKind::Ident],
            expected_snippet: "return + ++x;",
        },
        PrefixBoundaryCase {
            name: "unicode_escaped_double_minus",
            src: "class T {\n  int m(int x) {\n    return - \\u002dx;\n  }\n}\n",
            expected_ops: &[SyntaxKind::Minus, SyntaxKind::Minus],
            expected_tokens: &[SyntaxKind::Minus, SyntaxKind::Minus, SyntaxKind::Ident],
            expected_snippet: "return - \\u002dx;",
        },
        PrefixBoundaryCase {
            name: "unicode_escaped_first_minus",
            src: "class T {\n  int m(int x) {\n    return \\u002d -x;\n  }\n}\n",
            expected_ops: &[SyntaxKind::Minus, SyntaxKind::Minus],
            expected_tokens: &[SyntaxKind::Minus, SyntaxKind::Minus, SyntaxKind::Ident],
            expected_snippet: "return \\u002d -x;",
        },
        PrefixBoundaryCase {
            name: "unicode_escaped_plus_increment",
            src: "class T {\n  int m(int x) {\n    return + \\u002b\\u002bx;\n  }\n}\n",
            expected_ops: &[SyntaxKind::Plus, SyntaxKind::PlusPlus],
            expected_tokens: &[SyntaxKind::Plus, SyntaxKind::PlusPlus, SyntaxKind::Ident],
            expected_snippet: "return + \\u002b\\u002bx;",
        },
    ];

    assert_prefix_boundary_cases(&cases);
}

#[test]
fn prefix_token_boundary_control_cases_stay_compact_and_stable() {
    let cases = [
        PrefixBoundaryCase {
            name: "prefix_decrement",
            src: "class T {\n  int m(int x) {\n    return --x;\n  }\n}\n",
            expected_ops: &[SyntaxKind::MinusMinus],
            expected_tokens: &[SyntaxKind::MinusMinus, SyntaxKind::Ident],
            expected_snippet: "return --x;",
        },
        PrefixBoundaryCase {
            name: "prefix_increment",
            src: "class T {\n  int m(int x) {\n    return ++x;\n  }\n}\n",
            expected_ops: &[SyntaxKind::PlusPlus],
            expected_tokens: &[SyntaxKind::PlusPlus, SyntaxKind::Ident],
            expected_snippet: "return ++x;",
        },
        PrefixBoundaryCase {
            name: "bang_minus",
            src: "class T {\n  boolean m(int x) {\n    return !-x;\n  }\n}\n",
            expected_ops: &[SyntaxKind::Bang, SyntaxKind::Minus],
            expected_tokens: &[SyntaxKind::Bang, SyntaxKind::Minus, SyntaxKind::Ident],
            expected_snippet: "return !-x;",
        },
        PrefixBoundaryCase {
            name: "minus_parenthesized_minus",
            src: "class T {\n  int m(int x) {\n    return -( -x );\n  }\n}\n",
            expected_ops: &[SyntaxKind::Minus, SyntaxKind::Minus],
            expected_tokens: &[
                SyntaxKind::Minus,
                SyntaxKind::LParen,
                SyntaxKind::Minus,
                SyntaxKind::Ident,
                SyntaxKind::RParen,
            ],
            expected_snippet: "return -(-x);",
        },
        PrefixBoundaryCase {
            name: "minus_block_comment_minus",
            src: "class T {\n  int m(int x) {\n    return - /*keep*/ -x;\n  }\n}\n",
            expected_ops: &[SyntaxKind::Minus, SyntaxKind::Minus],
            expected_tokens: &[SyntaxKind::Minus, SyntaxKind::Minus, SyntaxKind::Ident],
            expected_snippet: "return - /*keep*/ -x;",
        },
    ];

    assert_prefix_boundary_cases(&cases);
}

fn collect_output_comments(root: &SyntaxNode) -> Vec<(SyntaxKind, String)> {
    let mut comments = Vec::new();
    for elem in root.descendants_with_tokens() {
        let SyntaxElement::Token(tok) = elem else {
            continue;
        };
        for trivia in tok.leading_trivia() {
            if trivia.kind().is_comment() {
                comments.push((trivia.kind(), trivia.text().to_owned()));
            }
        }
        for trivia in tok.trailing_trivia() {
            if trivia.kind().is_comment() {
                comments.push((trivia.kind(), trivia.text().to_owned()));
            }
        }
    }
    comments
}

#[test]
fn multiline_trailing_block_comments_remain_before_following_tokens() {
    let src = "class Platform {
  @JsMethod
  static native boolean stringIsNullOrEmpty(@Nullable String string) /*-{
    return !string;
  }-*/;
  void method() {
    int value = 1 /* explanation
      continued */ + 2;
  }
}
";
    let opts = FormatOptions::from_preset(StylePreset::Google);
    let formatted = format_and_verify_idempotent(src, &opts);
    let native_comment = formatted.find("/*-{").expect("native body comment");
    let native_end = formatted.find("}-*/").expect("native body comment end");
    let native_semicolon = formatted[native_end..]
        .find(';')
        .map(|offset| native_end + offset)
        .expect("native method semicolon");
    assert!(
        native_comment < native_end
            && formatted[native_end + 4..native_semicolon]
                .trim()
                .is_empty(),
        "native body comment must precede the semicolon:\n{formatted}"
    );
    let inline_end = formatted.find("continued */").expect("inline comment end");
    let addition = formatted.find("+ 2;").expect("following expression");
    assert!(
        inline_end < addition,
        "inline block comment moved:\n{formatted}"
    );
    let parsed = parse(&formatted, ParseMode::Full);
    assert!(
        parsed.errors().is_empty(),
        "{:?}\n{formatted}",
        parsed.errors()
    );
}

#[test]
fn local_annotation_trailing_line_comment_stays_with_annotation() {
    let src = r#"class C {
  void method(Object[] parts) {
    @SuppressWarnings("nullness") // TODO: b/316358623 - Remove suppression after fixing checker
    List<?> partsList = Arrays.<@Nullable Object>asList(parts);
    @Nullable String value = null;
    final // explanation
    int count = 1;
  }
}
"#;
    let opts = FormatOptions::from_preset(StylePreset::Google);
    let formatted = format_and_verify_idempotent(src, &opts);
    assert!(
        formatted.contains(") // TODO: b/316358623 - Remove suppression after fixing checker\n    List<?> partsList"),
        "annotation comment must stay on its original line:\n{formatted}"
    );
    assert!(
        formatted.contains("@Nullable String value = null;"),
        "{formatted}"
    );
    assert!(
        formatted.contains("final // explanation\n    int count = 1;"),
        "{formatted}"
    );
    let parsed = parse(&formatted, ParseMode::Full);
    assert!(
        parsed.errors().is_empty(),
        "{:?}\n{formatted}",
        parsed.errors()
    );
}

#[test]
fn binary_operator_line_comments_remain_distinct_and_in_place() {
    let cases = [
        (
            "class C { boolean f(boolean a, boolean b) { return a ||\n// first\n// second\n(b); } }\n",
            vec!["// first", "// second"],
            vec!["// first", "// second"],
            vec!["return a", "||", "// first", "// second", "(", "b", ")"],
        ),
        (
            "class C { boolean f(boolean a, boolean b) { return a || // operator\n// first\n// second\nb; } }\n",
            vec!["// operator", "// first", "// second"],
            vec!["// first", "// second"],
            vec![
                "return a",
                "||",
                "// operator",
                "// first",
                "// second",
                "b;",
            ],
        ),
        (
            "class C { boolean f(boolean a, boolean b) { return a\n// before operator\n&& b; } }\n",
            vec!["// before operator"],
            vec!["// before operator"],
            vec!["return a", "// before operator", "&&", "b;"],
        ),
    ];

    for style in [
        StylePreset::Google,
        StylePreset::Palantir,
        StylePreset::Standard,
    ] {
        let opts = FormatOptions::from_preset(style);
        for (src, expected_comments, standalone, ordered_parts) in &cases {
            let formatted = format_and_verify_idempotent(src, &opts);
            let reparsed = parse(&formatted, ParseMode::Full);
            assert!(
                reparsed.errors().is_empty(),
                "re-parsed output had syntax errors: {:?}\n{formatted}",
                reparsed.errors()
            );
            let comments = collect_output_comments(&reparsed.syntax());
            let texts: Vec<&str> = comments.iter().map(|(_, text)| text.as_str()).collect();
            assert_eq!(
                &texts, expected_comments,
                "comments changed or moved:\n{formatted}"
            );
            let mut remaining = formatted.as_str();
            for part in ordered_parts {
                let position = remaining
                    .find(part)
                    .unwrap_or_else(|| panic!("missing or reordered {part:?} in:\n{formatted}"));
                remaining = &remaining[position + part.len()..];
            }
            if src.contains("|| // operator") {
                assert!(
                    formatted
                        .lines()
                        .any(|line| line.trim_end().ends_with("|| // operator")),
                    "operator's trailing comment moved:\n{formatted}"
                );
            }
            for comment in standalone {
                assert!(
                    formatted.lines().any(|line| line.trim() == *comment),
                    "standalone comment moved onto another line:\n{formatted}"
                );
            }
        }
    }
}

#[test]
fn comment_output_boundary_modifiers_preserve_distinct_line_comments_and_order() {
    let src = "class C {\n  static // storage\n  public // visibility\n  int x;\n}\n";
    let opts = FormatOptions::from_preset(StylePreset::Google);
    let formatted = format_and_verify_idempotent(src, &opts);

    let reparsed = jux_syntax::parse(&formatted, ParseMode::Full);
    assert!(
        reparsed.errors().is_empty(),
        "re-parsed output had syntax errors: {:?}\n{formatted}",
        reparsed.errors()
    );

    let root = reparsed.syntax();
    let comments = collect_output_comments(&root);
    assert_eq!(
        comments,
        vec![
            (SyntaxKind::LineComment, "// storage".to_owned()),
            (SyntaxKind::LineComment, "// visibility".to_owned()),
        ],
        "modifier trailing line comments must remain distinct and in order:\n{formatted}"
    );

    let field = root
        .descendants()
        .find(|n| n.kind() == SyntaxKind::FieldDecl)
        .unwrap_or_else(|| panic!("expected FieldDecl in formatted output:\n{formatted}"));
    let field_tokens: Vec<SyntaxKind> = field
        .descendants_with_tokens()
        .filter_map(|e| e.into_token().map(|t| t.kind()))
        .collect();
    assert!(
        field_tokens.contains(&SyntaxKind::StaticKw)
            && field_tokens.contains(&SyntaxKind::PublicKw)
            && field_tokens.contains(&SyntaxKind::IntKw)
            && field_tokens.contains(&SyntaxKind::Ident),
        "field declaration tokens missing in:\n{formatted}"
    );
}

#[test]
fn comment_output_boundary_return_trailing_formatter_off_preserves_expression() {
    let src = concat!(
        "class C {\n",
        "  int f() {\n",
        "    return // @formatter:off\n",
        "        (   1   );\n",
        "    // @formatter:on\n",
        "  }\n",
        "}\n",
    );
    let opts = FormatOptions::from_preset(StylePreset::Google);
    let formatted = format_and_verify_idempotent(src, &opts);

    let reparsed = jux_syntax::parse(&formatted, ParseMode::Full);
    assert!(
        reparsed.errors().is_empty(),
        "re-parsed output had syntax errors: {:?}\n{formatted}",
        reparsed.errors()
    );

    let root = reparsed.syntax();
    let comments = collect_output_comments(&root);
    assert_eq!(
        comments,
        vec![
            (SyntaxKind::LineComment, "// @formatter:off".to_owned()),
            (SyntaxKind::LineComment, "// @formatter:on".to_owned()),
        ],
        "protection markers must stay distinct line comments:\n{formatted}"
    );

    let return_stmt = root
        .descendants()
        .find(|n| n.kind() == SyntaxKind::ReturnStmt)
        .unwrap_or_else(|| panic!("expected ReturnStmt in formatted output:\n{formatted}"));
    let expr = return_stmt
        .children()
        .next()
        .unwrap_or_else(|| panic!("ReturnStmt lost its return expression:\n{formatted}"));
    assert_eq!(
        expr.kind(),
        SyntaxKind::ParenExpr,
        "expected parenthesized return expression in:\n{formatted}"
    );
    assert_eq!(
        expr.text_range().slice(&formatted),
        Some("(   1   )"),
        "protected expression formatting must be preserved verbatim:\n{formatted}"
    );
}

#[test]
fn comment_output_boundary_controls_block_comments_params_and_sorting() {
    let opts = FormatOptions::from_preset(StylePreset::Google);

    // 1. Same-line block comments remain inline and distinct.
    let block_src = concat!(
        "class BlockCtrl {\n",
        "  /* lead */ int a = /* mid */ 1; /* end */\n",
        "  void f(/* p */ int x) {}\n",
        "}\n",
    );
    let block_out = format_and_verify_idempotent(block_src, &opts);
    let block_parsed = jux_syntax::parse(&block_out, ParseMode::Full);
    assert!(
        block_parsed.errors().is_empty(),
        "block control syntax errors: {:?}\n{block_out}",
        block_parsed.errors()
    );
    assert_eq!(
        collect_output_comments(&block_parsed.syntax()),
        vec![
            (SyntaxKind::BlockComment, "/* lead */".to_owned()),
            (SyntaxKind::BlockComment, "/* mid */".to_owned()),
            (SyntaxKind::BlockComment, "/* end */".to_owned()),
            (SyntaxKind::BlockComment, "/* p */".to_owned()),
        ]
    );
    assert!(
        block_out.contains("/* lead */ int a = /* mid */ 1; /* end */"),
        "same-line block comments should stay on one line:\n{block_out}"
    );

    // 2. Regular parameter trailing line comments stay distinct and attached.
    let param_src = concat!(
        "class ParamCtrl {\n",
        "  void m(\n",
        "      int a, // first\n",
        "      int b // second\n",
        "  ) {}\n",
        "}\n",
    );
    let param_out = format_and_verify_idempotent(param_src, &opts);
    let param_parsed = jux_syntax::parse(&param_out, ParseMode::Full);
    assert!(
        param_parsed.errors().is_empty(),
        "param control syntax errors: {:?}\n{param_out}",
        param_parsed.errors()
    );
    assert_eq!(
        collect_output_comments(&param_parsed.syntax()),
        vec![
            (SyntaxKind::LineComment, "// first".to_owned()),
            (SyntaxKind::LineComment, "// second".to_owned()),
        ]
    );
    assert_eq!(
        param_parsed
            .syntax()
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::Param)
            .count(),
        2,
        "both parameters must remain intact:\n{param_out}"
    );

    // 3. Uncommented modifiers still canonicalize to JLS order (including runs after a
    //    commented modifier boundary).
    let mod_src = concat!(
        "class ModCtrl {\n",
        "  final static public int X = 1;\n",
        "  synchronized static private void run() {}\n",
        "  static // storage\n",
        "  final public int Y = 2;\n",
        "}\n",
    );
    let mod_out = format_and_verify_idempotent(mod_src, &opts);
    assert!(
        mod_out.contains("public static final int X = 1;"),
        "uncommented field modifiers must still be sorted:\n{mod_out}"
    );
    assert!(
        mod_out.contains("private static synchronized void run() {}"),
        "uncommented method modifiers must still be sorted:\n{mod_out}"
    );
    assert!(
        mod_out.contains("static // storage\n  public final int Y = 2;"),
        "uncommented run after a commented modifier boundary must still sort:\n{mod_out}"
    );
    let mod_parsed = jux_syntax::parse(&mod_out, ParseMode::Full);
    assert_eq!(mod_parsed.errors(), []);
    assert_eq!(
        collect_output_comments(&mod_parsed.syntax()),
        vec![(SyntaxKind::LineComment, "// storage".to_owned())]
    );
}

#[test]
fn comment_output_boundary_controls_eof_and_crlf() {
    let opts = FormatOptions::from_preset(StylePreset::Google);

    // 1. EOF trailing line comments do not emit duplicate trailing newlines.
    let eof_same_line = "class Eof {} // tail";
    let eof_same_out = format_and_verify_idempotent(eof_same_line, &opts);
    assert_eq!(eof_same_out, "class Eof {} // tail\n");
    let eof_same_parsed = jux_syntax::parse(&eof_same_out, ParseMode::Full);
    assert_eq!(eof_same_parsed.errors(), []);
    assert_eq!(
        collect_output_comments(&eof_same_parsed.syntax()),
        vec![(SyntaxKind::LineComment, "// tail".to_owned())]
    );

    let eof_next_line = "class Eof {}\n// eof";
    let eof_next_out = format_and_verify_idempotent(eof_next_line, &opts);
    assert_eq!(eof_next_out, "class Eof {}\n// eof\n");
    let eof_next_parsed = jux_syntax::parse(&eof_next_out, ParseMode::Full);
    assert_eq!(eof_next_parsed.errors(), []);
    assert_eq!(
        collect_output_comments(&eof_next_parsed.syntax()),
        vec![(SyntaxKind::LineComment, "// eof".to_owned())]
    );

    // 2. CRLF preservation across modifier comments and return formatter:off.
    let crlf_src = concat!(
        "class Crlf {\r\n",
        "  static // storage\r\n",
        "  public // visibility\r\n",
        "  int x;\r\n",
        "\r\n",
        "  int f() {\r\n",
        "    return // @formatter:off\r\n",
        "        (   1   );\r\n",
        "    // @formatter:on\r\n",
        "  }\r\n",
        "}\r\n",
    );
    let crlf_out = format_and_verify_idempotent(crlf_src, &opts);
    assert!(
        crlf_out.contains("\r\n"),
        "expected CRLF line endings in:\n{crlf_out:?}"
    );
    assert!(
        !crlf_out.replace("\r\n", "").contains('\n'),
        "unexpected bare LF in CRLF output:\n{crlf_out:?}"
    );
    let crlf_parsed = jux_syntax::parse(&crlf_out, ParseMode::Full);
    assert!(
        crlf_parsed.errors().is_empty(),
        "CRLF output syntax errors: {:?}\n{crlf_out}",
        crlf_parsed.errors()
    );
    assert_eq!(
        collect_output_comments(&crlf_parsed.syntax()),
        vec![
            (SyntaxKind::LineComment, "// storage".to_owned()),
            (SyntaxKind::LineComment, "// visibility".to_owned()),
            (SyntaxKind::LineComment, "// @formatter:off".to_owned()),
            (SyntaxKind::LineComment, "// @formatter:on".to_owned()),
        ]
    );
    let crlf_ret = crlf_parsed
        .syntax()
        .descendants()
        .find(|n| n.kind() == SyntaxKind::ReturnStmt)
        .expect("ReturnStmt in CRLF output");
    assert_eq!(
        crlf_ret.children().next().map(|n| n.kind()),
        Some(SyntaxKind::ParenExpr),
        "CRLF return statement must keep its expression:\n{crlf_out}"
    );
}

fn source_non_trivia_tokens(src: &str) -> Vec<(SyntaxKind, String)> {
    let parsed = jux_syntax::parse(src, ParseMode::Full);
    assert!(
        parsed.errors().is_empty(),
        "expected valid Java without syntax errors: {:?}\n{src}",
        parsed.errors()
    );
    parsed
        .syntax()
        .descendants_with_tokens()
        .filter_map(|elem| match elem {
            SyntaxElement::Token(tok) if tok.kind() != SyntaxKind::Eof => {
                Some((tok.kind(), tok.text().to_owned()))
            }
            _ => None,
        })
        .collect()
}

fn options_with_width(preset: StylePreset, line_width: usize) -> FormatOptions {
    let mut opts = FormatOptions::from_preset(preset);
    opts.line_width = line_width;
    opts
}

#[test]
fn field_spacing_stable_wrapped_initializer_wide_and_narrow_across_presets() {
    let input = concat!(
        "public class Config {\n",
        "  private static final String ENDPOINT = \"https://api.example.com/v1/items\";\n",
        "  private int retries = 3;\n",
        "}\n",
    );
    let expected_tokens = source_non_trivia_tokens(input);

    for preset in [
        StylePreset::Google,
        StylePreset::Palantir,
        StylePreset::Standard,
    ] {
        // Wide width: initializer stays single-line, consecutive fields remain adjacent.
        let wide_opts = options_with_width(preset, 120);
        let wide = format_and_verify_idempotent(input, &wide_opts);
        assert_eq!(source_non_trivia_tokens(&wide), expected_tokens);
        assert!(
            wide.contains("ENDPOINT = \"https://api.example.com/v1/items\";\n"),
            "[{preset:?} wide] expected single-line initializer:\n{wide}"
        );
        assert!(
            !wide.contains(";\n\n"),
            "[{preset:?} wide] consecutive fields must stay adjacent:\n{wide}"
        );

        // Narrow width: first pass wraps the single-line initializer onto multiple lines,
        // keeps tokens identical, keeps fields adjacent, and is stable on pass 2.
        let narrow_opts = options_with_width(preset, 45);
        let narrow = format_and_verify_idempotent(input, &narrow_opts);
        assert_eq!(source_non_trivia_tokens(&narrow), expected_tokens);
        assert!(
            narrow.lines().count() > input.lines().count(),
            "[{preset:?} narrow] first pass must wrap initializer:\n{narrow}"
        );
        assert!(
            narrow.contains("ENDPOINT =\n"),
            "[{preset:?} narrow] expected line break after `=`:\n{narrow}"
        );
        assert!(
            !narrow.contains(";\n\n"),
            "[{preset:?} narrow] wrapped field must stay adjacent to next field:\n{narrow}"
        );
    }
}

#[test]
fn field_spacing_stable_short_and_annotated_fields() {
    let presets = [
        StylePreset::Google,
        StylePreset::Palantir,
        StylePreset::Standard,
    ];
    let widths = [120usize, 45usize];

    // 1. Short fields without modifiers stay compact.
    let short_fields = "class ShortFields {\n  int a = 1;\n  int b = 2;\n}\n";
    let short_tokens = source_non_trivia_tokens(short_fields);
    for preset in presets {
        for width in widths {
            let out =
                format_and_verify_idempotent(short_fields, &options_with_width(preset, width));
            assert_eq!(source_non_trivia_tokens(&out), short_tokens);
            assert!(
                !out.contains("int a = 1;\n\n"),
                "[{preset:?} w={width}] short fields must stay adjacent:\n{out}"
            );
        }
    }

    // 2. Annotated fields (single-line input that wraps on pass 1 + multiline annotated field).
    let annotated_fields = concat!(
        "class AnnotatedFields {\n",
        "  @Deprecated private int legacy = 1;\n",
        "  @SuppressWarnings(\"unused\")\n",
        "  private int current = 2;\n",
        "  private int plain = 3;\n",
        "}\n",
    );
    let annotated_tokens = source_non_trivia_tokens(annotated_fields);
    for preset in presets {
        for width in widths {
            let out =
                format_and_verify_idempotent(annotated_fields, &options_with_width(preset, width));
            assert_eq!(source_non_trivia_tokens(&out), annotated_tokens);
            assert!(
                out.contains("@Deprecated\n"),
                "[{preset:?} w={width}] first pass must wrap declaration annotation:\n{out}"
            );
            assert!(
                !out.contains(";\n\n"),
                "[{preset:?} w={width}] annotated consecutive fields must stay adjacent:\n{out}"
            );
        }
    }
}

#[test]
fn field_spacing_stable_explicit_blanks_javadoc_and_methods() {
    let presets = [
        StylePreset::Google,
        StylePreset::Palantir,
        StylePreset::Standard,
    ];
    let widths = [120usize, 45usize];

    // 1. Explicit single blank line between fields is preserved, while a normal newline is not
    //    promoted to a blank line (including with trailing comments across the CST trivia split).
    let blank_separated = concat!(
        "class BlankSeparatedFields {\n",
        "  int a = 1;\n",
        "\n",
        "  int b = 2;\n",
        "  int c = 3; // trailing note\n",
        "  int d = 4; // trailing before blank\n",
        "\n",
        "  int e = 5;\n",
        "}\n",
    );
    let blank_tokens = source_non_trivia_tokens(blank_separated);
    for preset in presets {
        for width in widths {
            let out =
                format_and_verify_idempotent(blank_separated, &options_with_width(preset, width));
            assert_eq!(source_non_trivia_tokens(&out), blank_tokens);
            assert!(
                out.contains("int a = 1;\n\n"),
                "[{preset:?} w={width}] explicit blank line between fields must be preserved:\n{out}"
            );
            assert!(
                !out.contains("int b = 2;\n\n"),
                "[{preset:?} w={width}] single newline must not become a blank line:\n{out}"
            );
            assert!(
                !out.contains("// trailing note\n\n"),
                "[{preset:?} w={width}] single newline after trailing comment must not become a blank line:\n{out}"
            );
            assert!(
                out.contains("// trailing before blank\n\n"),
                "[{preset:?} w={width}] blank line after trailing comment must be preserved:\n{out}"
            );
        }
    }

    // 2. Subsequent field with Javadoc or Markdown Javadoc keeps a separating blank line.
    let javadoc_fields = concat!(
        "class JavadocFields {\n",
        "  private int first = 1;\n",
        "  /** Second field doc. */\n",
        "  private int second = 2;\n",
        "  /// Third field markdown doc.\n",
        "  private int third = 3;\n",
        "}\n",
    );
    let javadoc_tokens = source_non_trivia_tokens(javadoc_fields);
    for preset in presets {
        for width in widths {
            let out =
                format_and_verify_idempotent(javadoc_fields, &options_with_width(preset, width));
            assert_eq!(source_non_trivia_tokens(&out), javadoc_tokens);
            assert!(
                out.contains("private int first = 1;\n\n"),
                "[{preset:?} w={width}] Javadoc field must be preceded by a blank line:\n{out}"
            );
            assert!(
                out.contains("private int second = 2;\n\n"),
                "[{preset:?} w={width}] Markdown Javadoc field must be preceded by a blank line:\n{out}"
            );
        }
    }

    // 3. Two consecutive methods always keep a separating blank line.
    let methods = concat!(
        "class Methods {\n",
        "  int one() { return 1; }\n",
        "  int two() { return 2; }\n",
        "}\n",
    );
    let method_tokens = source_non_trivia_tokens(methods);
    for preset in presets {
        for width in widths {
            let out = format_and_verify_idempotent(methods, &options_with_width(preset, width));
            assert_eq!(source_non_trivia_tokens(&out), method_tokens);
            assert!(
                out.contains("}\n\n"),
                "[{preset:?} w={width}] consecutive methods must have a blank line between them:\n{out}"
            );
        }
    }
}

#[test]
fn field_spacing_stable_compact_source_consecutive_fields() {
    let input = concat!(
        "String endpoint = \"https://api.example.com/v1/compact\";\n",
        "int retries = 3;\n",
        "\n",
        "int grouped = 4;\n",
        "/** Documented field. */\n",
        "int documented = 5;\n",
        "void main() {\n",
        "  IO.println(endpoint);\n",
        "}\n",
    );
    let expected_tokens = source_non_trivia_tokens(input);

    for preset in [
        StylePreset::Google,
        StylePreset::Palantir,
        StylePreset::Standard,
    ] {
        let wide = format_and_verify_idempotent(input, &options_with_width(preset, 120));
        assert_eq!(source_non_trivia_tokens(&wide), expected_tokens);
        assert!(
            wide.contains("endpoint = \"https://api.example.com/v1/compact\";\nint retries = 3;"),
            "[{preset:?} wide] compact consecutive fields must stay adjacent:\n{wide}"
        );
        assert!(
            wide.contains("int retries = 3;\n\nint grouped = 4;"),
            "[{preset:?} wide] explicit blank line between compact fields must be preserved:\n{wide}"
        );
        assert!(
            wide.contains("int grouped = 4;\n\n/** Documented field. */"),
            "[{preset:?} wide] documented compact field must have a preceding blank line:\n{wide}"
        );

        let narrow = format_and_verify_idempotent(input, &options_with_width(preset, 40));
        assert_eq!(source_non_trivia_tokens(&narrow), expected_tokens);
        assert!(
            narrow.contains("endpoint =\n"),
            "[{preset:?} narrow] first pass must wrap compact field initializer:\n{narrow}"
        );
        assert!(
            narrow.contains("\"https://api.example.com/v1/compact\";\nint retries = 3;"),
            "[{preset:?} narrow] wrapped compact field must stay adjacent to next field:\n{narrow}"
        );
        assert!(
            narrow.contains("int retries = 3;\n\nint grouped = 4;"),
            "[{preset:?} narrow] explicit blank line between compact fields must be preserved:\n{narrow}"
        );
        assert!(
            narrow.contains("int grouped = 4;\n\n/** Documented field. */"),
            "[{preset:?} narrow] documented compact field must have a preceding blank line:\n{narrow}"
        );
    }
}

#[test]
fn field_spacing_stable_annotation_type_elements() {
    let input = concat!(
        "public @interface ServiceConfig {\n",
        "  String[] endpoints() default {\"alpha\", \"beta\", \"gamma\", \"delta\"};\n",
        "  @Deprecated int retries() default 3;\n",
        "  boolean enabled() default true;\n",
        "\n",
        "  String group() default \"default\";\n",
        "  /** Timeout in milliseconds. */\n",
        "  long timeoutMs() default 1000L;\n",
        "}\n",
    );
    let expected_tokens = source_non_trivia_tokens(input);

    for preset in [
        StylePreset::Google,
        StylePreset::Palantir,
        StylePreset::Standard,
    ] {
        let wide = format_and_verify_idempotent(input, &options_with_width(preset, 120));
        assert_eq!(source_non_trivia_tokens(&wide), expected_tokens);
        assert!(
            wide.contains("@Deprecated\n"),
            "[{preset:?} wide] annotation on element must wrap onto its own line:\n{wide}"
        );
        assert!(
            !wide.contains("\"delta\"};\n\n"),
            "[{preset:?} wide] consecutive annotation elements must stay adjacent:\n{wide}"
        );
        assert!(
            !wide.contains("retries() default 3;\n\n"),
            "[{preset:?} wide] annotated element must stay adjacent to next element:\n{wide}"
        );
        assert!(
            wide.contains("enabled() default true;\n\n"),
            "[{preset:?} wide] explicit blank line between annotation elements must be preserved:\n{wide}"
        );
        assert!(
            wide.contains("group() default \"default\";\n\n"),
            "[{preset:?} wide] Javadoc annotation element must have a preceding blank line:\n{wide}"
        );

        let narrow = format_and_verify_idempotent(input, &options_with_width(preset, 45));
        assert_eq!(source_non_trivia_tokens(&narrow), expected_tokens);
        assert!(
            narrow.lines().count() > wide.lines().count(),
            "[{preset:?} narrow] first pass must wrap long annotation element default:\n{narrow}"
        );
        assert!(
            !narrow.contains("};\n\n"),
            "[{preset:?} narrow] wrapped annotation element must stay adjacent to next element:\n{narrow}"
        );
        assert!(
            !narrow.contains("retries() default 3;\n\n"),
            "[{preset:?} narrow] annotated element must stay adjacent to next element:\n{narrow}"
        );
        assert!(
            narrow.contains("enabled() default true;\n\n"),
            "[{preset:?} narrow] explicit blank line between annotation elements must be preserved:\n{narrow}"
        );
        assert!(
            narrow.contains("group() default \"default\";\n\n"),
            "[{preset:?} narrow] Javadoc annotation element must have a preceding blank line:\n{narrow}"
        );
    }
}

#[test]
fn leading_empty_list_commas_and_comments_are_preserved() {
    let opts = FormatOptions::from_preset(StylePreset::Google);
    for (src, marker) in [
        ("enum E { , }", ","),
        ("enum E { /* keep */ , }", "/* keep */"),
        ("class C { int[] a = new int[] {,}; }", ","),
        (
            "class C { int[] a = new int[] { /* keep */ , }; }",
            "/* keep */",
        ),
    ] {
        let out = format_and_verify_idempotent(src, &opts);
        assert!(
            out.contains(marker),
            "leading comma/comment marker `{marker}` dropped for {src:?}:\n{out}"
        );
        assert_eq!(
            source_non_trivia_tokens(src),
            source_non_trivia_tokens(&out),
            "non-trivia tokens changed for {src:?}:\n{out}"
        );
    }

    let enum_src = "enum E { /* keep */ , }";
    let enum_out = format_source_checked(enum_src, &opts).expect("enum comment retained");
    assert!(enum_out.output.contains("/* keep */"));
    assert!(enum_out.output.contains(','));

    let array_src = "class C { int[] a = new int[] { /* keep */ , }; }";
    let array_out = format_and_verify_idempotent(array_src, &opts);
    assert!(
        array_out.contains("/* keep */") && array_out.contains(','),
        "array initializer lost leading comma comment:\n{array_out}"
    );
    assert_eq!(
        source_non_trivia_tokens(array_src),
        source_non_trivia_tokens(&array_out)
    );

    let plain_array = "class C { int[] a = new int[] {,}; }";
    let plain_out = format_and_verify_idempotent(plain_array, &opts);
    assert_eq!(
        source_non_trivia_tokens(plain_array),
        source_non_trivia_tokens(&plain_out),
        "leading comma changed in array initializer:\n{plain_out}"
    );
}

#[test]
fn javadoc_non_star_continuation_lines_preserve_indentation() {
    let opts = FormatOptions::from_preset(StylePreset::Google);
    let top_level =
        "/**\n * <pre>\n    indented code\n      deeper code\n * </pre>\n */\nclass C {}\n";
    let out = format_and_verify_idempotent(top_level, &opts);
    assert!(
        out.contains("    indented code\n      deeper code"),
        "top-level Javadoc <pre> indentation changed:\n{out}"
    );
    let checked = format_source_checked(top_level, &opts).expect("Javadoc comment retained");
    assert!(checked.output.contains("indented code"));

    let nested = "class Outer {\n  /**\n   * <pre>\n      indented code\n   * </pre>\n   */\n  class Inner {}\n}\n";
    let nested_out = format_and_verify_idempotent(nested, &opts);
    assert!(
        nested_out.contains("      indented code"),
        "nested Javadoc <pre> indentation changed:\n{nested_out}"
    );
    let nested_checked =
        format_source_checked(nested, &opts).expect("nested Javadoc comment retained");
    assert!(nested_checked.output.contains("indented code"));
}

#[test]
fn seeded_malformed_snippets_are_comment_lossless() {
    let opts = FormatOptions::from_preset(StylePreset::Google);
    let base = "class C {\n  /** doc */\n  int x = 1; // tail\n  int[] a = {1, 2};\n}\n";
    let replacements = b"{}()[];,<>\"'/*\\#@\n ";
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut snippets = vec![
        "class C { /* unclosed".to_owned(),
        "class C { String s = \"unterminated; } // tail".to_owned(),
        "enum E { /* keep */ , }".to_owned(),
        "class C { int[] a = { /* keep */ , }; }".to_owned(),
        "class C { void f( { int x = ; } }".to_owned(),
        "/**\n * <pre>\n   pre line\n */\nclass C { @@@ # }".to_owned(),
        "\"\\u00zz\"; class C { # }".to_owned(),
    ];
    for _ in 0..48 {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let base_len = u64::try_from(base.len()).expect("base length fits u64");
        let replacement_count =
            u64::try_from(replacements.len()).expect("replacement count fits u64");
        let index = usize::try_from(state % base_len).expect("index fits usize");
        let replacement_index =
            usize::try_from((state >> 32) % replacement_count).expect("replacement fits usize");
        let replacement = replacements[replacement_index];
        let mut bytes = base.as_bytes().to_vec();
        bytes[index] = replacement;
        snippets.push(String::from_utf8(bytes).expect("ASCII mutation stays UTF-8"));
    }
    for (idx, src) in snippets.iter().enumerate() {
        let first = format_source_checked(src, &opts)
            .unwrap_or_else(|error| panic!("[{idx}] first pass dropped comments: {error}\n{src}"));
        let second = format_source_checked(&first.output, &opts).unwrap_or_else(|error| {
            panic!(
                "[{idx}] second pass dropped comments: {error}\nINPUT:\n{src}\nFIRST:\n{}",
                first.output
            )
        });
        let _ = format_source(&second.output, &opts);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn proptest_random_java_like_inputs_never_panic_or_drop_comments(
        src in "[a-zA-Z0-9_{}();,.=+<>/\\*\\n \\t\"'@?-]{0,160}"
    ) {
        let opts = FormatOptions::default();
        let first = format_source_checked(&src, &opts)
            .expect("formatter must never drop comments on arbitrary input");
        let second = format_source(&first.output, &opts);
        let _ = second;
    }

    #[test]
    fn proptest_generated_valid_java_classes_are_always_idempotent(
        field_count in 0usize..5,
        method_count in 0usize..4,
        val in 0i32..1000,
    ) {
        let mut src = String::from("package com.gen;\nimport java.util.List;\nimport static java.lang.Math.abs;\npublic class Gen {\n");
        for i in 0..field_count {
            let _ = writeln!(src, "static private final int f{i}={val}+1;// field {i}");
        }
        for i in 0..method_count {
            let _ = writeln!(
                src,
                "/* m{i} */ public int m{i}(int a,int b){{if(a>b){{return abs(a-b);}}return a+b;}}"
            );
        }
        src.push_str("}\n");

        let opts = FormatOptions::default();
        let first = format_source_checked(&src, &opts).expect("first pass");
        let second = format_source_checked(&first.output, &opts).expect("second pass");
        prop_assert_eq!(first.output, second.output);
    }
}
