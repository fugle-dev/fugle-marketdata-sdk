using System;
using System.Collections.Generic;
using System.Linq;
using Microsoft.VisualStudio.TestTools.UnitTesting;
using FugleMarketData;

namespace MarketdataUniffi.Tests;

/// <summary>
/// <see cref="Exception.Message"/> of every <see cref="MarketDataException"/>
/// variant is <see cref="ErrorInfo.Message"/>, not a dump of the fields
/// (#492). None of these need the native library.
/// </summary>
[TestClass]
public class MarketDataExceptionMessageTests
{
    private static readonly Dictionary<string, Func<string, ErrorInfo, MarketDataException>> Variants = new()
    {
        ["ConnectionException"] = (msg, info) => new MarketDataException.ConnectionException(msg, info),
        ["AuthException"] = (msg, info) => new MarketDataException.AuthException(msg, info),
        ["RateLimitException"] = (msg, info) => new MarketDataException.RateLimitException(msg, info),
        ["InvalidSymbol"] = (msg, info) => new MarketDataException.InvalidSymbol(msg, info),
        ["ParseException"] = (msg, info) => new MarketDataException.ParseException(msg, info),
        ["TimeoutException"] = (msg, info) => new MarketDataException.TimeoutException(msg, info),
        ["WebSocketException"] = (msg, info) => new MarketDataException.WebSocketException(msg, info),
        ["ClientClosed"] = (_, info) => new MarketDataException.ClientClosed(info),
        ["ConfigException"] = (msg, info) => new MarketDataException.ConfigException(msg, info),
        ["ApiException"] = (msg, info) => new MarketDataException.ApiException(msg, info),
        ["Other"] = (msg, info) => new MarketDataException.Other(msg, info),
    };

    private static ErrorInfo Info(string message, ushort? status = null) =>
        new(2003, ErrorSourceKind.Client, message, status, null, null, new Dictionary<string, string>());

    [TestMethod]
    public void EveryVariantIsTested()
    {
        CollectionAssert.AreEquivalent(
            typeof(MarketDataException).GetNestedTypes().Select(t => t.Name).ToList(),
            Variants.Keys.ToList());
    }

    [TestMethod]
    public void MessageIsTheInfoMessage()
    {
        foreach (var (name, create) in Variants)
        {
            foreach (var status in new ushort?[] { null, 404 })
            {
                var ex = create("internal msg", Info("the message", status));
                Assert.AreEqual("the message", ex.Message, name);
                Assert.AreEqual(status, ex.GetInfo().Status, name);
            }
        }
    }

    [TestMethod]
    public void MessageIsNeverEmpty()
    {
        foreach (var (name, create) in Variants)
        {
            foreach (var info in new[] { null, Info(""), Info(null!) })
            {
                var msg = name == "ClientClosed" ? name : "internal msg"; // it has no msg
                Assert.AreEqual(msg, create("internal msg", info!).Message, name);
                Assert.AreEqual(name, create("", info!).Message, name);
                Assert.AreEqual(name, create(null!, info!).Message, name);
            }
        }
    }

    [TestMethod]
    public void StreamExceptionMessageIsNeverEmpty()
    {
        Assert.AreEqual("the message", new MarketDataStreamException(Info("the message")).Message);
        Assert.AreEqual("MarketDataStreamException", new MarketDataStreamException(Info("")).Message);
    }

    [TestMethod]
    public void ToStringHasTheTypeTheMessageAndTheStack()
    {
        foreach (var (name, create) in Variants)
        {
            try
            {
                throw create("internal msg", Info("the message"));
            }
            catch (MarketDataException ex)
            {
                var text = ex.ToString();
                StringAssert.StartsWith(text, $"FugleMarketData.MarketDataException+{name}: the message{Environment.NewLine}");
                StringAssert.Contains(text, nameof(ToStringHasTheTypeTheMessageAndTheStack));
            }
        }
    }
}
