package tw.com.fugle.marketdata;

import static org.junit.jupiter.api.Assertions.*;

import com.sun.net.httpserver.HttpServer;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.util.ArrayList;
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
import tw.com.fugle.marketdata.FugleRestClient.FutOptHistoricalClientWrapper;
import tw.com.fugle.marketdata.FugleRestClient.StockCorporateActionsClientWrapper;
import tw.com.fugle.marketdata.FugleRestClient.StockHistoricalClientWrapper;
import tw.com.fugle.marketdata.FugleRestClient.StockSnapshotClientWrapper;
import tw.com.fugle.marketdata.FugleRestClient.StockTechnicalClientWrapper;
import tw.com.fugle.marketdata.generated.CorporateActionsParams;
import tw.com.fugle.marketdata.generated.ErrorSourceKind;
import tw.com.fugle.marketdata.generated.FutOptDailyParams;
import tw.com.fugle.marketdata.generated.FutOptHistoricalCandlesParams;
import tw.com.fugle.marketdata.generated.MoversParams;
import tw.com.fugle.marketdata.generated.SnapshotParams;
import tw.com.fugle.marketdata.generated.StockHistoricalCandlesParams;
import tw.com.fugle.marketdata.generated.TechnicalParams;

/**
 * Every method of the clients wrapped in #506 (stock historical, snapshot,
 * technical and corporate actions, futopt historical), sync and async: the
 * path and query it sends, and the exception it fails with, against a server
 * on loopback.
 */
public class RestWrappedRequestTest {

    private static final String BODY = "{\"data\":[]}";

    private final List<String> requests = new CopyOnWriteArrayList<>();
    private volatile int status = 200;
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
            exchange.sendResponseHeaders(status, body.length);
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

    /** One call, in both forms, and the request it should send. */
    private record Call(
            String expected,
            Function<FugleRestClient, String> sync,
            Function<FugleRestClient, CompletableFuture<String>> async) {

        static <C> Call of(
                Function<FugleRestClient, C> group,
                String expected,
                Function<C, String> sync,
                Function<C, CompletableFuture<String>> async) {
            return new Call("/v1.0/" + expected, group.andThen(sync), group.andThen(async));
        }

        @Override
        public String toString() {
            return expected;
        }
    }

    private static final Function<FugleRestClient, StockHistoricalClientWrapper> HISTORICAL =
            c -> c.stock().historical();
    private static final Function<FugleRestClient, StockSnapshotClientWrapper> SNAPSHOT = c -> c.stock().snapshot();
    private static final Function<FugleRestClient, StockTechnicalClientWrapper> TECHNICAL =
            c -> c.stock().technical();
    private static final Function<FugleRestClient, StockCorporateActionsClientWrapper> CORPORATE_ACTIONS =
            c -> c.stock().corporateActions();
    private static final Function<FugleRestClient, FutOptHistoricalClientWrapper> FUTOPT_HISTORICAL =
            c -> c.futopt().historical();

    /** Every method without its params: the 15 endpoints. */
    static List<Call> withoutParams() {
        return List.of(
                Call.of(HISTORICAL, "stock/historical/candles/2330",
                        c -> c.getCandles("2330"), c -> c.getCandlesAsync("2330")),
                Call.of(HISTORICAL, "stock/historical/stats/2330",
                        c -> c.getStats("2330"), c -> c.getStatsAsync("2330")),
                Call.of(SNAPSHOT, "stock/snapshot/quotes/TSE",
                        c -> c.getQuotes("TSE"), c -> c.getQuotesAsync("TSE")),
                Call.of(SNAPSHOT, "stock/snapshot/movers/TSE?direction=up&change=percent",
                        c -> c.getMovers("TSE", "up", "percent"), c -> c.getMoversAsync("TSE", "up", "percent")),
                Call.of(SNAPSHOT, "stock/snapshot/actives/OTC?trade=volume",
                        c -> c.getActives("OTC", "volume"), c -> c.getActivesAsync("OTC", "volume")),
                Call.of(TECHNICAL, "stock/technical/sma/2330?period=5",
                        c -> c.getSma("2330", 5), c -> c.getSmaAsync("2330", 5)),
                Call.of(TECHNICAL, "stock/technical/rsi/2330?period=6",
                        c -> c.getRsi("2330", 6), c -> c.getRsiAsync("2330", 6)),
                Call.of(TECHNICAL, "stock/technical/kdj/2330?rPeriod=9&kPeriod=3&dPeriod=4",
                        c -> c.getKdj("2330", 9, 3, 4), c -> c.getKdjAsync("2330", 9, 3, 4)),
                Call.of(TECHNICAL, "stock/technical/macd/2330?fast=12&slow=26&signal=9",
                        c -> c.getMacd("2330", 12, 26, 9), c -> c.getMacdAsync("2330", 12, 26, 9)),
                Call.of(TECHNICAL, "stock/technical/bb/2330?period=20",
                        c -> c.getBb("2330", 20), c -> c.getBbAsync("2330", 20)),
                Call.of(CORPORATE_ACTIONS, "stock/corporate-actions/capital-changes",
                        c -> c.getCapitalChanges(), c -> c.getCapitalChangesAsync()),
                Call.of(CORPORATE_ACTIONS, "stock/corporate-actions/dividends",
                        c -> c.getDividends(), c -> c.getDividendsAsync()),
                Call.of(CORPORATE_ACTIONS, "stock/corporate-actions/listing-applicants",
                        c -> c.getListingApplicants(), c -> c.getListingApplicantsAsync()),
                Call.of(FUTOPT_HISTORICAL, "futopt/historical/candles/TXF",
                        c -> c.getCandles("TXF"), c -> c.getCandlesAsync("TXF")),
                Call.of(FUTOPT_HISTORICAL, "futopt/historical/daily/TXF",
                        c -> c.getDaily("TXF"), c -> c.getDailyAsync("TXF")));
    }

    /** The methods that take params, with every field set. */
    static List<Call> withParams() {
        StockHistoricalCandlesParams candles = new StockHistoricalCandlesParams(
                "2026-01-02", "2026-02-03", "D", "open,close", "asc", true);
        SnapshotParams snapshot = new SnapshotParams("COMMONSTOCK");
        MoversParams movers = new MoversParams("ALLBUT0999", 1.5, 2.5, 9.5, 8.5, 3.5);
        TechnicalParams technical = new TechnicalParams("2026-01-02", "2026-02-03", "W");
        CorporateActionsParams changes = new CorporateActionsParams("2026-01-02", "2026-02-03", null, "desc");
        CorporateActionsParams actions = new CorporateActionsParams("2026-01-02", "2026-02-03", "TWSE", "desc");
        FutOptHistoricalCandlesParams futoptCandles = new FutOptHistoricalCandlesParams(
                "2026-01-02", "2026-02-03", "202603", "open,close", "D", "asc", 20000.5, "CALL", true);
        FutOptDailyParams daily = new FutOptDailyParams("2026-01-02", true, "202603");
        String range = "from=2026-01-02&to=2026-02-03";
        String dates = "start_date=2026-01-02&end_date=2026-02-03";
        return List.of(
                Call.of(HISTORICAL, "stock/historical/candles/2330?" + range
                                + "&timeframe=D&fields=open,close&sort=asc&adjusted=true",
                        c -> c.getCandles("2330", candles), c -> c.getCandlesAsync("2330", candles)),
                Call.of(SNAPSHOT, "stock/snapshot/quotes/TSE?type=COMMONSTOCK",
                        c -> c.getQuotes("TSE", snapshot), c -> c.getQuotesAsync("TSE", snapshot)),
                Call.of(SNAPSHOT, "stock/snapshot/movers/TSE?direction=down&change=value"
                                + "&type=ALLBUT0999&gt=1.5&gte=2.5&lt=9.5&lte=8.5&eq=3.5",
                        c -> c.getMovers("TSE", "down", "value", movers),
                        c -> c.getMoversAsync("TSE", "down", "value", movers)),
                Call.of(SNAPSHOT, "stock/snapshot/actives/OTC?trade=value&type=COMMONSTOCK",
                        c -> c.getActives("OTC", "value", snapshot),
                        c -> c.getActivesAsync("OTC", "value", snapshot)),
                Call.of(TECHNICAL, "stock/technical/sma/2330?period=5&timeframe=W&" + range,
                        c -> c.getSma("2330", 5, technical), c -> c.getSmaAsync("2330", 5, technical)),
                Call.of(TECHNICAL, "stock/technical/rsi/2330?period=6&timeframe=W&" + range,
                        c -> c.getRsi("2330", 6, technical), c -> c.getRsiAsync("2330", 6, technical)),
                Call.of(TECHNICAL, "stock/technical/kdj/2330?rPeriod=9&kPeriod=3&dPeriod=4&timeframe=W&" + range,
                        c -> c.getKdj("2330", 9, 3, 4, technical), c -> c.getKdjAsync("2330", 9, 3, 4, technical)),
                Call.of(TECHNICAL, "stock/technical/macd/2330?fast=12&slow=26&signal=9&timeframe=W&" + range,
                        c -> c.getMacd("2330", 12, 26, 9, technical),
                        c -> c.getMacdAsync("2330", 12, 26, 9, technical)),
                Call.of(TECHNICAL, "stock/technical/bb/2330?period=20&timeframe=W&" + range,
                        c -> c.getBb("2330", 20, technical), c -> c.getBbAsync("2330", 20, technical)),
                Call.of(CORPORATE_ACTIONS, "stock/corporate-actions/capital-changes?sort=desc&" + dates,
                        c -> c.getCapitalChanges(changes), c -> c.getCapitalChangesAsync(changes)),
                Call.of(CORPORATE_ACTIONS, "stock/corporate-actions/dividends?exchange=TWSE&sort=desc&" + dates,
                        c -> c.getDividends(actions), c -> c.getDividendsAsync(actions)),
                Call.of(CORPORATE_ACTIONS,
                        "stock/corporate-actions/listing-applicants?exchange=TWSE&sort=desc&" + dates,
                        c -> c.getListingApplicants(actions), c -> c.getListingApplicantsAsync(actions)),
                Call.of(FUTOPT_HISTORICAL, "futopt/historical/candles/TXF?" + range + "&contractMonth=202603"
                                + "&fields=open,close&timeframe=D&sort=asc&strikePrice=20000.5&callPut=CALL"
                                + "&session=afterhours",
                        c -> c.getCandles("TXF", futoptCandles), c -> c.getCandlesAsync("TXF", futoptCandles)),
                Call.of(FUTOPT_HISTORICAL,
                        "futopt/historical/daily/TXF?date=2026-01-02&session=afterhours&contractMonth=202603",
                        c -> c.getDaily("TXF", daily), c -> c.getDailyAsync("TXF", daily)));
    }

    /** Null params are the overload without them. */
    static List<Call> nullParams() {
        return List.of(
                Call.of(HISTORICAL, "stock/historical/candles/2330",
                        c -> c.getCandles("2330", null), c -> c.getCandlesAsync("2330", null)),
                Call.of(CORPORATE_ACTIONS, "stock/corporate-actions/dividends",
                        c -> c.getDividends(null), c -> c.getDividendsAsync(null)));
    }

    static List<Call> calls() {
        List<Call> calls = new ArrayList<>(withoutParams());
        calls.addAll(withParams());
        calls.addAll(nullParams());
        return calls;
    }

    @ParameterizedTest(name = "{0}")
    @MethodSource("calls")
    void sendsThePathAndQuery(Call call) {
        assertEquals(BODY, call.sync().apply(client));
        assertEquals(BODY, call.async().apply(client).join());

        assertEquals(2, requests.size(), requests.toString());
        for (String request : requests) {
            assertEquals(parts(call.expected()), parts(request));
        }
    }

    static List<Arguments> failures() {
        List<Arguments> failures = new ArrayList<>();
        for (Call call : withoutParams()) {
            failures.add(Arguments.of(call, 401, AuthException.class, 2002));
            failures.add(Arguments.of(call, 429, RateLimitException.class, 2003));
            failures.add(Arguments.of(call, 404, ApiException.class, 2003));
        }
        return failures;
    }

    @ParameterizedTest(name = "{1} {0}")
    @MethodSource("failures")
    void anHttpErrorIsAFugleException(Call call, int status, Class<? extends FugleException> type, int code) {
        this.status = status;

        FugleException sync = assertThrows(FugleException.class, () -> call.sync().apply(client));
        CompletionException async =
                assertThrows(CompletionException.class, () -> call.async().apply(client).join());

        for (Throwable error : List.of(sync, async.getCause())) {
            assertEquals(type, error.getClass());
            assertEquals(Integer.valueOf(status), ((FugleException) error).getStatus());
            assertEquals(Integer.valueOf(code), ((FugleException) error).getCode());
        }
    }

    /** capital-changes has no exchange: refused before a request is sent. */
    @Test
    void capitalChangesWithExchangeIsInvalidParameter() {
        CorporateActionsParams params = new CorporateActionsParams(null, null, "TWSE", null);
        StockCorporateActionsClientWrapper actions = client.stock().corporateActions();

        FugleException sync = assertThrows(FugleException.class, () -> actions.getCapitalChanges(params));
        assertEquals(Integer.valueOf(1005), sync.getCode());

        CompletionException async = assertThrows(
                CompletionException.class, () -> actions.getCapitalChangesAsync(params).join());
        assertEquals(Integer.valueOf(1005), assertInstanceOf(FugleException.class, async.getCause()).getCode());

        assertEquals(List.of(), requests);
    }

    private static Arguments nullPeriod(
            String parameter,
            Function<StockTechnicalClientWrapper, String> sync,
            Function<StockTechnicalClientWrapper, CompletableFuture<String>> async) {
        return Arguments.of(parameter, sync, async);
    }

    /** Every period of every indicator, null in turn, with and without params. */
    static List<Arguments> nullPeriods() {
        TechnicalParams params = new TechnicalParams(null, null, "D");
        return List.of(
                nullPeriod("period", c -> c.getSma("2330", null), c -> c.getSmaAsync("2330", null)),
                nullPeriod("period", c -> c.getSma("2330", null, params), c -> c.getSmaAsync("2330", null, params)),
                nullPeriod("period", c -> c.getRsi("2330", null), c -> c.getRsiAsync("2330", null)),
                nullPeriod("period", c -> c.getBb("2330", null), c -> c.getBbAsync("2330", null)),
                nullPeriod("rPeriod", c -> c.getKdj("2330", null, 3, 3), c -> c.getKdjAsync("2330", null, 3, 3)),
                nullPeriod("kPeriod", c -> c.getKdj("2330", 9, null, 3), c -> c.getKdjAsync("2330", 9, null, 3)),
                nullPeriod("dPeriod", c -> c.getKdj("2330", 9, 3, null), c -> c.getKdjAsync("2330", 9, 3, null)),
                nullPeriod("fast", c -> c.getMacd("2330", null, 26, 9), c -> c.getMacdAsync("2330", null, 26, 9)),
                nullPeriod("slow", c -> c.getMacd("2330", 12, null, 9), c -> c.getMacdAsync("2330", 12, null, 9)),
                nullPeriod("signal", c -> c.getMacd("2330", 12, 26, null), c -> c.getMacdAsync("2330", 12, 26, null)));
    }

    /**
     * The generated client sends a null period as 0. The wrapper refuses it
     * before a request is sent; the async form reports it through the future,
     * wrapped like any other failure.
     */
    @ParameterizedTest(name = "{0}")
    @MethodSource("nullPeriods")
    void aNullPeriodIsInvalidParameter(
            String parameter,
            Function<StockTechnicalClientWrapper, String> sync,
            Function<StockTechnicalClientWrapper, CompletableFuture<String>> async) {
        StockTechnicalClientWrapper technical = client.stock().technical();

        FugleException thrown = assertThrows(FugleException.class, () -> sync.apply(technical));
        Throwable failure = async.apply(technical).handle((json, e) -> e).join();
        assertInstanceOf(CompletionException.class, failure);

        for (Throwable error : List.of(thrown, failure.getCause())) {
            assertEquals(ApiException.class, error.getClass());
            assertEquals(Integer.valueOf(1005), ((FugleException) error).getCode());
            assertEquals(ErrorSourceKind.CLIENT, ((FugleException) error).getSourceKind());
            assertEquals("Invalid parameter '" + parameter + "': must not be null", error.getMessage());
        }
        assertEquals(List.of(), requests);
    }

    /** The path and the query pairs, whatever the order of the pairs. */
    private static Set<String> parts(String request) {
        return new TreeSet<>(List.of(request.replace("%2C", ",").split("[?&]")));
    }
}
