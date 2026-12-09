//! Spike B contract test suite: strictly ordered heterogeneous
//! `CompilationView`, `PublicAbiFingerprint` (including `ConstantValue`),
//! conservative `CachePolicy` for unknown APTs, JEP 247 platform API views
//! against real `javac`, and anti-vacuous self-check red tests.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use jux_base::{PlatformApiMode, ReleaseTarget, SpecChannel};
use jux_spikes::spike_b::{
    CachePolicy, CacheStatus, CompilationView, JdkToolchain, PlatformBackend, SearchPathEntry,
    SpikeBuildCache, buggy_drop_module_outputs, buggy_move_module_outputs_first,
    buggy_move_module_outputs_last, build_javac_args, check_platform_api_buggy_shared_ct_sym,
    check_platform_api_visibility, compute_action_key, compute_dir_public_abi, package_dir_to_jar,
};
use tempfile::TempDir;

fn write_java(root: &Path, rel: &str, content: &str) -> (String, PathBuf) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(&path, content).expect("write java source");
    (rel.to_owned(), path)
}

fn compile_simple_jar(
    jdk: &JdkToolchain,
    work: &Path,
    name: &str,
    files: &[(&str, &str)],
) -> SearchPathEntry {
    let src_dir = work.join(format!("{name}_src"));
    let out_dir = work.join(format!("{name}_out"));
    fs::create_dir_all(&out_dir).expect("create out dir");

    let sources: Vec<(String, PathBuf)> = files
        .iter()
        .map(|(rel, code)| write_java(&src_dir, rel, code))
        .collect();

    let mut args = vec![
        OsString::from("--release"),
        OsString::from(jdk.host_release.to_string()),
        OsString::from("-proc:none"),
        OsString::from("-d"),
        out_dir.as_os_str().to_os_string(),
    ];
    for (_, path) in &sources {
        args.push(path.as_os_str().to_os_string());
    }
    let _ = jdk.run_javac(&args).expect("compile fixture jar classes");

    let jar_path = work.join(format!("{name}.jar"));
    let sha256 = package_dir_to_jar(&out_dir, &jar_path).expect("package jar");
    SearchPathEntry::ExternalJar {
        path: jar_path,
        sha256,
    }
}

fn compile_simple_dir(
    jdk: &JdkToolchain,
    work: &Path,
    name: &str,
    files: &[(&str, &str)],
) -> SearchPathEntry {
    let src_dir = work.join(format!("{name}_src"));
    let out_dir = work.join(format!("{name}_out"));
    fs::create_dir_all(&out_dir).expect("create out dir");

    let sources: Vec<(String, PathBuf)> = files
        .iter()
        .map(|(rel, code)| write_java(&src_dir, rel, code))
        .collect();

    let mut args = vec![
        OsString::from("--release"),
        OsString::from(jdk.host_release.to_string()),
        OsString::from("-proc:none"),
        OsString::from("-d"),
        out_dir.as_os_str().to_os_string(),
    ];
    for (_, path) in &sources {
        args.push(path.as_os_str().to_os_string());
    }
    let _ = jdk.run_javac(&args).expect("compile fixture module dir");

    let abi_digest =
        compute_dir_public_abi(&out_dir, &SpecChannel::Stable).expect("compute module abi");
    SearchPathEntry::ModuleOutput {
        module_id: name.to_owned(),
        dir: out_dir,
        abi_digest,
    }
}

fn build_dual_probe_fixture(
    jdk: &JdkToolchain,
    work: &Path,
) -> (CompilationView, Vec<(String, PathBuf)>) {
    // Dual-probe heterogeneous classpath:
    // [ExternalJar(A), ModuleOutput(local_dir), ExternalJar(B)]
    // - Probe X exists in A and local_dir (must resolve from A)
    // - Probe Y exists in local_dir and B (must resolve from local_dir)
    let jar_a = compile_simple_jar(
        jdk,
        work,
        "jar_a",
        &[(
            "probe/X.java",
            "package probe; public class X { public static String value() { return \"X_FROM_JAR_A\"; } }",
        )],
    );
    let local_dir = compile_simple_dir(
        jdk,
        work,
        "local_mod",
        &[
            (
                "probe/X.java",
                "package probe; public class X { public static String value() { return \"X_FROM_LOCAL_DIR\"; } }",
            ),
            (
                "probe/Y.java",
                "package probe; public class Y { public static String value() { return \"Y_FROM_LOCAL_DIR\"; } }",
            ),
        ],
    );
    let jar_b = compile_simple_jar(
        jdk,
        work,
        "jar_b",
        &[(
            "probe/Y.java",
            "package probe; public class Y { public static String value() { return \"Y_FROM_JAR_B\"; } }",
        )],
    );

    let view = CompilationView {
        schema_version: 0,
        jdk_home: jdk.home.clone(),
        host_jdk_release: jdk.host_release,
        release: jdk.host_release,
        spec_channel: SpecChannel::Stable,
        platform_api: PlatformApiMode::for_release(jdk.host_release, jdk.host_release)
            .expect("current release mode"),
        class_path: vec![jar_a, local_dir, jar_b],
        processor_path: Vec::new(),
        cache_policy: CachePolicy::CacheablePure,
    };

    let main_src = write_java(
        &work.join("app_src"),
        "Main.java",
        concat!(
            "public class Main {\n",
            "    public static void main(String[] args) {\n",
            "        System.out.print(probe.X.value() + \"|\" + probe.Y.value());\n",
            "    }\n",
            "}\n",
        ),
    );

    (view, vec![main_src])
}

#[test]
fn case1_heterogeneous_dual_probe_classpath_order_and_json_roundtrip() {
    let jdk = JdkToolchain::discover().expect("host JDK 17+ required for Spike B");
    let tmp = TempDir::new().expect("tempdir");
    let (view, app_sources) = build_dual_probe_fixture(&jdk, tmp.path());

    // JSON export -> import round-trip must preserve exact heterogeneous order.
    let json = view.to_json().expect("serialize CompilationView");
    let imported = CompilationView::from_json(&json).expect("deserialize CompilationView");
    assert_eq!(imported, view);
    assert_eq!(
        imported.ordered_classpath_paths(),
        view.ordered_classpath_paths()
    );

    // Compile & run using imported CompilationView.
    let app_out = tmp.path().join("app_out");
    let mut cache = SpikeBuildCache::new();
    let outcome = cache
        .compile(&jdk, &imported, &app_sources, &app_out, &[])
        .expect("compile Main.java");
    assert_eq!(outcome.status, CacheStatus::Executed);

    let mut run_cp = vec![app_out];
    run_cp.extend(imported.ordered_classpath_paths());
    let stdout = jdk.run_java(&run_cp, "Main").expect("run Main");

    assert_eq!(
        stdout, "X_FROM_JAR_A|Y_FROM_LOCAL_DIR",
        "heterogeneous [JAR A, ModuleOutput, JAR B] must resolve X from A and Y from local output"
    );
}

fn write_consts_module(src_dir: &Path, version: i32, helper_val: i32) -> (String, PathBuf) {
    let code = format!(
        "package lib;\npublic class Consts {{\n    public static final int VERSION = {version};\n    public static int helper() {{ return {helper_val}; }}\n}}\n"
    );
    write_java(src_dir, "lib/Consts.java", &code)
}

fn make_pure_view(jdk: &JdkToolchain, class_path: Vec<SearchPathEntry>) -> CompilationView {
    let mode = PlatformApiMode::for_release(jdk.host_release, jdk.host_release)
        .expect("current release mode");
    CompilationView {
        schema_version: 0,
        jdk_home: jdk.home.clone(),
        host_jdk_release: jdk.host_release,
        release: jdk.host_release,
        spec_channel: SpecChannel::Stable,
        platform_api: mode,
        class_path,
        processor_path: Vec::new(),
        cache_policy: CachePolicy::CacheablePure,
    }
}

fn compile_upstream_and_abi(
    jdk: &JdkToolchain,
    cache: &mut SpikeBuildCache,
    view: &CompilationView,
    src_dir: &Path,
    out_dir: &Path,
    version: i32,
    helper_val: i32,
) -> jux_base::Digest {
    let src = write_consts_module(src_dir, version, helper_val);
    let _ = cache
        .compile(jdk, view, &[src], out_dir, &[])
        .expect("compile upstream");
    compute_dir_public_abi(out_dir, &SpecChannel::Stable).expect("compute upstream abi")
}

#[test]
fn case2_public_static_final_constant_inlining_propagation() {
    let jdk = JdkToolchain::discover().expect("host JDK 17+ required for Spike B");
    let tmp = TempDir::new().expect("tempdir");

    let up_src = tmp.path().join("upstream_src");
    let up_out = tmp.path().join("upstream_out");
    let down_out = tmp.path().join("downstream_out");

    let downstream_src = write_java(
        &tmp.path().join("downstream_src"),
        "App.java",
        concat!(
            "public class App {\n",
            "    public static void main(String[] args) {\n",
            "        System.out.print(lib.Consts.VERSION + \":\" + lib.Consts.helper());\n",
            "    }\n",
            "}\n",
        ),
    );

    let upstream_view = make_pure_view(&jdk, Vec::new());
    let mut up_cache = SpikeBuildCache::new();
    let mut down_cache = SpikeBuildCache::new();
    let down_view = |abi| {
        make_pure_view(
            &jdk,
            vec![SearchPathEntry::ModuleOutput {
                module_id: "upstream".to_owned(),
                dir: up_out.clone(),
                abi_digest: abi,
            }],
        )
    };
    let run_cp = [down_out.clone(), up_out.clone()];

    // 1. Initial compile: VERSION = 1, helper() = 10.
    let abi_v1 =
        compile_upstream_and_abi(&jdk, &mut up_cache, &upstream_view, &up_src, &up_out, 1, 10);
    let out1 = down_cache
        .compile(
            &jdk,
            &down_view(abi_v1),
            std::slice::from_ref(&downstream_src),
            &down_out,
            &[],
        )
        .expect("compile downstream v1");
    assert_eq!(out1.status, CacheStatus::Executed);
    assert_eq!(jdk.run_java(&run_cp, "App").expect("run v1"), "1:10");

    // 2. Implementation-only change in `helper()` (10 -> 20): ABI unchanged -> Compile Avoidance hit.
    let abi_v2 =
        compile_upstream_and_abi(&jdk, &mut up_cache, &upstream_view, &up_src, &up_out, 1, 20);
    assert_eq!(
        abi_v2, abi_v1,
        "body-only edit must keep PublicAbiFingerprint identical"
    );
    let out2 = down_cache
        .compile(
            &jdk,
            &down_view(abi_v2),
            std::slice::from_ref(&downstream_src),
            &down_out,
            &[],
        )
        .expect("downstream compile avoidance hit");
    assert_eq!(out2.status, CacheStatus::Hit);
    assert_eq!(jdk.run_java(&run_cp, "App").expect("run v2 impl"), "1:20");

    // 3. Public compile-time constant change (`VERSION = 1` -> `2`): ABI changes -> downstream recompiles.
    let abi_v3 =
        compile_upstream_and_abi(&jdk, &mut up_cache, &upstream_view, &up_src, &up_out, 2, 20);
    assert_ne!(
        abi_v3, abi_v1,
        "changing ConstantValue MUST change PublicAbiFingerprint"
    );
    let out3 = down_cache
        .compile(&jdk, &down_view(abi_v3), &[downstream_src], &down_out, &[])
        .expect("compile downstream v3");
    assert_eq!(out3.status, CacheStatus::Executed);
    assert_eq!(jdk.run_java(&run_cp, "App").expect("run v3"), "2:20");
}

fn build_config_reading_apt_jar(jdk: &JdkToolchain, work: &Path) -> SearchPathEntry {
    let apt_src_dir = work.join("apt_src");
    let apt_out_dir = work.join("apt_out");
    fs::create_dir_all(&apt_out_dir).expect("create apt_out");

    let trigger_ann = write_java(
        &apt_src_dir,
        "apt/GenerateBanner.java",
        concat!(
            "package apt;\n",
            "import java.lang.annotation.*;\n",
            "@Retention(RetentionPolicy.SOURCE)\n",
            "@Target(ElementType.TYPE)\n",
            "public @interface GenerateBanner {}\n",
        ),
    );
    let processor_src = write_java(
        &apt_src_dir,
        "apt/BannerProcessor.java",
        concat!(
            "package apt;\n",
            "import javax.annotation.processing.*;\n",
            "import javax.lang.model.SourceVersion;\n",
            "import javax.lang.model.element.TypeElement;\n",
            "import javax.tools.JavaFileObject;\n",
            "import java.io.*;\n",
            "import java.nio.charset.StandardCharsets;\n",
            "import java.nio.file.*;\n",
            "import java.util.Set;\n",
            "@SupportedAnnotationTypes(\"apt.GenerateBanner\")\n",
            "@SupportedOptions(\"bannerConfig\")\n",
            "public class BannerProcessor extends AbstractProcessor {\n",
            "    private boolean generated = false;\n",
            "    @Override public SourceVersion getSupportedSourceVersion() { return SourceVersion.latestSupported(); }\n",
            "    @Override public boolean process(Set<? extends TypeElement> annotations, RoundEnvironment roundEnv) {\n",
            "        if (generated || annotations.isEmpty()) return false;\n",
            "        generated = true;\n",
            "        String cfgPath = processingEnv.getOptions().get(\"bannerConfig\");\n",
            "        try {\n",
            "            String val = Files.readString(Path.of(cfgPath), StandardCharsets.UTF_8).trim();\n",
            "            JavaFileObject f = processingEnv.getFiler().createSourceFile(\"gen.Banner\");\n",
            "            try (Writer w = f.openWriter()) {\n",
            "                w.write(\"package gen; public class Banner { public static String text() { return \\\"\" + val + \"\\\"; } }\");\n",
            "            }\n",
            "        } catch (IOException e) { throw new UncheckedIOException(e); }\n",
            "        return true;\n",
            "    }\n",
            "}\n",
        ),
    );

    let apt_args = vec![
        OsString::from("--release"),
        OsString::from(jdk.host_release.to_string()),
        OsString::from("-proc:none"),
        OsString::from("-d"),
        apt_out_dir.as_os_str().to_os_string(),
        trigger_ann.1.as_os_str().to_os_string(),
        processor_src.1.as_os_str().to_os_string(),
    ];
    let _ = jdk.run_javac(&apt_args).expect("compile BannerProcessor");

    let service_file = apt_out_dir
        .join("META-INF")
        .join("services")
        .join("javax.annotation.processing.Processor");
    fs::create_dir_all(service_file.parent().expect("parent")).expect("create services dir");
    fs::write(&service_file, "apt.BannerProcessor\n").expect("write service descriptor");

    let apt_jar_path = work.join("banner_apt.jar");
    let apt_jar_sha = package_dir_to_jar(&apt_out_dir, &apt_jar_path).expect("package apt jar");
    SearchPathEntry::ExternalJar {
        path: apt_jar_path,
        sha256: apt_jar_sha,
    }
}

#[test]
fn case3_unknown_apt_external_config_sensitivity() {
    let jdk = JdkToolchain::discover().expect("host JDK 17+ required for Spike B");
    let tmp = TempDir::new().expect("tempdir");

    let apt_entry = build_config_reading_apt_jar(&jdk, tmp.path());
    let app_src = write_java(
        &tmp.path().join("app_src"),
        "App.java",
        concat!(
            "@apt.GenerateBanner\n",
            "public class App {\n",
            "    public static void main(String[] args) {\n",
            "        System.out.print(gen.Banner.text());\n",
            "    }\n",
            "}\n",
        ),
    );
    let config_file = tmp.path().join("banner.cfg");
    fs::write(&config_file, "CONFIG_V1\n").expect("write config v1");

    // Unknown APT -> conservative CachePolicy::UncacheableByDefault (Contract 2).
    let mut view = make_pure_view(&jdk, vec![apt_entry.clone()]);
    view.processor_path = vec![apt_entry];
    view.cache_policy = CachePolicy::UncacheableByDefault;

    let extra_flags = vec![format!("-AbannerConfig={}", config_file.display())];
    let app_out = tmp.path().join("app_out");
    let mut cache = SpikeBuildCache::new();

    let first = cache
        .compile(
            &jdk,
            &view,
            std::slice::from_ref(&app_src),
            &app_out,
            &extra_flags,
        )
        .expect("compile with CONFIG_V1");
    assert_eq!(first.status, CacheStatus::Executed);
    assert_eq!(
        jdk.run_java(std::slice::from_ref(&app_out), "App")
            .expect("run v1"),
        "CONFIG_V1"
    );

    // Modify ONLY the external config file (Java source & APT JAR are untouched!).
    fs::write(&config_file, "CONFIG_V2\n").expect("write config v2");

    let second = cache
        .compile(&jdk, &view, &[app_src], &app_out, &extra_flags)
        .expect("compile with CONFIG_V2");
    assert_eq!(
        second.status,
        CacheStatus::Executed,
        "unknown APT must default to UncacheableByDefault and never reuse stale cache"
    );
    assert_eq!(cache.javac_executions(), 2);
    assert_eq!(
        jdk.run_java(&[app_out], "App").expect("run v2"),
        "CONFIG_V2",
        "generated class must reflect updated external APT config"
    );
}

struct PlatformProbe {
    file_name: &'static str,
    internal_class: &'static str,
    method_name: Option<&'static str>,
    java_src: &'static str,
    expected_per_mode: [bool; 3],
}

#[expect(
    clippy::too_many_arguments,
    reason = "test helper for JEP 247 mode matrix"
)]
fn verify_probe_under_mode(
    jdk: &JdkToolchain,
    work: &Path,
    probe: &PlatformProbe,
    src_entry: &(String, PathBuf),
    mode_label: &str,
    release: ReleaseTarget,
    mode: PlatformApiMode,
    expected_backend: PlatformBackend,
    expected_visible: bool,
) {
    let logical =
        check_platform_api_visibility(&jdk.home, mode, probe.internal_class, probe.method_name)
            .expect("inspect logical platform view");
    assert_eq!(
        logical.backend, expected_backend,
        "mode {mode_label} must consult expected backing container"
    );

    let view = CompilationView {
        schema_version: 0,
        jdk_home: jdk.home.clone(),
        host_jdk_release: jdk.host_release,
        release,
        spec_channel: SpecChannel::Stable,
        platform_api: mode,
        class_path: Vec::new(),
        processor_path: Vec::new(),
        cache_policy: CachePolicy::CacheablePure,
    };
    let out_dir = work.join(format!("out_{}_{mode_label}", probe.file_name));
    fs::create_dir_all(&out_dir).expect("create probe out dir");
    let args = build_javac_args(&view, std::slice::from_ref(src_entry), &out_dir, &[])
        .expect("build javac args");
    let javac_out = jdk.run_javac_raw(&args).expect("invoke javac");

    assert_eq!(
        logical.visible, expected_visible,
        "logical view mismatch for {} under {mode_label}",
        probe.file_name
    );
    assert_eq!(
        javac_out.success, expected_visible,
        "real javac mismatch for {} under {mode_label}:\n{}",
        probe.file_name, javac_out.stderr
    );
    assert_eq!(
        logical.visible, javac_out.success,
        "jux logical platform view MUST match real javac for {} under {mode_label}",
        probe.file_name
    );
}

#[test]
fn case4_jep247_three_way_platform_api_views_match_real_javac() {
    let jdk = JdkToolchain::discover().expect("host JDK 17+ required for Spike B");
    let tmp = TempDir::new().expect("tempdir");

    let historical_8 = PlatformApiMode::for_release(jdk.host_release, ReleaseTarget::JAVA_8)
        .expect("historical --release 8");
    let current_host = PlatformApiMode::for_release(jdk.host_release, jdk.host_release)
        .expect("current --release <host>");
    let source_target_8 =
        PlatformApiMode::for_source_target(ReleaseTarget::JAVA_8, ReleaseTarget::JAVA_8)
            .expect("-source 8 -target 8");

    let has_java_21 = jdk.host_release >= ReleaseTarget::JAVA_21;
    let probes = [
        PlatformProbe {
            file_name: "UseListOf.java",
            internal_class: "java/util/List",
            method_name: Some("of"),
            java_src: "import java.util.List; public class UseListOf { Object x = List.of(\"a\"); }",
            expected_per_mode: [false, true, true],
        },
        PlatformProbe {
            file_name: "UseSequenced.java",
            internal_class: "java/util/SequencedCollection",
            method_name: None,
            java_src: "import java.util.SequencedCollection; public class UseSequenced { SequencedCollection<?> x; }",
            expected_per_mode: [false, has_java_21, has_java_21],
        },
        PlatformProbe {
            file_name: "UseInternal.java",
            internal_class: "jdk/internal/misc/Unsafe",
            method_name: None,
            java_src: "public class UseInternal { jdk.internal.misc.Unsafe u; }",
            expected_per_mode: [false, false, true],
        },
    ];

    let modes = [
        (
            "release_8",
            ReleaseTarget::JAVA_8,
            historical_8,
            PlatformBackend::CtSym,
        ),
        (
            "release_host",
            jdk.host_release,
            current_host,
            PlatformBackend::HostJimageExportedOnly,
        ),
        (
            "source_target_8",
            ReleaseTarget::JAVA_8,
            source_target_8,
            PlatformBackend::HostJimageUnrestricted,
        ),
    ];

    for probe in &probes {
        let src_entry = write_java(&tmp.path().join("probes"), probe.file_name, probe.java_src);
        for (mode_idx, (mode_label, release, mode, expected_backend)) in modes.iter().enumerate() {
            verify_probe_under_mode(
                &jdk,
                tmp.path(),
                probe,
                &src_entry,
                mode_label,
                *release,
                *mode,
                *expected_backend,
                probe.expected_per_mode[mode_idx],
            );
        }
    }
}

#[test]
fn self_check_red_broken_ordering_and_shared_platform_views() {
    let jdk = JdkToolchain::discover().expect("host JDK 17+ required for Spike B");
    let tmp = TempDir::new().expect("tempdir");
    let (valid_view, app_sources) = build_dual_probe_fixture(&jdk, tmp.path());

    let valid_key = compute_action_key(&jdk, &valid_view, &app_sources, &[]).expect("valid key");

    // 1. Moving ModuleOutput before ExternalJars breaks probe X.
    let mut shifted_first = valid_view.clone();
    shifted_first.class_path = buggy_move_module_outputs_first(&valid_view.class_path);
    assert_ne!(
        compute_action_key(&jdk, &shifted_first, &app_sources, &[]).expect("key"),
        valid_key,
        "reordering classpath MUST change ActionKey"
    );
    let out_first = tmp.path().join("out_first");
    let mut cache = SpikeBuildCache::new();
    let _ = cache
        .compile(&jdk, &shifted_first, &app_sources, &out_first, &[])
        .expect("compile shifted_first");
    let mut cp_first = vec![out_first];
    cp_first.extend(shifted_first.ordered_classpath_paths());
    let run_first = jdk.run_java(&cp_first, "Main").expect("run shifted_first");
    assert_ne!(
        run_first, "X_FROM_JAR_A|Y_FROM_LOCAL_DIR",
        "SELF-CHECK RED: moving local ModuleOutput first MUST break X probe"
    );
    assert_eq!(run_first, "X_FROM_LOCAL_DIR|Y_FROM_LOCAL_DIR");

    // 2. Moving ModuleOutput after ExternalJars breaks probe Y.
    let mut shifted_last = valid_view.clone();
    shifted_last.class_path = buggy_move_module_outputs_last(&valid_view.class_path);
    let out_last = tmp.path().join("out_last");
    let _ = cache
        .compile(&jdk, &shifted_last, &app_sources, &out_last, &[])
        .expect("compile shifted_last");
    let mut cp_last = vec![out_last];
    cp_last.extend(shifted_last.ordered_classpath_paths());
    let run_last = jdk.run_java(&cp_last, "Main").expect("run shifted_last");
    assert_ne!(
        run_last, "X_FROM_JAR_A|Y_FROM_LOCAL_DIR",
        "SELF-CHECK RED: moving local ModuleOutput last MUST break Y probe"
    );
    assert_eq!(run_last, "X_FROM_JAR_A|Y_FROM_JAR_B");

    // 3. Dropping ModuleOutput slot breaks probe Y.
    let mut dropped = valid_view.clone();
    dropped.class_path = buggy_drop_module_outputs(&valid_view.class_path);
    let out_drop = tmp.path().join("out_drop");
    let _ = cache
        .compile(&jdk, &dropped, &app_sources, &out_drop, &[])
        .expect("compile dropped");
    let mut cp_drop = vec![out_drop];
    cp_drop.extend(dropped.ordered_classpath_paths());
    let run_drop = jdk.run_java(&cp_drop, "Main").expect("run dropped");
    assert_ne!(
        run_drop, "X_FROM_JAR_A|Y_FROM_LOCAL_DIR",
        "SELF-CHECK RED: dropping local ModuleOutput slot MUST break Y probe"
    );
    assert_eq!(run_drop, "X_FROM_JAR_A|Y_FROM_JAR_B");

    // 4. Wrongly sharing `--release 8` ct.sym view for `-source 8 -target 8` disagrees with real javac!
    let buggy_st8 = check_platform_api_buggy_shared_ct_sym(
        &jdk.home,
        ReleaseTarget::JAVA_8,
        "java/util/List",
        Some("of"),
    )
    .expect("buggy shared ct.sym check");
    let real_st8 = check_platform_api_visibility(
        &jdk.home,
        PlatformApiMode::for_source_target(ReleaseTarget::JAVA_8, ReleaseTarget::JAVA_8)
            .expect("source_target_8"),
        "java/util/List",
        Some("of"),
    )
    .expect("real source_target_8 check");
    assert_ne!(
        buggy_st8.visible, real_st8.visible,
        "SELF-CHECK RED: sharing --release 8 ct.sym view with -source 8 -target 8 MUST diverge and fail"
    );

    // 5. On JDK 21 specifically, looking up `--release 21` in ct.sym fails to find SequencedCollection!
    if jdk.host_release == ReleaseTarget::JAVA_21 {
        let buggy_rel21 = check_platform_api_buggy_shared_ct_sym(
            &jdk.home,
            ReleaseTarget::JAVA_21,
            "java/util/SequencedCollection",
            None,
        )
        .expect("buggy ct.sym lookup for JDK 21");
        assert!(
            !buggy_rel21.visible,
            "SELF-CHECK RED: JDK 21 ct.sym does NOT contain 21 stubs, proving CurrentRelease MUST read lib/modules"
        );
    }
}
