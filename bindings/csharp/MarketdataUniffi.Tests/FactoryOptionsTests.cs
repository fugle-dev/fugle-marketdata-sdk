using Microsoft.VisualStudio.TestTools.UnitTesting;
using System;
using System.Collections.Concurrent;
using System.Linq;
using System.Reflection;
using System.Threading;
using System.Threading.Tasks;
using FugleMarketData;
using FugleMarketData.WebsocketClient;

namespace MarketdataUniffi.Tests;

/// <summary>
/// <c>FugleWebsocketClientFactory.Create(WebSocketClientOptions)</c> (#333):
/// the options reach both clients, and the factory's own copies of the
/// template keep every setting.
/// </summary>
[TestClass]
public class FactoryOptionsTests
{
    private static readonly TimeSpan Timeout = TimeSpan.FromSeconds(10);
    private const string Frame = "{\"event\":\"data\",\"data\":{\"symbol\":\"2330\"},\"channel\":\"trades\"}";

    // ========== Clone ==========

    [TestMethod]
    public void Clone_CopiesEveryProperty_Deeply()
    {
        AssertCloneCopiesEverything(typeof(WebSocketClientOptions));
        AssertCloneCopiesEverything(typeof(ReconnectOptions));
        AssertCloneCopiesEverything(typeof(HealthCheckOptions));
        AssertCloneCopiesEverything(typeof(WebsocketVersionOptions));
    }

    private static void AssertCloneCopiesEverything(Type type)
    {
        var original = Filled(type);
        var clone = type.GetMethod("Clone", BindingFlags.Instance | BindingFlags.NonPublic | BindingFlags.Public)!.Invoke(original, null)!;
        Assert.AreNotSame(original, clone, type.Name);
        AssertSameValues(type, original, clone);
    }

    private static void AssertSameValues(Type type, object original, object clone)
    {
        foreach (var prop in type.GetProperties(BindingFlags.Instance | BindingFlags.Public))
        {
            var a = prop.GetValue(original);
            var b = prop.GetValue(clone);
            var name = $"{type.Name}.{prop.Name}";
            if (prop.PropertyType == typeof(byte[]))
            {
                Assert.AreNotSame(a, b, name + " must be a copy");
                CollectionAssert.AreEqual((byte[])a!, (byte[])b!, name);
            }
            else if (IsNested(prop.PropertyType))
            {
                Assert.IsNotNull(a, name);
                Assert.IsNotNull(b, name);
                Assert.AreNotSame(a, b, name + " must be a copy");
                AssertSameValues(prop.PropertyType, a!, b!);
            }
            else
            {
                Assert.AreEqual(a, b, name);
            }
        }
    }

    private static bool IsNested(Type t) => t.IsClass && t != typeof(string);

    /// <summary>An instance with every public property set to a non-default value.</summary>
    private static object Filled(Type type)
    {
        var obj = Activator.CreateInstance(type)!;
        var n = 0;
        foreach (var prop in type.GetProperties(BindingFlags.Instance | BindingFlags.Public))
        {
            n++;
            var t = Nullable.GetUnderlyingType(prop.PropertyType) ?? prop.PropertyType;
            object value;
            if (t == typeof(string)) value = "v" + n;
            else if (t == typeof(bool)) value = true;
            else if (t == typeof(int)) value = 10 + n;
            else if (t == typeof(uint)) value = (uint)(10 + n);
            else if (t == typeof(ulong)) value = (ulong)(10 + n);
            else if (t == typeof(byte[])) value = new[] { (byte)n };
            else if (t.IsEnum) value = Enum.GetValues(t).Cast<object>().Last();
            else if (t.IsClass) value = Filled(t);
            else throw new AssertFailedException($"Unhandled property type {t} of {type.Name}.{prop.Name}; teach Filled about it");
            prop.SetValue(obj, value);
        }
        return obj;
    }

    // ========== Create(options) ==========

    [TestMethod]
    public async Task Create_Unbounded_DropsNothing_DropNewestDoes()
    {
        Assert.AreEqual(0ul, await FloodAndCountDropped(MessageOverflow.Unbounded));
        Assert.IsTrue(await FloodAndCountDropped(MessageOverflow.DropNewest) > 0);
    }

    [TestMethod]
    public async Task Create_DropOldest_SlowListenerEndsOnTheLastFrame()
    {
        using var server = new WebSocketLoopbackServer();
        using var factory = FugleWebsocketClientFactory.Create(new WebSocketClientOptions
        {
            ApiKey = "k",
            BaseUrl = server.Url,
            MessageOverflow = MessageOverflow.DropOldest,
            MessageBuffer = 4,
        });
        string? last = null;
        factory.Stock.OnMessage = raw =>
        {
            System.Threading.Thread.Sleep(5);
            last = raw;
        };
        await factory.Stock.Connect().WaitAsync(Timeout);
        for (var i = 0; i < 300; i++)
            await server.SendToAll($"{{\"event\":\"data\",\"data\":{{\"symbol\":\"2330\"}},\"channel\":\"trades\",\"id\":\"m{i}\"}}");
        const string lastFrame = "{\"event\":\"data\",\"data\":{\"symbol\":\"2330\"},\"channel\":\"trades\",\"id\":\"last\"}";
        await server.SendToAll(lastFrame);

        var deadline = DateTime.UtcNow + Timeout;
        while (!(Volatile.Read(ref last)?.Contains("\"id\":\"last\"") ?? false) && DateTime.UtcNow < deadline)
            await Task.Delay(20);
        Assert.IsTrue(Volatile.Read(ref last)?.Contains("\"id\":\"last\"") ?? false, "the last frame the server sent never reached OnMessage");
        Assert.IsTrue(factory.Stock.Inner.MessagesDroppedTotal > 0, "a slow listener with a queue of 4 must drop messages");
        await factory.Stock.Disconnect().WaitAsync(Timeout);
    }

    private static async Task<ulong> FloodAndCountDropped(MessageOverflow overflow)
    {
        // A fresh server per run: the previous run's closed sockets stay in its map.
        using var server = new WebSocketLoopbackServer();
        using var factory = FugleWebsocketClientFactory.Create(new WebSocketClientOptions
        {
            ApiKey = "k",
            BaseUrl = server.Url,
            MessageOverflow = overflow,
            MessageBuffer = 8,
        });
        factory.Stock.OnMessage = _ => System.Threading.Thread.Sleep(20);
        await factory.Stock.Connect().WaitAsync(Timeout);
        for (var i = 0; i < 300; i++)
            await server.SendToAll(Frame);
        await Task.Delay(500);
        var dropped = factory.Stock.Inner.MessagesDroppedTotal;
        await factory.Stock.Disconnect().WaitAsync(Timeout);
        return dropped;
    }

    [TestMethod]
    public void Create_IgnoresEndpoint_EachClientGetsItsOwnUrl()
    {
        using var factory = FugleWebsocketClientFactory.Create(new WebSocketClientOptions
        {
            ApiKey = "k",
            BaseUrl = "ws://127.0.0.1:1",
            Endpoint = WebSocketEndpoint.FutOpt,
        });
        StringAssert.Contains(factory.Stock.Url, "stock/streaming");
        StringAssert.Contains(factory.FutureOption.Url, "futopt/streaming");
    }

    [TestMethod]
    public void Create_SnapshotsOptions_LaterChangesDoNotReachClients()
    {
        var options = new WebSocketClientOptions
        {
            ApiKey = "k",
            BaseUrl = "ws://127.0.0.1:1",
            MessageBuffer = 8,
            Reconnect = new ReconnectOptions { Enabled = false, MaxAttempts = 3 },
            Versions = new WebsocketVersionOptions { FutOpt = "v1.0" },
        };
        using var factory = FugleWebsocketClientFactory.Create(options);

        options.ApiKey = "other";
        options.MessageBuffer = 100000;
        options.Reconnect.Enabled = true;
        options.Reconnect.MaxAttempts = 99;
        options.Versions.FutOpt = "v1.1";

        var template = Template(factory);
        Assert.AreEqual("k", template.ApiKey);
        Assert.AreEqual(8, template.MessageBuffer);
        Assert.AreEqual(false, template.Reconnect!.Enabled);
        Assert.AreEqual(3u, template.Reconnect.MaxAttempts);
        Assert.AreEqual("v1.0", template.Versions!.FutOpt);
        // The client built later still comes up from the snapshot.
        StringAssert.Contains(factory.FutureOption.Url, "v1.0");
    }

    [TestMethod]
    public async Task SetCredentials_SendsNewCredential_AndKeepsOtherSettings()
    {
        using var server = new WebSocketLoopbackServer();
        using var factory = FugleWebsocketClientFactory.Create(new WebSocketClientOptions
        {
            ApiKey = "old",
            BaseUrl = server.Url,
            MessageBuffer = 8,
            Reconnect = new ReconnectOptions { Enabled = false },
        });

        factory.SetCredentials(sdkToken: "new-tok");
        await factory.Stock.Connect().WaitAsync(Timeout);
        await factory.Stock.Disconnect().WaitAsync(Timeout);

        CollectionAssert.AreEqual(new[] { "{\"sdkToken\":\"new-tok\"}" }, server.AuthData.ToArray());
        var template = Template(factory);
        Assert.IsNull(template.ApiKey);
        Assert.AreEqual("new-tok", template.SdkToken);
        Assert.AreEqual(8, template.MessageBuffer);
        Assert.AreEqual(false, template.Reconnect!.Enabled);
    }

    [TestMethod]
    public void Create_Null_Throws()
    {
        Assert.ThrowsException<ArgumentNullException>(
            () => FugleWebsocketClientFactory.Create((WebSocketClientOptions)null!));
    }

    [TestMethod]
    public void Create_NoCredential_IsConfigError1004()
    {
        var ex = Assert.ThrowsException<MarketDataException.ConfigException>(
            () => FugleWebsocketClientFactory.Create(new WebSocketClientOptions()));
        Assert.AreEqual(1004, ex.GetInfo().Code);
    }

    [TestMethod]
    public void Create_ZeroMessageBuffer_ThrowsAtCreate()
    {
        Assert.ThrowsException<ArgumentOutOfRangeException>(
            () => FugleWebsocketClientFactory.Create(new WebSocketClientOptions { ApiKey = "k", MessageBuffer = 0 }));
    }

    [TestMethod]
    public void Create_ZeroMessageMaxAge_ThrowsAtCreate()
    {
        Assert.ThrowsException<ArgumentOutOfRangeException>(
            () => FugleWebsocketClientFactory.Create(new WebSocketClientOptions { ApiKey = "k", MessageMaxAgeMs = 0 }));
    }

    [TestMethod]
    public void Create_ZeroAuthTimeout_ThrowsAtCreate()
    {
        Assert.ThrowsException<ArgumentOutOfRangeException>(
            () => FugleWebsocketClientFactory.Create(new WebSocketClientOptions { ApiKey = "k", AuthTimeoutMs = 0 }));
    }

    private static WebSocketClientOptions Template(FugleWebsocketClientFactory factory) =>
        (WebSocketClientOptions)typeof(FugleWebsocketClientFactory)
            .GetField("_template", BindingFlags.Instance | BindingFlags.NonPublic)!
            .GetValue(factory)!;
}
