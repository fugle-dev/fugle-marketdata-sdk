// Entry point of the event-style WebSocket clients, in the FubonNeo shape (#204).
using System;

namespace FugleMarketData.WebsocketClient
{
    /// <summary>
    /// Holds one lazily built <see cref="FugleWebsocketStockClient"/> and
    /// one <see cref="FugleWebsocketFutOptClient"/> over the same
    /// credentials. Dispose it to disconnect and dispose the clients it built.
    /// </summary>
    /// <example>
    /// <code>
    /// using var factory = FugleWebsocketClientFactory.Create(sdkToken);
    /// var stock = factory.Stock;
    /// stock.OnMessage += raw => Console.WriteLine(raw);
    /// await stock.Connect();
    /// await stock.Subscribe(StockChannel.Trades, "2330", "2317");
    /// </code>
    /// </example>
    public sealed class FugleWebsocketClientFactory : IDisposable
    {
        private readonly Lazy<FugleWebsocketStockClient> _stock;
        private readonly Lazy<FugleWebsocketFutOptClient> _futOpt;
        private bool _disposed;
        /// <summary>
        /// Guards <see cref="_template"/> and the clients built from it, so a
        /// <see cref="SetCredentials"/> reaches a client being built.
        /// </summary>
        private readonly object _lock = new();
        private WebSocketClientOptions _template;
        private FugleWebsocketStockClient? _builtStock;
        private FugleWebsocketFutOptClient? _builtFutOpt;

        /// <summary>The Stock client, built on first access.</summary>
        /// <exception cref="ObjectDisposedException">After <see cref="Dispose"/></exception>
        public FugleWebsocketStockClient Stock
        {
            get { ThrowIfDisposed(); return _stock.Value; }
        }

        /// <summary>The FutOpt client, built on first access.</summary>
        /// <exception cref="ObjectDisposedException">After <see cref="Dispose"/></exception>
        public FugleWebsocketFutOptClient FutureOption
        {
            get { ThrowIfDisposed(); return _futOpt.Value; }
        }

        private void ThrowIfDisposed()
        {
            if (_disposed)
                throw new ObjectDisposedException(nameof(FugleWebsocketClientFactory));
        }

        /// <summary>
        /// A factory authenticating with an SDK token.
        /// </summary>
        /// <param name="sdkToken">SDK token, sent as <c>sdkToken</c> in the auth frame</param>
        /// <param name="versions">Streaming version per endpoint; null lets the server pick the latest</param>
        /// <param name="baseUrl">Custom base URL; null uses the default Fugle MarketData WebSocket URL</param>
        /// <exception cref="MarketDataException">Code 1004 if sdkToken is null, empty or whitespace</exception>
        public static FugleWebsocketClientFactory Create(string sdkToken, WebsocketVersionOptions? versions = null, string? baseUrl = null)
        {
            uniffi.marketdata_uniffi.MarketdataUniffiMethods.ValidateCredentials(null, null, sdkToken);
            return new FugleWebsocketClientFactory(new WebSocketClientOptions { SdkToken = sdkToken, Versions = versions?.Clone(), BaseUrl = baseUrl });
        }

        /// <summary>
        /// A factory authenticating with an API key.
        /// </summary>
        /// <param name="apiKey">Fugle API key</param>
        /// <param name="versions">Streaming version per endpoint; null lets the server pick the latest</param>
        /// <param name="baseUrl">Custom base URL; null uses the default Fugle MarketData WebSocket URL</param>
        /// <exception cref="MarketDataException">Code 1004 if apiKey is null, empty or whitespace</exception>
        public static FugleWebsocketClientFactory CreateWithApiKey(string apiKey, WebsocketVersionOptions? versions = null, string? baseUrl = null)
        {
            uniffi.marketdata_uniffi.MarketdataUniffiMethods.ValidateCredentials(apiKey, null, null);
            return new FugleWebsocketClientFactory(new WebSocketClientOptions { ApiKey = apiKey, Versions = versions?.Clone(), BaseUrl = baseUrl });
        }

        /// <summary>
        /// A factory built from a full set of options: credential, reconnect,
        /// health check, message queue, auth timeout, versions and base URL
        /// all carry over to both clients.
        /// </summary>
        /// <remarks>
        /// <see cref="WebSocketClientOptions.Endpoint"/> is ignored: <c>.Stock</c>
        /// and <c>.FutureOption</c> decide it. The options are copied here, so
        /// changing <paramref name="options"/> (its <c>Reconnect</c> included)
        /// afterwards has no effect. The core's own lower-bound checks (code 1004)
        /// run when <c>.Stock</c> or <c>.FutureOption</c> is first accessed, not
        /// here. When the core rejects these options, the exception thrown on
        /// the first access of <c>.Stock</c> or <c>.FutureOption</c> is kept and
        /// every later access throws that same exception: create a new factory
        /// with correct options. <see cref="WebSocketClientOptions.MessageOverflow"/> defaults to
        /// DropNewest; to drop no message set <see cref="MessageOverflow.Unbounded"/>
        /// (memory is then unbounded while <c>OnMessage</c> lags), or, to stay
        /// close to the latest data, <see cref="MessageOverflow.DropOldest"/>
        /// and <see cref="WebSocketClientOptions.MessageMaxAgeMs"/>.
        /// </remarks>
        /// <param name="options">Full client options, copied at this call</param>
        /// <exception cref="ArgumentNullException">If options is null</exception>
        /// <exception cref="MarketDataException">Code 1004 unless exactly one non-empty credential is given</exception>
        /// <exception cref="ArgumentOutOfRangeException">If MessageBuffer, MessageMaxAgeMs or AuthTimeoutMs is set to a value that is not greater than 0</exception>
        /// <example>
        /// <code>
        /// using var factory = FugleWebsocketClientFactory.Create(new WebSocketClientOptions
        /// {
        ///     ApiKey = "your-api-key",
        ///     MessageOverflow = MessageOverflow.Unbounded,
        ///     Reconnect = new ReconnectOptions { MaxAttempts = 5 },
        /// });
        /// await factory.Stock.Connect();
        /// </code>
        /// </example>
        public static FugleWebsocketClientFactory Create(WebSocketClientOptions options)
        {
            if (options == null)
                throw new ArgumentNullException(nameof(options));
            // Validate the copy that is kept, not the caller's object.
            var snapshot = options.Clone();
            FugleMarketData.WebSocketClient.ValidateOptions(snapshot);
            uniffi.marketdata_uniffi.MarketdataUniffiMethods.ValidateCredentials(snapshot.ApiKey, snapshot.BearerToken, snapshot.SdkToken);
            return new FugleWebsocketClientFactory(snapshot);
        }

        private FugleWebsocketClientFactory(WebSocketClientOptions template)
        {
            _template = template;
            _stock = new Lazy<FugleWebsocketStockClient>(() =>
            {
                lock (_lock)
                {
                    // A client built after Dispose would never be released.
                    ThrowIfDisposed();
                    return _builtStock = new FugleWebsocketStockClient(WithEndpoint(_template, WebSocketEndpoint.Stock));
                }
            });
            _futOpt = new Lazy<FugleWebsocketFutOptClient>(() =>
            {
                lock (_lock)
                {
                    ThrowIfDisposed();
                    return _builtFutOpt = new FugleWebsocketFutOptClient(WithEndpoint(_template, WebSocketEndpoint.FutOpt));
                }
            });
        }

        /// <summary>
        /// Replace the credential of both clients, built or not, from their
        /// next connection attempt on: the next <c>Connect</c> or automatic
        /// reconnect. Any of the three kinds may replace any other. Call it
        /// before a token expires (an SDK token is valid for two days): a live
        /// connection is not authenticated again. Rejected credentials still end
        /// automatic reconnection; set a new credential, then call <c>Connect</c>
        /// again. <c>Stock.SetCredentials</c> changes the Stock client's alone;
        /// a later call here replaces what was set on either client that way, as
        /// <c>ws.set_credentials()</c> does in Python and Node.
        /// </summary>
        /// <param name="apiKey">Fugle API key</param>
        /// <param name="bearerToken">OAuth bearer token</param>
        /// <param name="sdkToken">Fugle SDK token</param>
        /// <exception cref="MarketDataException">Code 1004 unless exactly one non-empty credential is given; the current credential is then kept</exception>
        /// <exception cref="ObjectDisposedException">After <see cref="Dispose"/></exception>
        public void SetCredentials(string? apiKey = null, string? bearerToken = null, string? sdkToken = null)
        {
            ThrowIfDisposed();
            uniffi.marketdata_uniffi.MarketdataUniffiMethods.ValidateCredentials(apiKey, bearerToken, sdkToken);
            lock (_lock)
            {
                ThrowIfDisposed();
                var next = _template.Clone();
                next.ApiKey = apiKey;
                next.BearerToken = bearerToken;
                next.SdkToken = sdkToken;
                _template = next;
                _builtStock?.SetCredentials(apiKey, bearerToken, sdkToken);
                _builtFutOpt?.SetCredentials(apiKey, bearerToken, sdkToken);
            }
        }

        private static WebSocketClientOptions WithEndpoint(WebSocketClientOptions template, WebSocketEndpoint endpoint)
        {
            var o = template.Clone();
            o.Endpoint = endpoint;
            return o;
        }

        /// <summary>Disconnect and dispose the clients built so far; see <see cref="FugleWebsocketClient.Dispose"/>.</summary>
        public void Dispose()
        {
            // Under the lock, so a SetCredentials never reaches a disposed client.
            lock (_lock)
            {
                if (_disposed) return;
                _disposed = true;
                // Not the Lazys' IsValueCreated: it turns true only after a
                // client being built has let go of the lock.
                _builtStock?.Dispose();
                _builtFutOpt?.Dispose();
            }
        }
    }
}
