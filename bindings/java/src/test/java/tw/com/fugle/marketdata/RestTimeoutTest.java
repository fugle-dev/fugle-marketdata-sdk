package tw.com.fugle.marketdata;

import static org.junit.jupiter.api.Assertions.*;

import com.sun.net.httpserver.HttpServer;
import java.io.File;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.time.Duration;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.ValueSource;
import tw.com.fugle.marketdata.generated.ErrorSourceKind;

/** {@code requestTimeout} of the REST client builder (#444). */
public class RestTimeoutTest {

    private static FugleRestClient.Builder builder() {
        return FugleRestClient.builder().apiKey("k");
    }

    @ParameterizedTest
    @ValueSource(strings = {"PT0S", "PT-1S", "PT-0.000000001S", "PT0.000999999S", "PT-2562047788015215H"})
    void belowOneMillisecondIsConfigError(String timeout) {
        NativeLibrary.assumeAvailable();

        FugleException ex = assertThrows(
                FugleException.class, () -> builder().requestTimeout(Duration.parse(timeout)).build());
        assertEquals(Integer.valueOf(1004), ex.getCode());
        assertEquals(ErrorSourceKind.CLIENT, ex.getSourceKind());
        assertEquals(
                "Configuration error: requestTimeout must be at least 1 ms (got " + timeout + ")",
                ex.getInfo().message());
    }

    @Test
    void theLimitsAndNullAreAccepted() {
        NativeLibrary.assumeAvailable();

        for (Duration timeout : new Duration[] {Duration.ofMillis(1), Duration.ofSeconds(Long.MAX_VALUE), null}) {
            try (FugleRestClient client = builder().requestTimeout(timeout).build()) {
                assertNotNull(client.stock());
            }
        }
    }

    /** Accepts one connection, reads the request and never answers. */
    private static final class SilentServer implements AutoCloseable {
        final ServerSocket listener = new ServerSocket(0, 50, InetAddress.getLoopbackAddress());
        final CompletableFuture<String> received = new CompletableFuture<>();
        volatile Socket client;

        SilentServer() throws Exception {
            Thread thread = new Thread(() -> {
                try {
                    client = listener.accept();
                    // The request comes in several writes.
                    StringBuilder head = new StringBuilder();
                    byte[] buffer = new byte[256];
                    int n;
                    while (head.indexOf("\r\n\r\n") < 0 && (n = client.getInputStream().read(buffer)) > 0) {
                        head.append(new String(buffer, 0, n, StandardCharsets.US_ASCII));
                    }
                    received.complete(head.toString());
                } catch (Exception e) {
                    received.completeExceptionally(e);
                }
            });
            thread.setDaemon(true);
            thread.start();
        }

        String address() {
            return "127.0.0.1:" + listener.getLocalPort();
        }

        @Override
        public void close() throws Exception {
            listener.close();
            if (client != null) {
                client.close();
            }
        }
    }

    /** The code a request with a 1 s timeout fails with, and how long it took. */
    private static long[] codeAndMillis(String baseUrl) {
        try (FugleRestClient client = builder().baseUrl(baseUrl).requestTimeout(Duration.ofSeconds(1)).build()) {
            long start = System.nanoTime();
            FugleException ex = assertThrows(FugleException.class, () -> client.stock().intraday().getQuote("2330"));
            return new long[] {ex.getCode(), TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - start)};
        }
    }

    private static void assertTimedOut(long code, long millis) {
        assertEquals(3001, code);
        assertTrue(millis >= 900 && millis < 10_000, "took " + millis + " ms");
    }

    @Test
    void aRequestWithoutAnAnswerTimesOut() throws Exception {
        NativeLibrary.assumeAvailable();

        try (SilentServer server = new SilentServer()) {
            long[] result = codeAndMillis("http://" + server.address());
            assertTimedOut(result[0], result[1]);
            assertTrue(server.received.get(5, TimeUnit.SECONDS).startsWith("GET /v1.0/stock/intraday/quote/2330 "));
        }
    }

    @Test
    void aSlowAnswerWithinTheTimeoutArrives() throws Exception {
        NativeLibrary.assumeAvailable();

        HttpServer server = HttpServer.create(new InetSocketAddress(InetAddress.getLoopbackAddress(), 0), 0);
        server.createContext("/", exchange -> {
            try {
                Thread.sleep(1200);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
            exchange.getResponseHeaders().add("Content-Type", "application/json");
            exchange.sendResponseHeaders(200, 2);
            exchange.getResponseBody().write("{}".getBytes(StandardCharsets.US_ASCII));
            exchange.close();
        });
        server.start();
        String url = "http://127.0.0.1:" + server.getAddress().getPort();
        try (FugleRestClient unset = builder().baseUrl(url).build();
                FugleRestClient longer = builder().baseUrl(url).requestTimeout(Duration.ofSeconds(10)).build()) {
            assertEquals("{}", unset.stock().intraday().getQuote("2330"));
            assertEquals("{}", longer.stock().intraday().getQuote("2330"));
        } finally {
            server.stop(0);
        }
    }

    /** The proxy variables come from the environment, so the client gets a process of its own. */
    @Test
    void aProxyThatDoesNotAnswerCounts() throws Exception {
        NativeLibrary.assumeAvailable();

        try (SilentServer proxy = new SilentServer()) {
            ProcessBuilder child = new ProcessBuilder(
                    System.getProperty("java.home") + File.separator + "bin" + File.separator + "java",
                    "-cp", System.getProperty("java.class.path"),
                    "-Djna.library.path=" + System.getProperty("jna.library.path", ""),
                    ProxyChild.class.getName());
            child.environment().keySet().removeIf(name -> name.toLowerCase().endsWith("_proxy"));
            child.environment().put("HTTP_PROXY", "http://" + proxy.address());
            File log = File.createTempFile("rest-timeout", ".log");
            log.deleteOnExit();
            child.redirectErrorStream(true).redirectOutput(log);
            Process process = child.start();
            boolean ended = process.waitFor(60, TimeUnit.SECONDS);
            process.destroyForcibly();
            String output = Files.readString(log.toPath());
            assertTrue(ended, "the child process did not end: " + output);
            assertEquals(0, process.waitFor(), output);
            String[] result = output.trim().split(" ");
            assertTimedOut(Long.parseLong(result[0]), Long.parseLong(result[1]));
            assertTrue(proxy.received.get(5, TimeUnit.SECONDS).startsWith("CONNECT proxied.test:8080 "));
        }
    }

    /** Prints the code and the milliseconds of a request to a name only the proxy gets. */
    public static final class ProxyChild {
        public static void main(String[] args) {
            long[] result = codeAndMillis("http://proxied.test:8080");
            System.out.println(result[0] + " " + result[1]);
        }
    }
}
