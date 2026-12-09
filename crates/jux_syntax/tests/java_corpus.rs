//! Java 8–25 valid corpus tests (anti-vacuous gate: 0 ERROR nodes, 0 parse errors,
//! structural AST assertions, and 100% lossless round-trip).

use std::fmt::Write as _;

use jux_syntax::ast::{AstNode, BlockOrLazy, MemberDecl, SourceFile, TypeDecl};
use jux_syntax::{ParseMode, SyntaxKind, parse};

fn assert_clean_parse(name: &str, src: &str) -> jux_syntax::Parse {
    // Verify BOTH Full and Chameleon modes preserve exact source bytes with 0 errors.
    let full = parse(src, ParseMode::Full);
    assert_eq!(
        full.syntax().to_full_string(),
        src,
        "[{name}] Full mode failed lossless round-trip"
    );
    assert!(
        full.errors().is_empty(),
        "[{name}] Full mode reported syntax errors: {:?}",
        full.errors()
    );
    let error_nodes: Vec<_> = full
        .syntax()
        .descendants()
        .filter(|n| n.kind() == SyntaxKind::Error)
        .collect();
    assert!(
        error_nodes.is_empty(),
        "[{name}] Full mode emitted ERROR CST nodes: {error_nodes:?}"
    );

    let cham = parse(src, ParseMode::Chameleon);
    assert_eq!(
        cham.syntax().to_full_string(),
        src,
        "[{name}] Chameleon mode failed lossless round-trip"
    );
    assert!(
        cham.errors().is_empty(),
        "[{name}] Chameleon mode reported syntax errors: {:?}",
        cham.errors()
    );
    let cham_errors: Vec<_> = cham
        .syntax()
        .descendants()
        .filter(|n| n.kind() == SyntaxKind::Error)
        .collect();
    assert!(
        cham_errors.is_empty(),
        "[{name}] Chameleon mode emitted ERROR CST nodes: {cham_errors:?}"
    );

    full
}

const JAVA_8_SHOWCASE_SRC: &str = r#"
@Deprecated
package com.example.java8;

import java.util.*;
import static java.util.Collections.emptyList;

/**
 * Guava-style generic class exercising Java 8 syntax and tricky disambiguations.
 */
@SuppressWarnings({"unchecked", "rawtypes"})
public abstract class GenericShowcase<K extends Comparable<? super K> & java.io.Serializable, V>
    extends Object
    implements Map.Entry<K, List<Set<V>>>, Iterable<V> {

    private static final double HEX_FLOAT = 0x1.fp+3d;
    private final Map<K, List<Set<V>>> cache = new HashMap<>();
    int cStyleArray[] = {1, 2, 3,};

    static {
        // Static initializer
        int a = 1, b = 2, c = 3, d = 4;
        boolean cmp = a < b && c > d;
        int shifted = (a >> 1) + (b >>> 1) + (c << 2);
        boolean ge = a >= b;
        a >>= 1;
        b >>>= 1;
    }

    public <T extends V> List<@NonNull T> transform(
        GenericShowcase<K, V> this,
        final @NonNull List<? extends T> input,
        String @A [] @B ... extras
    ) throws IllegalStateException, java.io.IOException {
        // Disambiguate casts vs subtraction vs intersection casts vs lambdas
        int neg = (int) -1;
        int sub = (neg) - 2;
        Object raw = input;
        Runnable r = (Runnable & java.io.Serializable) () -> {
            System.out.println("run");
        };
        java.util.function.Function<String, Integer> f1 = s -> s.length();
        java.util.function.BiFunction<Integer, Integer, Integer> f2 = (x, y) -> x + y;
        java.util.function.BiFunction<Integer, Integer, Integer> f3 = (final Integer x, Integer y) -> x * y;

        // Method references & class literals
        java.util.function.Function<List<String>, Integer> m1 = List<String>::size;
        java.util.function.IntFunction<int[]> m2 = int[]::new;
        java.util.function.IntFunction<String[]> m3 = String[]::new;
        Class<?> c1 = int.class;
        Class<?> c2 = int[].class;
        Class<?> c3 = void.class;
        Class<?> c4 = String[].class;
        Class<?> c5 = Map.Entry.class;

        // Explicit generic call & qualified inner creation
        List<T> out = Collections.<T>emptyList();
        Inner inner = this.new Inner("ok") {
            @Override
            public String toString() {
                return GenericShowcase.this.toString();
            }
        };

        // Try-with-resources & multi-catch
        try (AutoCloseable res = () -> {}) {
            outer:
            for (int i = 0; i < 10; i++) {
                if (i == 5) break outer;
                continue;
            }
        } catch (IllegalArgumentException | IllegalStateException e) {
            assert e != null : "non-null";
            throw e;
        } finally {
            r.run();
        }
        return out;
    }

    public int legacyReturnArray()[] {
        return new int[]{1, 2};
    }

    public enum Color implements Runnable {
        RED(1) {
            @Override
            public void run() {}
        },
        GREEN(2),;

        private final int code;
        Color(int code) { this.code = code; }
        @Override public void run() {}
    }

    public @interface CustomAnn {
        String value() default "default";
        int[] nums() default {1, 2};
    }

    public class Inner {
        Inner(String s) {}
    }
}
"#;

#[test]
fn java_8_generics_lambdas_annotations_and_disambiguation() {
    let src = JAVA_8_SHOWCASE_SRC;

    let parsed = assert_clean_parse("java_8_generics_lambdas", src);
    let Some(SourceFile::CompilationUnit(cu)) = parsed.tree() else {
        panic!("expected ordinary CompilationUnit");
    };
    assert_eq!(
        cu.package_decl().and_then(|p| p.name()).map(|n| n
            .syntax()
            .text_range()
            .slice(src)
            .unwrap_or("")),
        Some("com.example.java8")
    );
    let imports: Vec<_> = cu.imports().collect();
    assert_eq!(imports.len(), 2);
    assert!(!imports[0].is_static());
    assert!(imports[0].is_wildcard());
    assert!(imports[1].is_static());

    let decls: Vec<_> = cu.type_decls().collect();
    assert_eq!(decls.len(), 1);
    let TypeDecl::Class(cls) = &decls[0] else {
        panic!("expected ClassDecl");
    };
    assert_eq!(
        cls.name().map(|t| t.text().to_owned()).as_deref(),
        Some("GenericShowcase")
    );
    let type_params: Vec<_> = cls
        .type_params()
        .expect("type params")
        .params()
        .filter_map(|p| p.name().map(|t| t.text().to_owned()))
        .collect();
    assert_eq!(type_params, vec!["K", "V"]);

    // Verify `(neg) - 2` parsed as BinaryExpr (not CastExpr), while `(int) -1` parsed as CastExpr.
    let cast_count = parsed
        .syntax()
        .descendants()
        .filter(|n| n.kind() == SyntaxKind::CastExpr)
        .count();
    assert_eq!(
        cast_count, 2,
        "expected exactly 2 CastExprs ((int) -1 and intersection cast)"
    );
}

#[test]
fn java_9_to_11_modules_var_and_contextual_keywords_as_identifiers() {
    let module_src = r"
import java.sql.Driver;

@Deprecated
open module com.example.app {
    requires transitive java.logging;
    requires static java.sql;
    exports com.example.api to com.example.client, com.example.test;
    opens com.example.internal;
    uses Driver;
    provides Driver with com.example.MyDriver, com.example.BackupDriver;
}
";
    let mod_parse = assert_clean_parse("module_info", module_src);
    let Some(SourceFile::ModuleCompilationUnit(mcu)) = mod_parse.tree() else {
        panic!("expected ModuleCompilationUnit");
    };
    let mdecl = mcu.module_decl().expect("module decl");
    assert!(mdecl.is_open());
    assert_eq!(
        mdecl
            .name()
            .and_then(|n| n.syntax().text_range().slice(module_src)),
        Some("com.example.app")
    );

    // Contextual keywords used as normal variable/method names must remain valid!
    let contextual_src = r#"
import module.LegacyHelper;

public class ContextualNames {
    int record = 1;
    int sealed = 2;
    int permits = 3;
    int yield = 4;
    int when = 5;
    int value = 6;

    void demo(AutoCloseable r1) throws Exception {
        var list = java.util.List.of(1, 2, 3);
        try (r1; var r2 = r1;) {
            yield = yield + 1;
            yield++;
            var f = (var a, @SuppressWarnings("all") var b) -> a + b;
            for (var item : list) {
                record += item;
            }
        }
    }
}
"#;
    let ctx_parse = assert_clean_parse("contextual_keywords", contextual_src);
    let Some(SourceFile::CompilationUnit(cu)) = ctx_parse.tree() else {
        panic!("expected CompilationUnit");
    };
    let imp = cu.imports().next().expect("import");
    // `import module.LegacyHelper;` is a package named `module`, NOT a module import!
    assert!(!imp.is_module());
}

#[test]
fn java_14_to_21_records_sealed_text_blocks_switch_and_patterns() {
    let src = r#"
package com.example.modern;

public sealed interface Shape permits Circle, Rectangle, Square {
    double area();
}

public record Circle(double radius) implements Shape {
    public Circle {
        if (radius < 0) {
            throw new IllegalArgumentException("negative");
        }
    }

    @Override
    public double area() {
        return Math.PI * radius * radius;
    }
}

public non-sealed class Rectangle implements Shape {
    private final double w, h;
    public Rectangle(double w, double h) { this.w = w; this.h = h; }
    @Override public double area() { return w * h; }
}

public final class Square extends Rectangle {
    public Square(double side) { super(side, side); }
}

record Pair<A, B>(A first, B second) {}

class PatternMatcher {
    static final String SQL = """
        SELECT id, name
        FROM users \
        WHERE active = true \s
        AND tag = \"\"\"vip\"\"\"
        """;

    String describe(Object obj) {
        if (obj instanceof Pair(Circle(double r), String label)) {
            return label + ":" + r;
        }
        return switch (obj) {
            case null, default -> "other";
            case Circle(double r) when r > 10.0 -> {
                yield "big circle";
            }
            case Circle c -> "small circle";
            case Pair<String, Integer>(var a, var b) when b > 0 -> a;
            case String s -> s.trim();
        };
    }

    int classicSwitchWithYield(int code) {
        return switch (code) {
            case 1:
            case 2:
                yield 10;
            default:
                yield 0;
        };
    }
}
"#;
    let parsed = assert_clean_parse("java_14_to_21_modern", src);
    let Some(SourceFile::CompilationUnit(cu)) = parsed.tree() else {
        panic!("expected CompilationUnit");
    };
    let names: Vec<_> = cu
        .type_decls()
        .filter_map(|d| d.name().map(|t| t.text().to_owned()))
        .collect();
    assert_eq!(
        names,
        vec![
            "Shape",
            "Circle",
            "Rectangle",
            "Square",
            "Pair",
            "PatternMatcher"
        ]
    );

    // Check compact constructor on Circle record.
    let TypeDecl::Record(circle) = cu.type_decls().nth(1).expect("Circle") else {
        panic!("expected RecordDecl");
    };
    let members: Vec<_> = circle.body().expect("body").members().collect();
    assert!(
        matches!(members[0], MemberDecl::CompactConstructor(_)),
        "expected CompactConstructorDecl, got {:?}",
        members[0]
    );

    // Check `non-sealed` modifier token on Rectangle.
    let has_non_sealed = parsed
        .syntax()
        .descendants_with_tokens()
        .filter_map(jux_syntax::SyntaxElement::into_token)
        .any(|t| t.kind() == SyntaxKind::NonSealedKw && t.text() == "non-sealed");
    assert!(has_non_sealed, "expected NonSealedKw token");
}

#[test]
fn java_22_to_25_jep_456_467_511_512_513_and_primitive_patterns() {
    // 1. JEP 511 (`import module`), JEP 467 (`///` Markdown Javadoc), JEP 456 (`_`),
    //    JEP 513 (Flexible Constructor Bodies), and primitive patterns.
    let class_src = r#"
import module java.base;

/// # Flexible Constructor & Modern Java 25 Showcase
///
/// Uses [java.util.List] and JEP 513 prologues.
public class FlexibleChild extends FlexibleParent {
    private final int validated;

    public FlexibleChild(int raw, List<String> items) {
        // JEP 513: statements before super(...)!
        if (raw < 0) {
            throw new IllegalArgumentException("raw must be >= 0");
        }
        int computed = raw * 2;
        this.validated = computed;
        super(computed);
        for (var _ : items) {
            var _ = computed;
        }
    }

    int classify(Object value) {
        if (value instanceof int i) {
            return i;
        }
        return switch (value) {
            case int n when n > 100 -> n;
            case Point(int x, _) -> x;
            case String _ -> 1;
            case _ -> 0;
        };
    }

    void catchUnnamed() {
        try {
            Integer.parseInt("bad");
        } catch (NumberFormatException _) {
            java.util.function.Function<String, Integer> ignore = _ -> 42;
        }
    }
}
"#;
    let class_parse = assert_clean_parse("java_25_class_features", class_src);
    let Some(SourceFile::CompilationUnit(cu)) = class_parse.tree() else {
        panic!("expected CompilationUnit");
    };
    let imp = cu.imports().next().expect("module import");
    assert!(imp.is_module(), "expected JEP 511 `import module`");

    // Verify JEP 513 ExplicitCtorInvocation inside constructor body.
    let has_explicit_ctor = class_parse
        .syntax()
        .descendants()
        .any(|n| n.kind() == SyntaxKind::ExplicitCtorInvocation);
    assert!(has_explicit_ctor, "expected ExplicitCtorInvocation node");

    // 2. JEP 512 Compact Source File (no outer `class` wrapper).
    let compact_src = r#"
import module java.base;

String greeting = "Hello, Java 25!";

record Point(int x, int y) {}

/// Compact main method.
void main() {
    var p = new Point(3, 4);
    IO.println(greeting + " " + p);
}
"#;
    let compact_parse = assert_clean_parse("jep_512_compact_source_file", compact_src);
    let Some(SourceFile::CompactCompilationUnit(compact)) = compact_parse.tree() else {
        panic!("expected CompactCompilationUnit for JEP 512 source file");
    };
    assert_eq!(compact.imports().count(), 1);
    let members: Vec<_> = compact.members().collect();
    assert_eq!(members.len(), 3, "expected field + record + main method");
    assert!(matches!(members[0], MemberDecl::Field(_)));
    assert!(matches!(members[1], MemberDecl::Type(TypeDecl::Record(_))));
    let MemberDecl::Method(main_fn) = &members[2] else {
        panic!("expected MethodDecl for `void main()`");
    };
    assert_eq!(
        main_fn.name().map(|t| t.text().to_owned()).as_deref(),
        Some("main")
    );
}

#[test]
fn openjdk_25_real_world_disambiguation_regressions() {
    let src = r"
class OpenJdkRegressions {
    static final long CKM_MD2 = 1L;
    static final long CKM_MD5 = 2L;

    enum Tag { BINDING, RECORD, OTHER }

    int switchArrowAndCastLabels(Tag tag, long mechanism, Object expr) {
        int a = switch (tag) {
            case BINDING -> 1;
            case RECORD -> 2;
            case OTHER -> { yield 3; }
        };
        int b = switch ((int) mechanism) {
            case (int) CKM_MD2, (int) CKM_MD5 -> 16;
            default -> 0;
        };
        int c = switch (expr) {
            case String s when (s.isEmpty() || s.isBlank()) -> 0;
            case Object o -> o.hashCode();
        };
        java.util.function.BiFunction<Integer, Integer, Integer> fn =
            a > 0
                ? (x, y) -> { return x + y; }
                : (x, y) -> x - y;
        char hi = '\uD835', lo = '\uDD04';
        return a + b + c + fn.apply((int) hi, (int) lo);
    }
}
";
    assert_clean_parse("openjdk_25_regressions", src);
}

#[test]
fn unicode_escape_source_parses_cleanly_and_preserves_original_bytes() {
    // `\u0063lass` = `class`, `\u0076ar` = `var`
    let src = "\\u0063lass UnicodeDemo { void m() { \\u0076ar x = 1; } }";
    let parsed = assert_clean_parse("unicode_escape_class", src);
    let Some(SourceFile::CompilationUnit(cu)) = parsed.tree() else {
        panic!("expected CompilationUnit");
    };
    let TypeDecl::Class(cls) = cu.type_decls().next().expect("class") else {
        panic!("expected ClassDecl");
    };
    assert_eq!(
        cls.name().map(|t| t.text().to_owned()).as_deref(),
        Some("UnicodeDemo")
    );
    assert_eq!(parsed.syntax().to_full_string(), src);
}

#[test]
fn bounded_lookahead_handles_deep_comparisons_and_nested_generics_linearly() {
    // 1. 40 chained `<` comparisons that look like generic prefixes must NOT blow up exponentially!
    let mut cmp_expr = String::from("class Linear { boolean f() { return ");
    for i in 0..40 {
        if i > 0 {
            cmp_expr.push_str(" && ");
        }
        let _ = write!(cmp_expr, "a{i} < b{i}");
    }
    cmp_expr.push_str("; } }");
    assert_clean_parse("chained_comparisons", &cmp_expr);

    // 2. Deeply nested generics with adjacent `>>>>>>>>` closing angle brackets!
    let nested_generics =
        "class Deep { Map<String, List<Set<Map<Integer, List<Set<String>>>>>> x; }";
    let parsed = assert_clean_parse("deep_nested_generics", nested_generics);
    let type_arg_lists = parsed
        .syntax()
        .descendants()
        .filter(|n| n.kind() == SyntaxKind::TypeArgList)
        .count();
    assert_eq!(
        type_arg_lists, 6,
        "all 6 nested TypeArgLists must be balanced"
    );

    // 3. Pathological 400-level nested parens must NOT overflow stack and must round-trip!
    let mut deep_parens = String::from("class DeepParens { int x = ");
    for _ in 0..400 {
        deep_parens.push('(');
    }
    deep_parens.push('1');
    for _ in 0..400 {
        deep_parens.push(')');
    }
    deep_parens.push_str("; }");
    let p = parse(&deep_parens, ParseMode::Full);
    assert_eq!(p.syntax().to_full_string(), deep_parens);
}

#[test]
fn chameleon_lazy_block_inflation_reparse_and_structural_sharing() {
    let src = r"public class Calc {
    public int add(int a, int b) {
        return a + b;
    }

    public int mul(int a, int b) {
        int res = a * b;
        return res;
    }

    public int sub(int a, int b) {
        return a - b;
    }
}
";
    let mut cache = jux_syntax::NodeCache::new();
    let cham = jux_syntax::parse_with_cache(src, ParseMode::Chameleon, &mut cache);
    assert!(cham.ok());
    assert_eq!(cham.syntax().to_full_string(), src);

    let Some(SourceFile::CompilationUnit(cu)) = cham.tree() else {
        panic!("expected CompilationUnit");
    };
    let TypeDecl::Class(cls) = cu.type_decls().next().expect("class") else {
        panic!("expected ClassDecl");
    };
    let methods: Vec<_> = cls
        .body()
        .expect("body")
        .members()
        .filter_map(|m| match m {
            MemberDecl::Method(md) => Some(md),
            _ => None,
        })
        .collect();
    assert_eq!(methods.len(), 3);

    // Every method body must be a LazyBlock in Chameleon mode (zero ReturnStmt inside).
    assert_eq!(
        cham.syntax()
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::ReturnStmt)
            .count(),
        0,
        "Chameleon mode must not eagerly parse method bodies"
    );
    let BlockOrLazy::Lazy(mul_lazy) = methods[1].body().expect("mul body") else {
        panic!("expected LazyBlock for mul");
    };

    // On-demand inflation parses just `mul`'s block with zero errors and exact text.
    let inflated = jux_syntax::inflate_lazy_block_with_cache(mul_lazy.syntax(), &mut cache);
    assert!(inflated.ok(), "inflation errors: {:?}", inflated.errors());
    assert_eq!(inflated.syntax().kind(), SyntaxKind::Block);
    assert_eq!(
        inflated.syntax().to_full_string(),
        mul_lazy.syntax().to_full_string()
    );
    assert_eq!(
        inflated
            .syntax()
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::ReturnStmt)
            .count(),
        1
    );

    // Incremental block reparse of `mul` preserves pointer identity of `add` and `sub` GreenNodes!
    let add_green_before = methods[0].syntax().green().clone();
    let sub_green_before = methods[2].syntax().green().clone();

    let new_mul_block = "{\n        return a * b * 2;\n    }\n";
    let reparsed = jux_syntax::reparse_block(mul_lazy.syntax(), new_mul_block, &mut cache)
        .expect("balanced block must support incremental reparse");
    assert!(reparsed.ok());
    let expected_src = src.replace(
        "{\n        int res = a * b;\n        return res;\n    }\n",
        new_mul_block,
    );
    assert_eq!(reparsed.syntax().to_full_string(), expected_src);

    // Verify structural sharing: untouched sibling methods keep identical Arc allocations!
    let Some(SourceFile::CompilationUnit(cu_after)) = reparsed.tree() else {
        panic!("expected CompilationUnit");
    };
    let TypeDecl::Class(cls_after) = cu_after.type_decls().next().expect("class") else {
        panic!("expected ClassDecl");
    };
    let methods_after: Vec<_> = cls_after
        .body()
        .expect("body")
        .members()
        .filter_map(|m| match m {
            MemberDecl::Method(md) => Some(md),
            _ => None,
        })
        .collect();
    assert!(
        add_green_before.ptr_eq(methods_after[0].syntax().green()),
        "untouched `add` GreenNode must be structurally shared"
    );
    assert!(
        sub_green_before.ptr_eq(methods_after[2].syntax().green()),
        "untouched `sub` GreenNode must be structurally shared"
    );
    assert!(matches!(
        methods_after[1].body(),
        Some(BlockOrLazy::Block(_))
    ));

    // Unbalanced edit forces `reparse_block` to return `None` (full reparse fallback).
    assert!(jux_syntax::reparse_block(mul_lazy.syntax(), "{ return a;", &mut cache).is_none());
}

#[test]
#[ignore = "requires JUX_CORPUS_DIR pointing to an external clean Java corpus"]
fn external_corpus_directory_zero_panic_zero_error_and_lossless() {
    let dir = require_nonempty_env("JUX_CORPUS_DIR");
    let files = collect_java_files_sorted(std::path::Path::new(&dir));
    assert!(!files.is_empty(), "no regular .java files found in {dir}");

    let mut cache = jux_syntax::NodeCache::new();
    let mut parsed_count = 0usize;
    let mut failures = Vec::new();
    for path in &files {
        let src = read_java_source(path);
        let full = assert_lossless_round_trip(path, &src, &mut cache);
        if !full.errors().is_empty() {
            failures.push(format!(
                "{}: {} error(s), first: {:?}",
                path.display(),
                full.errors().len(),
                full.errors()[0]
            ));
        }
        parsed_count += 1;
    }

    report_parsed_count("external_corpus_directory", parsed_count, &dir);
    assert!(
        failures.is_empty(),
        "parsed {parsed_count} files, {} had errors (showing first 30):\n{}",
        failures.len(),
        failures
            .iter()
            .take(30)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
#[ignore = "requires JUX_CORPUS_DIR and JUX_EXPECTED_FILES for pinned external corpus gate"]
fn pinned_external_corpus_round_trips() {
    let dir = require_nonempty_env("JUX_CORPUS_DIR");
    let expected_raw = require_nonempty_env("JUX_EXPECTED_FILES");
    let expected_files: usize = expected_raw.parse().unwrap_or_else(|err| {
        panic!("JUX_EXPECTED_FILES must be a positive integer, got {expected_raw:?}: {err}")
    });
    assert!(
        expected_files > 0,
        "JUX_EXPECTED_FILES must be positive, got {expected_files}"
    );

    let files = collect_java_files_sorted(std::path::Path::new(&dir));
    let mut cache = jux_syntax::NodeCache::new();
    let mut parsed_count = 0usize;
    for path in &files {
        let src = read_java_source(path);
        let _full = assert_lossless_round_trip(path, &src, &mut cache);
        parsed_count += 1;
    }

    report_parsed_count("pinned_external_corpus_round_trips", parsed_count, &dir);
    assert_eq!(
        parsed_count, expected_files,
        "pinned corpus file count mismatch in {dir}: parsed {parsed_count}, expected {expected_files}"
    );
}

fn require_nonempty_env(name: &str) -> String {
    let value = std::env::var(name)
        .unwrap_or_else(|err| panic!("missing required environment variable {name}: {err}"));
    assert!(
        !value.trim().is_empty(),
        "environment variable {name} must not be empty"
    );
    value
}

fn read_java_source(path: &std::path::Path) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("failed to read {} as UTF-8: {err}", path.display()))
}

fn assert_lossless_round_trip(
    path: &std::path::Path,
    src: &str,
    cache: &mut jux_syntax::NodeCache,
) -> jux_syntax::Parse {
    let full = jux_syntax::parse_with_cache(src, ParseMode::Full, cache);
    assert_eq!(
        full.syntax().to_full_string(),
        src,
        "Full round-trip failed on {}",
        path.display()
    );
    let cham = jux_syntax::parse_with_cache(src, ParseMode::Chameleon, cache);
    assert_eq!(
        cham.syntax().to_full_string(),
        src,
        "Chameleon round-trip failed on {}",
        path.display()
    );
    full
}

#[expect(
    clippy::print_stdout,
    reason = "explicit ignored external corpus gate reports parsed count when run with --nocapture"
)]
fn report_parsed_count(gate: &str, parsed_count: usize, dir: &str) {
    println!("{gate}: parsed {parsed_count} regular .java files from {dir} with 0 byte mismatches");
}

fn collect_java_files_sorted(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    collect_java_files(dir, &mut files);
    files.sort();
    files
}

fn collect_java_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let entries = std::fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("failed to read corpus directory {}: {err}", dir.display()));
    for entry in entries {
        let entry = entry.unwrap_or_else(|err| {
            panic!("failed to read directory entry in {}: {err}", dir.display())
        });
        let path = entry.path();
        let file_type = entry
            .file_type()
            .unwrap_or_else(|err| panic!("failed to inspect entry {}: {err}", path.display()));
        if file_type.is_dir() {
            collect_java_files(&path, out);
        } else if file_type.is_file() && path.extension().and_then(|e| e.to_str()) == Some("java") {
            out.push(path);
        }
    }
}
