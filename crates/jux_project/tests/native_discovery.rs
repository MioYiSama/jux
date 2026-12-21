//! Native manifest discovery and the tool-only compatibility boundary.

use std::fs;

use jux_project::{
    discover::discover,
    model::{BuildSystemKind, CompletenessStatus, ModelGapKind, SourceRootKind},
};

#[test]
fn tool_configuration_does_not_hide_maven() {
    let dir = tempfile::tempdir().expect("workspace");
    fs::write(dir.path().join("jux.toml"), "[fmt]\nindent-width = 4\n").expect("tool config");
    fs::write(
        dir.path().join("pom.xml"),
        "<project><artifactId>example</artifactId></project>",
    )
    .expect("pom");
    let jdk = dir.path().join("jdk");
    fs::create_dir(&jdk).expect("JDK fixture");
    fs::write(jdk.join("release"), "JAVA_VERSION=\"21\"\n").expect("JDK release");
    let model = discover(dir.path(), None, Some(jdk.to_str().expect("UTF-8 path")))
        .expect("discover Maven project");
    assert_eq!(model.build_system, BuildSystemKind::Maven);
}

#[test]
fn inline_package_table_is_discovered_as_native_project() {
    let dir = tempfile::tempdir().expect("workspace");
    fs::write(
        dir.path().join("jux.toml"),
        "package = { name = 'inline-sample' }\n",
    )
    .expect("manifest");
    fs::write(
        dir.path().join("pom.xml"),
        "<project><artifactId>example</artifactId></project>",
    )
    .expect("pom");
    let jdk = dir.path().join("jdk");
    fs::create_dir(&jdk).expect("JDK fixture");
    fs::write(jdk.join("release"), "JAVA_VERSION=\"21\"\n").expect("JDK release");
    let model = discover(dir.path(), None, Some(jdk.to_str().expect("UTF-8 path")))
        .expect("discover native project");
    assert_eq!(model.build_system, BuildSystemKind::Jux);
    assert_eq!(model.modules[0].name, "inline-sample");
}

#[test]
fn native_manifest_has_priority_and_missing_lock_is_partial() {
    let dir = tempfile::tempdir().expect("workspace");
    fs::write(
        dir.path().join("jux.toml"),
        "[package]\nname = 'sample'\n[compile]\nrelease = '17'\n[sources]\nmain = ['custom-src']\n",
    )
    .expect("manifest");
    fs::write(
        dir.path().join("pom.xml"),
        "<project><artifactId>example</artifactId></project>",
    )
    .expect("pom");
    let jdk = dir.path().join("jdk");
    fs::create_dir(&jdk).expect("JDK fixture");
    fs::write(jdk.join("release"), "JAVA_VERSION=\"21\"\n").expect("JDK release");
    let model = discover(dir.path(), None, Some(jdk.to_str().expect("UTF-8 path")))
        .expect("discover native project");
    assert_eq!(model.build_system, BuildSystemKind::Jux);
    assert_eq!(model.modules[0].name, "sample");
    let test = model.modules[0]
        .test_compilation
        .as_ref()
        .expect("test role on partial discovery");
    assert!(test.ordered_classpath.is_none());
    assert_eq!(
        test.generated_roots,
        [dunce::canonicalize(dir.path())
            .expect("workspace path")
            .join("target/jux/generated-sources/apt/test")]
    );
    assert!(
        model.modules[0]
            .source_roots
            .iter()
            .any(|root| root.kind == SourceRootKind::Main && root.path.ends_with("custom-src"))
    );
    assert!(
        model
            .completeness
            .gaps
            .iter()
            .any(|gap| gap.kind == ModelGapKind::ExternalDependencies)
    );
}

#[test]
fn static_maven_and_gradle_discovery_preserve_literal_compiler_args() {
    let jdk = tempfile::tempdir().expect("JDK fixture");
    fs::write(jdk.path().join("release"), "JAVA_VERSION=\"25\"\n").expect("JDK release");

    let maven = tempfile::tempdir().expect("Maven workspace");
    fs::create_dir_all(maven.path().join("src/main/java")).expect("Maven source root");
    fs::write(
        maven.path().join("pom.xml"),
        r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>probe</groupId>
  <artifactId>maven-probe</artifactId>
  <version>1</version>
  <build><plugins><plugin>
    <groupId>org.apache.maven.plugins</groupId>
    <artifactId>maven-compiler-plugin</artifactId>
    <version>3.13.0</version>
    <configuration>
      <compilerArgs>
        <arg>--add-exports=java.base/jdk.internal.vm.annotation=ALL-UNNAMED</arg>
        <arg>--enable-preview</arg>
      </compilerArgs>
    </configuration>
  </plugin></plugins></build>
</project>
"#,
    )
    .expect("Maven POM");
    let model = discover(
        maven.path(),
        None,
        Some(jdk.path().to_str().expect("JDK path")),
    )
    .expect("discover Maven");
    assert_eq!(model.completeness.status, CompletenessStatus::Complete);
    assert_eq!(
        model.modules[0].language_level.compiler_options,
        [
            "--add-exports=java.base/jdk.internal.vm.annotation=ALL-UNNAMED",
            "--enable-preview",
        ]
    );

    let gradle = tempfile::tempdir().expect("Gradle workspace");
    fs::create_dir_all(gradle.path().join("src/main/java")).expect("Gradle source root");
    fs::write(
        gradle.path().join("settings.gradle"),
        "rootProject.name = 'gradle-probe'\n",
    )
    .expect("Gradle settings");
    fs::write(
        gradle.path().join("build.gradle"),
        "plugins { id 'java' }\ntasks.compileJava {\n  options.compilerArgs.addAll(['--add-exports=java.base/jdk.internal.vm.annotation=ALL-UNNAMED', '--enable-preview'])\n}\n",
    )
    .expect("Gradle build script");
    let model = discover(
        gradle.path(),
        None,
        Some(jdk.path().to_str().expect("JDK path")),
    )
    .expect("discover Gradle");
    assert_eq!(model.completeness.status, CompletenessStatus::Complete);
    assert_eq!(
        model.modules[0].language_level.compiler_options,
        [
            "--add-exports=java.base/jdk.internal.vm.annotation=ALL-UNNAMED",
            "--enable-preview",
        ]
    );
}
