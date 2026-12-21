//! The installed-tool priority chain and release-mode proxy startup gate.

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;

const JUX: &str = env!("CARGO_BIN_EXE_jux");
const PROBE: &[&str] = &["--exact", "proxy_probe_child"];

struct Fixture {
    root: TempDir,
    home: PathBuf,
    project: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = TempDir::new().expect("create test root");
        let project = root.path().join("project");
        fs::create_dir(&project).expect("create project");
        let home = root.path().join("home");
        Self {
            root,
            home,
            project,
        }
    }

    fn command(&self, executable: impl AsRef<Path>) -> Command {
        let mut command = Command::new(executable.as_ref());
        command
            .current_dir(&self.project)
            .env("JUX_HOME", &self.home)
            .env_remove("JUX_JDK")
            .env_remove("JUX_CACHE")
            .env_remove("JUX_CACHE_DIR")
            .env_remove("JUX_JDK_INDEX_URL")
            .env_remove("JUX_JDK_MIRROR");
        command
    }

    fn jdk(&self, args: &[&str]) -> Output {
        self.command(JUX)
            .arg("jdk")
            .args(args)
            .output()
            .expect("run jux jdk")
    }

    fn probe_home(&self, version: &str) -> PathBuf {
        let root = self.root.path().join(version);
        fs::create_dir_all(root.join("bin")).expect("create JDK home");
        fs::write(
            root.join("release"),
            format!("JAVA_VERSION=\"{version}\"\nIMPLEMENTOR=\"Eclipse Adoptium\"\n"),
        )
        .expect("write release metadata");
        let probe = root.join("bin").join(exe("java"));
        fs::copy(env::current_exe().expect("test executable"), &probe)
            .expect("install executable probe");
        root.canonicalize().expect("normalized JDK home")
    }

    fn adopt(&self, version: &str) -> PathBuf {
        let home = self.probe_home(version);
        let result = self
            .command(JUX)
            .args(["jdk", "adopt"])
            .arg(&home)
            .output()
            .expect("adopt test JDK");
        assert_ok(&result);
        home
    }

    fn setup(&self) -> PathBuf {
        assert_ok(&self.jdk(&["setup-proxies"]));
        assert_ok(&self.jdk(&["setup-proxies"]));
        let java = self.home.join("bin").join(exe("java"));
        assert!(same_file::is_same_file(JUX, &java).expect("inspect hardlink"));
        java
    }

    fn check_proxy(
        &self,
        proxy: &Path,
        expected: &Path,
        spec: Option<&str>,
        env_spec: Option<&str>,
    ) {
        let mut child = self.command(proxy);
        if let Some(spec) = spec {
            child.arg(spec);
        }
        if let Some(spec) = env_spec {
            child.env("JUX_JDK", spec);
        }
        child.args(PROBE).env("JUX_TEST_PROBE_HOME", expected);
        let output = child.output().expect("invoke java proxy");
        assert_eq!(
            output.status.code(),
            Some(37),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn exe(tool: &str) -> String {
    format!("{tool}{}", env::consts::EXE_SUFFIX)
}

fn assert_ok(output: &Output) {
    assert!(
        output.status.success(),
        "exit: {}; stdout: {}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn proxy_probe_child() {
    let Some(expected) = env::var_os("JUX_TEST_PROBE_HOME") else {
        return;
    };
    assert_eq!(env::var_os("JAVA_HOME"), Some(expected));
    assert_eq!(env::args_os().skip(1).collect::<Vec<_>>(), PROBE);
    std::process::exit(37);
}

fn config_fixture(command: &str) -> (Fixture, PathBuf, &'static str) {
    let fixture = Fixture::new();
    fs::create_dir_all(&fixture.home).expect("create isolated home");
    let (path, original) = match command {
        "pin" => (
            fixture.project.join("jux.toml"),
            "[toolchain]\njdk = '11'\n",
        ),
        "use" => (fixture.home.join("config.toml"), "default_jdk = '11'\n"),
        _ => unreachable!(),
    };
    (fixture, path, original)
}

fn assert_config_rejected(fixture: &Fixture, command: &str, path: &Path) {
    let output = fixture.jdk(&[command, "21"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(&*path.to_string_lossy()),
        "{output:?}"
    );
}

#[test]
fn config_destination_regular_and_absent() {
    for command in ["pin", "use"] {
        let (fixture, path, _) = config_fixture(command);
        assert_ok(&fixture.jdk(&[command, "21"]));
        assert!(
            fs::read_to_string(&path)
                .expect("read created config")
                .contains("21")
        );
        assert_ok(&fixture.jdk(&[command, "21"]));
        fs::write(
            &path,
            if command == "pin" {
                "[toolchain]\njdk = '11'\n"
            } else {
                "default_jdk = '11'\n"
            },
        )
        .expect("write config");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).expect("set custom mode");
        }
        assert_ok(&fixture.jdk(&[command, "21"]));
        assert!(
            fs::read_to_string(&path)
                .expect("read updated config")
                .contains("21")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path)
                    .expect("stat config")
                    .permissions()
                    .mode()
                    & 0o777,
                0o640
            );
        }
    }
}

#[test]
fn config_destination_readonly_and_directory() {
    for command in ["pin", "use"] {
        let (fixture, path, original) = config_fixture(command);
        fs::write(&path, original).expect("write config");
        let permissions = fs::metadata(&path).expect("stat config").permissions();
        let mut readonly = permissions.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&path, readonly).expect("set readonly");
        let output = fixture.jdk(&[command, "21"]);
        fs::set_permissions(&path, permissions).expect("restore permissions");
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(&*path.to_string_lossy()),
            "{output:?}"
        );
        assert_eq!(fs::read_to_string(&path).expect("read config"), original);
        fs::remove_file(&path).expect("remove config");
        fs::create_dir(&path).expect("create directory destination");
        assert_config_rejected(&fixture, command, &path);
        assert!(path.is_dir());
    }
}

#[cfg(unix)]
#[test]
fn config_destination_symlinks() {
    use std::os::unix::fs::symlink;
    for command in ["pin", "use"] {
        for dangling in [false, true] {
            let (fixture, path, original) = config_fixture(command);
            let target = fixture.root.path().join("target.toml");
            if !dangling {
                fs::write(&target, original).expect("write target");
            }
            symlink(&target, &path).expect("create symlink");
            assert_config_rejected(&fixture, command, &path);
            assert!(
                fs::symlink_metadata(&path)
                    .expect("stat link")
                    .file_type()
                    .is_symlink()
            );
            if dangling {
                assert!(!target.exists());
            } else {
                assert_eq!(fs::read_to_string(&target).expect("read target"), original);
            }
        }
    }
}

#[test]
fn pin_preserves_unrelated_toml() {
    let fixture = Fixture::new();
    let path = fixture.project.join("jux.toml");
    let jdk = fixture.adopt("21.0.5");
    let proxy = fixture.setup();
    let original = "# user note\n[fmt]\nstyle = 'kept'\n\n[toolchain]\njdk = '11' # chosen\nvendor = 'temurin'\npreview = true\nother = \"untouched\"\n\n[workspace.toolchain]\njdk = '17'\n";
    let expected = "# user note\n[fmt]\nstyle = 'kept'\n\n[toolchain]\njdk = \"21\" # chosen\nother = \"untouched\"\n\n[workspace.toolchain]\njdk = '17'\n";
    fs::write(&path, original).expect("write config");
    assert_ok(&fixture.jdk(&["pin", "21"]));
    assert_eq!(fs::read_to_string(&path).expect("read config"), expected);
    fixture.check_proxy(&proxy, &jdk, None, None);
    assert_ok(&fixture.jdk(&["pin", "21"]));
    assert_eq!(
        fs::read_to_string(&path).expect("read repeated pin"),
        expected
    );

    fs::remove_file(&path).expect("remove config");
    assert_ok(&fixture.jdk(&["pin", "21"]));
    fixture.check_proxy(&proxy, &jdk, None, None);

    fs::write(
        &path,
        "# inline\ntoolchain = { jdk = '11', other = 'kept' } # end\n",
    )
    .expect("write inline config");
    assert_ok(&fixture.jdk(&["pin", "21"]));
    assert_eq!(
        fs::read_to_string(&path).expect("read inline config"),
        "# inline\ntoolchain = { jdk = \"21\", other = 'kept' } # end\n"
    );
    fixture.check_proxy(&proxy, &jdk, None, None);

    fs::write(
        &path,
        "# note\ntoolchain = '11' # chosen\n[package]\nname = 'app'\n",
    )
    .expect("write shorthand config");
    assert_ok(&fixture.jdk(&["pin", "21"]));
    let expected_shorthand = "# note\ntoolchain = \"21\" # chosen\n[package]\nname = 'app'\n";
    assert_eq!(
        fs::read_to_string(&path).expect("read shorthand config"),
        expected_shorthand
    );
    let loaded =
        jux_manifest::LoadedWorkspace::load(&fixture.project).expect("load pinned workspace");
    assert_eq!(
        loaded.modules[0]
            .manifest
            .toolchain
            .as_ref()
            .and_then(|t| t.java.as_deref()),
        Some("21")
    );
    assert_ok(&fixture.jdk(&["pin", "21"]));
    assert_eq!(
        fs::read_to_string(&path).expect("read repeated shorthand pin"),
        expected_shorthand
    );

    for invalid in ["[toolchain\njdk = '11'\n", "toolchain = 42\n"] {
        fs::write(&path, invalid).expect("write invalid config");
        assert!(!fixture.jdk(&["pin", "21"]).status.success());
        assert_eq!(
            fs::read_to_string(&path).expect("read invalid config"),
            invalid
        );
    }
}

#[test]
fn pin_aliases_round_trip() {
    let fixture = Fixture::new();
    let jdk = fixture.adopt("21.0.5");
    let proxy = fixture.setup();
    let path = fixture.project.join("jux.toml");
    for key in ["java", "version", "jdk"] {
        for inline in [false, true] {
            let (original, expected) = if inline {
                (
                    format!(
                        "# note\ntoolchain = {{ {key} = '11', vendor = 'temurin', preview = true }} # chosen\n[package]\nname = 'app'\n[fmt.nested]\nstyle = 'kept'\n"
                    ),
                    format!(
                        "# note\ntoolchain = {{ {key} = \"21\"}} # chosen\n[package]\nname = 'app'\n[fmt.nested]\nstyle = 'kept'\n"
                    ),
                )
            } else {
                (
                    format!(
                        "# note\n[package]\nname = 'app'\n[fmt.nested]\nstyle = 'kept'\n[toolchain]\n{key} = '11' # chosen\nvendor = 'temurin'\npreview = true\n"
                    ),
                    format!(
                        "# note\n[package]\nname = 'app'\n[fmt.nested]\nstyle = 'kept'\n[toolchain]\n{key} = \"21\" # chosen\n"
                    ),
                )
            };
            fs::write(&path, original).expect("write config");
            assert_ok(&fixture.jdk(&["pin", "21"]));
            let loaded = jux_manifest::LoadedWorkspace::load(&fixture.project)
                .expect("load pinned workspace");
            assert_eq!(
                loaded.modules[0]
                    .manifest
                    .toolchain
                    .as_ref()
                    .and_then(|t| t.java.as_deref()),
                Some("21")
            );
            assert_eq!(fs::read_to_string(&path).expect("read config"), expected);
            fixture.check_proxy(&proxy, &jdk, None, None);
            assert_ok(&fixture.jdk(&["pin", "21"]));
            assert_eq!(
                fs::read_to_string(&path).expect("read repeated pin"),
                expected
            );
        }
    }
}

#[test]
fn pin_inherited_and_ambiguous_selectors() {
    let mut fixture = Fixture::new();
    let jdk = fixture.adopt("21.0.5");
    let proxy = fixture.setup();
    let root_path = fixture.project.join("jux.toml");
    let root = "[workspace]\nmembers = ['member']\n[workspace.toolchain]\njava = '17'\n";
    fs::write(&root_path, root).expect("write workspace");
    fixture.project = fixture.project.join("member");
    fs::create_dir(&fixture.project).expect("create member");
    let path = fixture.project.join("jux.toml");
    fs::write(
        &path,
        "toolchain = { workspace = true }\n[package]\nname = 'app'\n",
    )
    .expect("write member");
    assert_ok(&fixture.jdk(&["pin", "21"]));
    let loaded = jux_manifest::LoadedWorkspace::load(&fixture.project).expect("load workspace");
    assert_eq!(
        loaded.modules[0]
            .manifest
            .toolchain
            .as_ref()
            .and_then(|t| t.java.as_deref()),
        Some("21")
    );
    assert_eq!(
        fs::read_to_string(&root_path).expect("read workspace"),
        root
    );
    fixture.check_proxy(&proxy, &jdk, None, None);
    let pinned = fs::read_to_string(&path).expect("read member");
    assert!(!pinned.contains("workspace = true"));
    assert_ok(&fixture.jdk(&["pin", "21"]));
    assert_eq!(
        fs::read_to_string(&path).expect("read repeated pin"),
        pinned
    );

    let explicit = "[package]\nname = 'app'\n[toolchain]\nworkspace = false # keep\njava = '11'\n";
    fs::write(&path, explicit).expect("write explicit member");
    assert_ok(&fixture.jdk(&["pin", "21"]));
    assert_eq!(
        fs::read_to_string(&path).expect("read explicit member"),
        "[package]\nname = 'app'\n[toolchain]\nworkspace = false # keep\njava = \"21\"\n"
    );
    fixture.check_proxy(&proxy, &jdk, None, None);

    for conflicting in [
        "[package]\nname = 'app'\n[toolchain]\njdk = '11'\njava = '17'\n",
        "toolchain = { java = '11', version = '17' }\n[package]\nname = 'app'\n",
    ] {
        fs::write(&path, conflicting).expect("write conflicting selectors");
        let output = fixture.jdk(&["pin", "21"]);
        assert_eq!(
            output.status.code(),
            Some(2),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            fs::read_to_string(&path).expect("read conflicting config"),
            conflicting
        );
    }
}

#[test]
fn priority_argument_forwarding_and_ea_isolation() {
    let fixture = Fixture::new();
    let eight = fixture.adopt("8.0.392");
    let eleven = fixture.adopt("11.0.24");
    let seventeen = fixture.adopt("17.0.12");
    let twenty_one = fixture.adopt("21.0.5");
    let twenty_five = fixture.adopt("25.0.1");
    let ea = fixture.adopt("99-ea+5");
    let proxy = fixture.setup();

    assert_ok(&fixture.jdk(&["use", "11"]));
    fs::write(fixture.project.join(".sdkmanrc"), "java=21.0.5-tem\n").expect("SDKMAN config");
    fs::write(fixture.project.join(".java-version"), "17\n").expect("java version config");
    assert_ok(&fixture.jdk(&["pin", "25"]));
    fixture.check_proxy(&proxy, &eight, Some("+8"), Some("11"));
    fixture.check_proxy(&proxy, &eleven, None, Some("11"));
    fixture.check_proxy(&proxy, &twenty_five, None, None);
    fs::remove_file(fixture.project.join("jux.toml")).expect("remove pin fixture");
    fixture.check_proxy(&proxy, &seventeen, None, None);
    fs::remove_file(fixture.project.join(".java-version")).expect("remove java version fixture");
    fixture.check_proxy(&proxy, &twenty_one, None, None);
    fs::remove_file(fixture.project.join(".sdkmanrc")).expect("remove SDKMAN fixture");
    fixture.check_proxy(&proxy, &eleven, None, None);

    assert_eq!(fixture.jdk(&["path", "99"]).status.code(), Some(2));
    fixture.check_proxy(&proxy, &ea, Some("+99-ea+5"), None);
    fs::write(
        fixture.project.join("jux.toml"),
        "[workspace.toolchain]
java = '99'
preview = true
",
    )
    .expect("workspace preview config");
    fixture.check_proxy(&proxy, &ea, None, None);
    assert_ok(&fixture.jdk(&["pin", "11"]));
    fixture.check_proxy(&proxy, &eleven, None, None);
    assert_ok(&fixture.jdk(&["uninstall", "99-ea"]));
    assert!(
        ea.join("release").is_file(),
        "adopted directory must remain untouched"
    );
    assert_eq!(fixture.jdk(&["path", "99-ea"]).status.code(), Some(2));
    let installed = fixture.jdk(&["list"]);
    assert_ok(&installed);
    assert!(String::from_utf8_lossy(&installed.stdout).contains("21.0.5"));
    let available = fixture.jdk(&["list", "--available"]);
    assert_ok(&available);
    let catalog = std::str::from_utf8(&available.stdout).expect("UTF-8 JDK catalog");
    assert!(
        catalog.lines().any(|line| {
            let mut fields = line.splitn(3, '\t');
            matches!(
                (fields.next(), fields.next(), fields.next()),
                (Some(vendor), Some(version), Some("ga"))
                    if !vendor.is_empty() && version.starts_with("21.")
            )
        }),
        "expected a stable JDK 21 for this platform, got:\n{catalog}"
    );
}

#[cfg(unix)]
#[test]
fn jdk_list_reports_unreadable_store_with_path_and_reason() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    let jdks = fixture.home.join("jdks");
    fs::create_dir_all(&jdks).expect("create JDK store");
    fs::set_permissions(&jdks, fs::Permissions::from_mode(0o000)).expect("restrict JDK store");
    let output = fixture.jdk(&["list"]);
    fs::set_permissions(&jdks, fs::Permissions::from_mode(0o755)).expect("restore JDK store");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains(&jdks.display().to_string()),
        "missing JDK store path in {stderr:?}"
    );
    assert!(
        stderr.contains("Permission denied"),
        "missing OS reason in {stderr:?}"
    );
}

#[test]
fn proxy_resolves_roaming_or_xdg_config_from_separate_data_directory() {
    let fixture = Fixture::new();
    let jdk = fixture.probe_home("21.0.5");
    let data = fixture.root.path().join("platform-data");
    let config = fixture.root.path().join("platform-config");
    let cache = fixture.root.path().join("platform-cache");
    let platform_command = |executable: &Path| {
        let mut command = fixture.command(executable);
        command.env_remove("JUX_HOME");
        if cfg!(windows) {
            command.env("LOCALAPPDATA", &data).env("APPDATA", &config);
        } else {
            command
                .env("XDG_DATA_HOME", &data)
                .env("XDG_CONFIG_HOME", &config)
                .env("XDG_CACHE_HOME", &cache);
        }
        command
    };
    let jux = Path::new(JUX);
    let output = platform_command(jux)
        .args(["jdk", "use", "21"])
        .output()
        .expect("write platform config");
    assert_ok(&output);
    let persisted = fs::read_to_string(config.join("jux/config.toml"))
        .expect("global configuration lives outside data");
    assert!(persisted.contains("default_jdk = \"21\""));
    assert!(
        !data.join("jux/jdks").exists(),
        "setting the global default must not create a JDK store"
    );
    assert_ok(
        &platform_command(jux)
            .args(["jdk", "adopt"])
            .arg(&jdk)
            .output()
            .expect("adopt into platform data"),
    );
    let setup = platform_command(jux)
        .args(["jdk", "setup-proxies"])
        .output()
        .expect("create platform proxies");
    assert_ok(&setup);
    let bin = data.join("jux/bin");
    let printed = String::from_utf8(setup.stdout).expect("UTF-8 proxy path");
    assert_eq!(Path::new(printed.trim_end()), bin);
    let output = platform_command(&bin.join(exe("java")))
        .args(PROBE)
        .env("JUX_TEST_PROBE_HOME", &jdk)
        .output()
        .expect("run the adopted JDK through its platform proxy");
    assert_eq!(
        output.status.code(),
        Some(37),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn proxy_setup_reuses_an_identical_copy_without_replacing_other_tools() {
    let fixture = Fixture::new();
    let bin = fixture.home.join("bin");
    fs::create_dir_all(&bin).expect("proxy bin directory");
    let java = bin.join(exe("java"));
    let keytool = bin.join(exe("keytool"));
    fs::write(&keytool, "existing user executable").expect("unmanaged target");
    let refused = fixture.jdk(&["setup-proxies"]);
    assert_eq!(refused.status.code(), Some(2));
    assert!(
        !java.exists(),
        "collisions must be detected before links are created"
    );
    assert_eq!(
        fs::read_to_string(&keytool).expect("unmanaged target preserved"),
        "existing user executable"
    );
    fs::remove_file(keytool).expect("remove test collision");
    fs::copy(JUX, &java).expect("previous copy fallback");
    assert_ok(&fixture.jdk(&["setup-proxies"]));
    assert!(!same_file::is_same_file(JUX, java).expect("copy retained"));
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "run the startup budget against the release binary"
)]
fn release_proxy_overhead_within_platform_budget() {
    let fixture = Fixture::new();
    let home = fixture.adopt("21.0.5");
    let java = home.join("bin").join(exe("java"));
    let proxy = fixture.setup();
    assert_ok(&fixture.jdk(&["use", "21"]));
    let timed = |path: &Path| -> Duration {
        let mut command = fixture.command(path);
        command
            .args(PROBE)
            .env("JAVA_HOME", &home)
            .env("JUX_TEST_PROBE_HOME", &home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let start = Instant::now();
        let status = command.status().expect("start probe");
        let elapsed = start.elapsed();
        assert_eq!(
            status.code(),
            Some(37),
            "probe did not run via {}",
            path.display()
        );
        elapsed
    };
    timed(&java);
    timed(&proxy);
    let mut samples: Vec<_> = (0..31)
        .map(|i| {
            let (direct, routed) = if i % 2 == 0 {
                (timed(&java), timed(&proxy))
            } else {
                let routed = timed(&proxy);
                (timed(&java), routed)
            };
            routed.as_secs_f64() - direct.as_secs_f64()
        })
        .collect();
    samples.sort_unstable_by(f64::total_cmp);
    let overhead_ms = 1_000.0 * samples[samples.len() / 2];
    // CI regression limits, not startup targets. Windows spawns a second process.
    let budget_ms = if cfg!(windows) {
        30.0
    } else if cfg!(target_os = "macos") {
        10.0
    } else {
        5.0
    };
    assert!(
        overhead_ms < budget_ms,
        "median paired proxy overhead was {overhead_ms:.3} ms (limit: {budget_ms:.0} ms)"
    );
    writeln!(
        std::io::stdout(),
        "median paired proxy overhead: {overhead_ms:.3} ms (limit: {budget_ms:.0} ms)"
    )
    .expect("report timing");
}
