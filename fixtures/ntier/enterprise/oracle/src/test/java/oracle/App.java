package oracle;

import java.nio.file.Path;

/**
 * The delivered application the tests share: started lazily on first use against the tier's SPRING_DATASOURCE_URL, with the username and
 * password defaults of the prompt (the variables are not set). A failed start is remembered, so later tests fail fast with the same reason
 * instead of waiting up to 150 s each. restart() stops it and starts a new process on a new port.
 */
final class App {
    private App() {}

    private static AppProc current;
    private static String startFailure;

    /** http://127.0.0.1:<port>, starting the application on first use. */
    static synchronized String base() {
        ensureStarted();
        return current.base();
    }

    static synchronized void ensureStarted() {
        if (startFailure != null) {
            throw new AssertionError(startFailure);
        }
        if (current == null) {
            startNew();
        } else if (current.exitedByItself()) {
            throw new AssertionError("the application process exited by itself with code " + current.exitValue()
                    + " during the run; log tail of " + current.log + ":\n" + Env.tail(current.log, 60));
        }
    }

    static synchronized boolean isAlive() {
        return current != null && current.isAlive();
    }

    static synchronized Path logFile() {
        return current == null ? null : current.log;
    }

    /** What the child was started with for a variable (null: not set). Proves the defaults were not overridden. */
    static synchronized String childEnv(String key) {
        return current == null ? null : current.env.get(key);
    }

    /** Stops the application (SIGTERM, then SIGKILL) and starts a new process on a new port. */
    static synchronized void restart() {
        if (current != null) {
            current.stop();
            current = null;
        }
        startNew();
    }

    private static void startNew() {
        try {
            current = AppProc.start(false);
        } catch (AssertionError e) {
            startFailure = e.getMessage();
            throw e;
        }
    }
}
