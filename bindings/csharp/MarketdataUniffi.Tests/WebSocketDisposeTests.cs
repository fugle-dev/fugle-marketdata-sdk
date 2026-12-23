using Microsoft.VisualStudio.TestTools.UnitTesting;
using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Sockets;
using System.Runtime.CompilerServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using FugleMarketData;
using FugleMarketData.WebsocketClient;

namespace MarketdataUniffi.Tests;

/// <summary><c>Dispose</c> ends the connection, without waiting for it to end (#451).</summary>
[TestClass]
public class WebSocketDisposeTests
{
    private static readonly TimeSpan Limit = TimeSpan.FromSeconds(10);

    [TestMethod]
    public async Task Dispose_EndsTheConnection_AndReportsItOnce()
    {
        using var server = new SocketServer();
        var listener = new Recorder();
        var client = await Connected(server, listener);

        client.Dispose();

        Assert.IsTrue(server.WaitClientsGone(), "the connection is still open");
        Assert.IsTrue(listener.Ended.Wait(Limit), "OnDisconnected never ran");
        client.Dispose();
        await Task.Delay(100);
        CollectionAssert.AreEqual(new[] { "connected", "authenticated", "disconnected(False)" }, listener.Events.ToArray());

        await Assert.ThrowsExceptionAsync<ObjectDisposedException>(() => client.ConnectAsync());
        await Assert.ThrowsExceptionAsync<ObjectDisposedException>(() => client.DisconnectAsync());
        Assert.ThrowsException<ObjectDisposedException>(() => client.LastDisconnect);
    }

    [TestMethod]
    public async Task Dispose_AfterDisconnect_OrBeforeConnect_DoesNothing()
    {
        using var server = new SocketServer();
        var listener = new Recorder();
        Client(server, listener).Dispose();
        Assert.AreEqual(0, listener.Events.Count);

        var client = await Connected(server, listener);
        await client.DisconnectAsync().WaitAsync(Limit);
        client.Dispose();
        await Task.Delay(100);
        CollectionAssert.AreEqual(new[] { "connected", "authenticated", "disconnected(False)" }, listener.Events.ToArray());
    }

    [TestMethod]
    public async Task Dispose_DoesNotWaitForAServerThatDoesNotAnswer()
    {
        using var server = new SocketServer { AnswerClose = false };
        var client = await Connected(server, new Recorder());

        var time = Stopwatch.StartNew();
        client.Dispose();
        Assert.IsTrue(time.Elapsed < TimeSpan.FromSeconds(2), "Dispose waited for the server");
        Assert.IsTrue(server.WaitClientsGone(), "the connection is still open");
    }

    [TestMethod]
    public async Task Dispose_AbortsAConnectBeingAuthenticated()
    {
        using var server = new SocketServer { AnswerAuth = false };
        var client = Client(server, new Recorder());
        var connect = client.ConnectAsync();
        Assert.IsTrue(server.AuthReceived.Wait(Limit));

        client.Dispose();

        var error = await Assert.ThrowsExceptionAsync<MarketDataException.ClientClosed>(() => connect.WaitAsync(Limit));
        Assert.AreEqual(2010, error.GetInfo().Code);
        Assert.IsTrue(server.WaitClientsGone(), "the connection is still open");
    }

    [TestMethod]
    public async Task Dispose_EndsAnAutomaticReconnect()
    {
        using var server = new SocketServer();
        var listener = new Recorder();
        var client = new WebSocketClient(new WebSocketClientOptions
        {
            ApiKey = "the-key",
            BaseUrl = server.Url,
            Reconnect = new ReconnectOptions { InitialDelayMs = 500 },
        }, listener);
        await client.ConnectAsync().WaitAsync(Limit);
        server.DropConnections();
        Assert.IsTrue(listener.Reconnecting.Wait(Limit));

        client.Dispose();

        Assert.IsTrue(listener.Ended.Wait(Limit), "the reconnect was not given up");
        var accepted = server.Accepted;
        await Task.Delay(1500);
        Assert.AreEqual(accepted, server.Accepted, "reconnected after Dispose");
        Assert.IsTrue(server.WaitClientsGone(), "the connection is still open");
    }

    [TestMethod]
    public async Task Dispose_FromAListenerMethod_Returns()
    {
        using var server = new SocketServer();
        WebSocketClient? self = null;
        var listener = new Recorder();
        listener.Authenticated = () =>
        {
            self!.Dispose();
            listener.Events.Enqueue("disposed");
        };
        self = Client(server, listener);
        try { await self.ConnectAsync().WaitAsync(Limit); }
        catch (MarketDataException.ClientClosed) { }

        Assert.IsTrue(listener.Ended.Wait(Limit));
        CollectionAssert.AreEqual(new[] { "connected", "authenticated", "disposed", "disconnected(False)" }, listener.Events.ToArray());
        Assert.IsTrue(server.WaitClientsGone(), "the connection is still open");
    }

    /// <summary>A listener that reconnects by itself does not bring a disposed client back.</summary>
    [TestMethod]
    public async Task Connect_FromTheOnDisconnectedOfDispose_Throws()
    {
        using var server = new SocketServer();
        WebSocketClient? self = null;
        var reconnect = new TaskCompletionSource<Exception?>(TaskCreationOptions.RunContinuationsAsynchronously);
        self = await Connected(server, new Recorder { Disconnected = () => Report(self!.ConnectAsync, reconnect) });

        self.Dispose();

        await AssertNotConnectedAgain(server, reconnect, connections: 1);
    }

    /// <summary>The same for the event-style client, disposed itself or by its factory.</summary>
    [DataTestMethod]
    [DataRow(false)]
    [DataRow(true)]
    public async Task EventStyleConnect_FromTheOnDisconnectedOfDispose_Throws(bool disposeFactory)
    {
        using var server = new SocketServer();
        using var factory = FugleWebsocketClientFactory.Create(new WebSocketClientOptions { ApiKey = "the-key", BaseUrl = server.Url });
        var clients = new FugleWebsocketClient[] { factory.Stock, factory.FutureOption };
        var reconnects = new List<TaskCompletionSource<Exception?>>();
        foreach (var client in clients)
        {
            var reconnect = new TaskCompletionSource<Exception?>(TaskCreationOptions.RunContinuationsAsynchronously);
            reconnects.Add(reconnect);
            client.OnDisconnected = _ => Report(client.Connect, reconnect);
            await client.Connect().WaitAsync(Limit);
        }

        if (disposeFactory) factory.Dispose();
        else foreach (var client in clients) client.Dispose();

        foreach (var reconnect in reconnects) await AssertNotConnectedAgain(server, reconnect, connections: 2);
    }

    /// <summary>The same while other threads are inside calls on the client.</summary>
    [TestMethod]
    public async Task NoCallGoesThroughAfterDispose_WhileOtherThreadsUseTheClient()
    {
        using var server = new SocketServer();
        WebSocketClient? current = null;
        var stop = false;
        for (var i = 0; i < 4; i++)
        {
            new Thread(() =>
            {
                while (!Volatile.Read(ref stop))
                {
                    try { _ = Volatile.Read(ref current)?.IsConnected; }
                    catch (ObjectDisposedException) { }
                }
            })
            { IsBackground = true }.Start();
        }
        try
        {
            for (var round = 0; round < 25; round++)
            {
                var calls = new ConcurrentQueue<(string Name, Task Call)>();
                var listener = new Recorder
                {
                    Disconnected = () =>
                    {
                        var client = current!;
                        calls.Enqueue(("connect", client.ConnectAsync()));
                        calls.Enqueue(("disconnect", client.DisconnectAsync()));
                        calls.Enqueue(("subscribe", client.SubscribeAsync("trades", "2330")));
                        calls.Enqueue(("unsubscribe", client.UnsubscribeAsync("trades", "2330")));
                        calls.Enqueue(("ping", client.PingAsync()));
                    },
                };
                var client = await Connected(server, listener);
                Volatile.Write(ref current, client);
                client.Dispose();
                Assert.IsTrue(listener.Ended.Wait(Limit));
                Assert.AreEqual(5, calls.Count, string.Join(", ", listener.Events));
                foreach (var (name, call) in calls)
                {
                    await Assert.ThrowsExceptionAsync<ObjectDisposedException>(() => call.WaitAsync(Limit), $"{name}, round {round}");
                }
            }
            await Task.Delay(500);
            Assert.AreEqual(25, server.Accepted, "connected again after Dispose");
            Assert.IsTrue(server.WaitClientsGone(), "a connection is still open");
        }
        finally { Volatile.Write(ref stop, true); }
    }

    /// <summary>A call refused after Dispose does not change what the event says.</summary>
    [DataTestMethod]
    [DataRow(null, "Disconnect")]
    [DataRow("bye", "bye")]
    public async Task EventStyleCalls_AfterDispose_LeaveTheDisconnectMessage(string? disconnect, string expected)
    {
        // Slow to close, so the calls below come before the event.
        using var server = new SocketServer { AnswerClose = false };
        var client = FugleWebsocketClientFactory.Create(new WebSocketClientOptions { ApiKey = "the-key", BaseUrl = server.Url }).Stock;
        var message = new TaskCompletionSource<string>(TaskCreationOptions.RunContinuationsAsynchronously);
        client.OnDisconnected = msg => message.TrySetResult(msg);
        await client.Connect().WaitAsync(Limit);
        if (disconnect != null) _ = client.Disconnect(disconnect);

        client.Dispose();

        await Assert.ThrowsExceptionAsync<ObjectDisposedException>(() => client.Connect());
        if (disconnect == null) await Assert.ThrowsExceptionAsync<ObjectDisposedException>(() => client.Disconnect("late"));
        Assert.IsFalse(message.Task.IsCompleted, "the event came first");
        Assert.AreEqual(expected, await message.Task.WaitAsync(Limit));
    }

    private static async void Report(Func<Task> connect, TaskCompletionSource<Exception?> outcome)
    {
        try { await connect(); outcome.SetResult(null); }
        catch (Exception e) { outcome.SetResult(e); }
    }

    private static async Task AssertNotConnectedAgain(SocketServer server, TaskCompletionSource<Exception?> reconnect, int connections)
    {
        Assert.IsInstanceOfType<ObjectDisposedException>(await reconnect.Task.WaitAsync(Limit));
        await Task.Delay(500);
        Assert.AreEqual(connections, server.Accepted, "connected again after Dispose");
        Assert.IsTrue(server.WaitClientsGone(), "a connection is still open");
    }

    /// <summary>A UI thread that disposes, and whose OnDisconnected waits for that thread.</summary>
    [TestMethod]
    public async Task Dispose_DoesNotWaitForTheListener()
    {
        using var server = new SocketServer();
        using var ui = new BlockingCollection<Action>();
        var thread = new Thread(() => { foreach (var work in ui.GetConsumingEnumerable()) work(); }) { IsBackground = true };
        thread.Start();
        var invoked = false;
        var listener = new Recorder
        {
            Disconnected = () =>
            {
                using var done = new ManualResetEventSlim();
                ui.Add(done.Set);
                invoked = done.Wait(TimeSpan.FromSeconds(5));
            },
        };
        var client = await Connected(server, listener);

        ui.Add(client.Dispose);

        Assert.IsTrue(listener.Ended.Wait(Limit));
        Assert.IsTrue(invoked, "Dispose kept the UI thread from the listener");
        ui.CompleteAdding();
    }

    /// <summary>Whichever of the two is first, no connection is left.</summary>
    [TestMethod]
    public async Task Dispose_RacingConnectOrDisconnect_LeavesNoConnection()
    {
        using var server = new SocketServer();
        for (var i = 0; i < 300; i++)
        {
            var connecting = i % 3 != 0;
            var listener = new Recorder();
            var client = connecting ? Client(server, listener) : await Connected(server, listener);
            using var start = new Barrier(2);
            var call = Task.Run(async () =>
            {
                start.SignalAndWait();
                try { await (connecting ? client.ConnectAsync() : client.DisconnectAsync()).WaitAsync(Limit); }
                catch (Exception e) when (e is ObjectDisposedException or MarketDataException) { } // disposed first
            });
            start.SignalAndWait();
            Thread.SpinWait(i % 60 * 200);
            client.Dispose();
            await call;
            Assert.IsTrue(server.WaitClientsGone(), $"round {i}: a connection is still open");
            Assert.IsTrue(listener.Events.Count(e => e == "disconnected(False)") <= 1, string.Join(", ", listener.Events));
        }
        // One the server had not accepted yet when its round was checked.
        await Task.Delay(500);
        Assert.IsTrue(server.WaitClientsGone(), "a connection is still open");
    }

    [TestMethod]
    public async Task ClientOnlyGarbageCollected_KeepsItsConnection()
    {
        using var server = new SocketServer();
        var listener = new Recorder();
        var client = Abandon(server, listener);
        for (var i = 0; i < 50 && client.IsAlive; i++)
        {
            GC.Collect();
            GC.WaitForPendingFinalizers();
            await Task.Delay(50);
        }

        Assert.IsFalse(client.IsAlive, "not collected");
        Assert.IsFalse(server.WaitClientsGone(500), "the connection was closed");
        CollectionAssert.AreEqual(new[] { "connected", "authenticated" }, listener.Events.ToArray());
    }

    [DataTestMethod]
    [DataRow(null, "Disconnect")]
    [DataRow("bye", "bye")]
    public async Task FactoryDispose_EndsBothConnections_AsTheClientsOwnDisconnect(string? disconnect, string expected)
    {
        using var server = new SocketServer();
        var factory = FugleWebsocketClientFactory.Create(new WebSocketClientOptions { ApiKey = "the-key", BaseUrl = server.Url });
        var events = new ConcurrentQueue<string>();
        using var ended = new CountdownEvent(2);
        foreach (var client in new FugleWebsocketClient[] { factory.Stock, factory.FutureOption })
        {
            client.OnClose = msg => events.Enqueue($"close: {msg}");
            client.OnDisconnected = msg => { events.Enqueue(msg); ended.Signal(); };
            await client.Connect().WaitAsync(Limit);
            if (disconnect != null) _ = client.Disconnect(disconnect);
        }

        factory.Dispose();

        Assert.IsTrue(ended.Wait(Limit), "OnDisconnected never ran");
        CollectionAssert.AreEqual(new[] { expected, expected }, events.ToArray());
        Assert.IsTrue(server.WaitClientsGone(), "a connection is still open");
    }

    private static WebSocketClient Client(SocketServer server, IWebSocketListener listener) =>
        new(new WebSocketClientOptions { ApiKey = "the-key", BaseUrl = server.Url }, listener);

    private static async Task<WebSocketClient> Connected(SocketServer server, IWebSocketListener listener)
    {
        var client = Client(server, listener);
        await client.ConnectAsync().WaitAsync(Limit);
        return client;
    }

    /// <summary>Its own frame, so nothing keeps the client alive.</summary>
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static WeakReference Abandon(SocketServer server, IWebSocketListener listener)
    {
        var client = Client(server, listener);
        Assert.IsTrue(client.ConnectAsync().Wait(Limit));
        return new WeakReference(client);
    }

    private sealed class Recorder : IWebSocketListener
    {
        public ConcurrentQueue<string> Events { get; } = new();
        public ManualResetEventSlim Reconnecting { get; } = new();
        /// <summary>The last event has been handled.</summary>
        public ManualResetEventSlim Ended { get; } = new();
        public Action? Authenticated { get; set; }
        public Action? Disconnected { get; set; }

        public void OnConnected() => Events.Enqueue("connected");
        public void OnAuthenticated(string? dataJson) { Events.Enqueue("authenticated"); Authenticated?.Invoke(); }
        public void OnUnauthenticated(string? dataJson) { }
        public void OnDisconnected(bool willReconnect)
        {
            Events.Enqueue($"disconnected({willReconnect})");
            Disconnected?.Invoke();
            if (!willReconnect) Ended.Set();
        }
        public void OnMessage(StreamMessage message) { }
        public void OnError(ErrorInfo error) => Events.Enqueue($"error {error.Code}");
        public void OnReconnecting(uint attempt) => Reconnecting.Set();
        public void OnReconnectFailed(uint attempts) { }
        public void OnMessagesDropped(ulong count) { }
    }

    /// <summary>
    /// A WebSocket server on plain sockets, which <see cref="WebSocketLoopbackServer"/>
    /// hides: it sees whether the clients closed theirs.
    /// </summary>
    private sealed class SocketServer : IDisposable
    {
        private readonly TcpListener _listener = new(IPAddress.Loopback, 0);
        private readonly ConcurrentBag<TcpClient> _clients = new();
        private int _accepted;
        private int _gone;

        public SocketServer()
        {
            _listener.Start();
            Url = $"ws://127.0.0.1:{((IPEndPoint)_listener.LocalEndpoint).Port}";
            Run(() =>
            {
                while (true)
                {
                    var client = _listener.AcceptTcpClient();
                    _clients.Add(client);
                    Interlocked.Increment(ref _accepted);
                    Run(() => Serve(client), () => Interlocked.Increment(ref _gone));
                }
            });
        }

        public string Url { get; }
        public bool AnswerAuth { get; init; } = true;
        public bool AnswerClose { get; init; } = true;
        public ManualResetEventSlim AuthReceived { get; } = new();
        public int Accepted => Volatile.Read(ref _accepted);

        /// <summary>Whether every accepted connection's socket is closed by its client, or cut, in time.</summary>
        public bool WaitClientsGone(int ms = 10_000) =>
            SpinWait.SpinUntil(() => Volatile.Read(ref _gone) == Accepted, ms);

        public void DropConnections()
        {
            foreach (var client in _clients) client.Close();
        }

        public void Dispose()
        {
            _listener.Stop();
            DropConnections();
        }

        private static void Run(Action work, Action? ended = null) => new Thread(() =>
        {
            try { work(); }
            catch (Exception e) when (e is IOException or SocketException or ObjectDisposedException or InvalidOperationException) { }
            finally { ended?.Invoke(); }
        })
        { IsBackground = true }.Start();

        private void Serve(TcpClient client)
        {
            using var stream = client.GetStream();
            using var reader = new BinaryReader(stream);
            var head = new StringBuilder();
            while (!head.ToString().EndsWith("\r\n\r\n")) head.Append((char)reader.ReadByte());
            var key = Regex.Match(head.ToString(), @"(?i)Sec-WebSocket-Key:\s*(\S+)").Groups[1].Value;
            var accept = Convert.ToBase64String(SHA1.HashData(Encoding.ASCII.GetBytes(key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11")));
            stream.Write(Encoding.ASCII.GetBytes(
                $"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"));
            while (true)
            {
                var opcode = reader.ReadByte() & 0x0f;
                var length = reader.ReadByte() & 0x7f;
                if (length == 126) length = reader.ReadByte() << 8 | reader.ReadByte();
                var mask = reader.ReadBytes(4);
                var text = Encoding.UTF8.GetString(reader.ReadBytes(length).Select((b, i) => (byte)(b ^ mask[i % 4])).ToArray());
                if (opcode == 0x8 && AnswerClose)
                {
                    stream.Write(new byte[] { 0x88, 0 });
                }
                else if (opcode == 0x1 && text.Contains("\"event\":\"auth\""))
                {
                    AuthReceived.Set();
                    if (!AnswerAuth) continue;
                    var ack = Encoding.UTF8.GetBytes("{\"event\":\"authenticated\",\"data\":{}}");
                    stream.Write(new byte[] { 0x81, (byte)ack.Length }.Concat(ack).ToArray());
                }
            }
        }
    }
}
