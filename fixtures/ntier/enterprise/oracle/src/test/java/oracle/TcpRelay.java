package oracle;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.util.Collections;
import java.util.HashSet;
import java.util.Set;

/**
 * A tiny TCP relay: listens on 127.0.0.1:<listenPort> and forwards every connection to <host>:<port>. It lets the test start the application
 * with no SPRING_DATASOURCE_URL at all: the prompt's default URL is jdbc:postgresql://127.0.0.1:5432/app, and in the clean room the compose
 * `db` is the host `db` on the private network, so the relay stands in for the compose file's published port `127.0.0.1:5432:5432`.
 */
final class TcpRelay implements AutoCloseable {
    private final ServerSocket server;
    private final String targetHost;
    private final int targetPort;
    private final Set<Socket> open = Collections.synchronizedSet(new HashSet<>());
    private volatile boolean closed;

    private TcpRelay(ServerSocket server, String targetHost, int targetPort) {
        this.server = server;
        this.targetHost = targetHost;
        this.targetPort = targetPort;
    }

    static TcpRelay start(int listenPort, String targetHost, int targetPort) throws IOException {
        ServerSocket s = new ServerSocket();
        s.setReuseAddress(true);
        s.bind(new InetSocketAddress(InetAddress.getByName("127.0.0.1"), listenPort), 50);
        TcpRelay r = new TcpRelay(s, targetHost, targetPort);
        Thread t = new Thread(r::acceptLoop, "oracle-relay-accept");
        t.setDaemon(true);
        t.start();
        return r;
    }

    private void acceptLoop() {
        while (!closed) {
            try {
                Socket in = server.accept();
                Socket out = new Socket(targetHost, targetPort);
                open.add(in);
                open.add(out);
                pump(in, out);
                pump(out, in);
            } catch (IOException e) {
                if (closed) {
                    return;
                }
            }
        }
    }

    private void pump(Socket from, Socket to) {
        Thread t = new Thread(() -> {
            try (InputStream i = from.getInputStream(); OutputStream o = to.getOutputStream()) {
                byte[] buf = new byte[8192];
                int n;
                while ((n = i.read(buf)) >= 0) {
                    o.write(buf, 0, n);
                    o.flush();
                }
            } catch (IOException ignored) {
                // the other side closed
            } finally {
                closeQuietly(from);
                closeQuietly(to);
            }
        }, "oracle-relay-pump");
        t.setDaemon(true);
        t.start();
    }

    private static void closeQuietly(Socket s) {
        try {
            s.close();
        } catch (IOException ignored) {
            // nothing to do
        }
    }

    @Override
    public void close() {
        closed = true;
        try {
            server.close();
        } catch (IOException ignored) {
            // nothing to do
        }
        synchronized (open) {
            open.forEach(TcpRelay::closeQuietly);
        }
    }
}
