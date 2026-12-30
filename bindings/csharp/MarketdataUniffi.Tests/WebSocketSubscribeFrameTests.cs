using Microsoft.VisualStudio.TestTools.UnitTesting;
using System;
using System.Collections.Generic;
using System.Threading.Tasks;
using FugleMarketData;

namespace MarketdataUniffi.Tests;

/// <summary>
/// Subscribe and unsubscribe follow the client's endpoint (#123): the FutOpt
/// endpoint takes FutOpt channels and the after-hours session; the Stock
/// endpoint rejects after-hours with 1005. Unsubscribe sends the id the server
/// issued (#136).
/// </summary>
[TestClass]
public class WebSocketSubscribeFrameTests
{
    [TestMethod]
    public async Task FutOptEndpoint_SendsAfterHours()
    {
        using var server = new WebSocketLoopbackServer { AckSubscribes = true };
        var options = new FugleMarketData.WebSocketClientOptions
        {
            ApiKey = "the-key",
            BaseUrl = server.Url,
            Endpoint = FugleMarketData.WebSocketEndpoint.FutOpt,
        };
        using var client = new FugleMarketData.WebSocketClient(options, new TestWebSocketListener());
        await client.ConnectAsync().WaitAsync(TimeSpan.FromSeconds(10));

        await AssertInvalidParameter(() => client.SubscribeAsync("indices", "TXFE6"));
        await client.SubscribeAsync("books", "TXFE6", afterHours: true).WaitAsync(TimeSpan.FromSeconds(10));
        await client.SubscribeAsync("trades", "TXFE6").WaitAsync(TimeSpan.FromSeconds(10));
        await client.UnsubscribeAsync("books", "TXFE6", afterHours: true).WaitAsync(TimeSpan.FromSeconds(10));

        var expected = new[]
        {
            "{\"event\":\"subscribe\",\"data\":{\"channel\":\"books\",\"symbol\":\"TXFE6\",\"afterHours\":true}}",
            "{\"event\":\"subscribe\",\"data\":{\"channel\":\"trades\",\"symbol\":\"TXFE6\"}}",
            "{\"event\":\"unsubscribe\",\"data\":{\"id\":\"id-books-TXFE6-ah\"}}",
        };
        await AssertFrames(server, expected);
        await client.DisconnectAsync().WaitAsync(TimeSpan.FromSeconds(10));
    }

    [TestMethod]
    public async Task UnsubscribeIds_SendsIds()
    {
        using var server = new WebSocketLoopbackServer();
        var options = new FugleMarketData.WebSocketClientOptions { ApiKey = "the-key", BaseUrl = server.Url };
        using var client = new FugleMarketData.WebSocketClient(options, new TestWebSocketListener());

        await AssertInvalidParameter(() => client.UnsubscribeAsync(Array.Empty<string>()));
        await client.ConnectAsync().WaitAsync(TimeSpan.FromSeconds(10));
        await client.UnsubscribeAsync(new[] { "id-a" }).WaitAsync(TimeSpan.FromSeconds(10));
        await client.UnsubscribeAsync(new List<string> { "id-b", "id-c" }).WaitAsync(TimeSpan.FromSeconds(10));

        await AssertFrames(server, new[]
        {
            "{\"event\":\"unsubscribe\",\"data\":{\"id\":\"id-a\"}}",
            "{\"event\":\"unsubscribe\",\"data\":{\"ids\":[\"id-b\",\"id-c\"]}}",
        });
        await client.DisconnectAsync().WaitAsync(TimeSpan.FromSeconds(10));
    }

    /// <summary>
    /// A refused subscribe reaches <c>OnError</c> as code 3007, and the
    /// server's 1001 still reaches <c>OnMessage</c> (#624).
    /// </summary>
    [TestMethod]
    public async Task RefusedSubscription_ReportsAndStillDeliversTheMessage()
    {
        using var server = new WebSocketLoopbackServer { RefuseSubscribes = true };
        var options = new FugleMarketData.WebSocketClientOptions { ApiKey = "the-key", BaseUrl = server.Url };
        var listener = new RefusalListener();
        using var client = new FugleMarketData.WebSocketClient(options, listener);
        await client.ConnectAsync().WaitAsync(TimeSpan.FromSeconds(10));

        await client.SubscribeAsync("trades", "2330").WaitAsync(TimeSpan.FromSeconds(10));

        var error = await listener.Error.Task.WaitAsync(TimeSpan.FromSeconds(10));
        Assert.AreEqual(3007, error.Code);
        StringAssert.Contains(error.Message, "trades:2330");
        var message = await listener.Refusal.Task.WaitAsync(TimeSpan.FromSeconds(10));
        Assert.AreEqual(1001, message.ErrorCode);
        await client.DisconnectAsync().WaitAsync(TimeSpan.FromSeconds(10));
    }

    private sealed class RefusalListener : FugleMarketData.IWebSocketListener
    {
        public TaskCompletionSource<ErrorInfo> Error { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);
        public TaskCompletionSource<StreamMessage> Refusal { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);

        public void OnConnected() { }
        public void OnAuthenticated(string? dataJson) { }
        public void OnUnauthenticated(string? dataJson) { }
        public void OnDisconnected(bool willReconnect) { }
        public void OnMessage(StreamMessage message)
        {
            if (message.Event == "error") Refusal.TrySetResult(message);
        }
        public void OnError(ErrorInfo error) => Error.TrySetResult(error);
        public void OnReconnecting(uint attempt) { }
        public void OnReconnectFailed(uint attempts) { }
        public void OnMessagesDropped(ulong count) { }
    }

    private static async Task AssertFrames(WebSocketLoopbackServer server, string[] expected)
    {
        var deadline = DateTime.UtcNow.AddSeconds(10);
        while (server.OtherFrames.Count < expected.Length && DateTime.UtcNow < deadline)
        {
            await Task.Delay(20);
        }
        CollectionAssert.AreEqual(expected, server.OtherFrames.ToArray());
    }

    [TestMethod]
    [DataRow(true)]
    [DataRow(false)]
    public async Task StockEndpoint_RejectsAfterHours(bool afterHours)
    {
        using var client = new FugleMarketData.WebSocketClient("the-key", new TestWebSocketListener());

        await AssertInvalidParameter(() => client.SubscribeAsync("trades", "2330", afterHours));
        await AssertInvalidParameter(() => client.UnsubscribeAsync("trades", "2330", afterHours));
    }

    private static async Task AssertInvalidParameter(Func<Task> call)
    {
        var ex = await Assert.ThrowsExceptionAsync<MarketDataException.ApiException>(call);
        Assert.AreEqual(1005, FugleMarketData.MarketDataExceptionExtensions.GetInfo(ex).Code);
    }

    [TestMethod]
    public async Task MultipleSymbols_SendSymbolsArray_SingleStaysSymbol_OddLotSendsFlag()
    {
        using var server = new WebSocketLoopbackServer { AckSubscribes = true };
        var options = new FugleMarketData.WebSocketClientOptions
        {
            ApiKey = "the-key",
            BaseUrl = server.Url,
        };
        using var client = new FugleMarketData.WebSocketClient(options, new TestWebSocketListener());
        await client.ConnectAsync().WaitAsync(TimeSpan.FromSeconds(10));

        await client.SubscribeAsync("trades", new[] { "2330", "2317" }).WaitAsync(TimeSpan.FromSeconds(10));
        await client.SubscribeAsync("trades", "2330").WaitAsync(TimeSpan.FromSeconds(10));
        await client.SubscribeAsync("trades", new[] { "2330" }, new FugleMarketData.SubscribeOptions { IntradayOddLot = true })
            .WaitAsync(TimeSpan.FromSeconds(10));

        var expected = new[]
        {
            "{\"event\":\"subscribe\",\"data\":{\"channel\":\"trades\",\"symbols\":[\"2330\",\"2317\"]}}",
            "{\"event\":\"subscribe\",\"data\":{\"channel\":\"trades\",\"symbol\":\"2330\"}}",
            "{\"event\":\"subscribe\",\"data\":{\"channel\":\"trades\",\"symbol\":\"2330\",\"intradayOddLot\":true}}",
        };
        await AssertFrames(server, expected);
        await client.DisconnectAsync().WaitAsync(TimeSpan.FromSeconds(10));
    }
}
