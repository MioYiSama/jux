//! Reproduce jtreg's per-test implicit source path. Only load the files reachable
//! by a type name, never unrelated tests that happen to share a directory.
use jux_syntax::{ParseMode, SyntaxKind as K, parse};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

// javac's lookup is case-sensitive even on a case-insensitive checkout:
// the package prefix in import a.B must not select an unrelated A.java.
fn exact_file_name(path: &Path) -> bool {
    #[cfg(any(target_os = "macos", windows))]
    {
        path.parent()
            .and_then(|dir| fs::read_dir(dir).ok())
            .is_some_and(|mut entries| {
                entries.any(|entry| {
                    entry.is_ok_and(|e| Some(e.file_name().as_os_str()) == path.file_name())
                })
            })
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = path;
        true
    }
}
fn collect(
    dir: &Path,
    source: &str,
    seen: &mut BTreeSet<PathBuf>,
    files: &mut Vec<(PathBuf, Arc<str>)>,
    classpath: &mut Vec<PathBuf>,
) {
    let root = parse(source, ParseMode::Full).syntax();
    let mut packages = vec![dir.to_path_buf()];
    let mut candidates = BTreeSet::new();
    for node in root
        .children()
        .filter(|n| n.kind() == K::ImportDecl || n.kind() == K::PackageDecl)
    {
        let mut path = dir.to_path_buf();
        let Some(qualified) = node.children().find(|n| n.kind() == K::QualifiedName) else {
            continue;
        };
        for t in qualified.child_tokens().filter(|t| t.kind() == K::Ident) {
            path.push(t.text());
            if node.kind() == K::ImportDecl {
                candidates.insert(path.with_extension("java"));
            }
        }
        if node.kind() == K::PackageDecl
            || node
                .descendants_with_tokens()
                .filter_map(jux_syntax::SyntaxElement::into_token)
                .any(|t| t.text() == "*")
        {
            if node.kind() == K::ImportDecl {
                if classpath.is_empty() && path.is_dir() {
                    classpath.push(dir.to_owned());
                }
                candidates.insert(path.join("package-info.java"));
            }
            packages.push(path);
        }
    }
    for node in root.descendants().filter(|n| n.kind() == K::Annotation) {
        if let Some(qualified) = node.children().find(|n| n.kind() == K::QualifiedName) {
            let mut name = PathBuf::new();
            for token in qualified.child_tokens().filter(|t| t.kind() == K::Ident) {
                name.push(token.text());
            }
            for base in &packages {
                candidates.insert(base.join(&name).with_extension("java"));
            }
        }
    }
    for node in root.descendants().filter(|n| n.kind() == K::ClassType) {
        let mut path = PathBuf::new();
        for segment in node.children().filter(|s| s.kind() == K::ClassTypeSegment) {
            let Some(token) = segment.child_tokens().find(|t| t.kind() == K::Ident) else {
                break;
            };
            path.push(token.text());
            for base in &packages {
                candidates.insert(base.join(&path).with_extension("java"));
            }
        }
    }
    // A source declaration wins over implicit compilation of a namesake.
    let declared: BTreeSet<_> = root
        .children()
        .filter(|n| {
            matches!(
                n.kind(),
                K::ClassDecl | K::RecordDecl | K::InterfaceDecl | K::AnnotationDecl | K::EnumDecl
            )
        })
        .filter_map(|n| n.child_tokens().find(|t| t.kind() == K::Ident))
        .map(|t| t.text().to_owned())
        .collect();
    for path in candidates {
        if path
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|n| declared.contains(n))
            || !seen.insert(path.clone())
            || !path.is_file()
            || !exact_file_name(&path)
        {
            continue;
        }
        let src: Arc<str> = fs::read_to_string(&path)
            .expect("referenced Java source")
            .into();
        files.push((path, src));
    }
}

// jtreg assembles .jasm inputs before compiling the Java sources. Read their
// declaration signatures without executing the bytecode or invoking javac.
fn assembly_declarations(assembly: &str) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let mut owner = "";
    for line in assembly.lines().map(str::trim) {
        let words: Vec<_> = line.split_whitespace().collect();
        if words.first() == Some(&"package") {
            out.push_str(line);
            out.push('\n');
        }
        if let Some(i) = words.iter().position(|w| *w == "class")
            && words[..i]
                .iter()
                .all(|w| matches!(*w, "public" | "super" | "final" | "abstract"))
        {
            owner = words[i + 1];
            for modifier in &words[..i] {
                if *modifier != "super" {
                    write!(out, "{modifier} ").expect("write assembly declaration to string");
                }
            }
            writeln!(out, "class {owner} {{").expect("write assembly declaration to string");
        }
        if let Some((modifiers, signature)) = line.split_once("Method ")
            && modifiers.split_whitespace().all(|m| {
                matches!(
                    m,
                    "public"
                        | "private"
                        | "protected"
                        | "static"
                        | "final"
                        | "synchronized"
                        | "bridge"
                        | "synthetic"
                )
            })
            && let Some((name, desc)) = signature.split_once(":\"")
            && let Some((descriptor, _)) = desc.split_once('"')
        {
            let (params, result) = jux_hir::method_descriptor(descriptor);
            assert!(
                !result.is_empty(),
                "invalid assembler method descriptor {descriptor}"
            );
            let name = name.trim_matches('"');
            if name == "<clinit>" {
                continue;
            }
            if name == "<init>" {
                write!(out, "{modifiers}{owner}(").expect("write assembly declaration to string");
            } else {
                write!(out, "{modifiers}native {result} {name}(")
                    .expect("write assembly declaration to string");
            }
            for (idx, ty) in params.iter().enumerate() {
                if idx != 0 {
                    out.push(',');
                }
                write!(out, "{ty} p{idx}").expect("write assembly declaration to string");
            }
            out.push_str(if name == "<init>" { ") {}\n" } else { ");\n" });
        }
    }
    assert!(!owner.is_empty(), "missing assembly declaration");
    out.push('}');
    out
}

pub(super) fn inputs(
    path: &Path,
    source: &Arc<str>,
    words: &[&str],
    classpath: &mut Vec<PathBuf>,
) -> Vec<(PathBuf, Arc<str>)> {
    let dir = path.parent().expect("test directory");
    let mut seen = BTreeSet::new();
    let mut files = Vec::new();
    // Register all explicit operands first. The jtreg driver itself need not
    // be one of them; references and package roots remain relative to it.
    for word in words.iter().filter(|s| super::actions::java_operand(s)) {
        let input = dir.join(word);
        if !seen.insert(input.clone()) {
            continue;
        }
        let text = if input == path {
            Arc::clone(source)
        } else {
            fs::read_to_string(&input)
                .unwrap_or_else(|e| panic!("{}: {e}", input.display()))
                .into()
        };
        files.push((input, text));
    }
    assert!(!files.is_empty(), "{} has no Java operands", path.display());
    for operand in words.iter().filter(|w| {
        Path::new(w)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("jasm"))
    }) {
        let input = dir.join(operand);
        let decls =
            assembly_declarations(&fs::read_to_string(&input).expect("jtreg assembly source"));
        let java = input.with_extension("java");
        if seen.insert(java.clone()) {
            files.push((java, Arc::from(decls)));
        }
    }
    let mut i = 0;
    while i < files.len() {
        let src = Arc::clone(&files[i].1);
        collect(dir, &src, &mut seen, &mut files, classpath);
        i += 1;
    }
    files
}
