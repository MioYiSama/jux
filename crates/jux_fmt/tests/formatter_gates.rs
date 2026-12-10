//! Comprehensive M1A formatter gate tests: golden formatting, Java 8–25 coverage,
//! zero-comment-loss accounting, `@formatter:off`, fault-tolerant `ERROR` preservation,
//! pure-syntax import sorting, modifier normalization, config resolution, and proptest.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use jux_fmt::{
    FormatOptions, FormatSession, ImportGroup, IndentStyle, LineEnding, StylePreset, format_source,
    format_source_checked,
};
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
