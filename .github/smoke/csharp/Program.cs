// Real-API smoke test for the published `Fugle.MarketData` NuGet package.
//
// Run by .github/workflows/smoke-real-api.yml against the public Fugle
// MarketData API (https://developer.fugle.tw/docs/data/intro). Reads the key
// from FUGLE_API_KEY and never prints it, nor any response body or error
// message: the last stdout line is a JSON summary of pass/fail flags, field
// presence and counts, prefixed with SMOKE_RESULT.
//
// REST: stock intraday ticker and quote for 2330; the quote's closePrice is
// only there once the stock has traded, so it is reported, not required.
// WebSocket: connect and authenticate, subscribe to 2330 aggregates, then wait
// a little for the first snapshot/data frame. Outside trading hours the server
// may send none, so "subscribed" is the pass line and data is reported on top.
// A data frame that does arrive must carry the subscribed symbol (#437).

using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Reflection;
using System.Text.Json;
using System.Threading;
using System.Threading.Tasks;
using FugleMarketData;

const string Symbol = "2330";
const string Channel = "aggregates";
var subscribeTimeout = TimeSpan.FromSeconds(10);
var dataTimeout = TimeSpan.FromSeconds(20);

var key = Environment.GetEnvironmentVariable("FUGLE_API_KEY") ?? "";
if (string.IsNullOrWhiteSpace(key))
{
    Console.Error.WriteLine("FUGLE_API_KEY is not set");
    return 2;
}

var result = new Dictionary<string, object?>
{
    ["lang"] = "csharp",
    ["version"] = typeof(RestClient).Assembly
        .GetCustomAttribute<AssemblyInformationalVersionAttribute>()?.InformationalVersion?.Split('+')[0],
};

// REST
result["rest_ok"] = false;
result["ticker_ok"] = false;
result["ticker_name"] = false;
result["quote_ok"] = false;
result["quote_close"] = false;
result["rest_error"] = null;
try
{
    using var client = new RestClient(new RestClientOptions { ApiKey = key });
    using var ticker = JsonDocument.Parse(await client.Stock.Intraday.GetTickerAsync(Symbol));
    result["ticker_ok"] = StringField(ticker.RootElement, "symbol") == Symbol;
    result["ticker_name"] = !string.IsNullOrEmpty(StringField(ticker.RootElement, "name"));
    using var quote = JsonDocument.Parse(await client.Stock.Intraday.GetQuoteAsync(Symbol));
    result["quote_ok"] = StringField(quote.RootElement, "symbol") == Symbol;
    result["quote_close"] = quote.RootElement.TryGetProperty("closePrice", out var close)
        && close.ValueKind != JsonValueKind.Null;
}
catch (Exception ex)
{
    result["rest_error"] = Describe(ex);
}
result["rest_ok"] = (bool)result["ticker_ok"]! && (bool)result["ticker_name"]! && (bool)result["quote_ok"]!;

// WebSocket
result["ws_ok"] = false;
result["ws_auth"] = false;
result["ws_subscribed"] = false;
result["ws_data"] = false;
result["ws_first_event"] = null;
result["ws_data_ms"] = null;
result["ws_symbol"] = null; // stays null without data
result["ws_error"] = null;
var listener = new Listener();
WebSocketClient? ws = null;
try
{
    ws = new WebSocketClient(
        new WebSocketClientOptions { ApiKey = key, Reconnect = new ReconnectOptions { Enabled = false }, AuthTimeoutMs = 15000 },
        listener);
    await ws.ConnectAsync(); // completes once authenticated
    result["ws_auth"] = true;
    await ws.SubscribeAsync(Channel, Symbol);
    listener.SubscribedOrError.Wait(subscribeTimeout);
    if (listener.ServerError != null)
    {
        result["ws_error"] = listener.ServerError;
    }
    else if (!listener.SubscribedOrError.IsSet)
    {
        result["ws_error"] = listener.ClientError ?? $"no subscribed frame within {subscribeTimeout.TotalSeconds}s";
    }
    else
    {
        result["ws_subscribed"] = true;
        var started = Stopwatch.GetTimestamp();
        if (listener.Data.Wait(dataTimeout))
        {
            result["ws_data"] = true;
            result["ws_first_event"] = listener.FirstEvent;
            result["ws_data_ms"] = Math.Max(0L, (listener.DataAt - started) * 1000 / Stopwatch.Frequency);
            result["ws_symbol"] = listener.FirstSymbol == Symbol;
            if (listener.FirstSymbol != Symbol)
            {
                result["ws_error"] = "data frame without the subscribed symbol";
            }
        }
    }
}
catch (Exception ex)
{
    result["ws_error"] = Describe(ex);
}
finally
{
    if (ws != null)
    {
        try { await ws.DisconnectAsync(); } catch { /* already closed */ }
        ws.Dispose();
    }
}
result["ws_ok"] = (bool)result["ws_auth"]! && (bool)result["ws_subscribed"]! && result["ws_symbol"] is not false;

Console.WriteLine("SMOKE_RESULT " + JsonSerializer.Serialize(result));
return (bool)result["rest_ok"]! && (bool)result["ws_ok"]! ? 0 : 1;

static string? StringField(JsonElement e, string name) =>
    e.TryGetProperty(name, out var v) && v.ValueKind == JsonValueKind.String ? v.GetString() : null;

// Error class and numeric codes only: messages may echo response text.
static string Describe(Exception ex)
{
    if (ex is AggregateException { InnerException: { } inner }) ex = inner;
    if (ex is MarketDataException mde)
    {
        try
        {
            var info = mde.GetInfo();
            return $"{ex.GetType().Name} code={info.Code}" + (info.Status is { } s ? $" status={s}" : "");
        }
        catch (ArgumentException) { }
    }
    return ex.GetType().Name;
}

sealed class Listener : IWebSocketListener
{
    public readonly ManualResetEventSlim SubscribedOrError = new();
    public readonly ManualResetEventSlim Data = new();
    public volatile string? ServerError;
    public volatile string? ClientError;
    public string? FirstEvent;
    public string? FirstSymbol;
    public long DataAt;

    public void OnConnected() { }
    public void OnAuthenticated(string? dataJson) { }
    public void OnUnauthenticated(string? dataJson) { }
    public void OnDisconnected(bool willReconnect) { }
    public void OnReconnecting(uint attempt) { }
    public void OnReconnectFailed(uint attempts) { }
    public void OnMessagesDropped(ulong count) { }

    public void OnMessage(StreamMessage message)
    {
        switch (message.Event)
        {
            case "subscribed":
                SubscribedOrError.Set();
                break;
            case "snapshot":
            case "data":
                if (!Data.IsSet)
                {
                    FirstEvent = message.Event;
                    FirstSymbol = message.Symbol;
                    DataAt = Stopwatch.GetTimestamp();
                    Data.Set();
                }
                break;
            case "error":
                ServerError ??= $"server error code={message.ErrorCode}";
                SubscribedOrError.Set();
                break;
        }
    }

    public void OnError(ErrorInfo error) => ClientError ??= $"error code={error.Code}";
}
