package dev.jux.javacd;

import java.io.File;
import java.io.IOException;
import java.nio.file.Path;
import java.util.*;
import javax.tools.*;

/** Routes immutable CAS search paths to bounded, reusable file managers. */
final class CachedCasFileManager extends ForwardingJavaFileManager<StandardJavaFileManager> {
    private static final int MAX_OPEN_ARCHIVES = 128;
    private static final LinkedHashMap<Key, Entry> CACHE = new LinkedHashMap<>(16, 0.75f, true);
    private static int archiveCount;
    private final Entry cached;
    private final Set<Location> cachedLocations;
    private final Set<Location> moduleLocations = new HashSet<>();
    private final List<String> emitted;

    private record Key(Map<Location, List<Path>> paths, String release) { }
    private record Entry(StandardJavaFileManager manager, int archives) { }

    static CachedCasFileManager create(StandardJavaFileManager fresh, JavaCompiler compiler,
            List<String> options, Path casRoot, List<String> emitted) throws IOException {
        Map<Location, List<Path>> paths = new LinkedHashMap<>();
        String release = Integer.toString(Runtime.version().feature());
        for (int i = 0; i < options.size(); i++) {
            String opt = options.get(i);
            if (opt.equals("--release") && i + 1 < options.size()) release = options.get(++i);
            else if (opt.startsWith("--release=")) release = opt.substring("--release=".length());
            else {
                Location location = switch (opt) {
                    case "-cp", "-classpath", "--class-path" -> StandardLocation.CLASS_PATH;
                    case "-p", "--module-path" -> StandardLocation.MODULE_PATH;
                    case "--upgrade-module-path" -> StandardLocation.UPGRADE_MODULE_PATH;
                    default -> null;
                };
                if (location != null && i + 1 < options.size()) {
                    String value = options.get(++i);
                    List<Path> archives = new ArrayList<>();
                    boolean safe = !value.isEmpty();
                    for (String part : value.split(java.util.regex.Pattern.quote(File.pathSeparator), -1)) {
                        if (part.isEmpty()) { safe = false; break; }
                        Path p = Path.of(part);
                        try {
                            Path real = p.toRealPath();
                            if (!real.startsWith(casRoot) || !real.getFileName().toString().endsWith(".jar") || !java.nio.file.Files.isRegularFile(real)) { safe = false; break; }
                            archives.add(p.toAbsolutePath().normalize());
                        } catch (IOException e) { safe = false; break; }
                    }
                    // Last option wins, including an unsafe path replacing an earlier safe path.
                    if (safe && !archives.isEmpty()) paths.put(location, List.copyOf(archives));
                    else paths.remove(location);
                }
            }
        }
        int count = paths.values().stream().mapToInt(List::size).sum();
        if (count == 0 || count > MAX_OPEN_ARCHIVES) return new CachedCasFileManager(fresh, null, Set.of(), emitted);
        Key key = new Key(Map.copyOf(paths), release);
        Entry entry = CACHE.get(key);
        if (entry == null) {
            while (archiveCount + count > MAX_OPEN_ARCHIVES) {
                Iterator<Map.Entry<Key, Entry>> it = CACHE.entrySet().iterator();
                Entry oldest = it.next().getValue(); it.remove(); archiveCount -= oldest.archives(); oldest.manager().close();
            }
            StandardJavaFileManager manager = compiler.getStandardFileManager(null, Locale.ROOT, null);
            try {
                if (release != null) manager.handleOption("--multi-release", Collections.singleton(release).iterator());
                for (var item : paths.entrySet()) manager.setLocationFromPaths(item.getKey(), item.getValue());
            } catch (IOException | RuntimeException e) { manager.close(); throw e; }
            entry = new Entry(manager, count); CACHE.put(key, entry); archiveCount += count;
        }
        return new CachedCasFileManager(fresh, entry, paths.keySet(), emitted);
    }
    static void closeCache() throws IOException {
        IOException error = null;
        for (Entry entry : CACHE.values()) try { entry.manager().close(); } catch (IOException e) { error = e; }
        CACHE.clear(); archiveCount = 0;
        if (error != null) throw error;
    }
    private CachedCasFileManager(StandardJavaFileManager fresh, Entry cached, Set<Location> locations, List<String> emitted) {
        super(fresh); this.cached = cached; this.cachedLocations = Set.copyOf(locations); this.emitted = emitted;
    }
    private boolean usesCache(Location location) { return cached != null && (cachedLocations.contains(location) || moduleLocations.contains(location)); }
    private JavaFileManager manager(Location location) { return usesCache(location) ? cached.manager() : fileManager; }
    private Location remember(Location location) { if (location != null) moduleLocations.add(location); return location; }
    @Override public boolean hasLocation(Location l) { return manager(l).hasLocation(l); }
    @Override public Iterable<JavaFileObject> list(Location l, String p, Set<JavaFileObject.Kind> k, boolean r) throws IOException { return manager(l).list(l, p, k, r); }
    @Override public String inferBinaryName(Location l, JavaFileObject f) { return manager(l).inferBinaryName(l, f); }
    @Override public JavaFileObject getJavaFileForInput(Location l, String n, JavaFileObject.Kind k) throws IOException { return manager(l).getJavaFileForInput(l, n, k); }
    @Override public FileObject getFileForInput(Location l, String p, String n) throws IOException { return manager(l).getFileForInput(l, p, n); }
    @Override public ClassLoader getClassLoader(Location l) { return manager(l).getClassLoader(l); }
    @Override public boolean contains(Location l, FileObject f) throws IOException { return manager(l).contains(l, f); }
    @Override public Location getLocationForModule(Location l, String n) throws IOException { Location result = manager(l).getLocationForModule(l, n); return usesCache(l) ? remember(result) : result; }
    @Override public Location getLocationForModule(Location l, JavaFileObject f) throws IOException { Location result = manager(l).getLocationForModule(l, f); return usesCache(l) ? remember(result) : result; }
    @Override public String inferModuleName(Location l) throws IOException { return manager(l).inferModuleName(l); }
    @Override public Iterable<Set<Location>> listLocationsForModules(Location l) throws IOException {
        Iterable<Set<Location>> locations = manager(l).listLocationsForModules(l);
        if (!usesCache(l)) return locations;
        List<Set<Location>> result = new ArrayList<>();
        for (Set<Location> group : locations) { moduleLocations.addAll(group); result.add(group); }
        return result;
    }
    @Override public JavaFileObject getJavaFileForOutput(Location l, String n, JavaFileObject.Kind k, FileObject sibling) throws IOException {
        JavaFileObject file = super.getJavaFileForOutput(l, n, k, sibling); emitted.add(Path.of(file.toUri()).toString()); return file;
    }
    @Override public FileObject getFileForOutput(Location l, String p, String n, FileObject sibling) throws IOException {
        FileObject file = super.getFileForOutput(l, p, n, sibling); emitted.add(Path.of(file.toUri()).toString()); return file;
    }
}
