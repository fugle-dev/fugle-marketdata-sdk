using Microsoft.VisualStudio.TestTools.UnitTesting;
using System;
using System.Collections.Concurrent;
using System.Runtime.ExceptionServices;
using System.Threading;
using System.Threading.Tasks;

namespace MarketdataUniffi.Tests;

/// <summary>
/// Blocking on an async method with <c>.Result</c> / <c>.Wait()</c> returns on a
/// thread with a <see cref="SynchronizationContext"/>, such as the UI thread of
/// WPF or WinForms (#438). An SDK <c>await</c> without
/// <c>ConfigureAwait(false)</c> would resume on that blocked thread, never.
/// </summary>
[TestClass]
public class SynchronizationContextTests
{
    [TestMethod]
    public void RestResult_Returns()
    {
        using var server = new LoopbackServer("{\"symbol\":\"2330\"}");
        using var client = server.NewClient();

        var json = RunOnUiThread(() => client.Stock.Intraday.GetQuoteAsync("2330").Result);

        Assert.AreEqual("{\"symbol\":\"2330\"}", json);
    }

    [TestMethod]
    public void ConnectWait_Returns()
    {
        using var server = new WebSocketLoopbackServer();
        using var client = NewWebSocketClient(server);

        RunOnUiThread(() => { client.ConnectAsync().Wait(); return true; });

        Assert.IsTrue(client.IsConnected);
    }

    [TestMethod]
    public async Task DisconnectWait_Returns()
    {
        using var server = new WebSocketLoopbackServer();
        using var client = NewWebSocketClient(server);
        await client.ConnectAsync().WaitAsync(TimeSpan.FromSeconds(10)).ConfigureAwait(false);

        RunOnUiThread(() => { client.DisconnectAsync().Wait(); return true; });

        Assert.IsTrue(client.IsClosed);
    }

    private static FugleMarketData.WebSocketClient NewWebSocketClient(WebSocketLoopbackServer server) =>
        new(new FugleMarketData.WebSocketClientOptions { ApiKey = "the-key", BaseUrl = server.Url }, new IgnoringListener());

    /// <summary>
    /// Run <paramref name="call"/> on a thread whose context queues work that
    /// only that thread could run, and fail if it does not return in time.
    /// </summary>
    private static T RunOnUiThread<T>(Func<T> call)
    {
        var context = new QueueingContext();
        T result = default!;
        Exception? error = null;
        var thread = new Thread(() =>
        {
            SynchronizationContext.SetSynchronizationContext(context);
            try { result = call(); }
            catch (Exception ex) { error = ex; }
        })
        { IsBackground = true };
        thread.Start();

        if (!thread.Join(TimeSpan.FromSeconds(10)))
            Assert.Fail($"The blocking call did not return; {context.Posted.Count} continuation(s) wait for its thread");
        if (error != null)
            ExceptionDispatchInfo.Capture(error).Throw();
        Assert.AreEqual(0, context.Posted.Count, "The SDK posted to the caller's SynchronizationContext");
        return result;
    }

    /// <summary>A UI message queue whose thread is blocked: posted work never runs.</summary>
    private sealed class QueueingContext : SynchronizationContext
    {
        public ConcurrentQueue<SendOrPostCallback> Posted { get; } = new();

        public override void Post(SendOrPostCallback d, object? state) => Posted.Enqueue(d);
    }

    private sealed class IgnoringListener : FugleMarketData.IWebSocketListener
    {
        public void OnConnected() { }
        public void OnAuthenticated(string? dataJson) { }
        public void OnUnauthenticated(string? dataJson) { }
        public void OnDisconnected(bool willReconnect) { }
        public void OnMessage(uniffi.marketdata_uniffi.StreamMessage message) { }
        public void OnError(uniffi.marketdata_uniffi.ErrorInfo error) { }
        public void OnReconnecting(uint attempt) { }
        public void OnReconnectFailed(uint attempts) { }
        public void OnMessagesDropped(ulong count) { }
    }
}
