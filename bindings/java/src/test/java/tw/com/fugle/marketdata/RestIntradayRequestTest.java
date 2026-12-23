package tw.com.fugle.marketdata;

import static org.junit.jupiter.api.Assertions.*;

import com.sun.net.httpserver.HttpServer;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.util.List;
import java.util.Set;
import java.util.TreeSet;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CompletionException;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.function.Function;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.Arguments;
import org.junit.jupiter.params.provider.MethodSource;
import tw.com.fugle.marketdata.FugleRestClient.FutOptIntradayClientWrapper;
import tw.com.fugle.marketdata.FugleRestClient.StockIntradayClientWrapper;
import tw.com.fugle.marketdata.generated.AfterHoursParams;
import tw.com.fugle.marketdata.generated.FutOptCandlesParams;
import tw.com.fugle.marketdata.generated.FutOptTickersParams;
import tw.com.fugle.marketdata.generated.FutOptTradesParams;
import tw.com.fugle.marketdata.generated.StockTickersParams;

/**
 * The path and query the intraday methods added in #501 send, against a
 * server on loopback.
 */
public class RestIntradayRequestTest {

    private static final String BODY = "{\"data\":[]}";

    private final List<String> requests = new CopyOnWriteArrayList<>();
    private HttpServer server;
    private FugleRestClient client;

    @BeforeEach
    void start() throws Exception {
        NativeLibrary.assumeAvailable();

        server = HttpServer.create(new InetSocketAddress(InetAddress.getLoopbackAddress(), 0), 0);
        server.createContext("/", exchange -> {
            String query = exchange.getRequestURI().getRawQuery();
            requests.add(exchange.getRequestURI().getPath() + (query == null ? "" : "?" + query));
            byte[] body = BODY.getBytes();
            exchange.getResponseHeaders().add("Content-Type", "application/json");
            exchange.sendResponseHeaders(200, body.length);
            exchange.getResponseBody().write(body);
            exchange.close();
        });
        server.start();
        client = FugleRestClient.builder()
                .apiKey("test-api-key")
                .baseUrl("http://127.0.0.1:" + server.getAddress().getPort())
                .build();
    }

    @AfterEach
    void stop() {
        if (client != null) {
            client.close();
        }
        if (server != null) {
            server.stop(0);
        }
    }

    private static Arguments stock(
            String expected,
            Function<StockIntradayClientWrapper, String> sync,
            Function<StockIntradayClientWrapper, CompletableFuture<String>> async) {
        Function<FugleRestClient, String> call = c -> sync.apply(c.stock().intraday());
        Function<FugleRestClient, CompletableFuture<String>> callAsync = c -> async.apply(c.stock().intraday());
        return Arguments.of("/v1.0/stock/intraday/" + expected, call, callAsync);
    }

    private static Arguments futopt(
            String expected,
            Function<FutOptIntradayClientWrapper, String> sync,
            Function<FutOptIntradayClientWrapper, CompletableFuture<String>> async) {
        Function<FugleRestClient, String> call = c -> sync.apply(c.futopt().intraday());
        Function<FugleRestClient, CompletableFuture<String>> callAsync = c -> async.apply(c.futopt().intraday());
        return Arguments.of("/v1.0/futopt/intraday/" + expected, call, callAsync);
    }

    static List<Arguments> requests() {
        StockTickersParams stockTickers = new StockTickersParams("TWSE", "TSE", "24", true, false, false, true);
        FutOptTickersParams tickers = new FutOptTickersParams("TAIFEX", true, "TXF", "I", false);
        FutOptCandlesParams candles = new FutOptCandlesParams(true, "5");
        FutOptTradesParams trades = new FutOptTradesParams(true, 10, 20, false);
        AfterHoursParams afterHours = new AfterHoursParams(true);
        return List.of(
                stock("tickers?type=EQUITY", c -> c.getTickers("EQUITY"), c -> c.getTickersAsync("EQUITY")),
                stock("tickers?type=EQUITY&exchange=TWSE&market=TSE&industry=24"
                                + "&isNormal=true&isAttention=false&isDisposition=false&isHalted=true",
                        c -> c.getTickers("EQUITY", stockTickers), c -> c.getTickersAsync("EQUITY", stockTickers)),
                futopt("tickers?type=FUTURE", c -> c.getTickers("F"), c -> c.getTickersAsync("F")),
                futopt("tickers?type=OPTION", c -> c.getTickers("O", null), c -> c.getTickersAsync("O", null)),
                futopt("tickers?type=FUTURE&exchange=TAIFEX&session=AFTERHOURS&product=TXF"
                                + "&contractType=I&isSpread=false",
                        c -> c.getTickers("F", tickers), c -> c.getTickersAsync("F", tickers)),
                futopt("candles/TXFA7", c -> c.getCandles("TXFA7"), c -> c.getCandlesAsync("TXFA7")),
                futopt("candles/TXFA7?session=afterhours&timeframe=5",
                        c -> c.getCandles("TXFA7", candles), c -> c.getCandlesAsync("TXFA7", candles)),
                futopt("trades/TXFA7", c -> c.getTrades("TXFA7"), c -> c.getTradesAsync("TXFA7")),
                futopt("trades/TXFA7?session=afterhours&offset=10&limit=20&isTrial=false",
                        c -> c.getTrades("TXFA7", trades), c -> c.getTradesAsync("TXFA7", trades)),
                futopt("volumes/TXFA7", c -> c.getVolumes("TXFA7"), c -> c.getVolumesAsync("TXFA7")),
                futopt("volumes/TXFA7?session=afterhours",
                        c -> c.getVolumes("TXFA7", afterHours), c -> c.getVolumesAsync("TXFA7", afterHours)));
    }

    @ParameterizedTest(name = "{0}")
    @MethodSource("requests")
    void sendsThePathAndQuery(
            String expected,
            Function<FugleRestClient, String> sync,
            Function<FugleRestClient, CompletableFuture<String>> async) {
        assertEquals(BODY, sync.apply(client));
        assertEquals(BODY, async.apply(client).join());

        assertEquals(2, requests.size(), requests.toString());
        for (String request : requests) {
            assertEquals(parts(expected), parts(request));
        }
    }

    /** An unknown futopt type is refused before a request is sent, as getProducts does. */
    @Test
    void anUnknownFutOptTypeIsConfigError() {
        FutOptIntradayClientWrapper intraday = client.futopt().intraday();

        FugleException sync = assertThrows(FugleException.class, () -> intraday.getTickers("X"));
        assertEquals(Integer.valueOf(1004), sync.getCode());

        CompletionException async = assertThrows(
                CompletionException.class, () -> intraday.getTickersAsync("X").join());
        assertEquals(Integer.valueOf(1004), assertInstanceOf(FugleException.class, async.getCause()).getCode());

        assertEquals(List.of(), requests);
    }

    /** The path and the query pairs, whatever the order of the pairs. */
    private static Set<String> parts(String request) {
        return new TreeSet<>(List.of(request.split("[?&]")));
    }
}
