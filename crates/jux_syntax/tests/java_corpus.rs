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

#[test]
fn yield_disambiguates_lambda_parameters_from_call_arguments() {
    let parsed = assert_clean_parse(
        "yield lambdas and calls",
        "class C { void f() { yield(); yield((Map<String, String>) null, 2); } \
         Object g(int i) { return switch (i) { \
         case 0 -> { yield () -> i; } \
         case 1 -> { yield (a, b) -> a; } \
         default -> { yield (int a, int b) -> b; } }; } }",
    );
    let nodes = parsed.syntax();
    assert_eq!(
        nodes
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::YieldStmt)
            .count(),
        3
    );
    assert_eq!(
        nodes
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::LambdaExpr)
            .count(),
        3
    );
    assert_eq!(
        nodes
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::CallExpr)
            .count(),
        2
    );
}

#[test]
fn string_template_processors_parse_as_template_expressions() {
    let parsed = assert_clean_parse(
        "string template processors",
        "class C { void f() { list.get(0).\"\"; Object s = STR.\"hello\"; \
         Object t = STR.\"\"\"\nhello\n\"\"\"; } }",
    );
    assert_eq!(
        parsed
            .syntax()
            .descendants()
            .filter(|node| node.kind() == SyntaxKind::TemplateExpr)
            .count(),
        3
    );
}

#[test]
fn annotated_method_reference_types_parse() {
    assert_clean_parse(
        "annotated method references",
        "class C { Object f() { return @A Outer.Inner<@B String>::<@C Integer>new; } \
         Object g() { return @A @B Ext::<@C Integer>method; } }",
    );
}

#[test]
fn statement_expressions_and_assignment_targets() {
    assert_clean_parse(
        "valid statement expressions",
        "class C { void f() { int x = 0; (x) = 1; ++x; x++; call(); new C(); \
         for (x = 0; x < 3; x++, call()) {} } }",
    );
    for src in [
        "class C { void f() { int x = 0; (x = 1); } }",
        "class C { void f() { int x = 0; for (; ; (x++)) {} } }",
        "class C { void f() { int a, b, c, d; a = true ? b = c : c = d; } }",
        "class C { void[] f(void[][] x) { return null; } }",
    ] {
        let parsed = parse(src, ParseMode::Full);
        assert!(!parsed.ok(), "expected an error for {src}");
        assert_eq!(parsed.syntax().to_full_string(), src);
    }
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
fn java_identifier_properties_parse_cleanly() {
    let src = "class Names { int ֏field; int ＄field; int ‿field; int 𐐀field; void aा‌() {} }";
    assert_clean_parse("identifier properties", src);
}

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

    let methods = class_methods(&cham);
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
    let reparsed = cham
        .reparse_block(mul_lazy.syntax(), new_mul_block, &mut cache)
        .expect("balanced block must support incremental reparse");
    assert!(reparsed.ok());
    let expected_src = src.replace(
        "{\n        int res = a * b;\n        return res;\n    }\n",
        new_mul_block,
    );
    assert_eq!(reparsed.syntax().to_full_string(), expected_src);

    // Verify structural sharing: untouched sibling methods keep identical Arc allocations!
    let methods_after = class_methods(&reparsed);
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
    assert!(
        cham.reparse_block(mul_lazy.syntax(), "{ return a;", &mut cache)
            .is_none()
    );
}

fn class_methods(parse: &jux_syntax::Parse) -> Vec<jux_syntax::ast::MethodDecl> {
    let Some(SourceFile::CompilationUnit(cu)) = parse.tree() else {
        panic!("expected CompilationUnit");
    };
    let TypeDecl::Class(cls) = cu.type_decls().next().expect("expected ClassDecl") else {
        panic!("expected ClassDecl");
    };
    cls.body()
        .expect("expected class body")
        .members()
        .filter_map(|m| match m {
            MemberDecl::Method(md) => Some(md),
            _ => None,
        })
        .collect()
}

fn error_signatures(parse: &jux_syntax::Parse) -> Vec<(&str, u32, u32)> {
    parse
        .errors()
        .iter()
        .map(|err| {
            (
                err.message.as_str(),
                err.range.start().as_u32(),
                err.range.end().as_u32(),
            )
        })
        .collect()
}

#[test]
fn incremental_diagnostics_syntax_error_rebases_with_multibyte_and_leading_trivia() {
    let src = concat!(
        "public class Calc {\n",
        "    // 注释 🎉\n",
        "    public String greet() {\n",
        "        return \"你好🚀\";\n",
        "    }\n",
        "\n",
        "    public int mul(int a, int b)\n",
        "    {\n",
        "        return a * b;\n",
        "    }\n",
        "\n",
        "    public int sub(int a, int b) {\n",
        "        return a - b;\n",
        "    }\n",
        "}\n",
    );
    let mut cache = jux_syntax::NodeCache::new();
    let parsed = jux_syntax::parse_with_cache(src, ParseMode::Full, &mut cache);
    assert!(parsed.ok(), "initial errors: {:?}", parsed.errors());

    let methods = class_methods(&parsed);
    assert_eq!(methods.len(), 3);
    let BlockOrLazy::Block(mul_block) = methods[1].body().expect("mul body") else {
        panic!("expected Full Block for mul");
    };
    assert_ne!(
        mul_block.syntax().full_range().start(),
        mul_block.syntax().text_range().start(),
        "test fixture must have leading trivia before `{{` so full_range != text_range"
    );

    let greet_green_before = methods[0].syntax().green().clone();
    let sub_green_before = methods[2].syntax().green().clone();

    let edited_block = "    {\n        int broken = ;\n        return a;\n    }\n";
    let expected_src = src.replace(&mul_block.syntax().to_full_string(), edited_block);

    let reparsed = parsed
        .reparse_block(mul_block.syntax(), edited_block, &mut cache)
        .expect("balanced block edit on clean Full tree must reparse incrementally");
    assert_eq!(reparsed.syntax().to_full_string(), expected_src);
    assert!(!reparsed.ok(), "edited block must report syntax error");

    let oracle = jux_syntax::parse_with_cache(&expected_src, ParseMode::Full, &mut cache);
    assert!(!oracle.ok());
    assert_eq!(
        error_signatures(&reparsed),
        error_signatures(&oracle),
        "rebased incremental diagnostics must match fresh Full parse"
    );

    let err = &reparsed.errors()[0];
    assert_eq!(
        &expected_src[err.range.start().as_usize()..err.range.end().as_usize()],
        ";",
        "diagnostic span must point directly at the `;` token in the edited source"
    );

    let methods_after = class_methods(&reparsed);
    assert!(greet_green_before.ptr_eq(methods_after[0].syntax().green()));
    assert!(sub_green_before.ptr_eq(methods_after[2].syntax().green()));
}

#[test]
fn incremental_diagnostics_lexical_error_rebases_to_file_coordinates() {
    let src = concat!(
        "public class LexCase {\n",
        "    public String prefix() {\n",
        "        return \"文字✨\";\n",
        "    }\n",
        "\n",
        "    public int target(int a)\n",
        "    {\n",
        "        return a;\n",
        "    }\n",
        "}\n",
    );
    let mut cache = jux_syntax::NodeCache::new();
    let parsed = jux_syntax::parse_with_cache(src, ParseMode::Full, &mut cache);
    assert!(parsed.ok(), "initial errors: {:?}", parsed.errors());

    let methods = class_methods(&parsed);
    let BlockOrLazy::Block(target_block) = methods[1].body().expect("target body") else {
        panic!("expected Full Block for target");
    };

    let edited_block = "    {\n        String s = \"unterminated\n        int ok = 1;\n        return a + #;\n    }\n";
    let expected_src = src.replace(&target_block.syntax().to_full_string(), edited_block);

    let reparsed = parsed
        .reparse_block(target_block.syntax(), edited_block, &mut cache)
        .expect("balanced block with lexical diagnostics must reparse incrementally");
    assert_eq!(reparsed.syntax().to_full_string(), expected_src);
    assert!(!reparsed.ok());

    let oracle = jux_syntax::parse_with_cache(&expected_src, ParseMode::Full, &mut cache);
    assert_eq!(
        error_signatures(&reparsed),
        error_signatures(&oracle),
        "rebased lexical and syntax diagnostics must match fresh Full parse"
    );
    assert!(
        reparsed
            .errors()
            .iter()
            .any(|e| e.message == "unterminated string literal"),
        "expected unterminated string literal diagnostic, got {:?}",
        reparsed.errors()
    );
    assert!(
        reparsed
            .errors()
            .iter()
            .any(|e| e.message == "unexpected character"
                && &expected_src[e.range.start().as_usize()..e.range.end().as_usize()] == "#"),
        "expected unexpected character diagnostic at `#`, got {:?}",
        reparsed.errors()
    );
}

#[test]
fn incremental_diagnostics_standalone_inflation_remains_local() {
    let src = concat!(
        "public class InflateLocal {\n",
        "    public int first() { return 1; }\n",
        "    public int second() {\n",
        "        int broken = ;\n",
        "        return 2;\n",
        "    }\n",
        "}\n",
    );
    let mut cache = jux_syntax::NodeCache::new();
    let cham = jux_syntax::parse_with_cache(src, ParseMode::Chameleon, &mut cache);
    assert!(cham.ok());

    let methods = class_methods(&cham);
    let BlockOrLazy::Lazy(second_lazy) = methods[1].body().expect("second body") else {
        panic!("expected LazyBlock for second");
    };
    let block_offset = second_lazy.syntax().full_range().start().as_u32();
    assert!(
        block_offset > 20,
        "second block must start well past offset 0"
    );

    let inflated = jux_syntax::inflate_lazy_block_with_cache(second_lazy.syntax(), &mut cache);
    assert!(!inflated.ok());

    let block_text = second_lazy.syntax().to_full_string();
    let standalone = jux_syntax::parse_block_text_with_cache(&block_text, &mut cache);
    assert_eq!(error_signatures(&inflated), error_signatures(&standalone));

    let err = &inflated.errors()[0];
    assert!(
        err.range.end().as_u32() < block_offset,
        "standalone inflation range {:?} must remain block-local, not rebased by {block_offset}",
        err.range
    );
    assert_eq!(
        &block_text[err.range.start().as_usize()..err.range.end().as_usize()],
        ";"
    );
}

#[test]
fn incremental_diagnostics_existing_error_elsewhere_falls_back() {
    let src = concat!(
        "public class BrokenFirst {\n",
        "    public int first() {\n",
        "        int broken = ;\n",
        "        return 1;\n",
        "    }\n",
        "    public int second() {\n",
        "        return 2;\n",
        "    }\n",
        "}\n",
    );
    let mut cache = jux_syntax::NodeCache::new();
    let parsed = jux_syntax::parse_with_cache(src, ParseMode::Full, &mut cache);
    assert!(!parsed.ok());

    let methods = class_methods(&parsed);
    let first_range = methods[0].syntax().full_range();
    assert!(
        parsed
            .errors()
            .iter()
            .any(|e| first_range.contains_range(e.range)),
        "first method must already contain an error: {:?}",
        parsed.errors()
    );

    let BlockOrLazy::Block(second_block) = methods[1].body().expect("second body") else {
        panic!("expected Full Block for second");
    };
    let edited_second = "{\n        return 42;\n    }\n";
    assert!(
        parsed
            .reparse_block(second_block.syntax(), edited_second, &mut cache)
            .is_none(),
        "clean edit in another member must fall back to full reparse when parse already has errors"
    );

    let edited_src = src.replace(&second_block.syntax().to_full_string(), edited_second);
    let full = jux_syntax::parse_with_cache(&edited_src, ParseMode::Full, &mut cache);
    assert!(
        !full.ok(),
        "fresh full parse must still report the first method's error"
    );
    assert!(
        full.errors()
            .iter()
            .any(|e| first_range.contains_range(e.range)),
        "fresh full parse errors {:?} must still include first method range {first_range:?}",
        full.errors()
    );
}

#[test]
fn incremental_diagnostics_fixing_erroneous_block_falls_back() {
    let src = concat!(
        "public class FixSecond {\n",
        "    public int first() { return 1; }\n",
        "    public int second() {\n",
        "        int broken = ;\n",
        "        return 2;\n",
        "    }\n",
        "}\n",
    );
    let mut cache = jux_syntax::NodeCache::new();
    let parsed = jux_syntax::parse_with_cache(src, ParseMode::Full, &mut cache);
    assert!(!parsed.ok());

    let methods = class_methods(&parsed);
    let BlockOrLazy::Block(second_block) = methods[1].body().expect("second body") else {
        panic!("expected Full Block for second");
    };
    let fixed_second = "{\n        int fixed = 2;\n        return fixed;\n    }\n";
    assert!(
        parsed
            .reparse_block(second_block.syntax(), fixed_second, &mut cache)
            .is_none(),
        "edit fixing an erroneous block must fall back to full reparse"
    );

    let edited_src = src.replace(&second_block.syntax().to_full_string(), fixed_second);
    let full = jux_syntax::parse_with_cache(&edited_src, ParseMode::Full, &mut cache);
    assert!(
        full.ok(),
        "fresh full parse after fix must be clean, got {:?}",
        full.errors()
    );
}

#[test]
fn incremental_diagnostics_foreign_root_falls_back() {
    let src = "public class Foreign {\n    public int m() {\n        return 1;\n    }\n}\n";
    let mut cache = jux_syntax::NodeCache::new();
    let p1 = jux_syntax::parse_with_cache(src, ParseMode::Full, &mut cache);
    let p2 = jux_syntax::parse_with_cache(src, ParseMode::Full, &mut cache);
    assert!(p1.ok());
    assert!(p2.ok());

    let p2_methods = class_methods(&p2);
    let BlockOrLazy::Block(p2_block) = p2_methods[0].body().expect("p2 body") else {
        panic!("expected Full Block");
    };
    assert!(
        p1.reparse_block(
            p2_block.syntax(),
            "{\n        return 2;\n    }\n",
            &mut cache
        )
        .is_none(),
        "target block from a different parse root must return None even for identical text"
    );

    let p1_methods = class_methods(&p1);
    assert!(
        p1.reparse_block(
            p1_methods[0].syntax(),
            "{\n        return 2;\n    }\n",
            &mut cache
        )
        .is_none(),
        "non-block node from the same parse root must return None"
    );
}

fn node_structure_kinds(root: &jux_syntax::SyntaxNode) -> Vec<SyntaxKind> {
    root.descendants().map(|n| n.kind()).collect()
}

fn type_arg_gt_slices<'a>(root: &jux_syntax::SyntaxNode, src: &'a str) -> Vec<&'a str> {
    root.descendants()
        .filter(|n| n.kind() == SyntaxKind::TypeArgList)
        .flat_map(|n| {
            n.children_with_tokens()
                .filter_map(jux_syntax::SyntaxElement::into_token)
                .filter(|t| t.kind() == SyntaxKind::Gt)
        })
        .map(|t| t.text_range().slice(src).expect("valid Gt slice"))
        .collect()
}

#[test]
fn escaped_right_angle_nested_generics_match_plain_structure_and_preserve_slices() {
    // 1. Two-level nested generic: plain vs mixed literal/escaped `>`.
    let plain_two = r"class Box<T> { List<List<T>> field; }";
    let escaped_two_right = r"class Box<T> { List<List<T>\u003e field; }";
    let escaped_two_left = r"class Box<T> { List<List<T\u003e> field; }";

    let plain_two_parse = assert_clean_parse("plain_two_level_generic", plain_two);
    for (name, escaped_src, expected_gts) in [
        ("escaped_two_right", escaped_two_right, vec![r"\u003e", ">"]),
        ("escaped_two_left", escaped_two_left, vec![">", r"\u003e"]),
    ] {
        let escaped_parse = assert_clean_parse(name, escaped_src);
        assert_eq!(
            node_structure_kinds(&escaped_parse.syntax()),
            node_structure_kinds(&plain_two_parse.syntax()),
            "[{name}] CST node structure must match plain nested generic"
        );
        let type_arg_lists = escaped_parse
            .syntax()
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::TypeArgList)
            .count();
        assert_eq!(type_arg_lists, 2, "[{name}] expected 2 TypeArgList nodes");
        // Descendant order visits outer TypeArgList before inner TypeArgList.
        assert_eq!(
            type_arg_gt_slices(&escaped_parse.syntax(), escaped_src),
            expected_gts,
            "[{name}] each Gt leaf must point to its own original slice"
        );
    }

    // 2. Three-level nested generic with all three `>` escaped.
    let plain_three = r"class Deep<T> { List<Set<Map<String, T>>> field; }";
    let escaped_three = r"class Deep<T> { List<Set<Map<String, T\u003e\u003e\u003e field; }";
    let plain_three_parse = assert_clean_parse("plain_three_level_generic", plain_three);
    let escaped_three_parse = assert_clean_parse("escaped_three_level_generic", escaped_three);
    assert_eq!(
        node_structure_kinds(&escaped_three_parse.syntax()),
        node_structure_kinds(&plain_three_parse.syntax()),
        "three-level all-escaped generic must match plain CST node structure"
    );
    assert_eq!(
        escaped_three_parse
            .syntax()
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::TypeArgList)
            .count(),
        3
    );
    assert_eq!(
        type_arg_gt_slices(&escaped_three_parse.syntax(), escaped_three),
        vec![r"\u003e", r"\u003e", r"\u003e"]
    );

    // 3. Multiple `u`s and preceding non-ASCII UTF-8 text (CJK + emoji).
    let plain_non_ascii = r"// 中文注释 🚀
class 容器<T> { List<Set<List<T>>> 值; }";
    let escaped_non_ascii = r"// 中文注释 🚀
class 容器<T> { List<Set<List<T>\uuuu003E\uu003e 值; }";
    let plain_na_parse = assert_clean_parse("plain_non_ascii_generic", plain_non_ascii);
    let escaped_na_parse = assert_clean_parse("escaped_non_ascii_generic", escaped_non_ascii);
    assert_eq!(
        node_structure_kinds(&escaped_na_parse.syntax()),
        node_structure_kinds(&plain_na_parse.syntax()),
        "multi-u escaped generic after non-ASCII text must match plain CST node structure"
    );
    assert_eq!(
        escaped_na_parse
            .syntax()
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::TypeArgList)
            .count(),
        3
    );
    // Outer `List<...>` closes with `\uu003e`, middle `Set<...>` with `\uuuu003E`, inner `List<T>` with `>`.
    assert_eq!(
        type_arg_gt_slices(&escaped_na_parse.syntax(), escaped_non_ascii),
        vec![r"\uu003e", r"\uuuu003E", ">"]
    );
}

fn assert_escaped_right_angle_operator_pair(
    name: &str,
    op_kind: SyntaxKind,
    plain_src: &str,
    escaped_src: &str,
    expected_op_text: &str,
) {
    let plain_full = assert_clean_parse(name, plain_src);
    let escaped_full = assert_clean_parse(name, escaped_src);

    assert_eq!(
        node_structure_kinds(&escaped_full.syntax()),
        node_structure_kinds(&plain_full.syntax()),
        "[{name}] Full CST node structure must match plain spelling"
    );

    let plain_ops: Vec<_> = plain_full
        .syntax()
        .descendants_with_tokens()
        .filter_map(jux_syntax::SyntaxElement::into_token)
        .filter(|t| t.kind() == op_kind)
        .collect();
    assert_eq!(
        plain_ops.len(),
        1,
        "[{name}] expected 1 plain {op_kind:?} token"
    );

    let escaped_ops: Vec<_> = escaped_full
        .syntax()
        .descendants_with_tokens()
        .filter_map(jux_syntax::SyntaxElement::into_token)
        .filter(|t| t.kind() == op_kind)
        .collect();
    assert_eq!(
        escaped_ops.len(),
        1,
        "[{name}] expected 1 escaped {op_kind:?} token"
    );
    assert_eq!(
        escaped_ops[0].text_range().slice(escaped_src),
        Some(expected_op_text),
        "[{name}] Full CST operator leaf must preserve verbatim original text"
    );

    // Chameleon mode must be lossless and produce the same operator leaf after inflation.
    let cham = parse(escaped_src, ParseMode::Chameleon);
    assert!(cham.ok(), "[{name}] Chameleon errors: {:?}", cham.errors());
    assert_eq!(cham.syntax().to_full_string(), escaped_src);
    let methods = class_methods(&cham);
    let BlockOrLazy::Lazy(lazy) = methods[0].body().expect("method body") else {
        panic!("[{name}] expected LazyBlock in Chameleon mode");
    };
    let inflated = jux_syntax::inflate_lazy_block(lazy.syntax());
    assert!(
        inflated.ok(),
        "[{name}] inflated block errors: {:?}",
        inflated.errors()
    );
    let block_text = lazy.syntax().to_full_string();
    assert_eq!(inflated.syntax().to_full_string(), block_text);
    let inflated_ops: Vec<_> = inflated
        .syntax()
        .descendants_with_tokens()
        .filter_map(jux_syntax::SyntaxElement::into_token)
        .filter(|t| t.kind() == op_kind)
        .collect();
    assert_eq!(
        inflated_ops.len(),
        1,
        "[{name}] expected 1 {op_kind:?} token after LazyBlock inflation"
    );
    assert_eq!(
        inflated_ops[0].text_range().slice(&block_text),
        Some(expected_op_text),
        "[{name}] inflated operator leaf must preserve verbatim original text"
    );
}

#[test]
fn escaped_right_angle_expression_operators_match_plain_and_inflate_from_chameleon() {
    let cases = [
        (
            "ge_escaped_eq",
            SyntaxKind::GtEq,
            r"class Ops { boolean f(int a, int b) { return a >= b; } }",
            r"class Ops { boolean f(int a, int b) { return a >\u003d b; } }",
            r">\u003d",
        ),
        (
            "ge_escaped_gt_and_multi_u_eq",
            SyntaxKind::GtEq,
            r"class Ops { boolean f(int a, int b) { return a >= b; } }",
            r"class Ops { boolean f(int a, int b) { return a \u003e\uuu003D b; } }",
            r"\u003e\uuu003D",
        ),
        (
            "shr_mixed",
            SyntaxKind::Shr,
            r"class Ops { int f(int a, int b) { return a >> b; } }",
            r"class Ops { int f(int a, int b) { return a >\u003e b; } }",
            r">\u003e",
        ),
        (
            "ushr_mixed_multi_u",
            SyntaxKind::Ushr,
            r"class Ops { int f(int a, int b) { return a >>> b; } }",
            r"class Ops { int f(int a, int b) { return a \u003e\uuuu003E> b; } }",
            r"\u003e\uuuu003E>",
        ),
        (
            "shr_eq_mixed",
            SyntaxKind::ShrEq,
            r"class Ops { int f(int a, int b) { a >>= b; return a; } }",
            r"class Ops { int f(int a, int b) { a \u003e>\u003d b; return a; } }",
            r"\u003e>\u003d",
        ),
        (
            "ushr_eq_mixed_multi_u",
            SyntaxKind::UshrEq,
            r"class Ops { int f(int a, int b) { a >>>= b; return a; } }",
            r"class Ops { int f(int a, int b) { a >\uuuu003e>\uuu003d b; return a; } }",
            r">\uuuu003e>\uuu003d",
        ),
    ];

    for (name, op_kind, plain_src, escaped_src, expected_op_text) in cases {
        assert_escaped_right_angle_operator_pair(
            name,
            op_kind,
            plain_src,
            escaped_src,
            expected_op_text,
        );
    }
}

#[test]
fn escaped_right_angle_non_adjacent_generics_preserve_trivia_without_shift_tokens() {
    let src = r"class Spaced<T> { List<List<T> \u003e a; List<List<T>/*keep*/\u003e b; }";
    let parsed = assert_clean_parse("escaped_non_adjacent_generics", src);

    assert_eq!(
        parsed
            .syntax()
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::TypeArgList)
            .count(),
        4
    );

    let compound_right_angle_tokens: Vec<_> = parsed
        .syntax()
        .descendants_with_tokens()
        .filter_map(jux_syntax::SyntaxElement::into_token)
        .filter(|t| {
            matches!(
                t.kind(),
                SyntaxKind::Shr
                    | SyntaxKind::Ushr
                    | SyntaxKind::GtEq
                    | SyntaxKind::ShrEq
                    | SyntaxKind::UshrEq
            )
        })
        .collect();
    assert!(
        compound_right_angle_tokens.is_empty(),
        "non-adjacent generic closers must not create shift/comparison leaves: {compound_right_angle_tokens:?}"
    );

    let gt_tokens: Vec<_> = parsed
        .syntax()
        .descendants()
        .filter(|n| n.kind() == SyntaxKind::TypeArgList)
        .flat_map(|n| {
            n.children_with_tokens()
                .filter_map(jux_syntax::SyntaxElement::into_token)
                .filter(|t| t.kind() == SyntaxKind::Gt)
        })
        .collect();
    assert_eq!(
        gt_tokens
            .iter()
            .map(|t| t.text_range().slice(src).expect("valid Gt slice"))
            .collect::<Vec<_>>(),
        vec![r"\u003e", ">", r"\u003e", ">"]
    );
    // Inner `List<T>` in `List<List<T> \u003e a;` attaches the separating space as trailing trivia.
    assert!(
        gt_tokens[1]
            .trailing_trivia()
            .into_iter()
            .any(|tr| tr.kind() == SyntaxKind::Whitespace && tr.text() == " "),
        "intervening whitespace trivia between generic closers must be preserved"
    );
    // Inner `List<T>` in `List<List<T>/*keep*/\u003e b;` attaches `/*keep*/` as trailing trivia.
    assert!(
        gt_tokens[3]
            .trailing_trivia()
            .into_iter()
            .any(|tr| tr.kind() == SyntaxKind::BlockComment && tr.text() == "/*keep*/"),
        "intervening block comment trivia between generic closers must be preserved"
    );
}

#[test]
fn escaped_right_angle_invalid_unicode_escapes_remain_errors() {
    let malformed = r"class Bad<T> { List<List<T>\u003 field; }";
    let malformed_parse = parse(malformed, ParseMode::Full);
    assert_eq!(malformed_parse.syntax().to_full_string(), malformed);
    assert!(
        !malformed_parse.ok(),
        "malformed unicode escape must report errors"
    );
    assert!(
        malformed_parse
            .errors()
            .iter()
            .any(|e| e.message == "malformed unicode escape sequence"
                && e.range.slice(malformed) == Some(r"\")),
        "expected malformed unicode escape diagnostic at `\\`, got {:?}",
        malformed_parse.errors()
    );
    let malformed_cham = parse(malformed, ParseMode::Chameleon);
    assert_eq!(malformed_cham.syntax().to_full_string(), malformed);
    assert!(!malformed_cham.ok());

    for (name, bad_src) in [
        (
            "even_backslash_not_escape",
            r"class Bad<T> { List<List<T>\\u003e field; }",
        ),
        (
            "translated_backslash_not_escape",
            r"class Bad<T> { List<List<T>\u005cu003e field; }",
        ),
    ] {
        let parsed = parse(bad_src, ParseMode::Full);
        assert_eq!(
            parsed.syntax().to_full_string(),
            bad_src,
            "[{name}] must stay lossless"
        );
        assert!(
            !parsed.ok(),
            "[{name}] ineligible escape must not become a valid generic closer"
        );
    }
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
