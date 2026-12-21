//! Integration coverage for Maven reactor migration.

use std::fs;
use std::path::Path;

use jux_migrate::migrate_maven_workspace;
use tempfile::TempDir;
use toml::Value;

fn write(root: &Path, path: &str, content: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().expect("fixture parent")).expect("create fixture directory");
    fs::write(path, content).expect("write fixture");
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one migrated reactor exercises all related manifest fields"
)]
fn reactor_preserves_comments_and_maps_local_dependencies_and_compiler() {
    let dir = TempDir::new().expect("temporary directory");
    let root = dir.path();
    write(
        root,
        "pom.xml",
        r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><modelVersion>4.0.0</modelVersion>
      <groupId>org.example</groupId><artifactId>root</artifactId><version>1</version><packaging>pom</packaging>
      <properties><maven.compiler.release>17</maven.compiler.release><lib.version>2.1</lib.version></properties>
      <modules><module>core</module><module>app</module></modules>
      <dependencyManagement><dependencies><dependency><groupId>ext</groupId><artifactId>lib</artifactId><version>${lib.version}</version></dependency><dependency><groupId>ext</groupId><artifactId>lib</artifactId><classifier>tests</classifier><version>2.2</version></dependency></dependencies></dependencyManagement>
      <build><resources><resource><directory>assets</directory></resource><resource><directory>${basedir}</directory><targetPath>META-INF</targetPath><includes><include>NOTICE.txt</include></includes></resource></resources></build>
      </project>"#,
    );
    write(
        root,
        "core/pom.xml",
        r"<project><modelVersion>4.0.0</modelVersion><parent><groupId>org.example</groupId><artifactId>root</artifactId><version>1</version></parent><artifactId>core</artifactId></project>",
    );
    write(
        root,
        "app/pom.xml",
        r"<project><modelVersion>4.0.0</modelVersion><parent><groupId>org.example</groupId><artifactId>root</artifactId><version>1</version></parent><artifactId>app</artifactId>
      <dependencies><dependency><groupId>org.example</groupId><artifactId>core</artifactId><version>${project.version}</version></dependency>
      <dependency><groupId>org.example</groupId><artifactId>core</artifactId><version>${project.version}</version><scope>test</scope><type>test-jar</type></dependency>
      <dependency><groupId>ext</groupId><artifactId>lib</artifactId><scope>test</scope><classifier>tests</classifier><optional>true</optional><exclusions><exclusion><groupId>x</groupId><artifactId>*</artifactId></exclusion></exclusions></dependency>
      <dependency><groupId>org.projectlombok</groupId><artifactId>lombok</artifactId><version>1.18</version><scope>provided</scope></dependency></dependencies>
      <build><sourceDirectory>custom/java</sourceDirectory><plugins><plugin><artifactId>maven-compiler-plugin</artifactId><configuration><parameters>true</parameters><compilerArgs><arg>-Xlint</arg></compilerArgs><annotationProcessorPaths><path><groupId>ext</groupId><artifactId>processor</artifactId><version>3</version></path></annotationProcessorPaths></configuration></plugin><plugin><groupId>org.example</groupId><artifactId>special-plugin</artifactId></plugin></plugins></build>
      </project>",
    );
    let existing = "# keep this comment\n[fmt]\nline-width = 88 # keep width\n# keep toolchain\n[toolchain]\njava = \"21\"\n[other]\nvalue = 42\n";
    write(root, "app/jux.toml", existing);
    let plan = migrate_maven_workspace(&root.join("pom.xml")).expect("migration");
    assert_eq!(plan.files.len(), 3);
    assert_eq!(plan.files[2].original.as_deref(), Some(existing));
    assert!(plan.files[2].content.contains("# keep this comment"));
    assert!(plan.files[2].content.contains("# keep width"));
    assert!(plan.files[2].content.contains("# keep toolchain"));
    assert_eq!(
        fs::read_to_string(root.join("app/jux.toml")).expect("original"),
        existing
    );
    let root_manifest: Value = toml::from_str(&plan.files[0].content).expect("root TOML");
    assert_eq!(
        root_manifest["workspace"]["resolver"].as_str(),
        Some("maven-compat")
    );
    assert!(
        root_manifest["workspace"].get("toolchain").is_none(),
        "a compiler release is not a JDK pin"
    );
    assert_eq!(
        root_manifest["workspace"]["dependencies"]["ext:lib"].as_str(),
        Some("2.1")
    );
    let app: Value = toml::from_str(&plan.files[2].content).expect("app TOML");
    assert_eq!(
        app["dependencies"]["org.example:core"]["path"].as_str(),
        Some("../core")
    );
    assert_eq!(
        app["test-dependencies"]["org.example:core"]["path"].as_str(),
        Some("../core")
    );
    assert_eq!(
        app["test-dependencies"]["org.example:core"]["ext"].as_str(),
        Some("test-jar")
    );
    assert_eq!(
        app["test-dependencies"]["ext:lib"]["version"].as_str(),
        Some("2.2")
    );
    assert_eq!(
        app["test-dependencies"]["ext:lib"]["classifier"].as_str(),
        Some("tests")
    );
    assert_eq!(
        app["test-dependencies"]["ext:lib"]["exclusions"][0].as_str(),
        Some("x:*")
    );
    assert_eq!(
        app["annotation-processors"]["org.projectlombok:lombok"].as_str(),
        Some("1.18")
    );
    assert_eq!(
        app["annotation-processors"]["ext:processor"].as_str(),
        Some("3")
    );
    assert_eq!(app["compile"]["parameters"].as_bool(), Some(true));
    assert_eq!(app["sources"]["main"][0].as_str(), Some("custom/java"));
    assert_eq!(
        app["sources"]["resources"].as_array(),
        Some(&vec![Value::String("assets".into())])
    );
    assert!(plan.unmapped_plugins.iter().any(|s| {
        s.starts_with("configured resources directory")
            && s.ends_with(
                "app/pom.xml)"
                    .replace('/', std::path::MAIN_SEPARATOR_STR)
                    .as_str(),
            )
    }));
    assert_eq!(app["toolchain"]["java"].as_str(), Some("21"));
    assert_eq!(app["other"]["value"].as_integer(), Some(42));
    assert!(
        plan.unmapped_plugins
            .iter()
            .any(|s| s.contains("org.example:special-plugin"))
    );
}

#[test]
fn reactor_cycles_credentials_and_active_profiles_are_handled() {
    let dir = TempDir::new().expect("temporary directory");
    let root = dir.path();
    write(
        root,
        "pom.xml",
        "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>a</artifactId><version>1</version><modules><module>.</module></modules></project>",
    );
    assert!(migrate_maven_workspace(&root.join("pom.xml")).is_err());
    write(
        root,
        "pom.xml",
        "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>a</artifactId><version>1</version><repositories><repository><id>bad</id><url>https://user:pass@example.com/repo</url></repository></repositories></project>",
    );
    assert!(migrate_maven_workspace(&root.join("pom.xml")).is_err());
    write(
        root,
        "pom.xml",
        "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>a</artifactId><version>1</version><profiles><profile><id>default</id><activation><activeByDefault>true</activeByDefault></activation><dependencies><dependency><groupId>example</groupId><artifactId>active</artifactId><version>2</version></dependency></dependencies></profile></profiles></project>",
    );
    let result = migrate_maven_workspace(&root.join("pom.xml")).expect("active profile");
    let manifest: Value = toml::from_str(&result.files[0].content).expect("manifest");
    assert_eq!(
        manifest["dependencies"]["example:active"].as_str(),
        Some("2")
    );
}

#[test]
fn nested_pom_aggregators_contribute_members_without_becoming_packages() {
    let dir = TempDir::new().expect("temporary directory");
    write(
        dir.path(),
        "pom.xml",
        "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>root</artifactId><version>1</version><packaging>pom</packaging><modules><module>group</module></modules></project>",
    );
    write(
        dir.path(),
        "group/pom.xml",
        "<project><modelVersion>4.0.0</modelVersion><parent><groupId>g</groupId><artifactId>root</artifactId><version>1</version></parent><artifactId>group</artifactId><packaging>pom</packaging><modules><module>app</module></modules></project>",
    );
    write(
        dir.path(),
        "group/app/pom.xml",
        "<project><modelVersion>4.0.0</modelVersion><parent><groupId>g</groupId><artifactId>group</artifactId><version>1</version></parent><artifactId>app</artifactId></project>",
    );
    let plan = migrate_maven_workspace(&dir.path().join("pom.xml")).expect("migration");
    assert_eq!(plan.files.len(), 2);
    let manifest: Value = toml::from_str(&plan.files[0].content).expect("root manifest");
    assert!(manifest.get("package").is_none());
    assert_eq!(
        manifest["workspace"]["members"][0].as_str(),
        Some("group/app")
    );
    assert!(plan.files[1].path.ends_with("group/app/jux.toml"));
}

#[test]
fn toolchains_plugin_selects_jdk_separately_from_compiler_release() {
    let dir = TempDir::new().expect("temporary directory");
    write(
        dir.path(),
        "pom.xml",
        r"<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>a</artifactId><version>1</version>
      <properties><maven.compiler.release>17</maven.compiler.release><maven.compiler.source>1.8</maven.compiler.source><maven.compiler.target>1.8</maven.compiler.target></properties>
      <build><plugins><plugin><artifactId>maven-toolchains-plugin</artifactId><executions><execution><configuration><toolchains><jdk><version>21</version><vendor>temurin</vendor></jdk></toolchains></configuration></execution></executions></plugin></plugins></build></project>",
    );
    let plan = migrate_maven_workspace(&dir.path().join("pom.xml")).expect("migration");
    let manifest: Value = toml::from_str(&plan.files[0].content).expect("manifest");
    assert_eq!(manifest["compile"]["release"].as_str(), Some("17"));
    assert!(manifest["compile"].get("source").is_none());
    assert!(manifest["compile"].get("target").is_none());
    assert_eq!(manifest["toolchain"]["java"].as_str(), Some("21"));
    assert_eq!(manifest["toolchain"]["vendor"].as_str(), Some("temurin"));
}

#[test]
fn cyclic_and_missing_properties_produce_diagnostics() {
    let dir = TempDir::new().expect("temporary directory");
    for property in ["<x>${y}</x><y>${x}</y>", "<x>${missing}</x>"] {
        let pom = format!(
            "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>a</artifactId><version>${{x}}</version><properties>{property}</properties></project>"
        );
        write(dir.path(), "pom.xml", &pom);
        assert!(migrate_maven_workspace(&dir.path().join("pom.xml")).is_err());
    }
}

#[test]
fn conditional_profile_reactor_and_default_control() {
    let dir = TempDir::new().expect("temporary directory");
    let dep = "<dependency><groupId>external</groupId><artifactId>lib</artifactId><version>1</version></dependency>";
    let profile = |id: &str, activation: &str, body: String| {
        format!("<profile><id>{id}</id><activation>{activation}</activation>{body}</profile>")
    };
    let root_profiles = [
        profile(
            "matching-arch",
            "<os><arch>!never-an-architecture</arch></os>",
            format!("<dependencies>{dep}</dependencies>"),
        ),
        profile(
            "nonmatching-os",
            "<os><name>never-an-os</name></os>",
            format!(
                "<dependencyManagement><dependencies>{dep}</dependencies></dependencyManagement>"
            ),
        ),
        profile(
            "jdk",
            "<jdk>!never-a-jdk</jdk>",
            format!(
                "<dependencies>{}</dependencies>",
                dep.replace(
                    "<artifactId>lib</artifactId>",
                    "<artifactId>jdk-lib</artifactId>"
                )
            ),
        ),
        profile(
            "default",
            "<activeByDefault>true</activeByDefault>",
            format!("<dependencies>{dep}</dependencies>"),
        ),
    ]
    .join("");
    write(
        dir.path(),
        "pom.xml",
        &format!(
            "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>root</artifactId><version>1</version><packaging>pom</packaging><modules><module>child</module></modules><profiles>{root_profiles}</profiles></project>"
        ),
    );
    write(
        dir.path(),
        "child/pom.xml",
        &format!(
            "<project><modelVersion>4.0.0</modelVersion><parent><groupId>g</groupId><artifactId>root</artifactId><version>1</version></parent><artifactId>child</artifactId><profiles>{}</profiles></project>",
            profile(
                "child-os",
                "<os><name>never-an-os</name></os>",
                format!("<dependencies>{dep}</dependencies>")
            )
        ),
    );
    let plan = migrate_maven_workspace(&dir.path().join("pom.xml")).expect("migration");
    let expected = [
        "module g:root: profile jdk in g:root:1",
        "module g:root: profile matching-arch in g:root:1",
        "module g:root: profile nonmatching-os in g:root:1",
        "module g:child: profile jdk in g:root:1",
        "module g:child: profile matching-arch in g:root:1",
        "module g:child: profile nonmatching-os in g:root:1",
        "module g:child: profile child-os in g:child:1",
    ];
    assert_eq!(
        plan.unmapped_plugins.len(),
        expected.len(),
        "{:?}",
        plan.unmapped_plugins
    );
    for prefix in expected {
        assert_eq!(
            plan.unmapped_plugins
                .iter()
                .filter(|warning| warning.starts_with(prefix)
                    && warning.contains("host-specific dependency selection"))
                .count(),
            1,
            "{prefix}: {:?}",
            plan.unmapped_plugins
        );
    }
}

#[test]
fn conditional_profile_default_only_is_not_reported() {
    let dir = TempDir::new().expect("temporary directory");
    write(
        dir.path(),
        "pom.xml",
        "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>plain</artifactId><version>1</version><profiles><profile><id>default</id><activation><activeByDefault>true</activeByDefault></activation><dependencies><dependency><groupId>external</groupId><artifactId>lib</artifactId><version>1</version></dependency></dependencies></profile></profiles></project>",
    );
    let plan = migrate_maven_workspace(&dir.path().join("pom.xml")).expect("plain migration");
    assert!(
        plan.unmapped_plugins.is_empty(),
        "{:?}",
        plan.unmapped_plugins
    );
}

#[test]
fn maven_module_outside_root_is_rejected() {
    let dir = TempDir::new().expect("temporary directory");
    let root = dir.path().join("root");
    write(
        &root,
        "pom.xml",
        "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>root</artifactId><version>1</version><packaging>pom</packaging><modules><module>../outside</module></modules></project>",
    );
    write(
        dir.path(),
        "outside/pom.xml",
        "<project><modelVersion>4.0.0</modelVersion><parent><groupId>g</groupId><artifactId>root</artifactId><version>1</version></parent><artifactId>outside</artifactId></project>",
    );
    let error = migrate_maven_workspace(&root.join("pom.xml"))
        .expect_err("module outside the migration root must be rejected")
        .to_string();
    assert!(error.contains("escapes"), "{error}");
    assert!(!dir.path().join("outside/jux.toml").exists());
}

#[test]
fn maven_source_directory_outside_root_is_rejected() {
    let dir = TempDir::new().expect("temporary directory");
    let root = dir.path().join("root");
    write(
        &root,
        "pom.xml",
        "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>root</artifactId><version>1</version><build><sourceDirectory>../outside-src</sourceDirectory></build></project>",
    );
    fs::create_dir_all(dir.path().join("outside-src")).expect("outside source directory");
    let error = migrate_maven_workspace(&root.join("pom.xml"))
        .expect_err("source directory outside the migration root must be rejected")
        .to_string();
    assert!(error.contains("escapes"), "{error}");
}

#[test]
fn maven_toolchain_plugin_sets_jdk_without_existing_manifest() {
    let dir = TempDir::new().expect("temporary directory");
    write(
        dir.path(),
        "pom.xml",
        r"<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>app</artifactId><version>1</version>
      <properties><maven.compiler.release>21</maven.compiler.release></properties>
      <build><plugins><plugin><artifactId>maven-toolchains-plugin</artifactId><executions><execution><configuration><toolchains><jdk><version>17</version><vendor>temurin</vendor></jdk></toolchains></configuration></execution></executions></plugin></plugins></build></project>",
    );
    assert!(
        !dir.path().join("jux.toml").exists(),
        "source POM must not pre-seed toolchain configuration"
    );
    let plan = migrate_maven_workspace(&dir.path().join("pom.xml")).expect("migration");
    assert_eq!(plan.files.len(), 1);
    let manifest: Value = toml::from_str(&plan.files[0].content).expect("manifest");
    assert_eq!(manifest["compile"]["release"].as_str(), Some("21"));
    assert_eq!(manifest["toolchain"]["java"].as_str(), Some("17"));
    assert_eq!(manifest["toolchain"]["vendor"].as_str(), Some("temurin"));
}

#[test]
fn single_module_omits_members_and_remigration_is_stable() {
    let dir = TempDir::new().expect("temporary directory");
    let root = dir.path();
    write(
        root,
        "pom.xml",
        "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>app</artifactId><version>1</version></project>",
    );
    let plan = migrate_maven_workspace(&root.join("pom.xml")).expect("migration");
    assert_eq!(plan.files.len(), 1);
    let manifest: Value = toml::from_str(&plan.files[0].content).expect("manifest");
    assert_eq!(
        manifest["workspace"]["resolver"].as_str(),
        Some("maven-compat")
    );
    assert!(
        manifest["workspace"].get("members").is_none(),
        "single-module migration must omit empty members"
    );
    fs::write(root.join("jux.toml"), &plan.files[0].content).expect("apply migration");
    let again = migrate_maven_workspace(&root.join("pom.xml")).expect("remigration");
    assert_eq!(
        again.files[0].original.as_deref(),
        Some(plan.files[0].content.as_str())
    );
    assert_eq!(again.files[0].content, plan.files[0].content);

    let existing = "# keep existing settings\n[workspace]\nresolver = \"pubgrub\"\nmembers = [\"custom\"]\n[fmt]\nline-width = 100\n";
    write(root, "jux.toml", existing);
    let preserved =
        migrate_maven_workspace(&root.join("pom.xml")).expect("migration with existing manifest");
    assert_eq!(preserved.files[0].original.as_deref(), Some(existing));
    let manifest: Value = toml::from_str(&preserved.files[0].content).expect("manifest");
    assert_eq!(manifest["workspace"]["resolver"].as_str(), Some("pubgrub"));
    assert_eq!(manifest["workspace"]["members"][0].as_str(), Some("custom"));
    assert_eq!(manifest["fmt"]["line-width"].as_integer(), Some(100));
    assert!(
        preserved.files[0]
            .content
            .contains("# keep existing settings")
    );
}

#[test]
fn reactor_members_keep_declaration_order_and_existing_configuration() {
    let dir = TempDir::new().expect("temporary directory");
    let root = dir.path();
    write(
        root,
        "pom.xml",
        "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>root</artifactId><version>1</version><packaging>pom</packaging><modules><module>zeta</module><module>alpha</module></modules></project>",
    );
    for name in ["zeta", "alpha"] {
        write(
            root,
            &format!("{name}/pom.xml"),
            &format!(
                "<project><modelVersion>4.0.0</modelVersion><parent><groupId>g</groupId><artifactId>root</artifactId><version>1</version></parent><artifactId>{name}</artifactId></project>"
            ),
        );
    }
    let existing = "# root settings\n[workspace]\nresolver = \"pubgrub\"\n[workspace.dependencies]\n\"ext:keep\" = \"2\"\n[fmt]\nstyle = \"google\"\n";
    write(root, "jux.toml", existing);
    let plan = migrate_maven_workspace(&root.join("pom.xml")).expect("migration");
    assert_eq!(plan.files[0].original.as_deref(), Some(existing));
    let manifest: Value = toml::from_str(&plan.files[0].content).expect("root manifest");
    let members: Vec<_> = manifest["workspace"]["members"]
        .as_array()
        .expect("members")
        .iter()
        .map(|member| member.as_str().expect("member path"))
        .collect();
    assert_eq!(members, ["zeta", "alpha"]);
    assert_eq!(manifest["workspace"]["resolver"].as_str(), Some("pubgrub"));
    assert_eq!(
        manifest["workspace"]["dependencies"]["ext:keep"].as_str(),
        Some("2")
    );
    assert_eq!(manifest["fmt"]["style"].as_str(), Some("google"));
    assert!(plan.files[0].content.contains("# root settings"));
}

#[test]
fn compiler_release_only_does_not_invent_toolchain() {
    let dir = TempDir::new().expect("temporary directory");
    write(
        dir.path(),
        "pom.xml",
        r"<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>app</artifactId><version>1</version>
      <properties><maven.compiler.release>17</maven.compiler.release></properties></project>",
    );
    let plan = migrate_maven_workspace(&dir.path().join("pom.xml")).expect("migration");
    let manifest: Value = toml::from_str(&plan.files[0].content).expect("manifest");
    assert_eq!(manifest["compile"]["release"].as_str(), Some("17"));
    assert!(manifest.get("toolchain").is_none());
    assert!(manifest["workspace"].get("toolchain").is_none());
}
