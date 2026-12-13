//! Maven metadata, version, and repository protocol coverage.

use jux_maven::{
    ArtifactCoord, ArtifactFileSpec, EffectivePomResolver, MavenVersion, RawPom, Repository,
    RepositoryClient, VersionConstraint,
};
use std::fs;

#[test]
fn qualifiers_and_unions() {
    let parse = |s: &str| s.parse::<MavenVersion>().expect("valid version");
    assert_eq!(parse("1.0.0"), parse("1-ga"));
    assert!(parse("1-rc1") < parse("1"));
    assert!(parse("1") < parse("1-sp"));
    assert!(parse("1-1") < parse("1.1"));
    assert!(parse("1.0.RC2") < parse("1.0-RC3"));
    assert_eq!(parse("1.0-a1"), parse("1.0-alpha1"));
    let range: VersionConstraint = "(,1.0],[1.2,)".parse().expect("range");
    assert!(range.contains(&parse("0.9")));
    assert!(!range.contains(&parse("1.1")));
    assert!(range.contains(&parse("1.2")));
}

#[test]
fn metadata_release_is_preferred_over_newer_prereleases() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let repo = dir.path().join("repo");
    let published = repo.join("g/a");
    let without_release = repo.join("g/b");
    fs::create_dir_all(&published).expect("published directory");
    fs::create_dir_all(&without_release).expect("other directory");
    fs::write(published.join("maven-metadata.xml"), "<metadata><versioning><release>1.0</release><versions><version>1.0</version><version>2.0-rc1</version></versions></versioning></metadata>").expect("metadata");
    fs::write(
        without_release.join("maven-metadata.xml"),
        "<metadata><versioning><versions><version>1.0</version></versions></versioning></metadata>",
    )
    .expect("metadata");
    let client = RepositoryClient::new(
        vec![Repository {
            id: "test".into(),
            url: format!("file://{}", repo.display()),
            releases: true,
            snapshots: true,
        }],
        dir.path().join("cache"),
    )
    .expect("client");
    assert_eq!(
        client
            .latest_release(&"g:a".parse().expect("coordinate"))
            .expect("release")
            .as_deref(),
        Some("1.0")
    );
    assert_eq!(
        client
            .latest_release(&"g:b".parse().expect("coordinate"))
            .expect("release"),
        None
    );
}

#[test]
fn namespace_cdata_and_relative_parent() {
    let dir = tempfile::tempdir().expect("temporary directory");
    fs::write(dir.path().join("pom.xml"), r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version><properties><dep.version><![CDATA[2.1]]></dep.version><compile.level>${dep.version}</compile.level></properties><dependencyManagement><dependencies><dependency><groupId>x</groupId><artifactId>lib</artifactId><version>${dep.version}</version></dependency></dependencies></dependencyManagement></project>"#).expect("parent");
    let child = dir.path().join("child");
    fs::create_dir(&child).expect("child");
    fs::write(child.join("pom.xml"), r"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version></parent><artifactId>app</artifactId><properties><dep.version>2.2</dep.version></properties><dependencies><dependency><groupId>x</groupId><artifactId>lib</artifactId></dependency></dependencies></project>").expect("pom");
    let client = RepositoryClient::new(vec![], dir.path().join("cache"))
        .expect("client")
        .offline();
    let effective = EffectivePomResolver::new(&client)
        .resolve_file(&child.join("pom.xml"))
        .expect("effective");
    assert_eq!(effective.group, "demo");
    assert_eq!(effective.properties["compile.level"], "2.2");
    assert_eq!(effective.dependencies[0].version.as_deref(), Some("2.1"));
    assert_eq!(
        RawPom::parse("<project><artifactId>x&amp;y</artifactId></project>")
            .expect("XML")
            .artifact,
        "x&y"
    );
    let system=RawPom::parse("<project><artifactId>x</artifactId><dependencies><dependency><groupId>g</groupId><artifactId>a</artifactId><scope>system</scope><systemPath>${project.basedir}/local.jar</systemPath></dependency></dependencies></project>").expect("system dependency");
    assert_eq!(
        system.dependencies[0].system_path.as_deref(),
        Some("${project.basedir}/local.jar")
    );
}

#[test]
fn file_repository_checksums_and_offline_cache() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let repo = dir.path().join("repo");
    let folder = repo.join("g/a/1");
    fs::create_dir_all(&folder).expect("repository");
    fs::write(folder.join("a-1.jar"), b"content").expect("jar");
    fs::write(
        folder.join("a-1.pom"),
        "<project><groupId>g</groupId><artifactId>a</artifactId><version>1</version></project>",
    )
    .expect("POM");
    fs::write(
        folder.join("a-1.jar.sha256"),
        "ed7002b439e9ac845f22357d822bac1444730fbdb6016d3ec9432297b9ec9f73",
    )
    .expect("checksum");
    let repository = Repository {
        id: "fixture".into(),
        url: format!("file://{}", repo.display()),
        releases: true,
        snapshots: false,
    };
    let cache = dir.path().join("cache");
    let client = RepositoryClient::new(vec![repository.clone()], cache.clone()).expect("client");
    let coord: ArtifactCoord = "g:a:1".parse().expect("coordinate");
    let file = client
        .artifact(&coord, &ArtifactFileSpec::default())
        .expect("verified jar");
    assert_eq!(fs::read(&file.path).expect("bytes"), b"content");
    assert_eq!(client.pom(&coord).expect("POM").artifact, "a");
    fs::remove_dir_all(repo).expect("remove fixture");
    let offline = RepositoryClient::new(vec![repository], cache)
        .expect("client")
        .offline();
    assert_eq!(
        offline.pom(&coord).expect("cached POM").version.as_deref(),
        Some("1")
    );
    assert_eq!(
        offline
            .artifact(&coord, &ArtifactFileSpec::default())
            .expect("offline cache")
            .sha256,
        file.sha256
    );
}

#[test]
fn http_artifact_and_checksum_requests_overlap() -> std::io::Result<()> {
    use std::{
        io::{BufRead, BufReader, ErrorKind, Write},
        net::TcpListener,
        thread,
        time::{Duration, Instant},
    };
    let temp = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let client = RepositoryClient::new(
        vec![Repository {
            id: "loopback".into(),
            url: format!("http://{}", listener.local_addr()?),
            releases: true,
            snapshots: false,
        }],
        temp.path().join("cache"),
    )
    .expect("create client");
    let server = thread::spawn(move || -> std::io::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut sockets = Vec::new();
        while sockets.len() < 2 {
            match listener.accept() {
                Ok((socket, _)) => sockets.push(socket),
                Err(error)
                    if error.kind() == ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    thread::park_timeout(Duration::from_millis(10));
                }
                Err(error) => return Err(error),
            }
        }
        for mut socket in sockets {
            socket.set_nonblocking(false)?;
            socket.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut lines = BufReader::new(&mut socket).lines();
            let request = lines.next().transpose()?.expect("request line");
            for header in lines {
                if header?.is_empty() {
                    break;
                }
            }
            let body = if request.starts_with("GET /g/a/1/a-1.jar.sha256 ") {
                "ed7002b439e9ac845f22357d822bac1444730fbdb6016d3ec9432297b9ec9f73"
            } else {
                assert!(request.starts_with("GET /g/a/1/a-1.jar "), "{request}");
                "content"
            };
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )?;
        }
        Ok(())
    });
    let artifact = client.artifact(
        &"g:a:1".parse().expect("coordinate"),
        &ArtifactFileSpec::default(),
    );
    server.join().expect("fixture server")?;
    assert_eq!(
        fs::read(artifact.expect("verified artifact").path)?,
        b"content"
    );
    Ok(())
}

#[test]
fn snapshot_metadata_and_gradle_redirect() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let repo = dir.path().join("repo");
    let original = repo.join("g/original/1");
    let target = repo.join("g/native/2-SNAPSHOT");
    fs::create_dir_all(&original).expect("original");
    fs::create_dir_all(&target).expect("target");
    fs::write(original.join("original-1.module"),r#"{"formatVersion":"1.1","variants":[{"name":"runtimeElements","attributes":{"org.gradle.usage":"java-runtime"},"available-at":{"url":"../../native/2-SNAPSHOT/native-2-SNAPSHOT.module","group":"g","module":"native","version":"2-SNAPSHOT"}}]}"#).expect("redirect");
    fs::write(target.join("maven-metadata.xml"),r"<metadata><versioning><snapshotVersions><snapshotVersion><extension>module</extension><value>2-20260101.123456-1</value></snapshotVersion></snapshotVersions></versioning></metadata>").expect("snapshot metadata");
    fs::write(target.join("native-2-20260101.123456-1.module"),r#"{"formatVersion":"1.1","variants":[{"name":"runtimeElements","attributes":{"org.gradle.usage":"java-runtime"},"files":[{"name":"native.jar","url":"native.jar","sha256":"ed7002b439e9ac845f22357d822bac1444730fbdb6016d3ec9432297b9ec9f73"}]}]}"#).expect("target metadata");
    fs::write(target.join("native.jar"), b"content").expect("jar");
    let client = RepositoryClient::new(
        vec![Repository {
            id: "test".into(),
            url: format!("file://{}", repo.display()),
            releases: true,
            snapshots: true,
        }],
        dir.path().join("cache"),
    )
    .expect("client");
    let module = client
        .gradle_module(&"g:original:1".parse().expect("coordinate"))
        .expect("metadata")
        .expect("module");
    let variant = &module.variants[0];
    let target_coord: ArtifactCoord = "g:native:2-SNAPSHOT".parse().expect("coordinate");
    let artifact = client
        .gradle_artifact(&target_coord, &variant.files[0])
        .expect("verified jar");
    assert_eq!(artifact.logical_filename, "native.jar");
    assert_eq!(fs::read(artifact.path).expect("bytes"), b"content");
}
