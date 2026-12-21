//! Maven metadata, version, and repository protocol coverage.

use jux_maven::{
    ArtifactCoord, ArtifactFileSpec, EffectivePomResolver, MavenVersion, RawPom, Repository,
    RepositoryClient, VersionConstraint,
};
use std::fs;

#[test]
fn credentials_errors_are_redacted() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let path = dir.path().join("credentials.toml");
    let marker = format!("private_marker_{}", std::process::id());
    fs::write(&path, "[existing]\ntoken = \"original\"\n").expect("write credentials");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("private permissions");
    }
    let mut settings = jux_maven::Settings::default();
    settings
        .load_credentials(&path)
        .expect("load valid credentials");
    for text in [
        format!("[broken]\ntoken = \"{marker}\n"),
        format!("[broken]\ntoken = [{marker:?}]\n"),
    ] {
        fs::write(&path, text).expect("write invalid credentials");
        let error = settings
            .load_credentials(&path)
            .expect_err("invalid credentials");
        let display = format!("{error}");
        assert!(
            display.contains(&path.display().to_string()),
            "missing file context"
        );
        for diagnostic in [display, format!("{error:?}")] {
            assert!(
                !diagnostic.contains(&marker),
                "credentials leaked in diagnostic"
            );
        }
        assert_eq!(
            settings.servers["existing"].token.as_deref(),
            Some("original")
        );
        assert!(!settings.servers.contains_key("broken"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))
            .expect("permissive permissions");
        let error = settings
            .load_credentials(&path)
            .expect_err("unsafe permissions");
        assert!(error.to_string().contains("unsafe permissions"));
    }
}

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
fn os_profile_combines_family_name_arch() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let client = RepositoryClient::new(vec![], dir.path().join("cache")).expect("client");
    let path = dir.path().join("pom.xml");
    let profile = |id: &str, os: &str| {
        format!(
            "<profile><id>{id}</id><activation><os>{os}</os></activation><dependencies><dependency><groupId>g</groupId><artifactId>{id}</artifactId><version>1</version></dependency></dependencies></profile>"
        )
    };
    let profiles = [
        profile(
            "linux-amd64",
            "<family>unix</family><name>Linux</name><arch>amd64</arch>",
        ),
        profile(
            "linux-arm64",
            "<family>unix</family><name>Linux</name><arch>aarch64</arch>",
        ),
        profile("not-linux", "<family>unix</family><name>!Linux</name>"),
        profile("unix", "<family>unix</family>"),
        profile("mac", "<name>Mac OS X</name>"),
        profile("windows", "<name>Windows</name>"),
        profile("arm", "<arch>arm64</arch>"),
    ]
    .join("");
    fs::write(&path, format!("<project><groupId>g</groupId><artifactId>a</artifactId><version>1</version><profiles>{profiles}</profiles></project>")).expect("write POM");
    for (os, arch, expected) in [
        ("linux", "x86_64", vec!["linux-amd64", "unix"]),
        ("linux", "aarch64", vec!["linux-arm64", "unix", "arm"]),
        ("macos", "x86_64", vec!["not-linux", "unix", "mac"]),
        ("windows", "x86_64", vec!["windows"]),
    ] {
        let resolver = EffectivePomResolver::new(&client).with_target(os, arch, "21");
        let pom = resolver.resolve_file(&path).expect("resolve POM");
        let names: Vec<_> = pom
            .dependencies
            .iter()
            .map(|dependency| dependency.artifact.as_str())
            .collect();
        assert_eq!(names, expected, "target {os}/{arch}");
        assert!(resolver.platform_sensitive(), "target {os}/{arch}");
    }
    let default = "<profile><id>default</id><activation><activeByDefault>true</activeByDefault></activation><dependencies><dependency><groupId>g</groupId><artifactId>fallback</artifactId><version>1</version></dependency></dependencies></profile>";
    fs::write(&path, format!("<project><groupId>g</groupId><artifactId>a</artifactId><version>1</version><profiles>{}{default}</profiles></project>", profile("linux", "<family>unix</family><name>Linux</name>"))).expect("write fallback POM");
    let resolver = EffectivePomResolver::new(&client).with_target("windows", "x86_64", "21");
    let pom = resolver.resolve_file(&path).expect("resolve fallback POM");
    let names: Vec<_> = pom
        .dependencies
        .iter()
        .map(|dependency| dependency.artifact.as_str())
        .collect();
    assert_eq!(names, ["fallback"]);
    assert!(resolver.platform_sensitive());
}

#[test]
fn os_profile_cached_repository_round_trip() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let repo = dir.path().join("repo");
    let folder = repo.join("g/a/1");
    fs::create_dir_all(&folder).expect("repository");
    fs::write(folder.join("a-1.pom"), "<project><groupId>g</groupId><artifactId>a</artifactId><version>1</version><profiles><profile><id>linux</id><activation><os><family>unix</family><name>Linux</name></os></activation><dependencies><dependency><groupId>g</groupId><artifactId>shim</artifactId><version>1</version></dependency></dependencies></profile></profiles></project>").expect("POM");
    let repository = Repository {
        id: "fixture".into(),
        url: format!("file://{}", repo.display()),
        releases: true,
        snapshots: false,
    };
    let cache = dir.path().join("cache");
    let coord: ArtifactCoord = "g:a:1".parse().expect("coordinate");
    let client = RepositoryClient::new(vec![repository.clone()], cache.clone()).expect("client");
    let resolver = EffectivePomResolver::new(&client).with_target("linux", "x86_64", "21");
    let pom = resolver.resolve(&coord).expect("parse repository POM");
    assert_eq!(
        pom.dependencies
            .iter()
            .map(|d| d.artifact.as_str())
            .collect::<Vec<_>>(),
        ["shim"]
    );
    assert!(resolver.platform_sensitive());
    fs::remove_dir_all(repo).expect("remove fixture repository");
    let offline = RepositoryClient::new(vec![repository], cache)
        .expect("client")
        .offline();
    for (os, expected) in [
        ("linux", vec!["shim"]),
        ("macos", vec![]),
        ("windows", vec![]),
    ] {
        let resolver = EffectivePomResolver::new(&offline).with_target(os, "x86_64", "21");
        let pom = resolver.resolve(&coord).expect("reload cached POM");
        assert_eq!(
            pom.dependencies
                .iter()
                .map(|d| d.artifact.as_str())
                .collect::<Vec<_>>(),
            expected,
            "target {os}"
        );
        assert!(resolver.platform_sensitive());
    }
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
fn mutable_metadata_refreshes_across_clients() {
    use sha2::Digest as _;

    let dir = tempfile::tempdir().expect("temporary directory");
    let repo = dir.path().join("repo");
    let release = repo.join("g/a");
    let snapshot = release.join("2-SNAPSHOT");
    let plain = repo.join("g/plain/2-SNAPSHOT");
    fs::create_dir_all(&snapshot).expect("snapshot directory");
    fs::create_dir_all(&plain).expect("plain snapshot directory");
    let publish = |version: &str, stamp: &str, bytes: &[u8]| {
        fs::write(release.join("maven-metadata.xml"), format!("<metadata><versioning><release>{version}</release><versions><version>{version}</version></versions></versioning></metadata>")).expect("release metadata");
        fs::write(snapshot.join("maven-metadata.xml"), format!("<metadata><versioning><snapshot><timestamp>{stamp}</timestamp><buildNumber>1</buildNumber></snapshot></versioning></metadata>")).expect("snapshot metadata");
        let name = format!("a-2-{stamp}-1");
        fs::write(
            snapshot.join(format!("{name}.pom")),
            format!("<project><artifactId>a</artifactId><version>{version}</version></project>"),
        )
        .expect("snapshot POM");
        fs::write(snapshot.join(format!("{name}.jar")), bytes).expect("snapshot jar");
        fs::write(
            snapshot.join(format!("{name}.jar.sha256")),
            format!("{:x}", sha2::Sha256::digest(bytes)),
        )
        .expect("snapshot checksum");
        fs::write(plain.join("plain-2-SNAPSHOT.jar"), bytes).expect("plain snapshot jar");
        fs::write(
            plain.join("plain-2-SNAPSHOT.jar.sha256"),
            format!("{:x}", sha2::Sha256::digest(bytes)),
        )
        .expect("plain snapshot checksum");
    };
    let repository = Repository {
        id: "fixture".into(),
        url: format!("file://{}", repo.display()),
        releases: true,
        snapshots: true,
    };
    let cache = dir.path().join("cache");
    let ga = "g:a".parse().expect("group artifact");
    let coord: ArtifactCoord = "g:a:2-SNAPSHOT".parse().expect("coordinate");
    let plain_coord: ArtifactCoord = "g:plain:2-SNAPSHOT".parse().expect("coordinate");
    let check = |client: &RepositoryClient, release: &str, stamp: &str, bytes: &[u8]| {
        assert_eq!(
            client.latest_release(&ga).expect("release").as_deref(),
            Some(release)
        );
        assert_eq!(client.versions(&ga).expect("versions"), vec![release]);
        assert_eq!(
            client.pom(&coord).expect("POM").version.as_deref(),
            Some(release)
        );
        let artifact = client
            .artifact(&coord, &ArtifactFileSpec::default())
            .expect("snapshot jar");
        assert_eq!(artifact.logical_filename, format!("a-2-{stamp}-1.jar"));
        assert_eq!(fs::read(artifact.path).expect("snapshot bytes"), bytes);
        let plain_artifact = client
            .artifact(&plain_coord, &ArtifactFileSpec::default())
            .expect("plain snapshot jar");
        assert_eq!(
            fs::read(plain_artifact.path).expect("plain snapshot bytes"),
            bytes
        );
    };
    publish("1", "20260101.123456", b"old");
    let first =
        RepositoryClient::new(vec![repository.clone()], cache.clone()).expect("first client");
    check(&first, "1", "20260101.123456", b"old");
    publish("2", "20260102.123456", b"new");
    let second =
        RepositoryClient::new(vec![repository.clone()], cache.clone()).expect("second client");
    check(&second, "2", "20260102.123456", b"new");
    fs::remove_dir_all(repo).expect("remove repository");
    let offline = RepositoryClient::new(vec![repository], cache)
        .expect("offline client")
        .offline();
    check(&offline, "2", "20260102.123456", b"new");
}

#[test]
fn mutable_metadata_bad_refresh_preserves_offline() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let repo = dir.path().join("repo");
    let folder = repo.join("g/a");
    let snapshot = folder.join("2-SNAPSHOT");
    let release = folder.join("1");
    fs::create_dir_all(&snapshot).expect("snapshot directory");
    fs::create_dir_all(&release).expect("release directory");
    let metadata = folder.join("maven-metadata.xml");
    fs::write(
        &metadata,
        "<metadata><versioning><release>1</release></versioning></metadata>",
    )
    .expect("metadata");
    fs::write(
        release.join("a-1.pom"),
        "<project><artifactId>a</artifactId><version>1</version></project>",
    )
    .expect("POM");
    fs::write(snapshot.join("a-2-SNAPSHOT.jar"), b"content").expect("jar");
    fs::write(
        snapshot.join("a-2-SNAPSHOT.jar.sha256"),
        "ed7002b439e9ac845f22357d822bac1444730fbdb6016d3ec9432297b9ec9f73",
    )
    .expect("checksum");
    let repository = Repository {
        id: "fixture".into(),
        url: format!("file://{}", repo.display()),
        releases: true,
        snapshots: true,
    };
    let cache = dir.path().join("cache");
    let ga = "g:a".parse().expect("group artifact");
    let coord = "g:a:2-SNAPSHOT".parse().expect("snapshot coordinate");
    let release_coord = "g:a:1".parse().expect("release coordinate");
    let client = RepositoryClient::new(vec![repository.clone()], cache.clone()).expect("client");
    assert_eq!(
        client.latest_release(&ga).expect("release").as_deref(),
        Some("1")
    );
    client.pom(&release_coord).expect("release POM");
    client
        .artifact(&coord, &ArtifactFileSpec::default())
        .expect("snapshot");
    fs::remove_file(release.join("a-1.pom")).expect("remove release POM");
    fs::write(&metadata, "<metadata><versioning>").expect("bad metadata");
    fs::write(snapshot.join("a-2-SNAPSHOT.jar"), b"changed").expect("changed jar");
    let fresh =
        RepositoryClient::new(vec![repository.clone()], cache.clone()).expect("fresh client");
    assert!(
        fresh.latest_release(&ga).is_err(),
        "malformed metadata must fail"
    );
    assert!(
        fresh
            .artifact(&coord, &ArtifactFileSpec::default())
            .is_err(),
        "invalid checksum must fail"
    );
    assert_eq!(
        fresh
            .pom(&release_coord)
            .expect("cached immutable POM")
            .version
            .as_deref(),
        Some("1")
    );
    fs::remove_dir_all(repo).expect("remove repository");
    let offline = RepositoryClient::new(vec![repository], cache)
        .expect("offline client")
        .offline();
    assert_eq!(
        offline
            .latest_release(&ga)
            .expect("cached release")
            .as_deref(),
        Some("1")
    );
    assert_eq!(
        fs::read(
            offline
                .artifact(&coord, &ArtifactFileSpec::default())
                .expect("cached snapshot")
                .path
        )
        .expect("jar bytes"),
        b"content"
    );
}

fn read_request_headers(socket: &mut std::net::TcpStream) -> std::io::Result<()> {
    use std::io::{BufRead, BufReader, Error, ErrorKind, Read};
    socket.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    let mut reader = BufReader::new(socket.take(16 * 1024));
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Err(Error::new(
                ErrorKind::UnexpectedEof,
                "incomplete request headers",
            ));
        }
        if line == b"\r\n" {
            return Ok(());
        }
    }
}

#[test]
fn mutable_metadata_http_single_refresh_and_unavailable_recovery() -> std::io::Result<()> {
    use std::{
        io::Write,
        net::TcpListener,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
        thread,
        time::Duration,
    };
    let dir = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}", listener.local_addr()?);
    listener.set_nonblocking(true)?;
    let done = Arc::new(AtomicBool::new(false));
    let requests = Arc::new(AtomicUsize::new(0));
    let server_done = Arc::clone(&done);
    let server_requests = Arc::clone(&requests);
    let server = thread::spawn(move || -> std::io::Result<()> {
        let body = "<metadata><versioning><release>1</release></versioning></metadata>";
        while !server_done.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut socket, _)) => {
                    read_request_headers(&mut socket)?;
                    server_requests.fetch_add(1, Ordering::SeqCst);
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::park_timeout(Duration::from_millis(5));
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    });
    let repository = Repository {
        id: "http".into(),
        url,
        releases: true,
        snapshots: false,
    };
    let cache = dir.path().join("cache");
    let ga = "g:a".parse().expect("group artifact");
    let client = RepositoryClient::new(vec![repository.clone()], cache.clone()).expect("client");
    assert_eq!(
        client
            .latest_release(&ga)
            .expect("first release")
            .as_deref(),
        Some("1")
    );
    assert_eq!(
        client
            .latest_release(&ga)
            .expect("second release")
            .as_deref(),
        Some("1")
    );
    done.store(true, Ordering::SeqCst);
    server.join().expect("server thread")?;
    assert_eq!(
        requests.load(Ordering::SeqCst),
        1,
        "same client should fetch only once"
    );
    let fresh =
        RepositoryClient::new(vec![repository.clone()], cache.clone()).expect("fresh client");
    assert!(
        fresh.latest_release(&ga).is_err(),
        "unavailable repository must fail"
    );
    let offline = RepositoryClient::new(vec![repository], cache)
        .expect("offline client")
        .offline();
    assert_eq!(
        offline
            .latest_release(&ga)
            .expect("cached release")
            .as_deref(),
        Some("1")
    );
    Ok(())
}

#[test]
fn gradle_artifact_falls_back_to_sha256_sidecar() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let repo = dir.path().join("repo");
    let folder = repo.join("g/a/1");
    fs::create_dir_all(&folder).expect("artifact directory");
    let bytes = b"gradle artifact";
    fs::write(folder.join("a-1.jar"), bytes).expect("jar");
    let digest = jux_base::Sha256Digest::hash(bytes).to_string();
    fs::write(folder.join("a-1.jar.sha256"), format!("{digest}\n")).expect("checksum");
    let client = RepositoryClient::new(
        vec![Repository {
            id: "fixture".into(),
            url: format!("file://{}", repo.display()),
            releases: true,
            snapshots: false,
        }],
        dir.path().join("cache"),
    )
    .expect("client");
    let coord: ArtifactCoord = "g:a:1".parse().expect("coordinate");
    let artifact = client
        .gradle_artifact(
            &coord,
            &jux_maven::GradleFile {
                name: "a-1.jar".into(),
                url: "a-1.jar".into(),
                sha256: None,
                size: None,
            },
        )
        .expect("verify via sidecar");
    assert_eq!(artifact.sha256.to_string(), digest);
    assert_eq!(fs::read(artifact.path).expect("bytes"), bytes);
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

#[test]
fn rejects_oversized_metadata_stream_before_exhausting_memory() -> std::io::Result<()> {
    use std::{
        io::{ErrorKind, Write},
        net::TcpListener,
        thread,
        time::{Duration, Instant},
    };
    const METADATA_LIMIT: usize = 32 * 1024 * 1024;
    let temp = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}", listener.local_addr()?);
    let repository = Repository {
        id: "loopback".into(),
        url,
        releases: true,
        snapshots: false,
    };
    let server = thread::spawn(move || -> std::io::Result<()> {
        let (mut socket, _) = listener.accept()?;
        read_request_headers(&mut socket)?;
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            METADATA_LIMIT + 1
        )?;
        drop(socket);
        let (mut socket, _) = listener.accept()?;
        read_request_headers(&mut socket)?;
        socket.write_all(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        )?;
        let chunk = vec![b'x'; 64 * 1024];
        let mut write_body = || -> std::io::Result<()> {
            for _ in 0..=(METADATA_LIMIT / chunk.len()) {
                write!(socket, "{:x}\r\n", chunk.len())?;
                socket.write_all(&chunk)?;
                socket.write_all(b"\r\n")?;
            }
            socket.write_all(b"0\r\n\r\n")
        };
        match write_body() {
            Ok(()) => Ok(()),
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::BrokenPipe
                        | ErrorKind::ConnectionReset
                        | ErrorKind::ConnectionAborted
                ) =>
            {
                Ok(())
            }
            Err(error) => Err(error),
        }
    });
    let client =
        RepositoryClient::new(vec![repository], temp.path().join("cache")).expect("create client");
    let coord: ArtifactCoord = "g:a:1".parse().expect("coordinate");
    let error = client.pom(&coord).expect_err("oversized content length");
    assert!(
        matches!(
            &error,
            jux_maven::MavenError::Invalid(message) if message.contains("exceeds size limit")
        ),
        "unexpected error: {error:?}"
    );
    let started = Instant::now();
    let error = client.pom(&coord).expect_err("oversized stream");
    assert!(
        matches!(
            &error,
            jux_maven::MavenError::Invalid(message) if message.contains("exceeds size limit")
        ),
        "unexpected error: {error:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "oversized stream was not aborted promptly: {:?}",
        started.elapsed()
    );
    server.join().expect("fixture server")?;
    Ok(())
}

#[test]
fn aborts_stalled_http_body_on_read_timeout() -> std::io::Result<()> {
    use std::{
        io::{ErrorKind, Read, Write},
        net::TcpListener,
        thread,
        time::{Duration, Instant},
    };
    let temp = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}", listener.local_addr()?);
    let repository = Repository {
        id: "loopback".into(),
        url,
        releases: true,
        snapshots: false,
    };
    let server = thread::spawn(move || -> std::io::Result<()> {
        let (mut socket, _) = listener.accept()?;
        read_request_headers(&mut socket)?;
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 64\r\nConnection: close\r\n\r\n")?;
        socket.set_read_timeout(Some(Duration::from_secs(3)))?;
        let mut byte = [0_u8; 1];
        loop {
            match socket.read(&mut byte) {
                Ok(0) => return Ok(()),
                Ok(_) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::WouldBlock
                            | ErrorKind::TimedOut
                            | ErrorKind::ConnectionReset
                            | ErrorKind::ConnectionAborted
                    ) =>
                {
                    return Ok(());
                }
                Err(error) => return Err(error),
            }
        }
    });
    let client = RepositoryClient::new(vec![repository], temp.path().join("cache"))
        .expect("create client")
        .with_read_timeout(Duration::from_millis(100));
    let coord: ArtifactCoord = "g:a:1".parse().expect("coordinate");
    let started = Instant::now();
    let error = client.pom(&coord).expect_err("stalled body");
    let elapsed = started.elapsed();
    let jux_maven::MavenError::Http(http) = &error else {
        panic!("expected HTTP timeout, got {error:?}");
    };
    assert!(http.is_timeout(), "expected timeout, got {error:?}");
    assert!(
        elapsed < Duration::from_secs(3),
        "stalled response did not abort promptly: {elapsed:?}"
    );
    drop(client);
    server.join().expect("fixture server")?;
    Ok(())
}
