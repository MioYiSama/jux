//! Regression coverage for expression wrapping: call argument closing delimiters,
//! aligned binary continuations, and binary precedence grouping.

use jux_fmt::{FormatOptions, StylePreset, format_source_checked};

fn google_width(width: usize) -> FormatOptions {
    let mut opts = FormatOptions::from_preset(StylePreset::Google);
    opts.line_width = width;
    opts
}

/// Formats `src`, verifies zero-comment-loss, and asserts strict idempotency.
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

fn assert_formats_to(src: &str, width: usize, expected: &str) {
    let actual = format_and_verify_idempotent(src, &google_width(width));
    assert_eq!(actual, expected, "unexpected output for:\n{src}");
}

#[test]
fn method_call_closes_on_last_argument_line_when_safe() {
    assert_formats_to(
        r#"class C {
  void f() {
    foo("alpha", "beta", "gamma", "delta");
  }
}
"#,
        30,
        r#"class C {
  void f() {
    foo(
        "alpha",
        "beta",
        "gamma",
        "delta");
  }
}
"#,
    );

    assert_formats_to(
        r"class C {
  void f() {
    foo(veryLongArgumentName);
  }
}
",
        20,
        r"class C {
  void f() {
    foo(
        veryLongArgumentName);
  }
}
",
    );

    // Short calls remain flat.
    assert_formats_to(
        r#"class C { void f() { foo("alpha", "beta"); } }
"#,
        80,
        r#"class C {
  void f() {
    foo("alpha", "beta");
  }
}
"#,
    );

    // Fluent chains keep each broken argument list's `)` on its final argument line.
    assert_formats_to(
        r#"class Chain {
  void f() {
    root.first("alpha", "beta").second("gamma", "delta").third();
  }
}
"#,
        30,
        r#"class Chain {
  void f() {
    root.first(
        "alpha",
        "beta")
        .second(
            "gamma",
            "delta")
        .third();
  }
}
"#,
    );
}

#[test]
fn method_call_comments_preserve_closing_delimiter_safety() {
    assert_formats_to(
        r#"class Comments {
  void f() {
    foo("alpha", "beta" // trailing
    );
    foo("alpha", "beta"
        // dangling
    );
    foo("alpha", "beta" /* keep */);
    foo("alpha", /* mid */ "beta");
    foo(
        // leading
        "alpha", "beta");
    foo("alpha", () -> {
      work("gamma");
    });
  }
}
"#,
        30,
        r#"class Comments {
  void f() {
    foo(
        "alpha",
        "beta" // trailing
    );
    foo(
        "alpha",
        "beta"
        // dangling
    );
    foo(
        "alpha",
        "beta" /* keep */);
    foo(
        "alpha", /* mid */
        "beta");
    foo(
        // leading
        "alpha",
        "beta");
    foo(
        "alpha",
        () -> {
          work("gamma");
        });
  }
}
"#,
    );
}

#[test]
fn binary_chains_avoid_double_nested_continuation_indent() {
    assert_formats_to(
        r#"class C {
  void f() {
    String x = "alpha" + "beta" + "gamma" + "delta";
  }
}
"#,
        40,
        r#"class C {
  void f() {
    String x =
        "alpha"
        + "beta"
        + "gamma"
        + "delta";
  }
}
"#,
    );

    assert_formats_to(
        r#"class C {
  void f() {
    foo("alpha" + "beta" + "gamma" + "delta");
  }
}
"#,
        40,
        r#"class C {
  void f() {
    foo(
        "alpha"
        + "beta"
        + "gamma"
        + "delta");
  }
}
"#,
    );

    // The chain stays flat on the assignment continuation line when it fits there.
    assert_formats_to(
        r#"class C {
  void f() {
    String x = "alpha" + "beta" + "gamma" + "delta";
  }
}
"#,
        45,
        r#"class C {
  void f() {
    String x =
        "alpha" + "beta" + "gamma" + "delta";
  }
}
"#,
    );
}

#[test]
fn binary_chains_align_in_parenthesized_ternary_and_lambda_continuations() {
    assert_formats_to(
        r#"class P {
  void f(boolean c) {
    String x = ("alpha" + "beta" + "gamma" + "delta");
    String y = c ? "alpha" + "beta" + "gamma" : "delta" + "epsilon";
    Runnable r = () -> System.out.println("alpha" + "beta" + "gamma" + "delta");
  }
}
"#,
        28,
        r#"class P {
  void f(boolean c) {
    String x =
        (
            "alpha"
            + "beta"
            + "gamma"
            + "delta"
        );
    String y =
        c
            ? "alpha"
            + "beta"
            + "gamma"
            : "delta"
            + "epsilon";
    Runnable r = () ->
        System.out.println(
            "alpha"
            + "beta"
            + "gamma"
            + "delta");
  }
}
"#,
    );
}

#[test]
fn binary_chain_flattening_preserves_precedence_and_alignment() {
    // Distinct precedence levels stay nested instead of collapsing into one flat chain.
    assert_formats_to(
        r"class P {
  boolean f() {
    return a < b == c > d;
  }
}
",
        20,
        r"class P {
  boolean f() {
    return a < b
        == c > d;
  }
}
",
    );

    assert_formats_to(
        r"class B {
  boolean f() {
    return a & b | c ^ d;
  }
}
",
        20,
        r"class B {
  boolean f() {
    return a & b
        | c ^ d;
  }
}
",
    );

    // Same-precedence chains align all operator lines even across mixed operators.
    assert_formats_to(
        r"class M {
  int f() {
    return a * b / c % d;
  }
}
",
        20,
        r"class M {
  int f() {
    return a
        * b
        / c
        % d;
  }
}
",
    );

    // Tighter-precedence operands stay nested under the wrapping operand.
    assert_formats_to(
        r"class P {
  int f() {
    return a + b * c + d;
  }
}
",
        14,
        r"class P {
  int f() {
    return a
        + b
            * c
        + d;
  }
}
",
    );
}
