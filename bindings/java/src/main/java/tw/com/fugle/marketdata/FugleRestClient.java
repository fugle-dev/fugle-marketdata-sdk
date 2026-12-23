package tw.com.fugle.marketdata;

import tw.com.fugle.marketdata.generated.*;

import java.time.Duration;
import java.util.Collections;
import java.util.concurrent.CompletableFuture;

/**
 * Main entry point for the Fugle MarketData SDK.
 *
 * Use the builder pattern to create a client with your preferred authentication method:
 * <pre>{@code
 * FugleRestClient client = FugleRestClient.builder()
 *     .apiKey("YOUR_API_KEY")
 *     .build();
 *
 * // REST methods return the server's JSON response verbatim; decode it
 * // with whatever JSON library you already use.
 * String json = client.stock().intraday().getQuote("2330");
 *
 * // Async method - returns CompletableFuture
 * CompletableFuture<String> future = client.stock().intraday().getQuoteAsync("2330");
 * }</pre>
 */
public class FugleRestClient implements AutoCloseable {

    private final RestClient restClient;
    private final StockClientWrapper stockClient;
    private final FutOptClientWrapper futOptClient;

    private FugleRestClient(RestClient restClient) {
        this.restClient = restClient;
        this.stockClient = new StockClientWrapper(restClient.stock());
        this.futOptClient = new FutOptClientWrapper(restClient.futopt());
    }

    /**
     * Get the stock market data client.
     */
    public StockClientWrapper stock() {
        return stockClient;
    }

    /**
     * Get the futures and options market data client.
     */
    public FutOptClientWrapper futopt() {
        return futOptClient;
    }

    /**
     * Get the futures and options market data client (alias for futopt()).
     */
    public FutOptClientWrapper futOpt() {
        return futOptClient;
    }

    /**
     * Replace the credential later requests send, with any of the three kinds.
     * The clients already taken from this one ({@link #stock()},
     * {@code stock().intraday()}, ...) send it too; a request already sent
     * keeps the credential it was sent with.
     *
     * <pre>{@code
     * client.setCredentials(Credentials.sdkToken(newToken));
     * }</pre>
     *
     * @param credentials the credential, e.g. {@code Credentials.sdkToken(newToken)}
     * @throws NullPointerException if credentials is null
     * @throws FugleException code 1004 if the credential is blank or cannot
     *         be sent in an HTTP header; the current credential is then kept
     */
    public void setCredentials(Credentials credentials) {
        java.util.Objects.requireNonNull(credentials, "credentials");
        try {
            restClient.setCredentials(credentials.toRecord());
        } catch (Exception e) {
            throw FugleException.unwrap(e);
        }
    }

    @Override
    public void close() {
        restClient.close();
    }

    /**
     * Create a new builder for constructing a FugleRestClient.
     */
    public static Builder builder() {
        return new Builder();
    }

    /**
     * Builder for creating FugleRestClient instances.
     *
     * Supports three authentication methods:
     * - API Key (most common)
     * - Bearer Token (OAuth)
     * - SDK Token (legacy)
     */
    public static class Builder {
        private String apiKey;
        private String bearerToken;
        private String sdkToken;
        private String baseUrl;
        private Duration requestTimeout;

        private Builder() {}

        /**
         * Set API key for authentication.
         */
        public Builder apiKey(String apiKey) {
            this.apiKey = apiKey;
            return this;
        }

        /**
         * Set bearer token for OAuth authentication.
         */
        public Builder bearerToken(String bearerToken) {
            this.bearerToken = bearerToken;
            return this;
        }

        /**
         * Set SDK token for legacy authentication.
         */
        public Builder sdkToken(String sdkToken) {
            this.sdkToken = sdkToken;
            return this;
        }

        /**
         * Set custom base URL for API endpoint: the host and path prefix,
         * without a version segment, which the SDK appends.
         *
         * @param baseUrl Custom base URL (e.g., "https://custom.example.com");
         *     null or empty for the default. One that includes the version
         *     (".../v1.0") makes {@link #build()} throw code 1004
         * @return This builder for chaining
         */
        public Builder baseUrl(String baseUrl) {
            this.baseUrl = baseUrl;
            return this;
        }

        /**
         * Set how long a request may take in all (default: 30 seconds): from
         * the call to the last byte of the response, with the host name
         * lookup, a proxy, redirects and the automatic resend. A request that
         * takes longer fails with code 3001.
         *
         * @param requestTimeout at least one millisecond, otherwise
         *     {@link #build()} throws code 1004; null for the default
         * @return This builder for chaining
         */
        public Builder requestTimeout(Duration requestTimeout) {
            this.requestTimeout = requestTimeout;
            return this;
        }

        /**
         * Build the FugleRestClient.
         *
         * @throws FugleException with code 1004 if not exactly one non-empty
         *     authentication method is provided (empty or whitespace-only values
         *     count as not provided), if the base URL includes a version
         *     segment, if the request timeout is below one millisecond, or if
         *     client creation fails
         */
        public FugleRestClient build() {
            try {
                // Core requires exactly one non-blank credential (ConfigError,
                // code 1004).
                RestClient restClient = MarketdataUniffi.newRestClientWithOptions(
                    new CredentialsRecord(apiKey, bearerToken, sdkToken),
                    new RestClientOptionsRecord(baseUrl, null, requestTimeoutMs()));

                return new FugleRestClient(restClient);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /** The timeout as core takes it, checked here to report the one given. */
        private Long requestTimeoutMs() throws MarketDataException {
            if (requestTimeout == null) {
                return null;
            }
            if (requestTimeout.compareTo(Duration.ofMillis(1)) < 0) {
                String message = "requestTimeout must be at least 1 ms (got " + requestTimeout + ")";
                throw new MarketDataException.ConfigException(message, new ErrorInfo(
                        1004, ErrorSourceKind.CLIENT, "Configuration error: " + message,
                        null, null, null, Collections.emptyMap()));
            }
            try {
                return requestTimeout.toMillis();
            } catch (ArithmeticException tooLong) {
                return Long.MAX_VALUE;
            }
        }
    }

    /**
     * Wrapper for stock market data client providing idiomatic Java API.
     */
    public static class StockClientWrapper {
        private final StockIntradayClientWrapper intradayClient;
        private final StockHistoricalClientWrapper historicalClient;
        private final StockSnapshotClientWrapper snapshotClient;
        private final StockTechnicalClientWrapper technicalClient;
        private final StockCorporateActionsClientWrapper corporateActionsClient;
        private final StockOwnershipClientWrapper ownershipClient;

        private StockClientWrapper(StockClient stockClient) {
            this.intradayClient = new StockIntradayClientWrapper(stockClient.intraday());
            this.historicalClient = new StockHistoricalClientWrapper(stockClient.historical());
            this.snapshotClient = new StockSnapshotClientWrapper(stockClient.snapshot());
            this.technicalClient = new StockTechnicalClientWrapper(stockClient.technical());
            this.corporateActionsClient = new StockCorporateActionsClientWrapper(stockClient.corporateActions());
            this.ownershipClient = new StockOwnershipClientWrapper(stockClient.ownership());
        }

        /**
         * Get the intraday (real-time) data client.
         */
        public StockIntradayClientWrapper intraday() {
            return intradayClient;
        }

        /**
         * Get the historical data client.
         */
        public StockHistoricalClientWrapper historical() {
            return historicalClient;
        }

        /**
         * Get the snapshot (market-wide) data client.
         */
        public StockSnapshotClientWrapper snapshot() {
            return snapshotClient;
        }

        /**
         * Get the technical indicators client.
         */
        public StockTechnicalClientWrapper technical() {
            return technicalClient;
        }

        /**
         * Get the corporate actions client.
         */
        public StockCorporateActionsClientWrapper corporateActions() {
            return corporateActionsClient;
        }

        /**
         * Get the ownership (ETF holdings, institutional trades, director holdings, TDCC distribution) client.
         */
        public StockOwnershipClientWrapper ownership() {
            return ownershipClient;
        }
    }

    /**
     * Wrapper for futures/options market data client providing idiomatic Java API.
     */
    public static class FutOptClientWrapper {
        private final FutOptIntradayClientWrapper intradayClient;
        private final FutOptHistoricalClientWrapper historicalClient;

        private FutOptClientWrapper(FutOptClient futOptClient) {
            this.intradayClient = new FutOptIntradayClientWrapper(futOptClient.intraday());
            this.historicalClient = new FutOptHistoricalClientWrapper(futOptClient.historical());
        }

        /**
         * Get the intraday (real-time) data client.
         */
        public FutOptIntradayClientWrapper intraday() {
            return intradayClient;
        }

        /**
         * Get the historical data client.
         */
        public FutOptHistoricalClientWrapper historical() {
            return historicalClient;
        }
    }

    /**
     * Wrapper for stock intraday client with dual sync/async methods.
     */
    public static class StockIntradayClientWrapper {
        private final StockIntradayClient client;

        private StockIntradayClientWrapper(StockIntradayClient client) {
            this.client = client;
        }

        // Async methods (getXxxAsync returns CompletableFuture)

        /**
         * Get quote for a symbol (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getQuoteAsync(String symbol) {
            return getQuoteAsync(symbol, null);
        }

        /**
         * Get quote for a symbol (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param params Query parameters (odd-lot filter), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getQuoteAsync(String symbol, OddLotParams params) {
            return client.getQuote(symbol, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get ticker info for a symbol (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getTickerAsync(String symbol) {
            return getTickerAsync(symbol, null);
        }

        /**
         * Get ticker info for a symbol (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param params Query parameters (odd-lot filter), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getTickerAsync(String symbol, OddLotParams params) {
            return client.getTicker(symbol, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get trade history for a symbol (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getTradesAsync(String symbol) {
            return getTradesAsync(symbol, null);
        }

        /**
         * Get trade history for a symbol (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param params Query parameters (odd-lot, offset, limit, sort, isTrial), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getTradesAsync(String symbol, StockTradesParams params) {
            return client.getTrades(symbol, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get volume breakdown for a symbol (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getVolumesAsync(String symbol) {
            return getVolumesAsync(symbol, null);
        }

        /**
         * Get volume breakdown for a symbol (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param params Query parameters (odd-lot filter), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getVolumesAsync(String symbol, OddLotParams params) {
            return client.getVolumes(symbol, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get candlestick data for a symbol (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getCandlesAsync(String symbol) {
            return getCandlesAsync(symbol, null);
        }

        /**
         * Get candlestick data for a symbol (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param params Query parameters (timeframe: "1", "3", "5", "10", "15", "30", "60" minutes;
         *     odd-lot filter; sort), or null for the server default (1-minute candles)
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getCandlesAsync(String symbol, StockCandlesParams params) {
            return client.getCandles(symbol, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get the list of stocks or indices (async).
         *
         * @param type Security type (e.g., "EQUITY", "INDEX")
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getTickersAsync(String type) {
            return getTickersAsync(type, null);
        }

        /**
         * Get the list of stocks or indices (async).
         *
         * @param type Security type (e.g., "EQUITY", "INDEX")
         * @param params Query parameters (exchange, market, industry; isNormal, isAttention,
         *     isDisposition, isHalted), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getTickersAsync(String type, StockTickersParams params) {
            return client.getTickers(type, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        // Sync methods (block and return result directly)

        /**
         * Get quote for a symbol (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getQuote(String symbol) {
            return getQuote(symbol, null);
        }

        /**
         * Get quote for a symbol (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param params Query parameters (odd-lot filter), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getQuote(String symbol, OddLotParams params) {
            try {
                return client.quoteSync(symbol, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get ticker info for a symbol (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getTicker(String symbol) {
            return getTicker(symbol, null);
        }

        /**
         * Get ticker info for a symbol (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param params Query parameters (odd-lot filter), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getTicker(String symbol, OddLotParams params) {
            try {
                return client.tickerSync(symbol, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get trade history for a symbol (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getTrades(String symbol) {
            return getTrades(symbol, null);
        }

        /**
         * Get trade history for a symbol (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param params Query parameters (odd-lot, offset, limit, sort, isTrial), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getTrades(String symbol, StockTradesParams params) {
            try {
                return client.tradesSync(symbol, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get volume breakdown for a symbol (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getVolumes(String symbol) {
            return getVolumes(symbol, null);
        }

        /**
         * Get volume breakdown for a symbol (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param params Query parameters (odd-lot filter), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getVolumes(String symbol, OddLotParams params) {
            try {
                return client.volumesSync(symbol, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get candlestick data for a symbol (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getCandles(String symbol) {
            return getCandles(symbol, null);
        }

        /**
         * Get candlestick data for a symbol (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param params Query parameters (timeframe: "1", "3", "5", "10", "15", "30", "60" minutes;
         *     odd-lot filter; sort), or null for the server default (1-minute candles)
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getCandles(String symbol, StockCandlesParams params) {
            try {
                return client.candlesSync(symbol, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get the list of stocks or indices (sync/blocking).
         *
         * @param type Security type (e.g., "EQUITY", "INDEX")
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getTickers(String type) {
            return getTickers(type, null);
        }

        /**
         * Get the list of stocks or indices (sync/blocking).
         *
         * @param type Security type (e.g., "EQUITY", "INDEX")
         * @param params Query parameters (exchange, market, industry; isNormal, isAttention,
         *     isDisposition, isHalted), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getTickers(String type, StockTickersParams params) {
            try {
                return client.tickersSync(type, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }
    }

    /**
     * Wrapper for stock historical client with dual sync/async methods.
     */
    public static class StockHistoricalClientWrapper {
        private final StockHistoricalClient client;

        private StockHistoricalClientWrapper(StockHistoricalClient client) {
            this.client = client;
        }

        // Async methods

        /**
         * Get historical candlestick data for a symbol (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getCandlesAsync(String symbol) {
            return getCandlesAsync(symbol, null);
        }

        /**
         * Get historical candlestick data for a symbol (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param params Query parameters (from, to, timeframe, fields, sort, adjusted), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getCandlesAsync(String symbol, StockHistoricalCandlesParams params) {
            return client.getCandles(symbol, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get summary statistics for a symbol, such as the 52-week high and low (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getStatsAsync(String symbol) {
            return client.getStats(symbol)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        // Sync methods

        /**
         * Get historical candlestick data for a symbol (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getCandles(String symbol) {
            return getCandles(symbol, null);
        }

        /**
         * Get historical candlestick data for a symbol (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param params Query parameters (from, to, timeframe, fields, sort, adjusted), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getCandles(String symbol, StockHistoricalCandlesParams params) {
            try {
                return client.candlesSync(symbol, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get summary statistics for a symbol, such as the 52-week high and low (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getStats(String symbol) {
            try {
                return client.statsSync(symbol);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }
    }

    /**
     * Wrapper for stock snapshot (market-wide) client with dual sync/async methods.
     */
    public static class StockSnapshotClientWrapper {
        private final StockSnapshotClient client;

        private StockSnapshotClientWrapper(StockSnapshotClient client) {
            this.client = client;
        }

        // Async methods

        /**
         * Get the latest quotes of a whole market (async).
         *
         * @param market Market: "TSE", "OTC", "ESB" or "TIB"
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getQuotesAsync(String market) {
            return getQuotesAsync(market, null);
        }

        /**
         * Get the latest quotes of a whole market (async).
         *
         * @param market Market: "TSE", "OTC", "ESB" or "TIB"
         * @param params Query parameters (typeFilter: "ALLBUT0999" or "COMMONSTOCK"), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getQuotesAsync(String market, SnapshotParams params) {
            return client.getQuotes(market, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get the stocks of a market that rose or fell the most (async).
         *
         * @param market Market: "TSE", "OTC", "ESB" or "TIB"
         * @param direction "up" for gainers, "down" for losers
         * @param change Rank by "percent" or "value"
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getMoversAsync(String market, String direction, String change) {
            return getMoversAsync(market, direction, change, null);
        }

        /**
         * Get the stocks of a market that rose or fell the most (async).
         *
         * @param market Market: "TSE", "OTC", "ESB" or "TIB"
         * @param direction "up" for gainers, "down" for losers
         * @param change Rank by "percent" or "value"
         * @param params Query parameters (typeFilter, gt, gte, lt, lte, eq), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getMoversAsync(
                String market, String direction, String change, MoversParams params) {
            return client.getMovers(market, direction, change, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get the most actively traded stocks of a market (async).
         *
         * @param market Market: "TSE", "OTC", "ESB" or "TIB"
         * @param trade Rank by "volume" or "value"
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getActivesAsync(String market, String trade) {
            return getActivesAsync(market, trade, null);
        }

        /**
         * Get the most actively traded stocks of a market (async).
         *
         * @param market Market: "TSE", "OTC", "ESB" or "TIB"
         * @param trade Rank by "volume" or "value"
         * @param params Query parameters (typeFilter: "ALLBUT0999" or "COMMONSTOCK"), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getActivesAsync(String market, String trade, SnapshotParams params) {
            return client.getActives(market, trade, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        // Sync methods

        /**
         * Get the latest quotes of a whole market (sync/blocking).
         *
         * @param market Market: "TSE", "OTC", "ESB" or "TIB"
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getQuotes(String market) {
            return getQuotes(market, null);
        }

        /**
         * Get the latest quotes of a whole market (sync/blocking).
         *
         * @param market Market: "TSE", "OTC", "ESB" or "TIB"
         * @param params Query parameters (typeFilter: "ALLBUT0999" or "COMMONSTOCK"), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getQuotes(String market, SnapshotParams params) {
            try {
                return client.quotesSync(market, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get the stocks of a market that rose or fell the most (sync/blocking).
         *
         * @param market Market: "TSE", "OTC", "ESB" or "TIB"
         * @param direction "up" for gainers, "down" for losers
         * @param change Rank by "percent" or "value"
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getMovers(String market, String direction, String change) {
            return getMovers(market, direction, change, null);
        }

        /**
         * Get the stocks of a market that rose or fell the most (sync/blocking).
         *
         * @param market Market: "TSE", "OTC", "ESB" or "TIB"
         * @param direction "up" for gainers, "down" for losers
         * @param change Rank by "percent" or "value"
         * @param params Query parameters (typeFilter, gt, gte, lt, lte, eq), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getMovers(String market, String direction, String change, MoversParams params) {
            try {
                return client.moversSync(market, direction, change, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get the most actively traded stocks of a market (sync/blocking).
         *
         * @param market Market: "TSE", "OTC", "ESB" or "TIB"
         * @param trade Rank by "volume" or "value"
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getActives(String market, String trade) {
            return getActives(market, trade, null);
        }

        /**
         * Get the most actively traded stocks of a market (sync/blocking).
         *
         * @param market Market: "TSE", "OTC", "ESB" or "TIB"
         * @param trade Rank by "volume" or "value"
         * @param params Query parameters (typeFilter: "ALLBUT0999" or "COMMONSTOCK"), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getActives(String market, String trade, SnapshotParams params) {
            try {
                return client.activesSync(market, trade, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }
    }

    /**
     * Wrapper for stock technical indicators client with dual sync/async methods.
     *
     * <p>The periods are required. A null one is a {@link FugleException} with
     * code 1005 that names the parameter, and no request is sent; the async
     * methods report it through the future.
     */
    public static class StockTechnicalClientWrapper {
        private final StockTechnicalClient client;

        private StockTechnicalClientWrapper(StockTechnicalClient client) {
            this.client = client;
        }

        /** The period, or error 1005 when it is null, which the generated client would send as 0. */
        private static Integer required(String name, Integer period) throws MarketDataException {
            if (period == null) {
                String message = "Invalid parameter '" + name + "': must not be null";
                throw new MarketDataException.ApiException(message, new ErrorInfo(
                        1005, ErrorSourceKind.CLIENT, message,
                        null, null, null, Collections.emptyMap()));
            }
            return period;
        }

        private interface AsyncCall {
            CompletableFuture<String> start() throws MarketDataException;
        }

        /** Starts the call; a null period fails the future, as an error in the call does. */
        private static CompletableFuture<String> start(AsyncCall call) {
            CompletableFuture<String> future;
            try {
                future = call.start();
            } catch (MarketDataException e) {
                future = CompletableFuture.failedFuture(e);
            }
            return future.exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        // Async methods

        /**
         * Get the simple moving average (SMA) (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param period Number of candles per value; null is error 1005
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getSmaAsync(String symbol, Integer period) {
            return getSmaAsync(symbol, period, null);
        }

        /**
         * Get the simple moving average (SMA) (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param period Number of candles per value; null is error 1005
         * @param params Query parameters (from, to, timeframe), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getSmaAsync(String symbol, Integer period, TechnicalParams params) {
            return start(() -> client.getSma(symbol, required("period", period), params));
        }

        /**
         * Get the relative strength index (RSI) (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param period Number of candles per value; null is error 1005
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getRsiAsync(String symbol, Integer period) {
            return getRsiAsync(symbol, period, null);
        }

        /**
         * Get the relative strength index (RSI) (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param period Number of candles per value; null is error 1005
         * @param params Query parameters (from, to, timeframe), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getRsiAsync(String symbol, Integer period, TechnicalParams params) {
            return start(() -> client.getRsi(symbol, required("period", period), params));
        }

        /**
         * Get the stochastic oscillator (KDJ) (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param rPeriod RSV period; null is error 1005
         * @param kPeriod K smoothing period; null is error 1005
         * @param dPeriod D smoothing period; null is error 1005
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getKdjAsync(String symbol, Integer rPeriod, Integer kPeriod, Integer dPeriod) {
            return getKdjAsync(symbol, rPeriod, kPeriod, dPeriod, null);
        }

        /**
         * Get the stochastic oscillator (KDJ) (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param rPeriod RSV period; null is error 1005
         * @param kPeriod K smoothing period; null is error 1005
         * @param dPeriod D smoothing period; null is error 1005
         * @param params Query parameters (from, to, timeframe), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getKdjAsync(
                String symbol, Integer rPeriod, Integer kPeriod, Integer dPeriod, TechnicalParams params) {
            return start(() -> client.getKdj(
                symbol, required("rPeriod", rPeriod), required("kPeriod", kPeriod), required("dPeriod", dPeriod),
                params));
        }

        /**
         * Get the moving average convergence divergence (MACD) (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param fast Fast EMA period; null is error 1005
         * @param slow Slow EMA period; null is error 1005
         * @param signal Signal line period; null is error 1005
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getMacdAsync(String symbol, Integer fast, Integer slow, Integer signal) {
            return getMacdAsync(symbol, fast, slow, signal, null);
        }

        /**
         * Get the moving average convergence divergence (MACD) (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param fast Fast EMA period; null is error 1005
         * @param slow Slow EMA period; null is error 1005
         * @param signal Signal line period; null is error 1005
         * @param params Query parameters (from, to, timeframe), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getMacdAsync(
                String symbol, Integer fast, Integer slow, Integer signal, TechnicalParams params) {
            return start(() -> client.getMacd(
                symbol, required("fast", fast), required("slow", slow), required("signal", signal),
                params));
        }

        /**
         * Get the Bollinger Bands (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param period Number of candles per value; null is error 1005
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getBbAsync(String symbol, Integer period) {
            return getBbAsync(symbol, period, null);
        }

        /**
         * Get the Bollinger Bands (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param period Number of candles per value; null is error 1005
         * @param params Query parameters (from, to, timeframe), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getBbAsync(String symbol, Integer period, TechnicalParams params) {
            return start(() -> client.getBb(symbol, required("period", period), params));
        }

        // Sync methods

        /**
         * Get the simple moving average (SMA) (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param period Number of candles per value; null is error 1005
         * @return the response body as JSON
         * @throws FugleException if a period is null (code 1005, no request is sent) or the request fails
         */
        public String getSma(String symbol, Integer period) {
            return getSma(symbol, period, null);
        }

        /**
         * Get the simple moving average (SMA) (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param period Number of candles per value; null is error 1005
         * @param params Query parameters (from, to, timeframe), or null for none
         * @return the response body as JSON
         * @throws FugleException if a period is null (code 1005, no request is sent) or the request fails
         */
        public String getSma(String symbol, Integer period, TechnicalParams params) {
            try {
                return client.smaSync(symbol, required("period", period), params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get the relative strength index (RSI) (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param period Number of candles per value; null is error 1005
         * @return the response body as JSON
         * @throws FugleException if a period is null (code 1005, no request is sent) or the request fails
         */
        public String getRsi(String symbol, Integer period) {
            return getRsi(symbol, period, null);
        }

        /**
         * Get the relative strength index (RSI) (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param period Number of candles per value; null is error 1005
         * @param params Query parameters (from, to, timeframe), or null for none
         * @return the response body as JSON
         * @throws FugleException if a period is null (code 1005, no request is sent) or the request fails
         */
        public String getRsi(String symbol, Integer period, TechnicalParams params) {
            try {
                return client.rsiSync(symbol, required("period", period), params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get the stochastic oscillator (KDJ) (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param rPeriod RSV period; null is error 1005
         * @param kPeriod K smoothing period; null is error 1005
         * @param dPeriod D smoothing period; null is error 1005
         * @return the response body as JSON
         * @throws FugleException if a period is null (code 1005, no request is sent) or the request fails
         */
        public String getKdj(String symbol, Integer rPeriod, Integer kPeriod, Integer dPeriod) {
            return getKdj(symbol, rPeriod, kPeriod, dPeriod, null);
        }

        /**
         * Get the stochastic oscillator (KDJ) (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param rPeriod RSV period; null is error 1005
         * @param kPeriod K smoothing period; null is error 1005
         * @param dPeriod D smoothing period; null is error 1005
         * @param params Query parameters (from, to, timeframe), or null for none
         * @return the response body as JSON
         * @throws FugleException if a period is null (code 1005, no request is sent) or the request fails
         */
        public String getKdj(String symbol, Integer rPeriod, Integer kPeriod, Integer dPeriod, TechnicalParams params) {
            try {
                return client.kdjSync(
                    symbol, required("rPeriod", rPeriod), required("kPeriod", kPeriod), required("dPeriod", dPeriod),
                    params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get the moving average convergence divergence (MACD) (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param fast Fast EMA period; null is error 1005
         * @param slow Slow EMA period; null is error 1005
         * @param signal Signal line period; null is error 1005
         * @return the response body as JSON
         * @throws FugleException if a period is null (code 1005, no request is sent) or the request fails
         */
        public String getMacd(String symbol, Integer fast, Integer slow, Integer signal) {
            return getMacd(symbol, fast, slow, signal, null);
        }

        /**
         * Get the moving average convergence divergence (MACD) (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param fast Fast EMA period; null is error 1005
         * @param slow Slow EMA period; null is error 1005
         * @param signal Signal line period; null is error 1005
         * @param params Query parameters (from, to, timeframe), or null for none
         * @return the response body as JSON
         * @throws FugleException if a period is null (code 1005, no request is sent) or the request fails
         */
        public String getMacd(String symbol, Integer fast, Integer slow, Integer signal, TechnicalParams params) {
            try {
                return client.macdSync(
                    symbol, required("fast", fast), required("slow", slow), required("signal", signal),
                    params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get the Bollinger Bands (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param period Number of candles per value; null is error 1005
         * @return the response body as JSON
         * @throws FugleException if a period is null (code 1005, no request is sent) or the request fails
         */
        public String getBb(String symbol, Integer period) {
            return getBb(symbol, period, null);
        }

        /**
         * Get the Bollinger Bands (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param period Number of candles per value; null is error 1005
         * @param params Query parameters (from, to, timeframe), or null for none
         * @return the response body as JSON
         * @throws FugleException if a period is null (code 1005, no request is sent) or the request fails
         */
        public String getBb(String symbol, Integer period, TechnicalParams params) {
            try {
                return client.bbSync(symbol, required("period", period), params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }
    }

    /**
     * Wrapper for stock corporate actions client with dual sync/async methods.
     */
    public static class StockCorporateActionsClientWrapper {
        private final StockCorporateActionsClient client;

        private StockCorporateActionsClientWrapper(StockCorporateActionsClient client) {
            this.client = client;
        }

        // Async methods

        /**
         * Get capital changes (async).
         *
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getCapitalChangesAsync() {
            return getCapitalChangesAsync(null);
        }

        /**
         * Get capital changes (async).
         *
         * @param params Query parameters (startDate, endDate, sort; exchange is error 1005 here), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getCapitalChangesAsync(CorporateActionsParams params) {
            return client.getCapitalChanges(params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get ex-dividend and ex-rights events (async).
         *
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getDividendsAsync() {
            return getDividendsAsync(null);
        }

        /**
         * Get ex-dividend and ex-rights events (async).
         *
         * @param params Query parameters (startDate, endDate, exchange, sort), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getDividendsAsync(CorporateActionsParams params) {
            return client.getDividends(params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get companies applying for listing (async).
         *
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getListingApplicantsAsync() {
            return getListingApplicantsAsync(null);
        }

        /**
         * Get companies applying for listing (async).
         *
         * @param params Query parameters (startDate, endDate, exchange, sort), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getListingApplicantsAsync(CorporateActionsParams params) {
            return client.getListingApplicants(params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        // Sync methods

        /**
         * Get capital changes (sync/blocking).
         *
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getCapitalChanges() {
            return getCapitalChanges(null);
        }

        /**
         * Get capital changes (sync/blocking).
         *
         * @param params Query parameters (startDate, endDate, sort; exchange is error 1005 here), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getCapitalChanges(CorporateActionsParams params) {
            try {
                return client.capitalChangesSync(params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get ex-dividend and ex-rights events (sync/blocking).
         *
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getDividends() {
            return getDividends(null);
        }

        /**
         * Get ex-dividend and ex-rights events (sync/blocking).
         *
         * @param params Query parameters (startDate, endDate, exchange, sort), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getDividends(CorporateActionsParams params) {
            try {
                return client.dividendsSync(params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get companies applying for listing (sync/blocking).
         *
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getListingApplicants() {
            return getListingApplicants(null);
        }

        /**
         * Get companies applying for listing (sync/blocking).
         *
         * @param params Query parameters (startDate, endDate, exchange, sort), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getListingApplicants(CorporateActionsParams params) {
            try {
                return client.listingApplicantsSync(params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }
    }

    /**
     * Wrapper for stock ownership client with dual sync/async methods.
     */
    public static class StockOwnershipClientWrapper {
        private final StockOwnershipClient client;

        private StockOwnershipClientWrapper(StockOwnershipClient client) {
            this.client = client;
        }

        // Async methods

        /**
         * Get the constituents an ETF held over a date range (async).
         *
         * @param symbol ETF symbol (e.g., "0050")
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getEtfHoldingsAsync(String symbol) {
            return getEtfHoldingsAsync(symbol, null);
        }

        /**
         * Get the constituents an ETF held over a date range (async).
         *
         * @param symbol ETF symbol (e.g., "0050")
         * @param params Query parameters (from, to, sort), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getEtfHoldingsAsync(String symbol, OwnershipParams params) {
            return client.getEtfHoldings(symbol, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get daily trading by the three major institutional investors (foreign, investment trust, dealer) (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getInstitutionalTradesAsync(String symbol) {
            return getInstitutionalTradesAsync(symbol, null);
        }

        /**
         * Get daily trading by the three major institutional investors (foreign, investment trust, dealer) (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param params Query parameters (from, to, sort), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getInstitutionalTradesAsync(String symbol, OwnershipParams params) {
            return client.getInstitutionalTrades(symbol, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get monthly holdings and pledges disclosed by directors and supervisors (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getDirectorHoldingsAsync(String symbol) {
            return getDirectorHoldingsAsync(symbol, null);
        }

        /**
         * Get monthly holdings and pledges disclosed by directors and supervisors (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param params Query parameters (from, to, sort), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getDirectorHoldingsAsync(String symbol, OwnershipParams params) {
            return client.getDirectorHoldings(symbol, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get the weekly TDCC shareholder distribution by holding-size bracket (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getTdccDistributionAsync(String symbol) {
            return getTdccDistributionAsync(symbol, null);
        }

        /**
         * Get the weekly TDCC shareholder distribution by holding-size bracket (async).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param params Query parameters (from, to, sort), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getTdccDistributionAsync(String symbol, OwnershipParams params) {
            return client.getTdccDistribution(symbol, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        // Sync methods

        /**
         * Get the constituents an ETF held over a date range (sync/blocking).
         *
         * @param symbol ETF symbol (e.g., "0050")
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getEtfHoldings(String symbol) {
            return getEtfHoldings(symbol, null);
        }

        /**
         * Get the constituents an ETF held over a date range (sync/blocking).
         *
         * @param symbol ETF symbol (e.g., "0050")
         * @param params Query parameters (from, to, sort), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getEtfHoldings(String symbol, OwnershipParams params) {
            try {
                return client.etfHoldingsSync(symbol, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get daily trading by the three major institutional investors (foreign, investment trust, dealer) (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getInstitutionalTrades(String symbol) {
            return getInstitutionalTrades(symbol, null);
        }

        /**
         * Get daily trading by the three major institutional investors (foreign, investment trust, dealer) (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param params Query parameters (from, to, sort), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getInstitutionalTrades(String symbol, OwnershipParams params) {
            try {
                return client.institutionalTradesSync(symbol, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get monthly holdings and pledges disclosed by directors and supervisors (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getDirectorHoldings(String symbol) {
            return getDirectorHoldings(symbol, null);
        }

        /**
         * Get monthly holdings and pledges disclosed by directors and supervisors (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param params Query parameters (from, to, sort), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getDirectorHoldings(String symbol, OwnershipParams params) {
            try {
                return client.directorHoldingsSync(symbol, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get the weekly TDCC shareholder distribution by holding-size bracket (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getTdccDistribution(String symbol) {
            return getTdccDistribution(symbol, null);
        }

        /**
         * Get the weekly TDCC shareholder distribution by holding-size bracket (sync/blocking).
         *
         * @param symbol Stock symbol (e.g., "2330")
         * @param params Query parameters (from, to, sort), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getTdccDistribution(String symbol, OwnershipParams params) {
            try {
                return client.tdccDistributionSync(symbol, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }
    }

    /**
     * Wrapper for futures/options intraday client with dual sync/async methods.
     */
    public static class FutOptIntradayClientWrapper {
        private final FutOptIntradayClient client;

        private FutOptIntradayClientWrapper(FutOptIntradayClient client) {
            this.client = client;
        }

        // Async methods

        /**
         * Get quote for a futures/options contract (async, regular hours).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getQuoteAsync(String symbol) {
            return getQuoteAsync(symbol, null);
        }

        /**
         * Get quote for a futures/options contract (async).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @param params Query parameters (after-hours session), or null for regular hours
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getQuoteAsync(String symbol, AfterHoursParams params) {
            return client.getQuote(symbol, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get ticker info for a futures/options contract (async, regular hours).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getTickerAsync(String symbol) {
            return getTickerAsync(symbol, null);
        }

        /**
         * Get ticker info for a futures/options contract (async).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @param params Query parameters (after-hours session), or null for regular hours
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getTickerAsync(String symbol, AfterHoursParams params) {
            return client.getTicker(symbol, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get available products list (async).
         *
         * @param type "F" for futures, "O" for options
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getProductsAsync(String type) {
            return getProductsAsync(type, null);
        }

        /**
         * Get available products list (async).
         *
         * @param type "F" for futures, "O" for options
         * @param params Query parameters (exchange, after-hours session, contract type, status), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getProductsAsync(String type, FutOptProductsParams params) {
            return client.getProducts(type, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get the list of futures or options contracts (async).
         *
         * @param type "F" for futures, "O" for options
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getTickersAsync(String type) {
            return getTickersAsync(type, null);
        }

        /**
         * Get the list of futures or options contracts (async).
         *
         * @param type "F" for futures, "O" for options
         * @param params Query parameters (exchange, after-hours session, product, contract type, isSpread),
         *     or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getTickersAsync(String type, FutOptTickersParams params) {
            return client.getTickers(type, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get trade history for a futures/options contract (async).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getTradesAsync(String symbol) {
            return getTradesAsync(symbol, null);
        }

        /**
         * Get trade history for a futures/options contract (async).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @param params Query parameters (after-hours session, offset, limit, isTrial), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getTradesAsync(String symbol, FutOptTradesParams params) {
            return client.getTrades(symbol, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get volume breakdown for a futures/options contract (async).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getVolumesAsync(String symbol) {
            return getVolumesAsync(symbol, null);
        }

        /**
         * Get volume breakdown for a futures/options contract (async).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @param params Query parameters (after-hours session), or null for regular hours
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getVolumesAsync(String symbol, AfterHoursParams params) {
            return client.getVolumes(symbol, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get candlestick data for a futures/options contract (async).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getCandlesAsync(String symbol) {
            return getCandlesAsync(symbol, null);
        }

        /**
         * Get candlestick data for a futures/options contract (async).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @param params Query parameters (after-hours session; timeframe: "1", "5", "10", "15", "30", "60" minutes),
         *     or null for regular hours and the server default timeframe
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getCandlesAsync(String symbol, FutOptCandlesParams params) {
            return client.getCandles(symbol, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        // Sync methods

        /**
         * Get quote for a futures/options contract (sync/blocking, regular hours).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getQuote(String symbol) {
            return getQuote(symbol, null);
        }

        /**
         * Get quote for a futures/options contract (sync/blocking).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @param params Query parameters (after-hours session), or null for regular hours
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getQuote(String symbol, AfterHoursParams params) {
            try {
                return client.quoteSync(symbol, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get ticker info for a futures/options contract (sync/blocking, regular hours).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getTicker(String symbol) {
            return getTicker(symbol, null);
        }

        /**
         * Get ticker info for a futures/options contract (sync/blocking).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @param params Query parameters (after-hours session), or null for regular hours
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getTicker(String symbol, AfterHoursParams params) {
            try {
                return client.tickerSync(symbol, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get available products list (sync/blocking).
         *
         * @param type "F" for futures, "O" for options
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getProducts(String type) {
            return getProducts(type, null);
        }

        /**
         * Get available products list (sync/blocking).
         *
         * @param type "F" for futures, "O" for options
         * @param params Query parameters (exchange, after-hours session, contract type, status), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getProducts(String type, FutOptProductsParams params) {
            try {
                return client.productsSync(type, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get the list of futures or options contracts (sync/blocking).
         *
         * @param type "F" for futures, "O" for options
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getTickers(String type) {
            return getTickers(type, null);
        }

        /**
         * Get the list of futures or options contracts (sync/blocking).
         *
         * @param type "F" for futures, "O" for options
         * @param params Query parameters (exchange, after-hours session, product, contract type, isSpread),
         *     or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getTickers(String type, FutOptTickersParams params) {
            try {
                return client.tickersSync(type, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get trade history for a futures/options contract (sync/blocking).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getTrades(String symbol) {
            return getTrades(symbol, null);
        }

        /**
         * Get trade history for a futures/options contract (sync/blocking).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @param params Query parameters (after-hours session, offset, limit, isTrial), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getTrades(String symbol, FutOptTradesParams params) {
            try {
                return client.tradesSync(symbol, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get volume breakdown for a futures/options contract (sync/blocking).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getVolumes(String symbol) {
            return getVolumes(symbol, null);
        }

        /**
         * Get volume breakdown for a futures/options contract (sync/blocking).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @param params Query parameters (after-hours session), or null for regular hours
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getVolumes(String symbol, AfterHoursParams params) {
            try {
                return client.volumesSync(symbol, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get candlestick data for a futures/options contract (sync/blocking).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getCandles(String symbol) {
            return getCandles(symbol, null);
        }

        /**
         * Get candlestick data for a futures/options contract (sync/blocking).
         *
         * @param symbol Contract symbol, as listed by the server (contracts expire)
         * @param params Query parameters (after-hours session; timeframe: "1", "5", "10", "15", "30", "60" minutes),
         *     or null for regular hours and the server default timeframe
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getCandles(String symbol, FutOptCandlesParams params) {
            try {
                return client.candlesSync(symbol, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }
    }

    /**
     * Wrapper for futures/options historical client with dual sync/async methods.
     */
    public static class FutOptHistoricalClientWrapper {
        private final FutOptHistoricalClient client;

        private FutOptHistoricalClientWrapper(FutOptHistoricalClient client) {
            this.client = client;
        }

        // Async methods

        /**
         * Get historical candlestick data for a product (async).
         *
         * @param symbol Product code (e.g., "TXF"), not a contract symbol
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getCandlesAsync(String symbol) {
            return getCandlesAsync(symbol, null);
        }

        /**
         * Get historical candlestick data for a product (async).
         *
         * @param symbol Product code (e.g., "TXF"), not a contract symbol
         * @param params Query parameters (from, to, contractMonth, fields, timeframe, sort, strikePrice, callPut, afterHours), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getCandlesAsync(String symbol, FutOptHistoricalCandlesParams params) {
            return client.getCandles(symbol, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        /**
         * Get one trading day's quotes for every contract of a product (async).
         *
         * @param product Product code (e.g., "TXF"), not a contract symbol
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getDailyAsync(String product) {
            return getDailyAsync(product, null);
        }

        /**
         * Get one trading day's quotes for every contract of a product (async).
         *
         * @param product Product code (e.g., "TXF"), not a contract symbol
         * @param params Query parameters (date, afterHours, contractMonth), or null for none
         * @return CompletableFuture containing the response body as JSON
         */
        public CompletableFuture<String> getDailyAsync(String product, FutOptDailyParams params) {
            return client.getDaily(product, params)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
        }

        // Sync methods

        /**
         * Get historical candlestick data for a product (sync/blocking).
         *
         * @param symbol Product code (e.g., "TXF"), not a contract symbol
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getCandles(String symbol) {
            return getCandles(symbol, null);
        }

        /**
         * Get historical candlestick data for a product (sync/blocking).
         *
         * @param symbol Product code (e.g., "TXF"), not a contract symbol
         * @param params Query parameters (from, to, contractMonth, fields, timeframe, sort, strikePrice, callPut, afterHours), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getCandles(String symbol, FutOptHistoricalCandlesParams params) {
            try {
                return client.candlesSync(symbol, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }

        /**
         * Get one trading day's quotes for every contract of a product (sync/blocking).
         *
         * @param product Product code (e.g., "TXF"), not a contract symbol
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getDaily(String product) {
            return getDaily(product, null);
        }

        /**
         * Get one trading day's quotes for every contract of a product (sync/blocking).
         *
         * @param product Product code (e.g., "TXF"), not a contract symbol
         * @param params Query parameters (date, afterHours, contractMonth), or null for none
         * @return the response body as JSON
         * @throws FugleException if the request fails
         */
        public String getDaily(String product, FutOptDailyParams params) {
            try {
                return client.dailySync(product, params);
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }
        }
    }
}
