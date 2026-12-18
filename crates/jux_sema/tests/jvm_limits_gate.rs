//! Class-file modified UTF-8 limits for names and constant strings.

mod common;
use common::{error, pass};
use std::fmt::Write;

#[test]
fn field_names_use_modified_utf8_length() {
    let valid = "a".repeat(65_535);
    pass(&format!("class A {{ int {valid}; }}"));
    let invalid = "a".repeat(65_536);
    error(
        &format!("«class» A {{ int {invalid}; }}"),
        "semantic/jvm-utf8-limit",
    );
}

#[test]
fn string_constants_are_folded_before_checking_the_limit() {
    let prefix = "a".repeat(65_530);
    pass(&format!(
        "class A {{ static final String x = \"{prefix}\"; String y = x + \"abcde\"; }}"
    ));
    error(
        &format!(
            "class A {{ static final String x = \"{prefix}\"; String y = «x + \"abcdef\"»; }}"
        ),
        "semantic/jvm-string-limit",
    );
}

#[test]
fn straight_line_array_initializers_have_a_code_size_lower_bound() {
    let array = "{ int[] a = {1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20}; }";
    pass(&format!(
        "class A {{ void m() {{ {} }} }}",
        array.repeat(400)
    ));
    error(
        &format!("class A {{ void «m»() {{ {} }} }}", array.repeat(620)),
        "semantic/jvm-code-limit",
    );
}

#[test]
fn distinct_double_constants_consume_two_pool_slots() {
    let mut methods = String::new();
    for method in 0..8 {
        write!(methods, "void m{method}() {{ double[] a = new double[] {{ ")
            .expect("method declaration");
        for value in method * 4096..(method + 1) * 4096 {
            write!(methods, "{value}.0,").expect("double constant");
        }
        methods.push_str(" }; }");
    }
    error(
        &format!("«class» A {{ {methods} }}"),
        "semantic/jvm-pool-limit",
    );
}

#[test]
fn modified_utf8_counts_supplementary_and_nul_characters() {
    let prefix = "a".repeat(65_530);
    error(
        &format!("class A {{ String x = «\"{prefix}😀\"»; }}"),
        "semantic/jvm-string-limit",
    );
    error(
        &format!("class A {{ String x = «\"{prefix}\\0\\0\\0\"»; }}"),
        "semantic/jvm-string-limit",
    );
}
