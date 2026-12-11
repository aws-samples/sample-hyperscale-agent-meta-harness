package oracle;

import java.io.IOException;
import java.net.InetAddress;
import java.net.ProxySelector;
import java.net.ServerSocket;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Duration;
import java.util.Map;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * One run of the delivered application as a child process: `java -jar $ORACLE_APP_JAR` in the project directory, SERVER_PORT set to a free
 * port. SPRING_DATASOURCE_USERNAME and SPRING_DATASOURCE_PASSWORD are always removed from the child's environment: the prompt gives the
 * defaults (username `app`, empty password) and the compose `db` trusts that identity. SPRING_DATASOURCE_URL is passed from the tier's
 * environment unless the caller asks to omit it (the test of the URL default).
 */
final class AppProc {
    static final int READY_SECONDS = 150;
    private static final AtomicInteger STARTS = new AtomicInteger();

    final int port;
    final Path log;
    final Map<String, String> env;
    private final Process proc;
    private volatile boolean stoppedByUs;

    private AppProc(Process proc, int port, Path log, Map<String, String> env) {
        this.proc = proc;
        this.port = port;
        this.log = log;
        this.env = env;
    }

    String base() {
        return "http://127.0.0.1:" + port;
    }

    boolean isAlive() {
        return proc.isAlive();
    }

    boolean exitedByItself() {
        return !proc.isAlive() && !stoppedByUs;
    }

    int exitValue() {
        return proc.exitValue();
    }

    /** Starts the application and waits until it answers HTTP; an AssertionError (with the log tail) when it does not. */
    static AppProc start(boolean omitDatasourceUrl) {
        String jar = Env.get("ORACLE_APP_JAR", "");
        if (jar.isEmpty() || !Files.isRegularFile(Path.of(jar))) {
            throw new AssertionError("there is no executable Spring Boot jar to start (ORACLE_APP_JAR='" + jar + "'); the build of the delivered "
                    + "project (`bash mvnw -B -ntp -q -Dmaven.test.skip=true package`) or the jar search said:\n"
                    + Env.tail(Path.of(Env.get("ORACLE_BUILD_LOG", "/cleanroom-oracle-out/logs/build.log")), 40));
        }
        AppProc app;
        try {
            int port = freePort();
            Files.createDirectories(Env.logDir());
            Path log = Env.logDir().resolve("app-" + STARTS.incrementAndGet() + ".log");
            String java = Path.of(System.getProperty("java.home"), "bin", "java").toString();
            ProcessBuilder pb = new ProcessBuilder(java, "-jar", jar);
            pb.directory(Env.src().toFile());
            Map<String, String> env = pb.environment();
            env.remove("SPRING_DATASOURCE_USERNAME");
            env.remove("SPRING_DATASOURCE_PASSWORD");
            env.put("SERVER_PORT", Integer.toString(port));
            if (omitDatasourceUrl) {
                env.remove("SPRING_DATASOURCE_URL");
            } else {
                env.put("SPRING_DATASOURCE_URL", Env.datasourceUrl());
            }
            pb.redirectErrorStream(true);
            pb.redirectOutput(ProcessBuilder.Redirect.to(log.toFile()));
            Map<String, String> childEnv = Map.copyOf(env);
            app = new AppProc(pb.start(), port, log, childEnv);
        } catch (IOException e) {
            throw new AssertionError("cannot start the application: " + e, e);
        }
        Runtime.getRuntime().addShutdownHook(new Thread(() -> {
            if (app.proc.isAlive()) {
                app.proc.destroyForcibly();
            }
        }));
        app.waitReady(omitDatasourceUrl);
        return app;
    }

    /** SIGTERM, then SIGKILL after 40 s. */
    void stop() {
        stoppedByUs = true;
        proc.destroy();
        try {
            if (!proc.waitFor(40, TimeUnit.SECONDS)) {
                proc.destroyForcibly();
                proc.waitFor(15, TimeUnit.SECONDS);
            }
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            proc.destroyForcibly();
        }
    }

    /** Ready: GET /books gets any HTTP answer (the connector opens only when the context has started). */
    private void waitReady(boolean defaultUrl) {
        HttpClient c = HttpClient.newBuilder()
                .version(HttpClient.Version.HTTP_1_1)
                .proxy(ProxySelector.of(null))
                .followRedirects(HttpClient.Redirect.NEVER)
                .connectTimeout(Duration.ofSeconds(3))
                .build();
        HttpRequest req = HttpRequest.newBuilder(URI.create(base() + "/books")).timeout(Duration.ofSeconds(20)).GET().build();
        String db = defaultUrl ? "the default datasource URL, no username or password" : Env.datasourceUrl() + ", no username or password";
        long deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(READY_SECONDS);
        long began = System.nanoTime();
        while (System.nanoTime() < deadline) {
            if (!proc.isAlive()) {
                throw new AssertionError("the application exited with code " + proc.exitValue() + " before it was ready (database: " + db
                        + "); log tail of " + log + ":\n" + Env.tail(log, 60));
            }
            try {
                HttpResponse<Void> r = c.send(req, HttpResponse.BodyHandlers.discarding());
                System.out.println("[oracle] application ready on port " + port + " after "
                        + TimeUnit.NANOSECONDS.toSeconds(System.nanoTime() - began) + " s (GET /books -> " + r.statusCode() + "), log " + log);
                return;
            } catch (IOException e) {
                sleep(1000);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
                throw new AssertionError("interrupted while waiting for the application");
            }
        }
        proc.destroyForcibly();
        throw new AssertionError("the application was not ready " + READY_SECONDS + " s after the start (no HTTP answer on port " + port
                + "; database: " + db + "); log tail of " + log + ":\n" + Env.tail(log, 60));
    }

    private static void sleep(long ms) {
        try {
            Thread.sleep(ms);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
    }

    private static int freePort() throws IOException {
        try (ServerSocket s = new ServerSocket(0, 1, InetAddress.getLoopbackAddress())) {
            s.setReuseAddress(true);
            return s.getLocalPort();
        }
    }
}
