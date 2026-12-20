package dev.jux.testrunner;

import java.io.File;
import java.lang.reflect.*;
import java.nio.file.*;
import java.util.*;
import java.util.stream.*;

/** Reflection-only bridge to installed JUnit engines and JUnit 4. */
public final class TestRunner {
    private static long discovered, executed, passed, failed, skipped, aborted;
    private static final List<String> failures = new ArrayList<>();
    private static String filter;
    private static String json(String s) {
        StringBuilder b = new StringBuilder("\"");
        for (char c : s.toCharArray()) {
            switch (c) { case '\\': b.append("\\\\"); break; case '"': b.append("\\\""); break; case '\n': b.append("\\n"); break; case '\r': b.append("\\r"); break; case '\t': b.append("\\t"); break; default: if (c < 32) b.append(String.format("\\u%04x", (int)c)); else b.append(c); }
        }
        return b.append('"').toString();
    }
    private static Object invoke(Object target, String method) throws Exception {
        for (String name : new String[]{"org.junit.platform.engine.TestDescriptor", "org.junit.platform.engine.TestExecutionResult", "org.junit.runner.Result"}) {
            try { Class<?> type = Class.forName(name); if (type.isInstance(target)) return type.getMethod(method).invoke(target); }
            catch (ClassNotFoundException ignored) { }
        }
        return target.getClass().getMethod(method).invoke(target);
    }
    private static boolean test(Object descriptor) throws Exception { return (boolean) invoke(descriptor, "isTest"); }
    private static Object proxy(Class<?> iface, InvocationHandler handler) { return Proxy.newProxyInstance(iface.getClassLoader(), new Class<?>[]{iface}, handler); }
    private static final class Providers {
        boolean any;
        boolean vintage;
    }
    private static Providers platform(Path root) throws Exception {
        Class<?> engineType = Class.forName("org.junit.platform.engine.TestEngine");
        Class<?> selector = Class.forName("org.junit.platform.engine.discovery.DiscoverySelectors");
        Object selectors;
        if (filter == null) {
            selectors = selector.getMethod("selectClasspathRoots", Set.class).invoke(null, Collections.singleton(root.toAbsolutePath()));
        } else {
            List<Object> selected = new ArrayList<>();
            if (filter.contains("#")) {
                selected.add(selector.getMethod("selectMethod", String.class).invoke(null, filter));
            } else try (Stream<Path> files = Files.walk(root)) {
                for (Path file : files.filter(p -> p.toString().endsWith(".class") && !p.getFileName().toString().contains("$")).sorted().collect(Collectors.toList())) {
                    String name = root.relativize(file).toString().replace(File.separatorChar, '.');
                    name = name.substring(0, name.length() - 6);
                    if (name.contains(filter)) selected.add(selector.getMethod("selectClass", String.class).invoke(null, name));
                }
            }
            selectors = selected;
        }
        Class<?> requestType = Class.forName("org.junit.platform.engine.EngineDiscoveryRequest");
        Class<?> configuration = Class.forName("org.junit.platform.engine.ConfigurationParameters");
        Object config = proxy(configuration, (p,m,a) -> {
            if (m.getName().equals("get") || m.getName().equals("getBoolean")) return Optional.empty();
            if (m.getName().equals("size")) return 0;
            if (m.getName().equals("keySet")) return Collections.emptySet();
            return null;
        });
        Object request = proxy(requestType, (p,m,a) -> {
            switch (m.getName()) {
                case "getSelectorsByType": return ((List<?>)selectors).stream().filter(((Class<?>)a[0])::isInstance).collect(Collectors.toList());
                case "getFiltersByType": return Collections.emptyList();
                case "getConfigurationParameters": return config;
                case "getDiscoveryListener": return Class.forName("org.junit.platform.engine.EngineDiscoveryListener").getField("NOOP").get(null);
                default: return null;
            }
        });
        Class<?> uniqueId = Class.forName("org.junit.platform.engine.UniqueId");
        Class<?> listenerType = Class.forName("org.junit.platform.engine.EngineExecutionListener");
        Object listener = proxy(listenerType, (p,m,a) -> {
            if (a == null || a.length == 0 || a[0] == null) return null;
            Object d = a[0];
            switch (m.getName()) {
                case "dynamicTestRegistered": if (test(d)) discovered++; break;
                case "executionSkipped": if (test(d)) skipped++; break;
                case "executionFinished":
                    if (test(d)) {
                        executed++;
                        Object status = invoke(a[1], "getStatus");
                        switch (status.toString()) {
                            case "SUCCESSFUL": passed++; break;
                            case "ABORTED": aborted++; break;
                            default:
                                failed++;
                                Optional<?> cause = (Optional<?>) invoke(a[1], "getThrowable");
                                failures.add(invoke(d, "getDisplayName") + ": " + cause.map(Object::toString).orElse("failure"));
                        }
                    } else if (invoke(a[1], "getStatus").toString().equals("FAILED")) {
                        failed++;
                        Optional<?> cause = (Optional<?>) invoke(a[1], "getThrowable");
                        failures.add(invoke(d, "getDisplayName") + ": " + cause.map(Object::toString).orElse("failure"));
                    }
                    break;
                default: break;
            }
            return null;
        });
        Class<?> executionRequest = Class.forName("org.junit.platform.engine.ExecutionRequest");
        Providers providers = new Providers();
        for (Object engine : ServiceLoader.load(engineType)) {
            providers.any = true;
            String id = (String)engineType.getMethod("getId").invoke(engine);
            if (id.equals("junit-vintage")) providers.vintage = true;
            Object uid = uniqueId.getMethod("forEngine", String.class).invoke(null, id);
            Object descriptor = engineType.getMethod("discover", requestType, uniqueId).invoke(engine, request, uid);
            discovered += count(descriptor);
            Object execution = executionRequest.getConstructor(Class.forName("org.junit.platform.engine.TestDescriptor"), listenerType, configuration).newInstance(descriptor, listener, config);
            engineType.getMethod("execute", executionRequest).invoke(engine, execution);
        }
        return providers;
    }
    private static long count(Object descriptor) throws Exception {
        long n = test(descriptor) ? 1 : 0;
        for (Object child : (Set<?>)invoke(descriptor, "getChildren")) n += count(child);
        return n;
    }
    private static boolean junit4(Path root, String selectedClass, String methodName) throws Exception {
        Class<?> core;
        try { core = Class.forName("org.junit.runner.JUnitCore"); }
        catch (ClassNotFoundException ignored) { return false; }
        Class<?> request = Class.forName("org.junit.runner.Request");
        try (Stream<Path> paths = Files.walk(root)) {
            for (Path file : paths.filter(p -> p.toString().endsWith(".class") && !p.getFileName().toString().contains("$")).sorted().collect(Collectors.toList())) {
                String name = root.relativize(file).toString().replace(File.separatorChar, '.');
                name = name.substring(0, name.length() - 6);
                if (selectedClass != null ? !name.equals(selectedClass) : filter != null && !name.contains(filter)) continue;
                Class<?> type = Class.forName(name, false, Thread.currentThread().getContextClassLoader());
                boolean candidate = false, methodExists = methodName == null;
                for (Method method : type.getMethods()) {
                    for (java.lang.annotation.Annotation a : method.getAnnotations()) {
                        if (a.annotationType().getName().equals("org.junit.Test")) {
                            candidate = true;
                            if (method.getName().equals(methodName)) methodExists = true;
                        }
                    }
                }
                for (java.lang.annotation.Annotation a : type.getAnnotations()) if (a.annotationType().getName().equals("org.junit.runner.RunWith")) candidate = true;
                if (!candidate || !methodExists || Modifier.isAbstract(type.getModifiers())) continue;
                Object req = methodName == null
                    ? request.getMethod("aClass", Class.class).invoke(null, type)
                    : request.getMethod("method", Class.class, String.class).invoke(null, type, methodName);
                Object result = core.getMethod("run", request).invoke(core.getConstructor().newInstance(), req);
                int runs = (int)invoke(result, "getRunCount"), errors = (int)invoke(result, "getFailureCount"), ignored = (int)invoke(result, "getIgnoreCount");
                discovered += runs + ignored; executed += runs; failed += errors; passed += runs - errors; skipped += ignored;
                for (Object failure : (List<?>)invoke(result, "getFailures")) failures.add(failure.toString());
            }
        }
        return true;
    }
    public static void main(String[] args) throws Exception {
        if (args.length < 1) throw new IllegalArgumentException("expected test classes directory");
        Path root = Paths.get(args[0]); filter = args.length > 1 && !args[1].isEmpty() ? args[1] : null;
        Path reportPath = args.length > 2 && !args[2].isEmpty() ? Paths.get(args[2]) : null;
        int separator = filter == null ? -1 : filter.indexOf('#');
        String selectedClass = separator < 0 ? null : filter.substring(0, separator);
        String methodName = separator < 0 ? null : filter.substring(separator + 1);
        boolean matchesRoot = selectedClass == null || Files.isRegularFile(root.resolve(selectedClass.replace('.', File.separatorChar) + ".class"));
        if (matchesRoot) {
            boolean hasPlatform = false;
            try { Class.forName("org.junit.platform.engine.TestEngine"); hasPlatform = true; } catch (ClassNotFoundException ignored) { }
            Providers providers = hasPlatform ? platform(root) : new Providers();
            if (!providers.vintage && !junit4(root, selectedClass, methodName) && !providers.any) {
                throw new IllegalStateException("no JUnit engine or JUnit 4 found");
            }
        }
        String payload = "{\"discovered_tests\":" + discovered + ",\"executed_invocations\":" + executed + ",\"passed\":" + passed + ",\"failed\":" + failed + ",\"skipped\":" + skipped + ",\"aborted\":" + aborted + ",\"failures\":[" + failures.stream().map(TestRunner::json).collect(Collectors.joining(",")) + "]}";
        if (reportPath != null) {
            Files.write(reportPath, payload.getBytes(java.nio.charset.StandardCharsets.UTF_8));
        } else {
            System.out.println(payload);
        }
        if (failed != 0) System.exit(1);
    }
}
