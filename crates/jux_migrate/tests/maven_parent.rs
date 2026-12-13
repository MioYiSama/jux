//! Integration coverage for Maven parent resolution during migration.

#![cfg(unix)]

use std::fs;

use jux_migrate::migrate_maven_workspace;
use tempfile::TempDir;
use toml::Value;

#[test]
fn empty_relative_path_uses_repository_parent_not_neighboring_pom() {
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    let repository = root.join("repository");
    let artifact = repository.join("example/migration/parent/12345");
    fs::create_dir_all(&artifact).expect("repository directory");
    fs::write(artifact.join("parent-12345.pom"), "<project><modelVersion>4.0.0</modelVersion><groupId>example.migration</groupId><artifactId>parent</artifactId><version>12345</version><properties><maven.compiler.release>17</maven.compiler.release></properties></project>").expect("repository parent");
    fs::write(root.join("pom.xml"), "<project><modelVersion>4.0.0</modelVersion><groupId>example.migration</groupId><artifactId>parent</artifactId><version>12345</version><properties><maven.compiler.release>8</maven.compiler.release></properties></project>").expect("neighbor parent");
    let child = root.join("child");
    fs::create_dir(&child).expect("child directory");
    let xml = format!(
        "<project><modelVersion>4.0.0</modelVersion><parent><groupId>example.migration</groupId><artifactId>parent</artifactId><version>12345</version><relativePath/></parent><artifactId>child</artifactId><repositories><repository><id>local-test</id><url>file://{}</url></repository></repositories></project>",
        repository.display()
    );
    fs::write(child.join("pom.xml"), xml).expect("child pom");
    let plan = migrate_maven_workspace(&child.join("pom.xml")).expect("migration");
    let manifest: Value = toml::from_str(&plan.files[0].content).expect("manifest");
    assert_eq!(manifest["compile"]["release"].as_str(), Some("17"));
}
