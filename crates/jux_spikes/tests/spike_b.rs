//! Spike B contract test suite: strictly ordered heterogeneous
//! `CompilationView`, `PublicAbiFingerprint` (including `ConstantValue`),
//! conservative `CachePolicy` for unknown APTs, JEP 247 platform API views
//! against real `javac`, and anti-vacuous self-check red tests.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use jux_base::{PlatformApiMode, ReleaseTarget, SpecChannel};
use jux_spikes::spike_b::{
    CachePolicy, CacheStatus, CompilationView, DeclaredInput, JdkToolchain, PlatformBackend,
    SearchPathEntry, SpikeBError, SpikeBuildCache, buggy_drop_module_outputs,
    buggy_move_module_outputs_first, buggy_move_module_outputs_last, build_javac_args,
    check_platform_api_buggy_shared_ct_sym, check_platform_api_visibility, compute_action_key,
    compute_dir_public_abi, package_dir_to_jar,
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
        declared_inputs: None,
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
        declared_inputs: None,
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
        declared_inputs: None,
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

#[test]
fn declared_inputs_json_compatibility_and_manifest_roundtrip() {
    let jdk = JdkToolchain::discover().expect("host JDK 17+ required for Spike B");
    let tmp = TempDir::new().expect("tempdir");

    // 1. Legacy pure compilation JSON (omits `declared_inputs`) must deserialize cleanly
    //    and round-trip without emitting `declared_inputs`.
    let pure_view = make_pure_view(&jdk, Vec::new());
    let pure_json = pure_view.to_json().expect("serialize pure view");
    assert!(
        !pure_json.contains("declared_inputs"),
        "pure view with declared_inputs=None must omit declared_inputs in JSON: {pure_json}"
    );
    let legacy_pure_view =
        CompilationView::from_json(&pure_json).expect("deserialize legacy pure view");
    assert_eq!(legacy_pure_view, pure_view);
    assert_eq!(legacy_pure_view.declared_inputs, None);

    // Explicitly hand-crafted legacy JSON missing the field entirely.
    let mut raw_value: serde_json::Value =
        serde_json::from_str(&pure_json).expect("parse pure json as Value");
    assert!(
        !raw_value
            .as_object()
            .expect("json object")
            .contains_key("declared_inputs"),
        "pure JSON must not contain declared_inputs key"
    );
    let legacy_from_manual =
        CompilationView::from_json(&raw_value.to_string()).expect("parse manual legacy JSON");
    assert_eq!(legacy_from_manual.declared_inputs, None);

    // 2. View with declared inputs round-trips through JSON preserving exact non-alphabetical order.
    let cfg_b = tmp.path().join("z_first.cfg");
    let cfg_a = tmp.path().join("a_second.cfg");
    let mut declared_view = make_pure_view(&jdk, Vec::new());
    declared_view.cache_policy = CachePolicy::CacheableWithDeclaredInputs;
    declared_view.declared_inputs = Some(vec![
        DeclaredInput::new("zeta_cfg", &cfg_b),
        DeclaredInput::new("alpha_cfg", &cfg_a),
    ]);

    let declared_json = declared_view.to_json().expect("serialize declared view");
    assert!(
        declared_json.contains("\"declared_inputs\""),
        "declared view must serialize declared_inputs"
    );
    let roundtripped =
        CompilationView::from_json(&declared_json).expect("deserialize declared view");
    assert_eq!(roundtripped, declared_view);
    let roundtripped_names: Vec<&str> = roundtripped
        .declared_inputs
        .as_deref()
        .expect("declared_inputs present")
        .iter()
        .map(|entry| entry.logical_name.as_str())
        .collect();
    assert_eq!(
        roundtripped_names,
        vec!["zeta_cfg", "alpha_cfg"],
        "JSON round-trip must preserve declared_inputs order"
    );

    // 3. Legacy JSON requesting `cacheable_with_declared_inputs` without `declared_inputs`
    //    deserializes as None (undeclared) and is rejected when computing ActionKey.
    raw_value.as_object_mut().expect("json object").insert(
        "cache_policy".to_owned(),
        serde_json::Value::String("cacheable_with_declared_inputs".to_owned()),
    );
    let legacy_declared = CompilationView::from_json(&raw_value.to_string())
        .expect("deserialize legacy declared-policy JSON");
    assert_eq!(
        legacy_declared.cache_policy,
        CachePolicy::CacheableWithDeclaredInputs
    );
    assert_eq!(legacy_declared.declared_inputs, None);

    let src = write_java(
        &tmp.path().join("src"),
        "Empty.java",
        "public class Empty {}",
    );
    let err = compute_action_key(&jdk, &legacy_declared, &[src], &[])
        .expect_err("legacy CacheableWithDeclaredInputs without manifest must be rejected");
    assert!(
        matches!(err, SpikeBError::InvalidCacheConfig(_)),
        "expected InvalidCacheConfig, got {err:?}"
    );
}

#[test]
fn declared_inputs_action_key_sensitivity() {
    let jdk = JdkToolchain::discover().expect("host JDK 17+ required for Spike B");
    let tmp = TempDir::new().expect("tempdir");

    let src = write_java(
        &tmp.path().join("src"),
        "Sample.java",
        "public class Sample {}",
    );
    let sources = std::slice::from_ref(&src);

    let cfg_path = tmp.path().join("banner.cfg");
    let v1_bytes = b"CONFIG_V1\n";
    let v2_bytes = b"CONFIG_V2\n";
    assert_eq!(
        v1_bytes.len(),
        v2_bytes.len(),
        "test payloads must have equal byte length to prove full-content hashing"
    );
    fs::write(&cfg_path, v1_bytes).expect("write v1 config");

    let pure_view = make_pure_view(&jdk, Vec::new());
    let pure_key = compute_action_key(&jdk, &pure_view, sources, &[]).expect("pure key");

    let mut declared_view = make_pure_view(&jdk, Vec::new());
    declared_view.cache_policy = CachePolicy::CacheableWithDeclaredInputs;
    declared_view.declared_inputs = Some(vec![DeclaredInput::new("banner_config", &cfg_path)]);

    let key_v1 = compute_action_key(&jdk, &declared_view, sources, &[]).expect("declared key v1");
    assert_ne!(
        key_v1, pure_key,
        "CacheableWithDeclaredInputs key must not collide with CacheablePure key"
    );

    // Other policies must also remain isolated from declared-input keys.
    let mut uncacheable_view = make_pure_view(&jdk, Vec::new());
    uncacheable_view.cache_policy = CachePolicy::UncacheableByDefault;
    let uncacheable_key =
        compute_action_key(&jdk, &uncacheable_view, sources, &[]).expect("uncacheable key");
    assert_ne!(uncacheable_key, key_v1);
    assert_ne!(uncacheable_key, pure_key);

    let mut opt_in_view = make_pure_view(&jdk, Vec::new());
    opt_in_view.cache_policy = CachePolicy::OptInPureOnly;
    let opt_in_key = compute_action_key(&jdk, &opt_in_view, sources, &[]).expect("opt-in key");
    assert_ne!(opt_in_key, key_v1);
    assert_ne!(opt_in_key, pure_key);
    assert_ne!(opt_in_key, uncacheable_key);

    // Unchanged content -> identical key.
    let key_v1_repeat =
        compute_action_key(&jdk, &declared_view, sources, &[]).expect("repeat declared key v1");
    assert_eq!(key_v1_repeat, key_v1);

    // Same logical name + identical content at a different local path -> identical key
    // (identity / read-location separation).
    let cfg_copy_path = tmp.path().join("elsewhere").join("banner_copy.cfg");
    fs::create_dir_all(cfg_copy_path.parent().expect("parent")).expect("create elsewhere dir");
    fs::write(&cfg_copy_path, v1_bytes).expect("write identical config copy");
    let mut relocated_view = declared_view.clone();
    relocated_view.declared_inputs =
        Some(vec![DeclaredInput::new("banner_config", &cfg_copy_path)]);
    let key_relocated =
        compute_action_key(&jdk, &relocated_view, sources, &[]).expect("relocated key");
    assert_eq!(
        key_relocated, key_v1,
        "identical content under same logical_name at different path must keep ActionKey stable"
    );

    // Changing only logical_name -> key changes.
    let mut renamed_view = declared_view.clone();
    renamed_view.declared_inputs = Some(vec![DeclaredInput::new("other_config", &cfg_path)]);
    let key_renamed = compute_action_key(&jdk, &renamed_view, sources, &[]).expect("renamed key");
    assert_ne!(
        key_renamed, key_v1,
        "changing declared input logical_name must change ActionKey"
    );

    // Equal-length different content at the same path -> key changes.
    fs::write(&cfg_path, v2_bytes).expect("write v2 config");
    let key_v2 = compute_action_key(&jdk, &declared_view, sources, &[]).expect("declared key v2");
    assert_ne!(
        key_v2, key_v1,
        "replacing config with equal-length different bytes must change ActionKey"
    );

    // Explicit order sensitivity: [a, b] != [b, a].
    let mut order_ab = declared_view.clone();
    order_ab.declared_inputs = Some(vec![
        DeclaredInput::new("first", &cfg_path),
        DeclaredInput::new("second", &cfg_copy_path),
    ]);
    let mut order_ba = declared_view;
    order_ba.declared_inputs = Some(vec![
        DeclaredInput::new("second", &cfg_copy_path),
        DeclaredInput::new("first", &cfg_path),
    ]);
    assert_ne!(
        compute_action_key(&jdk, &order_ab, sources, &[]).expect("order ab key"),
        compute_action_key(&jdk, &order_ba, sources, &[]).expect("order ba key"),
        "declared_inputs order must affect ActionKey"
    );
}

#[test]
fn declared_inputs_validation_rejects_invalid_configurations() {
    let jdk = JdkToolchain::discover().expect("host JDK 17+ required for Spike B");
    let tmp = TempDir::new().expect("tempdir");

    let src = write_java(
        &tmp.path().join("src"),
        "Sample.java",
        "public class Sample {}",
    );
    let sources = std::slice::from_ref(&src);
    let out_dir = tmp.path().join("out");

    let cfg_path = tmp.path().join("banner.cfg");
    let cfg_other = tmp.path().join("banner_other.cfg");
    fs::write(&cfg_path, "CONFIG_V1\n").expect("write config");
    fs::write(&cfg_other, "CONFIG_V1\n").expect("write other config");

    let mut declared_view = make_pure_view(&jdk, Vec::new());
    declared_view.cache_policy = CachePolicy::CacheableWithDeclaredInputs;
    declared_view.declared_inputs = Some(vec![DeclaredInput::new("banner_config", &cfg_path)]);

    // Populate the cache once with a valid pure compilation to prove invalid declared-input
    // views return errors rather than hitting any cached entry.
    let mut cache = SpikeBuildCache::new();
    let pure_view = make_pure_view(&jdk, Vec::new());
    let _ = cache
        .compile(&jdk, &pure_view, sources, &out_dir, &[])
        .expect("populate pure cache entry");
    assert_eq!(cache.javac_executions(), 1);

    // Missing config file -> DeclaredInputRead error (not cache hit).
    let missing_path = tmp.path().join("does_not_exist.cfg");
    let mut missing_file_view = declared_view.clone();
    missing_file_view.declared_inputs = Some(vec![DeclaredInput::new("missing", &missing_path)]);
    let err = cache
        .compile(&jdk, &missing_file_view, sources, &out_dir, &[])
        .expect_err("missing declared input file must fail");
    assert!(
        matches!(
            err,
            SpikeBError::DeclaredInputRead {
                ref logical_name,
                ref path,
                ..
            } if logical_name == "missing" && path == &missing_path
        ),
        "expected DeclaredInputRead with context, got {err:?}"
    );

    // Missing manifest (None) and empty manifest (Some([])) -> InvalidCacheConfig.
    for invalid_manifest in [None, Some(Vec::new())] {
        let mut bad_view = declared_view.clone();
        bad_view.declared_inputs = invalid_manifest;
        assert!(matches!(
            cache.compile(&jdk, &bad_view, sources, &out_dir, &[]),
            Err(SpikeBError::InvalidCacheConfig(_))
        ));
    }

    // Empty or whitespace-only logical_name -> InvalidCacheConfig.
    for bad_name in ["", "   "] {
        let mut bad_name_view = declared_view.clone();
        bad_name_view.declared_inputs = Some(vec![DeclaredInput::new(bad_name, &cfg_path)]);
        assert!(
            matches!(
                compute_action_key(&jdk, &bad_name_view, sources, &[]),
                Err(SpikeBError::InvalidCacheConfig(_))
            ),
            "expected InvalidCacheConfig for logical_name `{bad_name}`"
        );
    }

    // Duplicate logical_name -> InvalidCacheConfig.
    let mut dup_view = declared_view;
    dup_view.declared_inputs = Some(vec![
        DeclaredInput::new("dup_cfg", &cfg_path),
        DeclaredInput::new("dup_cfg", &cfg_other),
    ]);
    assert!(matches!(
        cache.compile(&jdk, &dup_view, sources, &out_dir, &[]),
        Err(SpikeBError::InvalidCacheConfig(_))
    ));
    assert_eq!(
        cache.javac_executions(),
        1,
        "rejected invalid manifests must never invoke javac"
    );
}

#[test]
fn declared_inputs_rejects_policy_contradictions() {
    let jdk = JdkToolchain::discover().expect("host JDK 17+ required for Spike B");
    let tmp = TempDir::new().expect("tempdir");

    let src = write_java(
        &tmp.path().join("src"),
        "Sample.java",
        "public class Sample {}",
    );
    let sources = std::slice::from_ref(&src);
    let out_dir = tmp.path().join("out");
    let cfg_path = tmp.path().join("banner.cfg");
    fs::write(&cfg_path, "CONFIG_V1\n").expect("write config");

    let mut cache = SpikeBuildCache::new();

    // Other policies must reject non-empty declared_inputs rather than silently ignoring them.
    for policy in [
        CachePolicy::CacheablePure,
        CachePolicy::UncacheableByDefault,
        CachePolicy::OptInPureOnly,
    ] {
        let mut bad_policy_view = make_pure_view(&jdk, Vec::new());
        bad_policy_view.cache_policy = policy;
        bad_policy_view.declared_inputs =
            Some(vec![DeclaredInput::new("banner_config", &cfg_path)]);
        assert!(
            matches!(
                cache.compile(&jdk, &bad_policy_view, sources, &out_dir, &[]),
                Err(SpikeBError::InvalidCacheConfig(_))
            ),
            "policy {policy:?} must reject non-empty declared_inputs"
        );
    }

    // CacheablePure with non-empty processor_path must be rejected (cannot bypass declared policy).
    let dummy_jar = compile_simple_jar(
        &jdk,
        tmp.path(),
        "dummy_proc",
        &[("dummy/Noop.java", "package dummy; public class Noop {}")],
    );
    let mut pure_with_proc = make_pure_view(&jdk, Vec::new());
    pure_with_proc.processor_path = vec![dummy_jar];
    assert!(matches!(
        cache.compile(&jdk, &pure_with_proc, sources, &out_dir, &[]),
        Err(SpikeBError::InvalidCacheConfig(_))
    ));
    assert!(matches!(
        build_javac_args(&pure_with_proc, sources, &out_dir, &[]),
        Err(SpikeBError::InvalidCacheConfig(_))
    ));
    assert_eq!(
        cache.javac_executions(),
        0,
        "contradictory policies must never invoke javac"
    );
}

#[test]
fn declared_inputs_cache_hit_invalidation_and_missing_input_error() {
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
    let sources = std::slice::from_ref(&app_src);

    let config_file = tmp.path().join("banner.cfg");
    fs::write(&config_file, "CONFIG_V1\n").expect("write config v1");

    // Known closed-input generator with banner config explicitly declared.
    let mut view = make_pure_view(&jdk, vec![apt_entry.clone()]);
    view.processor_path = vec![apt_entry];
    view.cache_policy = CachePolicy::CacheableWithDeclaredInputs;
    view.declared_inputs = Some(vec![DeclaredInput::new("banner_config", &config_file)]);

    let extra_flags = vec![format!("-AbannerConfig={}", config_file.display())];
    let app_out = tmp.path().join("app_out");
    let mut cache = SpikeBuildCache::new();

    // 1. First compile with V1 config -> Executed, runtime output is CONFIG_V1.
    let first = cache
        .compile(&jdk, &view, sources, &app_out, &extra_flags)
        .expect("first compile with CONFIG_V1");
    assert_eq!(first.status, CacheStatus::Executed);
    assert_eq!(cache.javac_executions(), 1);
    assert_eq!(
        jdk.run_java(std::slice::from_ref(&app_out), "App")
            .expect("run v1"),
        "CONFIG_V1"
    );

    // 2. Unchanged config -> cache Hit restores output dir and runs CONFIG_V1 without javac.
    fs::remove_dir_all(&app_out).expect("clear app_out before V1 cache hit");
    let second = cache
        .compile(&jdk, &view, sources, &app_out, &extra_flags)
        .expect("second compile with unchanged CONFIG_V1");
    assert_eq!(second.status, CacheStatus::Hit);
    assert_eq!(second.action_key, first.action_key);
    assert_eq!(cache.javac_executions(), 1);
    assert_eq!(
        jdk.run_java(std::slice::from_ref(&app_out), "App")
            .expect("run restored v1"),
        "CONFIG_V1"
    );

    // 3. Modify ONLY the declared config file (same byte length, same path) -> Executed, CONFIG_V2.
    fs::write(&config_file, "CONFIG_V2\n").expect("write config v2");
    let third = cache
        .compile(&jdk, &view, sources, &app_out, &extra_flags)
        .expect("third compile with CONFIG_V2");
    assert_eq!(third.status, CacheStatus::Executed);
    assert_ne!(
        third.action_key, first.action_key,
        "editing declared config content must invalidate ActionKey"
    );
    assert_eq!(cache.javac_executions(), 2);
    assert_eq!(
        jdk.run_java(std::slice::from_ref(&app_out), "App")
            .expect("run v2"),
        "CONFIG_V2"
    );

    // 4. Unchanged V2 config -> cache Hit restores output dir and runs CONFIG_V2 without javac.
    fs::remove_dir_all(&app_out).expect("clear app_out before V2 cache hit");
    let fourth = cache
        .compile(&jdk, &view, sources, &app_out, &extra_flags)
        .expect("fourth compile with unchanged CONFIG_V2");
    assert_eq!(fourth.status, CacheStatus::Hit);
    assert_eq!(fourth.action_key, third.action_key);
    assert_eq!(cache.javac_executions(), 2);
    assert_eq!(
        jdk.run_java(std::slice::from_ref(&app_out), "App")
            .expect("run restored v2"),
        "CONFIG_V2"
    );

    // 5. Delete declared config -> compile errors before cache lookup / output cleanup / javac;
    //    existing V2 output remains intact and runnable, and javac_executions stays 2.
    fs::remove_file(&config_file).expect("remove declared config file");
    let missing_err = cache
        .compile(&jdk, &view, sources, &app_out, &extra_flags)
        .expect_err("compile must fail when a declared input file is missing");
    assert!(
        matches!(
            missing_err,
            SpikeBError::DeclaredInputRead {
                ref logical_name,
                ref path,
                ..
            } if logical_name == "banner_config" && path == &config_file
        ),
        "expected DeclaredInputRead for banner_config, got {missing_err:?}"
    );
    assert_eq!(
        cache.javac_executions(),
        2,
        "failed declared input read must not invoke javac"
    );
    assert_eq!(
        jdk.run_java(&[app_out], "App")
            .expect("existing v2 output must remain intact after read error"),
        "CONFIG_V2"
    );
}
