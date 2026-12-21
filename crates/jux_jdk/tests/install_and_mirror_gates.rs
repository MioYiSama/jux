//! Installation uses a single cross-process download and verifies archive digests.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};

#[test]
fn install_worker() {
    if std::env::var_os("JUX_TEST_INSTALL_WORKER").is_none() {
        return;
    }
    let manager = jux_jdk::JdkManager::discover().expect("discover");
    let spec = std::env::var("JUX_TEST_SPEC").unwrap_or_else(|_| "temurin-21".into());
    if std::env::var_os("JUX_TEST_REJECT").is_some() {
        assert!(matches!(
            manager.install(&spec),
            Err(jux_jdk::JdkError::ChecksumMismatch { .. })
        ));
    } else if std::env::var_os("JUX_TEST_INVALID").is_some() {
        assert!(matches!(
            manager.install(&spec),
            Err(jux_jdk::JdkError::Invalid(_))
        ));
    } else {
        let jdk = manager.install(&spec).expect("install");
        assert!(
            jdk.home
                .join("bin")
                .join(if cfg!(windows) { "java.exe" } else { "java" })
                .is_file()
        );
    }
}

fn read_request_headers(stream: &mut TcpStream) -> String {
    stream
        .set_nonblocking(false)
        .expect("blocking request socket");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("request deadline");
    // A single TCP read need not consume all request headers.
    let mut request = BufReader::new(stream);
    let mut line = String::new();
    let mut headers = String::new();
    loop {
        line.clear();
        assert_ne!(request.read_line(&mut line).expect("read header"), 0);
        if line == "\r\n" {
            break;
        }
        headers.push_str(&line);
    }
    headers
}

fn user_agent(headers: &str) -> Option<&str> {
    headers.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("user-agent")
            .then_some(value.trim())
    })
}

fn assert_worker_succeeded(output: &std::process::Output) {
    assert!(
        output.status.success(),
        "install worker failed ({}):\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn concurrent_processes_publish_one_verified_install() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut bytes = Vec::new();
    {
        let encoder = flate2::write::GzEncoder::new(&mut bytes, flate2::Compression::default());
        let mut tar = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o755);
        header.set_size(5);
        header.set_cksum();
        let name = if cfg!(windows) {
            "test.jdk/Contents/Home/bin/java.exe"
        } else {
            "test.jdk/Contents/Home/bin/java"
        };
        tar.append_data(&mut header, name, &b"probe"[..])
            .expect("append");
        tar.into_inner().expect("tar").finish().expect("gzip");
    }
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let url = format!(
        "http://{}/jdk.tar.gz",
        listener.local_addr().expect("address")
    );
    let count = Arc::new(AtomicUsize::new(0));
    let request_count = Arc::clone(&count);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stopped = Arc::clone(&stop);
    let server = thread::spawn(move || {
        while !stopped.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    read_request_headers(&mut stream);
                    request_count.fetch_add(1, Ordering::Relaxed);
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        bytes.len()
                    )
                    .expect("headers");
                    stream.write_all(&bytes).expect("body");
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("server: {e}"),
            }
        }
    });
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let index = serde_json::json!({"schema_version":1,"releases":[{"vendor":"temurin","version":"21.987.654","channel":"ga","os":os,"arch":arch,"url":url,"sha256":digest}]});
    let index_path = temp.path().join("index.json");
    std::fs::write(&index_path, serde_json::to_vec(&index).expect("index JSON"))
        .expect("index file");
    let index_url = reqwest::Url::from_file_path(index_path)
        .expect("file URL")
        .to_string();
    let exe = std::env::current_exe().expect("test executable");
    let children: Vec<_> = (0..6)
        .map(|_| {
            Command::new(&exe)
                .args(["--exact", "install_worker"])
                .env("JUX_TEST_INSTALL_WORKER", "1")
                .env("JUX_HOME", temp.path().join("home"))
                .env("JUX_JDK_INDEX_URL", &index_url)
                .env("JUX_JDK_MIRROR", "upstream")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn")
        })
        .collect();
    let outputs: Vec<_> = children
        .into_iter()
        .map(|child| child.wait_with_output().expect("wait for install worker"))
        .collect();
    stop.store(true, Ordering::Relaxed);
    server.join().expect("server thread");
    for output in outputs {
        assert_worker_succeeded(&output);
    }
    assert_eq!(count.load(Ordering::Relaxed), 1);
    let jdks = temp.path().join("home/jdks");
    let java = if cfg!(windows) { "java.exe" } else { "java" };
    assert_eq!(
        std::fs::read(jdks.join("temurin-21.987.654/bin").join(java)).expect("normalized java"),
        b"probe"
    );
    assert!(!std::fs::read_dir(jdks).expect("jdks").any(|e| {
        e.expect("entry")
            .file_name()
            .to_string_lossy()
            .starts_with(".tmp-")
    }));
}

#[test]
fn corrupted_mirror_is_rejected_without_upstream_fallback() {
    let temp = tempfile::tempdir().expect("tempdir");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("request");
        let mut buf = [0; 4096];
        let n = stream.read(&mut buf).expect("read request");
        assert!(
            String::from_utf8_lossy(&buf[..n])
                .starts_with("GET /Adoptium/21/jdk/x64/linux/jdk.tar.gz ")
        );
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\ncorrupt!")
            .expect("response");
        listener.set_nonblocking(true).expect("nonblocking");
        listener
    });
    let index = serde_json::json!({"schema_version":1,"releases":[{"vendor":"temurin","version":"21.987.654","channel":"ga","os":std::env::consts::OS,"arch":std::env::consts::ARCH,"url":format!("{base}/upstream.tar.gz"),"sha256":"0000000000000000000000000000000000000000000000000000000000000000","cernet_mirror_path":"/Adoptium/21/jdk/x64/linux/jdk.tar.gz"}]});
    let index_path = temp.path().join("index.json");
    std::fs::write(&index_path, serde_json::to_vec(&index).expect("index")).expect("write index");
    let index_url = reqwest::Url::from_file_path(index_path)
        .expect("file URL")
        .to_string();
    let status = Command::new(std::env::current_exe().expect("test executable"))
        .args(["--exact", "install_worker"])
        .env("JUX_TEST_INSTALL_WORKER", "1")
        .env("JUX_TEST_REJECT", "1")
        .env("JUX_HOME", temp.path().join("home"))
        .env("JUX_JDK_INDEX_URL", index_url)
        .env("JUX_JDK_MIRROR", base)
        .stdout(Stdio::null())
        .status()
        .expect("worker");
    assert!(status.success());
    let listener = server.join().expect("server");
    assert!(
        matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
        "must not fall back after a checksum mismatch"
    );
    let jdks = temp.path().join("home/jdks");
    assert!(!std::fs::read_dir(jdks).expect("jdks").any(|e| {
        let name = e.expect("entry").file_name();
        let name = name.to_string_lossy();
        name.starts_with(".tmp-") || name.starts_with("temurin-")
    }));
}

fn archive_with_links(links: &[(&str, &str)]) -> Vec<u8> {
    archive(links, 0)
}

fn archive(links: &[(&str, &str)], trailing_files: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let encoder = flate2::write::GzEncoder::new(&mut bytes, flate2::Compression::default());
        let mut tar = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o755);
        header.set_size(5);
        header.set_cksum();
        let java = if cfg!(windows) { "java.exe" } else { "java" };
        tar.append_data(
            &mut header,
            format!("bundle/Contents/Home/bin/{java}"),
            &b"probe"[..],
        )
        .expect("java");
        for (path, target) in links {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_mode(0o777);
            header.set_size(0);
            tar.append_link(&mut header, format!("bundle/Contents/Home/{path}"), target)
                .expect("link");
        }
        for i in 0..trailing_files {
            tar.append_data(
                &mut header,
                format!("bundle/Contents/Home/lib/file-{i}"),
                &b"bytes"[..],
            )
            .expect("trailing file");
        }
        tar.into_inner().expect("tar").finish().expect("gzip");
    }
    bytes
}

fn index_url(dir: &std::path::Path, vendor: &str, source: &str, digest: &str) -> String {
    let index = serde_json::json!({"schema_version":1,"releases":[{"vendor":vendor,"version":"21.987.654","channel":"ga","os":std::env::consts::OS,"arch":std::env::consts::ARCH,"url":source,"sha256":digest,"cernet_mirror_path":"/mirror.tar.gz"}]});
    let path = dir.join("index.json");
    std::fs::write(&path, serde_json::to_vec(&index).expect("json")).expect("index");
    reqwest::Url::from_file_path(path)
        .expect("file URL")
        .to_string()
}

fn worker(dir: &std::path::Path, index: &str, mirror: &str, vendor: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().expect("test executable"));
    command
        .args(["--exact", "install_worker"])
        .env("JUX_TEST_INSTALL_WORKER", "1")
        .env("JUX_TEST_SPEC", format!("{vendor}-21"))
        .env("JUX_HOME", dir.join("home"))
        .env("JUX_JDK_INDEX_URL", index)
        .env("JUX_JDK_MIRROR", mirror)
        .stdout(Stdio::null());
    command
}

fn respond(stream: &mut std::net::TcpStream, status: &str, body: &[u8]) {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .expect("headers");
    stream.write_all(body).expect("body");
}

#[test]
fn mirror_403_404_and_502_fall_back_for_both_vendors() {
    for vendor in ["temurin", "openjdk"] {
        for status in ["403 Forbidden", "404 Not Found", "502 Bad Gateway"] {
            let temp = tempfile::tempdir().expect("tempdir");
            let bytes = archive_with_links(&[]);
            let digest = format!("{:x}", Sha256::digest(&bytes));
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
            let base = format!("http://{}", listener.local_addr().expect("address"));
            let index = index_url(
                temp.path(),
                vendor,
                &format!("{base}/upstream.tar.gz"),
                &digest,
            );
            let server = thread::spawn(move || {
                for expected in ["/mirror.tar.gz", "/upstream.tar.gz"] {
                    let (mut stream, _) = listener.accept().expect("request");
                    let mut request = [0; 4096];
                    let n = stream.read(&mut request).expect("read");
                    assert!(
                        String::from_utf8_lossy(&request[..n])
                            .starts_with(&format!("GET {expected} "))
                    );
                    if expected == "/mirror.tar.gz" {
                        respond(&mut stream, status, b"");
                    } else {
                        respond(&mut stream, "200 OK", &bytes);
                    }
                }
            });
            assert!(
                worker(temp.path(), &index, &base, vendor)
                    .status()
                    .expect("worker")
                    .success()
            );
            server.join().expect("server");
        }
    }
}

#[test]
fn mirror_redirect_preserves_user_agent_without_fallback() {
    let temp = tempfile::tempdir().expect("tempdir");
    let bytes = archive_with_links(&[]);
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let index = index_url(
        temp.path(),
        "temurin",
        &format!("{base}/upstream.tar.gz"),
        &digest,
    );
    let expected_user_agent = format!("jux/{}", env!("CARGO_PKG_VERSION"));
    let server = thread::spawn(move || {
        for expected in ["/mirror.tar.gz", "/redirected.tar.gz"] {
            let (mut stream, _) = listener.accept().expect("request");
            let headers = read_request_headers(&mut stream);
            assert!(
                headers.starts_with(&format!("GET {expected} ")),
                "unexpected request: {headers}"
            );
            assert_eq!(
                user_agent(&headers),
                Some(expected_user_agent.as_str()),
                "User-Agent for {expected}"
            );
            if expected == "/mirror.tar.gz" {
                stream
                    .write_all(
                        b"HTTP/1.1 302 Found\r\nLocation: /redirected.tar.gz\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .expect("redirect response");
            } else {
                respond(&mut stream, "200 OK", &bytes);
            }
        }
        listener.set_nonblocking(true).expect("nonblocking");
        listener
    });
    assert!(
        worker(temp.path(), &index, &base, "temurin")
            .status()
            .expect("worker")
            .success()
    );
    let listener = server.join().expect("server");
    assert!(
        matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
        "must not fall back after a same-origin redirect"
    );
    let java = if cfg!(windows) { "java.exe" } else { "java" };
    assert!(
        temp.path()
            .join("home/jdks/temurin-21.987.654/bin")
            .join(java)
            .is_file(),
        "redirected install was not published"
    );
}

#[test]
fn corrupt_upstream_is_rejected() {
    let temp = tempfile::tempdir().expect("tempdir");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let index = index_url(
        temp.path(),
        "temurin",
        &format!("{base}/upstream.tar.gz"),
        &"0".repeat(64),
    );
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("request");
        let mut request = [0; 4096];
        assert_ne!(stream.read(&mut request).expect("read"), 0);
        respond(&mut stream, "200 OK", b"corrupt");
        listener.set_nonblocking(true).expect("nonblocking");
        listener
    });
    assert!(
        worker(temp.path(), &index, "upstream", "temurin")
            .env("JUX_TEST_REJECT", "1")
            .status()
            .expect("worker")
            .success()
    );
    let listener = server.join().expect("server");
    assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
}

#[test]
fn killed_extraction_is_cleaned_by_next_installer() {
    let temp = tempfile::tempdir().expect("tempdir");
    let bytes = archive(&[], 4096);
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let index = index_url(
        temp.path(),
        "temurin",
        &format!("{base}/upstream.tar.gz"),
        &digest,
    );
    let mut child = worker(temp.path(), &index, "upstream", "temurin")
        .spawn()
        .expect("worker");
    let (mut first, _) = listener.accept().expect("first request");
    let mut request = [0; 4096];
    assert_ne!(first.read(&mut request).expect("read first"), 0);
    let jdks = temp.path().join("home/jdks");
    let stage = std::fs::read_dir(&jdks)
        .expect("jdks")
        .map(|entry| entry.expect("entry"))
        .find(|entry| entry.file_name().to_string_lossy().starts_with(".tmp-"))
        .expect("staging directory")
        .path();
    respond(&mut first, "200 OK", &bytes);
    drop(first);
    let home = stage.join("contents/bundle/Contents/Home");
    let extracted = home
        .join("bin")
        .join(if cfg!(windows) { "java.exe" } else { "java" });
    let start = Instant::now();
    while !extracted.is_file() {
        assert!(
            child.try_wait().expect("installer status").is_none(),
            "installer exited before extraction could be interrupted"
        );
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "extraction did not begin"
        );
        thread::sleep(Duration::from_millis(1));
    }
    child.kill().expect("kill during extraction");
    assert!(!child.wait().expect("wait").success());
    assert!(
        !home.join(".jux-jdk-meta.json").exists(),
        "child completed extraction before interruption"
    );
    assert!(
        !jdks.join("temurin-21.987.654").exists(),
        "partial extraction was published"
    );
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("second request");
        let mut request = [0; 4096];
        assert_ne!(stream.read(&mut request).expect("read second"), 0);
        respond(&mut stream, "200 OK", &bytes);
    });
    assert!(
        worker(temp.path(), &index, "upstream", "temurin")
            .status()
            .expect("worker")
            .success()
    );
    server.join().expect("server");
    assert!(!std::fs::read_dir(jdks).expect("jdks").any(|entry| {
        entry
            .expect("entry")
            .file_name()
            .to_string_lossy()
            .starts_with(".tmp-")
    }));
}

#[test]
fn zip_install_validates_entry_paths_before_publication() {
    use std::io::Cursor;
    use zip::{ZipWriter, write::SimpleFileOptions};

    for unsafe_path in [false, true] {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let java = if cfg!(windows) { "java.exe" } else { "java" };
        let options = SimpleFileOptions::default().unix_permissions(0o755);
        zip.start_file(format!("bundle/bin/{java}"), options)
            .expect("record binary");
        zip.write_all(b"probe").expect("write archive file");
        if unsafe_path {
            zip.start_file("../../outside.txt", options)
                .expect("record invalid path");
            zip.write_all(b"escape").expect("write invalid entry");
        }
        let bytes = zip.finish().expect("ZIP archive").into_inner();
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let origin = format!("http://{}", listener.local_addr().expect("address"));
        let index = index_url(
            temp.path(),
            "temurin",
            &format!("{origin}/upstream.zip"),
            &digest,
        );
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("request");
            let mut request = [0; 4096];
            assert_ne!(stream.read(&mut request).expect("read"), 0);
            respond(&mut stream, "200 OK", &bytes);
        });
        let mut command = worker(temp.path(), &index, "upstream", "temurin");
        if unsafe_path {
            command.env("JUX_TEST_INVALID", "1");
        }
        assert!(command.status().expect("installer").success());
        server.join().expect("server");
        let outer = temp.path().join("home/jdks");
        assert!(!outer.join("outside.txt").exists());
        assert_eq!(
            outer.join("temurin-21.987.654/bin").join(java).is_file(),
            !unsafe_path
        );
    }
}

#[cfg(unix)]
#[test]
fn normalized_home_rejects_escaping_link_chains_and_accepts_internal_links() {
    for (links, invalid) in [
        (vec![("lib/alias", "../bin/java")], false),
        (vec![("escape", "../outside")], true),
        (
            vec![
                ("lib/first", "second/../../outside"),
                ("lib/second", "../bin"),
            ],
            true,
        ),
    ] {
        let temp = tempfile::tempdir().expect("tempdir");
        let bytes = archive_with_links(&links);
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("address"));
        let index = index_url(
            temp.path(),
            "temurin",
            &format!("{base}/upstream.tar.gz"),
            &digest,
        );
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("request");
            let mut request = [0; 4096];
            assert_ne!(stream.read(&mut request).expect("read"), 0);
            respond(&mut stream, "200 OK", &bytes);
        });
        let mut command = worker(temp.path(), &index, "upstream", "temurin");
        if invalid {
            command.env("JUX_TEST_INVALID", "1");
        }
        assert!(command.status().expect("worker").success());
        server.join().expect("server");
    }
}
