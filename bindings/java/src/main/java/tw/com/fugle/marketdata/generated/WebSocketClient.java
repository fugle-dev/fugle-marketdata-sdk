package tw.com.fugle.marketdata.generated;


import java.util.List;
import java.util.Map;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicLong;
import java.util.function.Function;
import java.util.function.Consumer;
import com.sun.jna.Pointer;
import java.util.concurrent.CompletableFuture;
/**
 * WebSocket client for real-time market data streaming
 *
 * Wraps the core WebSocketClient and forwards messages to the provided
 * WebSocketListener implementation via a background task.
 */
public class WebSocketClient implements AutoCloseable, WebSocketClientInterface {
  protected Pointer pointer;
  protected UniffiCleaner.Cleanable cleanable;

  private AtomicBoolean wasDestroyed = new AtomicBoolean(false);
  private AtomicLong callCounter = new AtomicLong(1);

  public WebSocketClient(Pointer pointer) {
    this.pointer = pointer;
    this.cleanable = UniffiLib.CLEANER.register(this, new UniffiCleanAction(pointer));
  }

  /**
   * This constructor can be used to instantiate a fake object. Only used for tests. Any
   * attempt to actually use an object constructed this way will fail as there is no
   * connected Rust object.
   */
  public WebSocketClient(NoPointer noPointer) {
    this.pointer = null;
    this.cleanable = UniffiLib.CLEANER.register(this, new UniffiCleanAction(pointer));
  }

  
    /**
     * Create a new WebSocket client for stock market data
     *
     * # Arguments
     * * `api_key` - Fugle API key for authentication
     * * `listener` - Callback interface for receiving WebSocket events
     */
  public WebSocketClient(String apiKey, WebSocketListener listener) {
    this((Pointer)
    UniffiHelpers.uniffiRustCall( _status -> {
        return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_constructor_websocketclient_new(
            FfiConverterString.INSTANCE.lower(apiKey), FfiConverterTypeWebSocketListener.INSTANCE.lower(listener), _status);
    })
    );
  }

  @Override
  public synchronized void close() {
    // Only allow a single call to this method.
    // TODO(uniffi): maybe we should log a warning if called more than once?
    if (this.wasDestroyed.compareAndSet(false, true)) {
      // This decrement always matches the initial count of 1 given at creation time.
      if (this.callCounter.decrementAndGet() == 0L) {
        cleanable.clean();
      }
    }
  }

  public <R> R callWithPointer(Function<Pointer, R> block) {
    // Check and increment the call counter, to keep the object alive.
    // This needs a compare-and-set retry loop in case of concurrent updates.
    long c;
    do {
      c = this.callCounter.get();
      if (c == 0L) {
        throw new IllegalStateException("WebSocketClient object has already been destroyed");
      }
      if (c == Long.MAX_VALUE) {
        throw new IllegalStateException("WebSocketClient call counter would overflow");
      }
    } while (! this.callCounter.compareAndSet(c, c + 1L));
    // Now we can safely do the method call without the pointer being freed concurrently.
    try {
      return block.apply(this.uniffiClonePointer());
    } finally {
      // This decrement always matches the increment we performed above.
      if (this.callCounter.decrementAndGet() == 0L) {
          cleanable.clean();
      }
    }
  }

  public void callWithPointer(Consumer<Pointer> block) {
    callWithPointer((Pointer p) -> {
      block.accept(p);
      return (Void)null;
    });
  }

  private class UniffiCleanAction implements Runnable {
    private final Pointer pointer;

    public UniffiCleanAction(Pointer pointer) {
      this.pointer = pointer;
    }

    @Override
    public void run() {
      if (pointer != null) {
        UniffiHelpers.uniffiRustCall(status -> {
          UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_free_websocketclient(pointer, status);
          return null;
        });
      }
    }
  }

  Pointer uniffiClonePointer() {
    return UniffiHelpers.uniffiRustCall(status -> {
      if (pointer == null) {
        throw new NullPointerException();
      }
      return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_clone_websocketclient(pointer, status);
    });
  }

  
    /**
     * Connect to the WebSocket server and authenticate.
     *
     * Refused with code 2011 (`ALREADY_CONNECTED`) while connected or while
     * another `connect()` is in progress.
     *
     * During an automatic reconnect it opens no connection of its own: it
     * waits for that reconnect and returns once the connection is back and
     * the subscriptions are re-sent, so a `subscribe()` afterwards follows
     * them. The wait fails with 2010 (`ClientClosed`) if `disconnect()` is
     * called, 3005 (`RECONNECT_FAILED`) if the reconnect runs out of
     * attempts, and `AuthError` (2002) if its credentials are rejected.
     * Called from a listener method, it holds up the listener until the
     * reconnect ends.
     */
    @Override
    
    public CompletableFuture<Void> connect(){
        return UniffiAsyncHelpers.uniffiRustCallAsync(
        callWithPointer(thisPtr -> {
            return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_method_websocketclient_connect(
                thisPtr
                
            );
        }),
        (future, callback, continuation) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_poll_void(future, callback, continuation),
        (future, continuation) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_complete_void(future, continuation),
        (future) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_free_void(future),
        // lift function
        () -> {},
        // Error FFI converter
        new MarketDataExceptionErrorHandler()
    );
    }

  
    /**
     * Disconnect, returning once the listener has handled the connection's
     * remaining events, `on_disconnected` included.
     *
     * There is no timeout on that wait: a listener method that blocks keeps
     * `disconnect()` waiting for as long as it does.
     *
     * Called from a listener method, it returns without that wait: those
     * events are delivered on the thread running the method, after it
     * returns.
     */
    @Override
    
    public CompletableFuture<Void> disconnect(){
        return UniffiAsyncHelpers.uniffiRustCallAsync(
        callWithPointer(thisPtr -> {
            return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_method_websocketclient_disconnect(
                thisPtr
                
            );
        }),
        (future, callback, continuation) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_poll_void(future, callback, continuation),
        (future, continuation) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_complete_void(future, continuation),
        (future) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_free_void(future),
        // lift function
        () -> {},
        // Error FFI converter
        new UniffiNullRustCallStatusErrorHandler()
    );
    }

  
    /**
     * Check if the connection has ended
     *
     * Reads core's connection state: true after `disconnect()`, and after
     * the server closes the connection when no reconnect follows (disabled
     * or attempts exhausted). False while reconnecting and before the first
     * `connect()`.
     */
    @Override
    public Boolean isClosed()  {
            try {
                return FfiConverterBoolean.INSTANCE.lift(
    callWithPointer(it -> {
        try {
    
            return
    UniffiHelpers.uniffiRustCall( _status -> {
        return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_method_websocketclient_is_closed(
            it, _status);
    });
    
        } catch (Exception e) {
            throw new RuntimeException(e);
        }
    })
    );
            } catch (RuntimeException _e) {
                
                
                if (InternalException.class.isInstance(_e.getCause())) {
                    throw (InternalException)_e.getCause();
                }
                throw _e;
            }
    }
    

  
    /**
     * Check if the client is currently connected
     *
     * Reads core's connection state, so it is false while reconnecting and
     * right after the connection drops, without waiting for the event thread.
     */
    @Override
    public Boolean isConnected()  {
            try {
                return FfiConverterBoolean.INSTANCE.lift(
    callWithPointer(it -> {
        try {
    
            return
    UniffiHelpers.uniffiRustCall( _status -> {
        return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_method_websocketclient_is_connected(
            it, _status);
    });
    
        } catch (Exception e) {
            throw new RuntimeException(e);
        }
    })
    );
            } catch (RuntimeException _e) {
                
                
                if (InternalException.class.isInstance(_e.getCause())) {
                    throw (InternalException)_e.getCause();
                }
                throw _e;
            }
    }
    

  
    /**
     * The last disconnect: who closed the connection and whether a
     * reconnect follows. None before the first one (#293).
     *
     * Set before `on_disconnected` is called, so a listener reads the
     * disconnect it is handling. Never cleared: `connect()`, a reconnect and
     * `disconnect()` returning keep it, so it is a record of the last
     * disconnect, not the connection state — ask `is_connected()` for that.
     * A reconnect given up (`on_reconnect_failed`) leaves it at the drop
     * that started the reconnect. Should two connections overlap (a
     * `disconnect()` from a listener, then `connect()` from another thread
     * before that listener returns), it is the disconnect handed to
     * `on_disconnected` last.
     */
    @Override
    public DisconnectInfo lastDisconnect()  {
            try {
                return FfiConverterOptionalTypeDisconnectInfo.INSTANCE.lift(
    callWithPointer(it -> {
        try {
    
            return
    UniffiHelpers.uniffiRustCall( _status -> {
        return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_method_websocketclient_last_disconnect(
            it, _status);
    });
    
        } catch (Exception e) {
            throw new RuntimeException(e);
        }
    })
    );
            } catch (RuntimeException _e) {
                
                
                if (InternalException.class.isInstance(_e.getCause())) {
                    throw (InternalException)_e.getCause();
                }
                throw _e;
            }
    }
    

  
    /**
     * Measure the round trip to the server: send a ping, wait for its pong,
     * and return the time between the two in milliseconds.
     *
     * Unlike `ping()` (fire and forget, pong delivered to `on_message`),
     * this waits for the answer, and its pong is not delivered. Works
     * whether or not `probe_enabled` is set, and sends nothing in the
     * background. `timeout_ms` defaults to 5000 when `None`.
     *
     * Errors: `ClientClosed` (2010) when not connected, `ConnectionError`
     * (2001) when the connection closes before the pong, `TimeoutError`
     * (3001) when no pong arrives within `timeout_ms`, and
     * `InvalidParameter` (1005) for a `timeout_ms` of 0.
     */
    @Override
    
    public CompletableFuture<Double> measureLatency(Long timeoutMs){
        return UniffiAsyncHelpers.uniffiRustCallAsync(
        callWithPointer(thisPtr -> {
            return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_method_websocketclient_measure_latency(
                thisPtr,
                FfiConverterOptionalLong.INSTANCE.lower(timeoutMs)
            );
        }),
        (future, callback, continuation) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_poll_f64(future, callback, continuation),
        (future, continuation) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_complete_f64(future, continuation),
        (future) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_free_f64(future),
        // lift function
        (it) -> FfiConverterDouble.INSTANCE.lift(it),
        // Error FFI converter
        new MarketDataExceptionErrorHandler()
    );
    }

  
    /**
     * Messages dropped because `on_message` fell behind: the message queue
     * held `buffer` unread messages (`MessageOverflowRecord::DropNewest`
     * drops new ones, `MessageOverflowRecord::DropOldest` the oldest unread
     * ones), or unread messages waited longer than `max_age_ms`.
     *
     * Counted from the start of the current connection (every `connect()` or
     * reconnect restarts it); after `disconnect()` it still reads the last
     * connection's count. 0 before the first `connect()`.
     */
    @Override
    public Long messagesDroppedTotal()  {
            try {
                return FfiConverterLong.INSTANCE.lift(
    callWithPointer(it -> {
        try {
    
            return
    UniffiHelpers.uniffiRustCall( _status -> {
        return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_method_websocketclient_messages_dropped_total(
            it, _status);
    });
    
        } catch (Exception e) {
            throw new RuntimeException(e);
        }
    })
    );
            } catch (RuntimeException _e) {
                
                
                if (InternalException.class.isInstance(_e.getCause())) {
                    throw (InternalException)_e.getCause();
                }
                throw _e;
            }
    }
    

  
    @Override
    
    public CompletableFuture<Void> ping(String state){
        return UniffiAsyncHelpers.uniffiRustCallAsync(
        callWithPointer(thisPtr -> {
            return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_method_websocketclient_ping(
                thisPtr,
                FfiConverterOptionalString.INSTANCE.lower(state)
            );
        }),
        (future, callback, continuation) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_poll_void(future, callback, continuation),
        (future, continuation) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_complete_void(future, continuation),
        (future) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_free_void(future),
        // lift function
        () -> {},
        // Error FFI converter
        new MarketDataExceptionErrorHandler()
    );
    }

  
    @Override
    
    public CompletableFuture<Void> querySubscriptions(){
        return UniffiAsyncHelpers.uniffiRustCallAsync(
        callWithPointer(thisPtr -> {
            return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_method_websocketclient_query_subscriptions(
                thisPtr
                
            );
        }),
        (future, callback, continuation) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_poll_void(future, callback, continuation),
        (future, continuation) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_complete_void(future, continuation),
        (future) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_free_void(future),
        // lift function
        () -> {},
        // Error FFI converter
        new MarketDataExceptionErrorHandler()
    );
    }

  
    /**
     * Replace the credential this client authenticates with from its next
     * connection attempt on: the next `connect()` or automatic reconnect
     * (#322). Any of the three kinds may replace any other. A connection
     * already authenticated is not authenticated again: the server takes
     * one auth frame per connection, so call it before a token expires.
     * Rejected credentials still end automatic reconnection; set a new
     * credential, then call `connect()` again.
     *
     * Exactly one credential must be non-empty, as in
     * `new_with_credentials`; otherwise this returns a `ConfigError` (code
     * 1004) and the current credential is kept.
     */
    @Override
    public void setCredentials(CredentialsRecord credentials) throws MarketDataException {
            try {
                
    callWithPointer(it -> {
        try {
    
    UniffiHelpers.uniffiRustCallWithError(new MarketDataExceptionErrorHandler(), _status -> {
        UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_method_websocketclient_set_credentials(
            it, FfiConverterTypeCredentialsRecord.INSTANCE.lower(credentials), _status);
    });
    
        } catch (Exception e) {
            throw new RuntimeException(e);
        }
    })
    ;
            } catch (RuntimeException _e) {
                
                if (MarketDataException.class.isInstance(_e.getCause())) {
                    throw (MarketDataException)_e.getCause();
                }
                
                if (InternalException.class.isInstance(_e.getCause())) {
                    throw (InternalException)_e.getCause();
                }
                throw _e;
            }
    }
    

  
    /**
     * Subscribe to a channel for one or more symbols.
     *
     * One symbol is sent as `symbol`, several as `symbols` in one frame;
     * each symbol is its own subscription afterwards. An empty list is
     * 1005 `INVALID_PARAMETER`.
     *
     * `opts` selects the session: `intraday_odd_lot` is Stock only and
     * `after_hours` is FutOpt only; setting either on the other endpoint,
     * to any value, is 1005 `INVALID_PARAMETER`.
     */
    @Override
    
    public CompletableFuture<Void> subscribe(String channel, List<String> symbols, SubscribeOptions opts){
        return UniffiAsyncHelpers.uniffiRustCallAsync(
        callWithPointer(thisPtr -> {
            return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_method_websocketclient_subscribe(
                thisPtr,
                FfiConverterString.INSTANCE.lower(channel), FfiConverterSequenceString.INSTANCE.lower(symbols), FfiConverterOptionalTypeSubscribeOptions.INSTANCE.lower(opts)
            );
        }),
        (future, callback, continuation) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_poll_void(future, callback, continuation),
        (future, continuation) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_complete_void(future, continuation),
        (future) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_free_void(future),
        // lift function
        () -> {},
        // Error FFI converter
        new MarketDataExceptionErrorHandler()
    );
    }

  
    /**
     * Unsubscribe from a channel for one or more symbols.
     *
     * Pass the same options as the `subscribe` call: an odd-lot or
     * after-hours subscription is a separate subscription from the regular
     * one.
     */
    @Override
    
    public CompletableFuture<Void> unsubscribe(String channel, List<String> symbols, SubscribeOptions opts){
        return UniffiAsyncHelpers.uniffiRustCallAsync(
        callWithPointer(thisPtr -> {
            return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_method_websocketclient_unsubscribe(
                thisPtr,
                FfiConverterString.INSTANCE.lower(channel), FfiConverterSequenceString.INSTANCE.lower(symbols), FfiConverterOptionalTypeSubscribeOptions.INSTANCE.lower(opts)
            );
        }),
        (future, callback, continuation) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_poll_void(future, callback, continuation),
        (future, continuation) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_complete_void(future, continuation),
        (future) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_free_void(future),
        // lift function
        () -> {},
        // Error FFI converter
        new MarketDataExceptionErrorHandler()
    );
    }

  
    /**
     * Unsubscribe by the ids the server issued in its `subscribed` messages.
     *
     * Removes the subscriptions those ids name, so a reconnect does not
     * restore them. An empty list is 1005 `INVALID_PARAMETER`.
     */
    @Override
    
    public CompletableFuture<Void> unsubscribeIds(List<String> ids){
        return UniffiAsyncHelpers.uniffiRustCallAsync(
        callWithPointer(thisPtr -> {
            return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_method_websocketclient_unsubscribe_ids(
                thisPtr,
                FfiConverterSequenceString.INSTANCE.lower(ids)
            );
        }),
        (future, callback, continuation) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_poll_void(future, callback, continuation),
        (future, continuation) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_complete_void(future, continuation),
        (future) -> UniffiLib.INSTANCE.ffi_marketdata_uniffi_rust_future_free_void(future),
        // lift function
        () -> {},
        // Error FFI converter
        new MarketDataExceptionErrorHandler()
    );
    }

  
    /**
     * The endpoint this client connects to, e.g.
     * `wss://api.fugle.tw/marketdata/v1.0/stock/streaming`: `base_url` (host
     * and path prefix), the version segment picked by `version`, then the
     * product path. Readable before `connect()`.
     *
     * Returns the `ConfigError` (code 1004) `connect()` would, when
     * `base_url` or `version` is invalid.
     */
    @Override
    public String url() throws MarketDataException {
            try {
                return FfiConverterString.INSTANCE.lift(
    callWithPointer(it -> {
        try {
    
            return
    UniffiHelpers.uniffiRustCallWithError(new MarketDataExceptionErrorHandler(), _status -> {
        return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_method_websocketclient_url(
            it, _status);
    });
    
        } catch (Exception e) {
            throw new RuntimeException(e);
        }
    })
    );
            } catch (RuntimeException _e) {
                
                if (MarketDataException.class.isInstance(_e.getCause())) {
                    throw (MarketDataException)_e.getCause();
                }
                
                if (InternalException.class.isInstance(_e.getCause())) {
                    throw (InternalException)_e.getCause();
                }
                throw _e;
            }
    }
    

  

  
    /**
     * Create a new WebSocket client with full configuration
     *
     * # Arguments
     * * `api_key` - Fugle API key for authentication
     * * `listener` - Callback interface for receiving WebSocket events
     * * `endpoint` - The market data endpoint (Stock or FutOpt)
     * * `reconnect_config` - Optional reconnection configuration
     * * `health_check_config` - Optional health check configuration
     */public static WebSocketClient newWithConfig(String apiKey, WebSocketListener listener, WebSocketEndpoint endpoint, ReconnectConfigRecord reconnectConfig, HealthCheckConfigRecord healthCheckConfig)  {
            try {
                return FfiConverterTypeWebSocketClient.INSTANCE.lift(
    UniffiHelpers.uniffiRustCall( _status -> {
        return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_constructor_websocketclient_new_with_config(
            FfiConverterString.INSTANCE.lower(apiKey), FfiConverterTypeWebSocketListener.INSTANCE.lower(listener), FfiConverterTypeWebSocketEndpoint.INSTANCE.lower(endpoint), FfiConverterOptionalTypeReconnectConfigRecord.INSTANCE.lower(reconnectConfig), FfiConverterOptionalTypeHealthCheckConfigRecord.INSTANCE.lower(healthCheckConfig), _status);
    })
    );
            } catch (RuntimeException _e) {
                
                
                if (InternalException.class.isInstance(_e.getCause())) {
                    throw (InternalException)_e.getCause();
                }
                throw _e;
            }
    }
    

  
    /**
     * Create a new WebSocket client from whichever credential was given.
     *
     * Takes the same three credentials as the REST client: exactly one must
     * be non-empty (an empty or whitespace-only value counts as not
     * provided), otherwise this returns a `ConfigError` (code 1004). The
     * auth frame then carries it as `apikey`, `token` or `sdkToken`.
     * The other arguments are those of `new_with_options`.
     *
     * The credentials are one record rather than three arguments: with three
     * more buffers than `new_with_options` the Java binding (JNA) passed
     * garbage to Rust on macOS arm64.
     */public static WebSocketClient newWithCredentials(CredentialsRecord credentials, WebSocketListener listener, WebSocketEndpoint endpoint, String baseUrl, ReconnectConfigRecord reconnectConfig, HealthCheckConfigRecord healthCheckConfig, TlsConfigRecord tls, StreamingVersionRecord version, MessageQueueConfigRecord messageQueue, ConnectionConfigRecord connection) throws MarketDataException {
            try {
                return FfiConverterTypeWebSocketClient.INSTANCE.lift(
    UniffiHelpers.uniffiRustCallWithError(new MarketDataExceptionErrorHandler(), _status -> {
        return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_constructor_websocketclient_new_with_credentials(
            FfiConverterTypeCredentialsRecord.INSTANCE.lower(credentials), FfiConverterTypeWebSocketListener.INSTANCE.lower(listener), FfiConverterTypeWebSocketEndpoint.INSTANCE.lower(endpoint), FfiConverterOptionalString.INSTANCE.lower(baseUrl), FfiConverterOptionalTypeReconnectConfigRecord.INSTANCE.lower(reconnectConfig), FfiConverterOptionalTypeHealthCheckConfigRecord.INSTANCE.lower(healthCheckConfig), FfiConverterOptionalTypeTlsConfigRecord.INSTANCE.lower(tls), FfiConverterOptionalTypeStreamingVersionRecord.INSTANCE.lower(version), FfiConverterOptionalTypeMessageQueueConfigRecord.INSTANCE.lower(messageQueue), FfiConverterOptionalTypeConnectionConfigRecord.INSTANCE.lower(connection), _status);
    })
    );
            } catch (RuntimeException _e) {
                
                if (MarketDataException.class.isInstance(_e.getCause())) {
                    throw (MarketDataException)_e.getCause();
                }
                
                if (InternalException.class.isInstance(_e.getCause())) {
                    throw (InternalException)_e.getCause();
                }
                throw _e;
            }
    }
    

  
    /**
     * Create a new WebSocket client for a specific endpoint
     *
     * # Arguments
     * * `api_key` - Fugle API key for authentication
     * * `listener` - Callback interface for receiving WebSocket events
     * * `endpoint` - The market data endpoint (Stock or FutOpt)
     */public static WebSocketClient newWithEndpoint(String apiKey, WebSocketListener listener, WebSocketEndpoint endpoint)  {
            try {
                return FfiConverterTypeWebSocketClient.INSTANCE.lift(
    UniffiHelpers.uniffiRustCall( _status -> {
        return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_constructor_websocketclient_new_with_endpoint(
            FfiConverterString.INSTANCE.lower(apiKey), FfiConverterTypeWebSocketListener.INSTANCE.lower(listener), FfiConverterTypeWebSocketEndpoint.INSTANCE.lower(endpoint), _status);
    })
    );
            } catch (RuntimeException _e) {
                
                
                if (InternalException.class.isInstance(_e.getCause())) {
                    throw (InternalException)_e.getCause();
                }
                throw _e;
            }
    }
    

  
    /**
     * Create a new WebSocket client with full configuration including TLS.
     *
     * All optional parameters can be None to use defaults. This is the
     * TLS-aware variant of `new_with_url` — use this when you need to
     * pin a custom CA or disable cert verification.
     *
     * # Arguments
     * * `api_key` - Fugle API key for authentication
     * * `listener` - Callback interface for receiving WebSocket events
     * * `endpoint` - The market data endpoint (Stock or FutOpt)
     * * `base_url` - Optional base URL override
     * * `reconnect_config` - Optional reconnection configuration
     * * `health_check_config` - Optional health check configuration
     * * `tls` - Optional TLS customization (custom CA or accept_invalid_certs)
     */public static WebSocketClient newWithFullConfig(String apiKey, WebSocketListener listener, WebSocketEndpoint endpoint, String baseUrl, ReconnectConfigRecord reconnectConfig, HealthCheckConfigRecord healthCheckConfig, TlsConfigRecord tls, StreamingVersionRecord version)  {
            try {
                return FfiConverterTypeWebSocketClient.INSTANCE.lift(
    UniffiHelpers.uniffiRustCall( _status -> {
        return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_constructor_websocketclient_new_with_full_config(
            FfiConverterString.INSTANCE.lower(apiKey), FfiConverterTypeWebSocketListener.INSTANCE.lower(listener), FfiConverterTypeWebSocketEndpoint.INSTANCE.lower(endpoint), FfiConverterOptionalString.INSTANCE.lower(baseUrl), FfiConverterOptionalTypeReconnectConfigRecord.INSTANCE.lower(reconnectConfig), FfiConverterOptionalTypeHealthCheckConfigRecord.INSTANCE.lower(healthCheckConfig), FfiConverterOptionalTypeTlsConfigRecord.INSTANCE.lower(tls), FfiConverterOptionalTypeStreamingVersionRecord.INSTANCE.lower(version), _status);
    })
    );
            } catch (RuntimeException _e) {
                
                
                if (InternalException.class.isInstance(_e.getCause())) {
                    throw (InternalException)_e.getCause();
                }
                throw _e;
            }
    }
    

  
    /**
     * Create a new WebSocket client with full configuration plus the
     * message queue and connection settings.
     *
     * Same as `new_with_full_config`, with `message_queue` choosing what
     * happens while `on_message` falls behind (None for the defaults:
     * `DropNewest`, 4096 messages) and `connection` setting the
     * connection's own timeouts (None for the defaults: 10 s auth
     * timeout).
     *
     * # Arguments
     * * `api_key` - Fugle API key for authentication
     * * `listener` - Callback interface for receiving WebSocket events
     * * `endpoint` - The market data endpoint (Stock or FutOpt)
     * * `base_url` - Optional base URL override
     * * `reconnect_config` - Optional reconnection configuration
     * * `health_check_config` - Optional health check configuration
     * * `tls` - Optional TLS customization (custom CA or accept_invalid_certs)
     * * `version` - Optional per-product streaming version
     * * `message_queue` - Optional message queue configuration
     * * `connection` - Optional connection configuration (auth timeout)
     */public static WebSocketClient newWithOptions(String apiKey, WebSocketListener listener, WebSocketEndpoint endpoint, String baseUrl, ReconnectConfigRecord reconnectConfig, HealthCheckConfigRecord healthCheckConfig, TlsConfigRecord tls, StreamingVersionRecord version, MessageQueueConfigRecord messageQueue, ConnectionConfigRecord connection)  {
            try {
                return FfiConverterTypeWebSocketClient.INSTANCE.lift(
    UniffiHelpers.uniffiRustCall( _status -> {
        return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_constructor_websocketclient_new_with_options(
            FfiConverterString.INSTANCE.lower(apiKey), FfiConverterTypeWebSocketListener.INSTANCE.lower(listener), FfiConverterTypeWebSocketEndpoint.INSTANCE.lower(endpoint), FfiConverterOptionalString.INSTANCE.lower(baseUrl), FfiConverterOptionalTypeReconnectConfigRecord.INSTANCE.lower(reconnectConfig), FfiConverterOptionalTypeHealthCheckConfigRecord.INSTANCE.lower(healthCheckConfig), FfiConverterOptionalTypeTlsConfigRecord.INSTANCE.lower(tls), FfiConverterOptionalTypeStreamingVersionRecord.INSTANCE.lower(version), FfiConverterOptionalTypeMessageQueueConfigRecord.INSTANCE.lower(messageQueue), FfiConverterOptionalTypeConnectionConfigRecord.INSTANCE.lower(connection), _status);
    })
    );
            } catch (RuntimeException _e) {
                
                
                if (InternalException.class.isInstance(_e.getCause())) {
                    throw (InternalException)_e.getCause();
                }
                throw _e;
            }
    }
    

  
    /**
     * Create a new WebSocket client with full configuration including custom base URL
     */public static WebSocketClient newWithUrl(String apiKey, WebSocketListener listener, WebSocketEndpoint endpoint, String baseUrl, ReconnectConfigRecord reconnectConfig, HealthCheckConfigRecord healthCheckConfig)  {
            try {
                return FfiConverterTypeWebSocketClient.INSTANCE.lift(
    UniffiHelpers.uniffiRustCall( _status -> {
        return UniffiLib.INSTANCE.uniffi_marketdata_uniffi_fn_constructor_websocketclient_new_with_url(
            FfiConverterString.INSTANCE.lower(apiKey), FfiConverterTypeWebSocketListener.INSTANCE.lower(listener), FfiConverterTypeWebSocketEndpoint.INSTANCE.lower(endpoint), FfiConverterString.INSTANCE.lower(baseUrl), FfiConverterOptionalTypeReconnectConfigRecord.INSTANCE.lower(reconnectConfig), FfiConverterOptionalTypeHealthCheckConfigRecord.INSTANCE.lower(healthCheckConfig), _status);
    })
    );
            } catch (RuntimeException _e) {
                
                
                if (InternalException.class.isInstance(_e.getCause())) {
                    throw (InternalException)_e.getCause();
                }
                throw _e;
            }
    }
    

  
  
}



