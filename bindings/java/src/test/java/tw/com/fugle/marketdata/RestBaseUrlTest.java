package tw.com.fugle.marketdata;

import static org.junit.jupiter.api.Assertions.*;

import com.sun.net.httpserver.Headers;
import com.sun.net.httpserver.HttpServer;
import java.lang.reflect.Field;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.util.List;
import java.util.concurrent.CopyOnWriteArrayList;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.EnumSource;
import org.junit.jupiter.params.provider.NullAndEmptySource;
import org.junit.jupiter.params.provider.ValueSource;
import tw.com.fugle.marketdata.generated.CredentialsRecord;
import tw.com.fugle.marketdata.generated.MarketdataUniffi;
import tw.com.fugle.marketdata.generated.RestClient;
import tw.com.fugle.marketdata.generated.RestClientOptionsRecord;
import tw.com.fugle.marketdata.generated.TlsConfigRecord;

/**
 * {@code baseUrl} of the REST client builder is where the requests go (#325);
 * it used to be ignored, and they went to production.
 */
public class RestBaseUrlTest {

    private static final String QUOTE = "/prefix/v1.0/stock/intraday/quote/2330";

    enum Kind {
        API_KEY("X-API-KEY") {
            FugleRestClient.Builder set(FugleRestClient.Builder builder) {
                return builder.apiKey("secret");
            }
        },
        BEARER_TOKEN("Authorization") {
            FugleRestClient.Builder set(FugleRestClient.Builder builder) {
                return builder.bearerToken("secret");
            }
        },
        SDK_TOKEN("X-SDK-TOKEN") {
            FugleRestClient.Builder set(FugleRestClient.Builder builder) {
                return builder.sdkToken("secret");
            }
        };

        final String header;

        Kind(String header) {
            this.header = header;
        }

        abstract FugleRestClient.Builder set(FugleRestClient.Builder builder);
    }

    private final List<String> paths = new CopyOnWriteArrayList<>();
    private final List<Headers> headers = new CopyOnWriteArrayList<>();
    private HttpServer server;
    private String url;

    @BeforeEach
    void startServer() throws Exception {
        NativeLibrary.assumeAvailable();

        server = HttpServer.create(new InetSocketAddress(InetAddress.getLoopbackAddress(), 0), 0);
        server.createContext("/", exchange -> {
            paths.add(exchange.getRequestURI().getPath());
            headers.add(exchange.getRequestHeaders());
            exchange.getResponseHeaders().add("Content-Type", "application/json");
            exchange.sendResponseHeaders(200, 2);
            exchange.getResponseBody().write("{}".getBytes());
            exchange.close();
        });
        server.start();
        url = "http://127.0.0.1:" + server.getAddress().getPort() + "/prefix";
    }

    @AfterEach
    void stopServer() {
        if (server != null) {
            server.stop(0);
        }
    }

    /** Where the wrapped client sends requests. */
    private static String resolved(FugleRestClient client) throws Exception {
        Field field = FugleRestClient.class.getDeclaredField("restClient");
        field.setAccessible(true);
        return ((RestClient) field.get(client)).baseUrl();
    }

    @ParameterizedTest
    @EnumSource(Kind.class)
    void requestsGoToTheBaseUrlWithEveryCredentialAndAfterItChanges(Kind kind) throws Exception {
        try (FugleRestClient client = kind.set(FugleRestClient.builder().baseUrl(url)).build()) {
            client.stock().intraday().getQuote("2330");
            client.setCredentials(Credentials.sdkToken("later"));
            client.stock().intraday().getQuote("2330");
        }
        assertEquals(List.of(QUOTE, QUOTE), paths);
        assertTrue(headers.get(0).getFirst(kind.header).endsWith("secret"));
        assertEquals("later", headers.get(1).getFirst("X-SDK-TOKEN"));
    }

    /** The builder has no TLS option; the generated client takes both. */
    @Test
    void theGeneratedClientTakesItWithTls() throws Exception {
        try (RestClient client = MarketdataUniffi.newRestClientWithOptions(
                new CredentialsRecord("k", null, null),
                new RestClientOptionsRecord(url, new TlsConfigRecord(null, true), null))) {
            client.stock().intraday().quoteSync("2330", null);
        }
        assertEquals(List.of(QUOTE), paths);
    }

    @ParameterizedTest
    @NullAndEmptySource
    void withoutOneTheDefaultStays(String baseUrl) throws Exception {
        try (FugleRestClient unset = FugleRestClient.builder().apiKey("k").build();
                FugleRestClient given = FugleRestClient.builder().apiKey("k").baseUrl(baseUrl).build()) {
            assertEquals("https://api.fugle.tw/marketdata/v1.0", resolved(unset));
            assertEquals(resolved(unset), resolved(given));
        }
    }

    @ParameterizedTest
    @ValueSource(strings = {"https://example.com/marketdata/v1.0", "https://example.com/v1.0/"})
    void aVersionSegmentIsConfigError(String baseUrl) {
        FugleException ex = assertThrows(
                FugleException.class, () -> FugleRestClient.builder().apiKey("k").baseUrl(baseUrl).build());
        assertEquals(Integer.valueOf(1004), ex.getCode());
        assertTrue(ex.getMessage().contains("must not include a version segment"), ex.getMessage());
    }
}
