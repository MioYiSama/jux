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

#[test]
fn conditional_profile_repository_parent_and_imported_bom() {
    let temp = TempDir::new().expect("temporary directory");
    let root = temp.path();
    let repository = root.join("repository");
    let dependency = "<dependency><groupId>external</groupId><artifactId>lib</artifactId><version>1</version></dependency>";
    let parent = repository.join("example/profile/parent/98121");
    let bom = repository.join("example/profile/bom/98121");
    fs::create_dir_all(&parent).expect("parent directory");
    fs::create_dir_all(&bom).expect("bom directory");
    fs::write(parent.join("parent-98121.pom"), format!("<project><modelVersion>4.0.0</modelVersion><groupId>example.profile</groupId><artifactId>parent</artifactId><version>98121</version><profiles><profile><id>parent-os</id><activation><os><name>never-an-os</name></os></activation><dependencies>{dependency}</dependencies></profile></profiles></project>")).expect("parent");
    fs::write(bom.join("bom-98121.pom"), format!("<project><modelVersion>4.0.0</modelVersion><groupId>example.profile</groupId><artifactId>bom</artifactId><version>98121</version><packaging>pom</packaging><profiles><profile><id>bom-jdk</id><activation><jdk>!never-a-jdk</jdk></activation><dependencyManagement><dependencies>{dependency}</dependencies></dependencyManagement></profile><profile><id>bom-direct</id><activation><jdk>!never-a-jdk</jdk></activation><dependencies>{dependency}</dependencies></profile></profiles></project>")).expect("bom");
    fs::write(root.join("pom.xml"), format!("<project><modelVersion>4.0.0</modelVersion><parent><groupId>example.profile</groupId><artifactId>parent</artifactId><version>98121</version><relativePath/></parent><artifactId>child</artifactId><repositories><repository><id>local-test</id><url>file://{}</url></repository></repositories><dependencyManagement><dependencies><dependency><groupId>example.profile</groupId><artifactId>bom</artifactId><version>98121</version><type>pom</type><scope>import</scope></dependency></dependencies></dependencyManagement></project>", repository.display())).expect("project");
    let plan = migrate_maven_workspace(&root.join("pom.xml")).expect("migration");
    assert_eq!(
        plan.unmapped_plugins.len(),
        2,
        "{:?}",
        plan.unmapped_plugins
    );
    for expected in [
        "profile parent-os in example.profile:parent:98121",
        "profile bom-jdk in example.profile:bom:98121",
    ] {
        assert!(
            plan.unmapped_plugins
                .iter()
                .any(|warning| warning.contains("module example.profile:child")
                    && warning.contains(expected)
                    && warning.contains("host-specific dependency selection")),
            "{expected}: {:?}",
            plan.unmapped_plugins
        );
    }
}
