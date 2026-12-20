package dev.jux.javacd;

import java.io.*;
import java.net.*;
import java.nio.channels.*;
import java.nio.file.*;
import java.security.MessageDigest;
import java.util.*;
import javax.tools.*;

public final class JavacdMain {
    private static final int MAGIC = 0x4a555844;
    private static volatile long lastActivity = System.nanoTime();
    private static volatile boolean active;
    private static volatile SocketChannel handshake;
    private static volatile long handshakeDeadline;
    private static final int LIMIT = 64 * 1024 * 1024;
    private static Path casRoot;

    public static void main(String[] args) throws Exception {
        byte[] token = System.in.readNBytes(32);
        if (token.length != 32) return;
        boolean unix = args[0].equals("--socket");
        Path endpoint = Path.of(args[1]);
        Path cas = Path.of(args[2]).toAbsolutePath().normalize();
        casRoot = Files.exists(cas) ? cas.toRealPath() : cas;
        Path metadata = Path.of(args[3]);
        long idleNanos = java.util.concurrent.TimeUnit.SECONDS.toNanos(Long.parseLong(args[4]));
        ServerSocketChannel server = unix ? ServerSocketChannel.open(StandardProtocolFamily.UNIX) : ServerSocketChannel.open();
        if (unix) {
            Files.deleteIfExists(endpoint);
            server.bind(UnixDomainSocketAddress.of(endpoint));
        } else {
            server.bind(new InetSocketAddress(InetAddress.getByName("127.0.0.1"), 0));
            Files.writeString(endpoint, Integer.toString(((InetSocketAddress) server.getLocalAddress()).getPort()), StandardOpenOption.CREATE_NEW);
        }
        Thread watchdog = new Thread(() -> {
            try {
                while (server.isOpen()) {
                    Thread.sleep(100);
                    long now = System.nanoTime();
                    SocketChannel pending = handshake;
                    if (pending != null && now - handshakeDeadline >= 0 && handshake == pending) {
                        try { pending.close(); } catch (IOException ignored) { }
                    }
                    if (!active && now - lastActivity >= idleNanos) server.close();
                }
            } catch (Exception ignored) { }
        });
        watchdog.setDaemon(true);
        watchdog.start();
        try {
            while (server.isOpen()) {
                try (SocketChannel channel = server.accept()) {
                    lastActivity = System.nanoTime();
                    active = true;
                    handshakeDeadline = System.nanoTime() + java.util.concurrent.TimeUnit.SECONDS.toNanos(3);
                    handshake = channel;
                    try { handle(channel, token, server); }
                    finally { handshake = null; lastActivity = System.nanoTime(); active = false; }
                } catch (IOException ex) {
                    if (!server.isOpen()) break;
                }
            }
        } finally {
            server.close();
            try { CachedCasFileManager.closeCache(); } finally {
                Files.deleteIfExists(endpoint);
                if (unix) Files.deleteIfExists(endpoint.getParent());
                StringJoiner tokenJson = new StringJoiner(",", "\"token\":[", "]");
                for (byte b : token) tokenJson.add(Integer.toString(Byte.toUnsignedInt(b)));
                if (Files.exists(metadata) && Files.readString(metadata).contains(tokenJson.toString())) Files.deleteIfExists(metadata);
            }
        }
    }
    private static String readString(DataInputStream in) throws IOException {
        int n = in.readInt();
        if (n < 0 || n > LIMIT) throw new IOException("invalid string length");
        byte[] b = in.readNBytes(n);
        if (b.length != n) throw new EOFException();
        return new String(b, java.nio.charset.StandardCharsets.UTF_8);
    }
    private static void writeString(DataOutputStream out, String s) throws IOException {
        byte[] b = s.getBytes(java.nio.charset.StandardCharsets.UTF_8);
        out.writeInt(b.length); out.write(b);
    }
    private static void handle(SocketChannel channel, byte[] token, ServerSocketChannel server) throws IOException {
        DataInputStream in = new DataInputStream(Channels.newInputStream(channel));
        DataOutputStream out = new DataOutputStream(Channels.newOutputStream(channel));
        if (!MessageDigest.isEqual(token, in.readNBytes(32))) return;
        if (in.readInt() != MAGIC || in.readUnsignedByte() != 1) return;
        int op = in.readUnsignedByte();
        int size = in.readInt();
        if (size < 0 || size > LIMIT) return;
        byte[] payload = in.readNBytes(size);
        if (payload.length != size) return;
        handshake = null;
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        DataOutputStream response = new DataOutputStream(bytes);
        if (op == 3) compile(new DataInputStream(new ByteArrayInputStream(payload)), response);
        else if (op == 2) server.close();
        else if (op != 1) return;
        response.flush();
        out.writeInt(MAGIC); out.writeByte(1); out.writeByte(op); out.writeInt(bytes.size()); bytes.writeTo(out); out.flush();
    }
    private static void compile(DataInputStream in, DataOutputStream out) throws IOException {
        int count = in.readInt();
        if (count < 0 || count > 1000000) throw new IOException("invalid options");
        List<String> options = new ArrayList<>();
        for (int i = 0; i < count; i++) options.add(readString(in));
        count = in.readInt();
        if (count < 0 || count > 1000000) throw new IOException("invalid sources");
        List<File> sources = new ArrayList<>();
        for (int i = 0; i < count; i++) sources.add(new File(readString(in)));
        JavaCompiler compiler = ToolProvider.getSystemJavaCompiler();
        DiagnosticCollector<JavaFileObject> diagnostics = new DiagnosticCollector<>();
        StringWriter text = new StringWriter();
        List<String> emitted = new ArrayList<>();
        boolean success;
        try (StandardJavaFileManager standard = compiler.getStandardFileManager(diagnostics, Locale.ROOT, null);
             JavaFileManager manager = CachedCasFileManager.create(standard, compiler, options, casRoot, emitted)) {
            success = Boolean.TRUE.equals(compiler.getTask(text, manager, diagnostics, options, null, standard.getJavaFileObjectsFromFiles(sources)).call());
        } catch (RuntimeException ex) {
            text.append(ex.toString()); success = false;
        }
        out.writeBoolean(success); writeString(out, text.toString());
        out.writeInt(diagnostics.getDiagnostics().size());
        for (Diagnostic<? extends JavaFileObject> d : diagnostics.getDiagnostics()) {
            writeString(out, d.getSource() == null ? "" : Path.of(d.getSource().toUri()).toString());
            writeString(out, d.getKind().name()); writeString(out, d.getCode()); writeString(out, d.getMessage(Locale.ROOT));
            out.writeLong(d.getStartPosition()); out.writeLong(d.getPosition()); out.writeLong(d.getEndPosition());
        }
        out.writeInt(emitted.size()); for (String s : emitted) writeString(out, s);
    }
}
