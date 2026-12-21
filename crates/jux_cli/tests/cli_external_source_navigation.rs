//! Native dependency sources downloaded during sync open through a fresh LSP session.

use jux_base::Sha256Digest;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
};
#[path = "support/lsp.rs"]
mod lsp;
use lsp::{Lsp, byte_offset, uri};
use url::Url;
use zip::{ZipWriter, write::SimpleFileOptions};

const JUX: &str = env!("CARGO_BIN_EXE_jux");
const GROUP: &str = "demo";
const VERSION: &str = "1.0";

const CATALOG_SOURCE: &str = "package lib;\n\npublic final class Catalog {\n    /** Shows {@code Catalog}.\n     * @return the display name\n     */\n    public static String label() {\n        return \"real source body\";\n    }\n}\n";
const NO_SOURCES_SOURCE: &str = "package lib;\n\npublic class NoSources {\n    public static String value() {\n        return \"compiled only\";\n    }\n}\n";
const MAIN_SOURCE: &str = "package app;

import lib.Catalog;
import lib.NoSources;

public final class Main {
    String fromSource() {
        return Catalog.label();
    }

    String fromStub() {
        return NoSources.value();
    }
}
";

fn command(root: &Path, home: &Path) -> Command {
    let mut command = Command::new(JUX);
    command
        .current_dir(root)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("JUX_HOME", home.join("jux"))
        .env_remove("JUX_CONFIG_HOME")
        .env_remove("JUX_CACHE")
        .env_remove("JUX_CACHE_DIR")
        .env_remove("JUX_JDK");
    command
}

fn token_position(source: &str, token: &str) -> Value {
    assert!(token.is_ascii(), "fixture token must be ASCII: {token}");
    let start = source
        .find(token)
        .unwrap_or_else(|| panic!("fixture token {token:?} in source"));
    let byte = start + token.len() / 2;
    let before = &source[..byte];
    let line = before.bytes().filter(|byte| *byte == b'\n').count();
    let line_start = before.rfind('\n').map_or(0, |index| index + 1);
    let character = before[line_start..].encode_utf16().count();
    json!({"line": line, "character": character})
}

fn javac() -> PathBuf {
    let name = format!("javac{}", env::consts::EXE_SUFFIX);
    env::var_os("JAVA_HOME").map_or_else(
        || PathBuf::from(&name),
        |home| Path::new(&home).join("bin").join(&name),
    )
}

fn compile_classes(root: &Path) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let sources = root.join("fixture-sources");
    let classes = root.join("fixture-classes");
    fs::create_dir_all(&sources)?;
    fs::create_dir_all(&classes)?;
    let catalog = sources.join("Catalog.java");
    let no_sources = sources.join("NoSources.java");
    fs::write(&catalog, CATALOG_SOURCE)?;
    fs::write(&no_sources, NO_SOURCES_SOURCE)?;
    let output = Command::new(javac())
        .args(["--release", "17", "-d"])
        .arg(&classes)
        .arg(&catalog)
        .arg(&no_sources)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "javac fixture compilation failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok((
        fs::read(classes.join("lib/Catalog.class"))?,
        fs::read(classes.join("lib/NoSources.class"))?,
    ))
}

fn zip_entries(entries: &[(&str, &[u8])]) -> io::Result<Vec<u8>> {
    let mut archive = ZipWriter::new(io::Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    for &(name, bytes) in entries {
        archive.start_file(name, options)?;
        archive.write_all(bytes)?;
    }
    Ok(archive.finish()?.into_inner())
}

fn put(path: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::write(path, bytes)?;
    let checksum = path.with_file_name(format!(
        "{}.sha256",
        path.file_name().expect("path filename").to_string_lossy()
    ));
    fs::write(checksum, Sha256Digest::hash(bytes).to_hex())
}

fn publish(repo: &Path, artifact: &str, jar: &[u8], sources: Option<&[u8]>) -> io::Result<()> {
    let dir = repo.join(GROUP).join(artifact).join(VERSION);
    fs::create_dir_all(&dir)?;
    let pom = format!(
        "<project><modelVersion>4.0.0</modelVersion><groupId>{GROUP}</groupId><artifactId>{artifact}</artifactId><version>{VERSION}</version></project>"
    );
    put(
        &dir.join(format!("{artifact}-{VERSION}.pom")),
        pom.as_bytes(),
    )?;
    put(&dir.join(format!("{artifact}-{VERSION}.jar")), jar)?;
    if let Some(sources) = sources {
        put(
            &dir.join(format!("{artifact}-{VERSION}-sources.jar")),
            sources,
        )?;
    }
    Ok(())
}

fn single_location(value: &Value) -> &Value {
    let Some(locations) = value.as_array() else {
        panic!("definition result must be an array: {value}");
    };
    assert_eq!(locations.len(), 1, "single definition target: {value}");
    &locations[0]
}

fn target_file(location: &Value) -> (PathBuf, String) {
    let uri = location["uri"]
        .as_str()
        .unwrap_or_else(|| panic!("target uri: {location}"));
    let url = Url::parse(uri).unwrap_or_else(|error| panic!("target URI {uri:?}: {error}"));
    assert_eq!(url.scheme(), "file", "target URI {uri}");
    let path = url
        .to_file_path()
        .unwrap_or_else(|()| panic!("file target URI {uri}"));
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read target {}: {error}", path.display()));
    (path, text)
}

fn assert_declaration(location: &Value, text: &str, symbol: &str, declaration: &str) {
    let range = &location["range"];
    let start = byte_offset(text, &range["start"]);
    let end = byte_offset(text, &range["end"]);
    assert_eq!(
        text.get(start..end),
        Some(symbol),
        "definition selects the declaration name: {location}"
    );
    let expected = text
        .find(declaration)
        .unwrap_or_else(|| panic!("declaration {declaration:?} in target"));
    assert_eq!(
        start, expected,
        "definition points at the declaration position: {location}"
    );
}

fn prepare_project(root: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let project = root.join("project");
    let home = root.join("home");
    let repo = root.join("repo");
    fs::create_dir_all(project.join("src/main/java/app"))?;
    fs::write(project.join("src/main/java/app/Main.java"), MAIN_SOURCE)?;
    let repository = Url::from_directory_path(&repo)
        .expect("repository file URL")
        .to_string();
    fs::write(
        project.join("jux.toml"),
        format!(
            r#"[package]
name = "app"
group = "app"
version = "0.1.0"

[dependencies]
"{GROUP}:catalog" = "{VERSION}"
"{GROUP}:nosources" = "{VERSION}"

[[repositories]]
id = "fixture"
url = "{repository}"
releases = true
snapshots = false
"#
        ),
    )?;
    let (catalog_class, no_sources_class) = compile_classes(root)?;
    let catalog_jar = zip_entries(&[("lib/Catalog.class", catalog_class.as_slice())])?;
    let catalog_sources = zip_entries(&[("lib/Catalog.java", CATALOG_SOURCE.as_bytes())])?;
    publish(&repo, "catalog", &catalog_jar, Some(&catalog_sources))?;
    let no_sources_jar = zip_entries(&[("lib/NoSources.class", no_sources_class.as_slice())])?;
    publish(&repo, "nosources", &no_sources_jar, None)?;
    Ok((project, home))
}

#[test]
fn synced_dependency_sources_navigate_and_missing_sources_fall_back_to_stubs() -> io::Result<()> {
    let work = tempfile::tempdir().expect("temporary workspace");
    let (project, home) = prepare_project(work.path())?;

    let sync = command(&project, &home).arg("sync").output()?;
    assert!(
        sync.status.success(),
        "jux sync failed: stdout={} stderr={}",
        String::from_utf8_lossy(&sync.stdout),
        String::from_utf8_lossy(&sync.stderr)
    );
    assert!(
        project.join("jux.lock").is_file(),
        "jux sync writes jux.lock"
    );
    // Static project reopening must use cached artifacts, not the removed repository.
    fs::remove_dir_all(work.path().join("repo"))?;

    let mut lsp = Lsp::start(&project, command(&project, &home));
    lsp.until(|message| {
        message["method"] == "jux/status" && message["params"]["stage"] == "GlobalIndexReady"
    });
    let document_uri = uri(&project.join("src/main/java/app/Main.java"));
    lsp.notify(
        "textDocument/didOpen",
        &json!({
            "textDocument": {
                "uri": document_uri,
                "languageId": "java",
                "version": 1,
                "text": MAIN_SOURCE
            }
        }),
    );
    lsp.until(|message| {
        message["method"] == "textDocument/publishDiagnostics"
            && message["params"]["uri"] == document_uri
            && message["params"]["version"] == 1
    });

    let hover = lsp.request("textDocument/hover", &json!({"textDocument":{"uri":document_uri},"position":token_position(MAIN_SOURCE,"label")}));
    assert_eq!(hover["contents"]["kind"], "markdown");
    let doc = hover["contents"]["value"].as_str().expect("Markdown hover");
    assert!(
        doc.contains("Shows `Catalog`.")
            && doc.contains("the display name")
            && !doc.contains("@return"),
        "{doc}"
    );

    let source_definition = lsp.request(
        "textDocument/definition",
        &json!({
            "textDocument": {"uri": document_uri},
            "position": token_position(MAIN_SOURCE, "label")
        }),
    );
    let source_location = single_location(&source_definition);
    let (source_path, source_text) = target_file(source_location);
    let source_path_text = source_path.to_string_lossy().replace('\\', "/");
    assert!(
        source_path_text.contains("/cache/lsp-sources/src/"),
        "expected materialized source archive path: {source_path_text}"
    );
    assert!(
        source_path.ends_with(Path::new("lib/Catalog.java")),
        "unexpected source target: {}",
        source_path.display()
    );
    assert_eq!(
        source_text, CATALOG_SOURCE,
        "navigation must open the real dependency source body"
    );
    assert_declaration(source_location, &source_text, "label", "label()");

    let stub_definition = lsp.request(
        "textDocument/definition",
        &json!({
            "textDocument": {"uri": document_uri},
            "position": token_position(MAIN_SOURCE, "value")
        }),
    );
    let stub_location = single_location(&stub_definition);
    let (stub_path, stub_text) = target_file(stub_location);
    let stub_path_text = stub_path.to_string_lossy().replace('\\', "/");
    assert!(
        stub_path_text.contains("/cache/lsp-sources/stubs/"),
        "expected generated stub fallback path: {stub_path_text}"
    );
    assert!(
        stub_path.ends_with(Path::new("lib/NoSources.java")),
        "unexpected stub target: {}",
        stub_path.display()
    );
    assert!(
        stub_text.contains("class NoSources") && stub_text.contains("compiled bytecode"),
        "expected rendered binary stub: {stub_text}"
    );
    assert_declaration(stub_location, &stub_text, "value", "value()");
    Ok(())
}
