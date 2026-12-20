//! JDK internal symbols stay navigable in editor compilation views.

use std::path::PathBuf;
use std::sync::Arc;

use jux_base::{PlatformApiMode, ReleaseTarget, Utf8Offset};
use jux_sema::{AnalysisHost, CompilationView, CompilationViewInput, NavigationTarget};

fn editor_module() -> Option<(AnalysisHost, CompilationViewInput)> {
    let (home, host) = host_platform()?;
    let mut host_analysis = AnalysisHost::default();
    let module = host_analysis.add_module(CompilationView {
        jdk_home: Some(home),
        host_release: Some(host),
        release: host,
        source_level: host,
        mode: PlatformApiMode::SourceTargetOnly {
            source: host,
            target: host,
        },
        complete: true,
        ..CompilationView::default()
    });
    Some((host_analysis, module))
}

fn host_platform() -> Option<(PathBuf, ReleaseTarget)> {
    let home = PathBuf::from(std::env::var_os("JAVA_HOME")?);
    if !home.join("lib/modules").is_file() {
        return None;
    }
    let release = std::fs::read_to_string(home.join("release")).ok()?;
    let feature = release
        .lines()
        .find_map(|line| line.strip_prefix("JAVA_VERSION=\""))?
        .split(['.', '"', '-'])
        .next()?
        .parse::<u16>()
        .ok()?;
    Some((home, ReleaseTarget::try_new(feature).ok()?))
}

#[test]
fn jdk_internal_imports_resolve_in_editor_views() {
    let Some((mut host_analysis, module)) = editor_module() else {
        return;
    };
    let text = "import jdk.internal.vm.annotation.IntrinsicCandidate;\nclass Example {\n    @IntrinsicCandidate\n    static void f() {}\n}\n";
    let file = host_analysis.add_file(module, "Example.java".into(), Arc::from(text));
    {
        let snapshot = host_analysis.snapshot();
        let session = snapshot.session();
        let report = session.check_file(file);
        assert!(
            !report.diagnostics.iter().any(|diagnostic| matches!(
                diagnostic.code.as_str(),
                "semantic/unresolved-import" | "semantic/unresolved-type"
            )),
            "{:?}",
            report.diagnostics
        );

        let annotation = text.find("@IntrinsicCandidate").expect("annotation") + 1;
        let offset = Utf8Offset::try_from_usize(annotation).expect("offset");
        let resolution = session
            .symbol_at(file, offset)
            .expect("annotation symbol resolves");
        let NavigationTarget::Binary { class_name, .. } = resolution.target else {
            panic!("expected binary target, got {:?}", resolution.target);
        };
        assert_eq!(class_name, "jdk.internal.vm.annotation.IntrinsicCandidate");
    }

    for (name, source) in [
        (
            "Wildcard.java",
            "import jdk.internal.vm.annotation.*;\nclass Wildcard {\n    @IntrinsicCandidate\n    static void f() {}\n}\n",
        ),
        (
            "UnsafeUser.java",
            "import jdk.internal.misc.Unsafe;\nclass UnsafeUser {\n    Unsafe unsafe;\n}\n",
        ),
        (
            "SunUser.java",
            "import sun.misc.Unsafe;\nimport sun.security.util.Debug;\nclass SunUser {\n    Debug debug;\n    Unsafe unsafe;\n}\n",
        ),
    ] {
        let file = host_analysis.add_file(module, name.into(), Arc::from(source));
        let snapshot = host_analysis.snapshot();
        let report = snapshot.session().check_file(file);
        assert!(
            !report.diagnostics.iter().any(|diagnostic| matches!(
                diagnostic.code.as_str(),
                "semantic/unresolved-import" | "semantic/unresolved-type"
            )),
            "{name}: {:?}",
            report.diagnostics
        );
    }
}

#[test]
fn nested_internal_import_segments_resolve_safely() {
    let Some((mut host_analysis, module)) = editor_module() else {
        return;
    };
    let nested = "import jdk.internal.logger.LoggerFinderLoader.TemporaryLoggerFinder;\nclass NestedUser {\n    TemporaryLoggerFinder logger;\n}\n";
    let file = host_analysis.add_file(module, "NestedUser.java".into(), Arc::from(nested));
    {
        let snapshot = host_analysis.snapshot();
        let session = snapshot.session();
        let report = session.check_file(file);
        assert!(
            !report.diagnostics.iter().any(|diagnostic| matches!(
                diagnostic.code.as_str(),
                "semantic/unresolved-import" | "semantic/unresolved-type"
            )),
            "{:?}",
            report.diagnostics
        );
        for needle in [
            nested.find("TemporaryLoggerFinder").expect("import"),
            nested.rfind("TemporaryLoggerFinder").expect("usage"),
        ] {
            let offset = Utf8Offset::try_from_usize(needle + 1).expect("offset");
            let resolution = session
                .symbol_at(file, offset)
                .expect("nested class symbol resolves");
            let NavigationTarget::Binary { class_name, .. } = resolution.target else {
                panic!("expected binary target, got {:?}", resolution.target);
            };
            assert_eq!(
                class_name,
                "jdk.internal.logger.LoggerFinderLoader$TemporaryLoggerFinder"
            );
        }
        for package in ["jdk", "internal", "logger"] {
            let offset =
                Utf8Offset::try_from_usize(nested.find(package).expect("package segment") + 1)
                    .expect("offset");
            assert!(
                session.symbol_at(file, offset).is_none(),
                "package segment {package} must not navigate"
            );
        }
        let outer = nested.find("LoggerFinderLoader").expect("outer segment") + 1;
        let offset = Utf8Offset::try_from_usize(outer).expect("offset");
        let resolution = session
            .symbol_at(file, offset)
            .expect("outer class segment resolves");
        let NavigationTarget::Binary { class_name, .. } = resolution.target else {
            panic!("expected binary target, got {:?}", resolution.target);
        };
        assert_eq!(class_name, "jdk.internal.logger.LoggerFinderLoader");
    }
}

#[test]
fn import_package_segments_do_not_navigate_to_the_class() {
    let Some((mut host_analysis, module)) = editor_module() else {
        return;
    };
    let text = "package demo.app;\nimport java.util.List;\nclass Example {\n    List<String> simple;\n    java.util.List<String> qualified;\n}\n";
    let file = host_analysis.add_file(module, "Example.java".into(), Arc::from(text));
    let snapshot = host_analysis.snapshot();
    let session = snapshot.session();
    let line_offset = |line: usize, col: usize| {
        let start: usize = text.lines().take(line).map(|line| line.len() + 1).sum();
        Utf8Offset::try_from_usize(start + col).expect("offset")
    };
    for (line, col, label) in [
        (0, 9, "package demo"),
        (0, 14, "package app"),
        (1, 8, "import java"),
        (1, 13, "import util"),
        (4, 5, "qualified java"),
        (4, 10, "qualified util"),
    ] {
        assert!(
            session.symbol_at(file, line_offset(line, col)).is_none(),
            "{label} must not navigate"
        );
    }
    for (line, col, label) in [
        (1, 18, "import List"),
        (3, 5, "generic List"),
        (4, 15, "qualified List"),
    ] {
        let resolution = session
            .symbol_at(file, line_offset(line, col))
            .unwrap_or_else(|| panic!("{label} resolves"));
        let NavigationTarget::Binary { class_name, .. } = resolution.target else {
            panic!(
                "{label}: expected binary target, got {:?}",
                resolution.target
            );
        };
        assert_eq!(class_name, "java.util.List", "{label}");
    }
}

#[test]
fn binary_enum_constants_resolve_directly_and_via_static_imports() {
    let Some((mut host_analysis, module)) = editor_module() else {
        return;
    };
    let text = "import static java.time.DayOfWeek.MONDAY;\nclass Example {\n    java.time.DayOfWeek a = java.time.DayOfWeek.MONDAY;\n    java.time.DayOfWeek b = MONDAY;\n    int f(java.time.DayOfWeek d) { switch (d) { case MONDAY: return 1; default: return 0; } }\n}\n";
    let file = host_analysis.add_file(module, "Example.java".into(), Arc::from(text));
    let snapshot = host_analysis.snapshot();
    let session = snapshot.session();
    for needle in ["DayOfWeek.MONDAY;", "= MONDAY;", "case MONDAY:"] {
        let start = text.find(needle).expect("enum usage");
        let offset = start + text[start..].rfind("MONDAY").expect("MONDAY within usage");
        let offset = Utf8Offset::try_from_usize(offset + 1).expect("offset");
        let resolution = session
            .symbol_at(file, offset)
            .expect("binary enum constant resolves");
        let NavigationTarget::Binary {
            class_name,
            signature,
        } = resolution.target
        else {
            panic!("expected binary enum constant, got {:?}", resolution.target);
        };
        assert_eq!(class_name, "java.time.DayOfWeek");
        assert_eq!(signature.as_deref(), Some("MONDAY"));
    }
}

#[test]
fn annotation_enum_arguments_resolve_to_enum_constants() {
    let Some((mut host_analysis, module)) = editor_module() else {
        return;
    };
    let text = "import java.lang.annotation.*;\n@Target(ElementType.FIELD)\n@interface A {}\n@Target({ElementType.TYPE, ElementType.METHOD})\n@interface B {}\n";
    let file = host_analysis.add_file(module, "A.java".into(), Arc::from(text));
    let snapshot = host_analysis.snapshot();
    let session = snapshot.session();
    for (needle, member) in [
        ("ElementType.FIELD", Some("FIELD")),
        ("ElementType.TYPE", Some("TYPE")),
        ("ElementType.METHOD", Some("METHOD")),
        ("@Target(ElementType.FIELD)", None),
    ] {
        let start = text.find(needle).expect("annotation fixture");
        let offset = if let Some(member) = member {
            start
                + text[start..]
                    .rfind(member)
                    .expect("enum constant within annotation")
        } else {
            start + text[start..].find("ElementType").expect("qualifier")
        };
        let offset = Utf8Offset::try_from_usize(offset + 1).expect("offset");
        let resolution = session
            .symbol_at(file, offset)
            .unwrap_or_else(|| panic!("{needle} resolves"));
        let NavigationTarget::Binary {
            class_name,
            signature,
        } = resolution.target
        else {
            panic!(
                "expected binary target for {needle}, got {:?}",
                resolution.target
            );
        };
        assert_eq!(class_name, "java.lang.annotation.ElementType");
        assert_eq!(signature.as_deref(), member, "{needle}");
    }
}

#[test]
fn system_out_println_resolves_to_print_stream() {
    let Some((mut host_analysis, module)) = editor_module() else {
        return;
    };
    let text = "class Example {\n    void f() {\n        System.out.println(\"x\");\n    }\n}\n";
    let file = host_analysis.add_file(module, "Example.java".into(), Arc::from(text));
    let snapshot = host_analysis.snapshot();
    let session = snapshot.session();
    let offset =
        Utf8Offset::try_from_usize(text.find("println").expect("println") + 2).expect("offset");
    let resolution = session.symbol_at(file, offset).expect("println resolves");
    let NavigationTarget::Binary {
        class_name,
        signature,
    } = resolution.target
    else {
        panic!("expected binary method, got {:?}", resolution.target);
    };
    assert_eq!(class_name, "java.io.PrintStream");
    assert!(
        signature
            .as_deref()
            .is_some_and(|signature| signature.starts_with("println(")),
        "{signature:?}"
    );
}
